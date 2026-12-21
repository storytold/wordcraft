//! Reading a WAV file (RIFF/WAVE: PCM 8/16/24/32-bit and IEEE float 32/64-bit, also in a
//! WAVE_FORMAT_EXTENSIBLE header) as mono samples, for transcribing a recording without the
//! microphone. Channels are averaged.

use crate::SpeechError;

/// A decoded recording.
#[derive(Debug, Clone, PartialEq)]
pub struct Audio {
    pub rate: u32,
    pub samples: Vec<f32>,
}

/// Longest recording read (2 hours at 48 kHz, stereo 32-bit).
const MAX_DATA: usize = 2 * 60 * 60 * 48_000 * 2 * 4;

/// Decodes a WAV file's bytes.
pub fn decode(bytes: &[u8]) -> Result<Audio, SpeechError> {
    let bad = |why: &str| SpeechError(format!("not a WAV file this can read: {why}"));
    if bytes.len() < 12 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return Err(bad("no RIFF/WAVE header"));
    }
    let mut at = 12;
    let mut fmt: Option<(u16, u16, u32, u16)> = None;
    while bytes.len().saturating_sub(at) >= 8 {
        let id = &bytes[at..at + 4];
        let len = u32::from_le_bytes([bytes[at + 4], bytes[at + 5], bytes[at + 6], bytes[at + 7]]) as usize;
        let body_start = at + 8;
        let body_end = body_start.saturating_add(len).min(bytes.len());
        let body = &bytes[body_start..body_end];
        if id == b"fmt " {
            if body.len() < 16 {
                return Err(bad("short fmt chunk"));
            }
            let u16_at = |i: usize| u16::from_le_bytes([body[i], body[i + 1]]);
            let mut format = u16_at(0);
            if format == 0xFFFE && body.len() >= 26 {
                // WAVE_FORMAT_EXTENSIBLE: the sub-format GUID starts with the format code.
                format = u16_at(24);
            }
            let rate = u32::from_le_bytes([body[4], body[5], body[6], body[7]]);
            fmt = Some((format, u16_at(2), rate, u16_at(14)));
        } else if id == b"data" {
            let (format, channels, rate, bits) = fmt.ok_or_else(|| bad("data before fmt"))?;
            if channels == 0 || rate == 0 {
                return Err(bad("no channels or no sample rate"));
            }
            if body.len() > MAX_DATA {
                return Err(SpeechError("the recording is longer than this can transcribe at once".into()));
            }
            let frame = usize::from(channels) * usize::from(bits / 8);
            if frame == 0 {
                return Err(bad("zero-width samples"));
            }
            let sample = |b: &[u8]| -> Option<f32> {
                Some(match (format, bits) {
                    (1, 8) => (f32::from(b[0]) - 128.0) / 128.0,
                    (1, 16) => f32::from(i16::from_le_bytes([b[0], b[1]])) / 32_768.0,
                    (1, 24) => (i32::from_le_bytes([0, b[0], b[1], b[2]]) >> 8) as f32 / 8_388_608.0,
                    (1, 32) => i32::from_le_bytes([b[0], b[1], b[2], b[3]]) as f32 / 2_147_483_648.0,
                    (3, 32) => f32::from_le_bytes([b[0], b[1], b[2], b[3]]),
                    (3, 64) => f64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]) as f32,
                    _ => return None,
                })
            };
            let width = usize::from(bits / 8);
            let mut samples = Vec::with_capacity(body.len() / frame);
            for f in body.chunks_exact(frame) {
                let mut sum = 0.0;
                for c in f.chunks_exact(width) {
                    sum += sample(c).ok_or_else(|| bad(&format!("format {format} with {bits}-bit samples")))?;
                }
                samples.push(sum / f32::from(channels));
            }
            return Ok(Audio { rate, samples });
        }
        // Chunks are padded to an even length.
        at = body_start.saturating_add(len).saturating_add(len & 1);
    }
    Err(bad("no data chunk"))
}

/// A mono 16-bit PCM WAV file of `samples` (−1…1) at `rate`.
pub fn encode_16bit(samples: &[f32], rate: u32) -> Vec<u8> {
    let data = (samples.len() * 2) as u32;
    let mut out = Vec::with_capacity(44 + samples.len() * 2);
    out.extend(b"RIFF");
    out.extend((36 + data).to_le_bytes());
    out.extend(b"WAVEfmt ");
    out.extend(16u32.to_le_bytes());
    out.extend(1u16.to_le_bytes()); // PCM
    out.extend(1u16.to_le_bytes()); // mono
    out.extend(rate.to_le_bytes());
    out.extend((rate * 2).to_le_bytes());
    out.extend(2u16.to_le_bytes());
    out.extend(16u16.to_le_bytes());
    out.extend(b"data");
    out.extend(data.to_le_bytes());
    for s in samples {
        out.extend(((s.clamp(-1.0, 1.0) * 32_767.0).round() as i16).to_le_bytes());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wav(format: u16, channels: u16, rate: u32, bits: u16, data: &[u8]) -> Vec<u8> {
        let mut v = b"RIFF\0\0\0\0WAVE".to_vec();
        v.extend(b"LIST\x03\0\0\0abc\0"); // an odd-length chunk before fmt, padded
        v.extend(b"fmt \x10\0\0\0");
        v.extend(format.to_le_bytes());
        v.extend(channels.to_le_bytes());
        v.extend(rate.to_le_bytes());
        v.extend((rate * u32::from(channels) * u32::from(bits / 8)).to_le_bytes());
        v.extend((channels * bits / 8).to_le_bytes());
        v.extend(bits.to_le_bytes());
        v.extend(b"data");
        v.extend((data.len() as u32).to_le_bytes());
        v.extend(data);
        v
    }

    #[test]
    fn stereo_pcm16_is_averaged_to_mono_past_other_chunks() {
        let data: Vec<u8> = [16_384i16, 0, -32_768, -32_768].iter().flat_map(|s| s.to_le_bytes()).collect();
        let a = decode(&wav(1, 2, 44_100, 16, &data)).unwrap();
        assert_eq!(a.rate, 44_100);
        assert_eq!(a.samples, vec![0.25, -1.0]);
    }

    #[test]
    fn float_and_24_bit_samples_decode_and_garbage_is_refused() {
        let f = decode(&wav(3, 1, 16_000, 32, &0.5f32.to_le_bytes())).unwrap();
        assert_eq!(f.samples, vec![0.5]);
        let p24 = decode(&wav(1, 1, 16_000, 24, &[0, 0, 0xC0])).unwrap();
        assert_eq!(p24.samples, vec![-0.5]);
        assert!(decode(b"RIFF").is_err());
        assert!(decode(&wav(2, 1, 16_000, 4, &[1, 2])).is_err(), "ADPCM is not read");
    }

    #[test]
    fn encoded_audio_decodes_to_the_same_samples() {
        let tone: Vec<f32> = (0..1600).map(|i| (i as f32 * 0.05).sin() * 0.5).collect();
        let back = decode(&encode_16bit(&tone, 16_000)).unwrap();
        assert_eq!(back.rate, 16_000);
        assert!(back.samples.iter().zip(&tone).all(|(a, b)| (a - b).abs() < 1e-3));
    }
}
