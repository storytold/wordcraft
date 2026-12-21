//! Whisper (OpenAI, MIT: <https://github.com/openai/whisper>) through candle's implementation of
//! the model, reading a Hugging Face model folder (`config.json`, `model.safetensors`,
//! `tokenizer.json`), such as `openai/whisper-small` or `openai/whisper-large-v3-turbo`.
//!
//! A phrase is padded to Whisper's 30 s window, encoded once and decoded greedily without
//! timestamps, following the procedure in the Whisper paper (Radford et al., "Robust Speech
//! Recognition via Large-Scale Weak Supervision", 2022, §2.3 and §4.5): start-of-transcript,
//! the language (given, or the most likely language token), transcribe, no-timestamps. A phrase
//! the model rates as likely silent is dropped (see [`Whisper::transcribe`]).

use std::collections::HashMap;
use std::path::Path;

use candle_core::{DType, Device, IndexOp, Tensor};
use candle_nn::VarBuilder;
use candle_transformers::models::whisper::{self as m, audio};

use crate::SpeechError;

fn cerr(e: candle_core::Error) -> SpeechError {
    SpeechError(format!("Whisper: {e}"))
}

/// Mel filterbank with Slaney's scale and area normalisation (the definition librosa and the
/// Whisper paper's front end use), as `n_mels` rows of `n_fft / 2 + 1` weights.
fn mel_filters(sample_rate: u32, n_fft: usize, n_mels: usize) -> Vec<f32> {
    const F_SP: f64 = 200.0 / 3.0;
    const MIN_LOG_HZ: f64 = 1000.0;
    let min_log_mel = MIN_LOG_HZ / F_SP;
    let logstep = 6.4f64.ln() / 27.0;
    let hz_to_mel = |f: f64| if f < MIN_LOG_HZ { f / F_SP } else { min_log_mel + (f / MIN_LOG_HZ).ln() / logstep };
    let mel_to_hz = |m: f64| if m < min_log_mel { F_SP * m } else { MIN_LOG_HZ * (logstep * (m - min_log_mel)).exp() };
    let top = hz_to_mel(f64::from(sample_rate) / 2.0);
    let hz: Vec<f64> = (0..n_mels + 2).map(|i| mel_to_hz(top * i as f64 / (n_mels + 1) as f64)).collect();
    let bins = n_fft / 2 + 1;
    let mut w = vec![0f32; n_mels * bins];
    for i in 0..n_mels {
        let norm = 2.0 / (hz[i + 2] - hz[i]);
        for k in 0..bins {
            let f = k as f64 * f64::from(sample_rate) / n_fft as f64;
            let lower = (f - hz[i]) / (hz[i + 1] - hz[i]);
            let upper = (hz[i + 2] - f) / (hz[i + 2] - hz[i + 1]);
            w[i * bins + k] = (lower.min(upper).max(0.0) * norm) as f32;
        }
    }
    w
}

/// The byte-level BPE vocabulary of `tokenizer.json`, for turning token ids back into text.
struct Vocab {
    tokens: Vec<Option<String>>,
    special: HashMap<String, u32>,
    byte_of: HashMap<char, u8>,
}

impl Vocab {
    fn load(path: &Path) -> Result<Self, SpeechError> {
        let text = std::fs::read_to_string(path).map_err(|e| SpeechError(format!("{}: {e}", path.display())))?;
        let json: serde_json::Value = serde_json::from_str(&text).map_err(|e| SpeechError(format!("{}: {e}", path.display())))?;
        let mut tokens: Vec<Option<String>> = Vec::new();
        let mut put = |id: u64, s: &str| {
            let id = id as usize;
            if id >= tokens.len() {
                tokens.resize(id + 1, None);
            }
            tokens[id] = Some(s.to_string());
        };
        for (tok, id) in json["model"]["vocab"].as_object().into_iter().flatten() {
            if let Some(id) = id.as_u64() {
                put(id, tok);
            }
        }
        let mut special = HashMap::new();
        for t in json["added_tokens"].as_array().into_iter().flatten() {
            if let (Some(id), Some(s)) = (t["id"].as_u64(), t["content"].as_str()) {
                special.insert(s.to_string(), id as u32);
            }
        }
        if tokens.is_empty() || special.is_empty() {
            return Err(SpeechError(format!("{}: no Whisper vocabulary in it", path.display())));
        }
        Ok(Self { tokens, special, byte_of: byte_decoder() })
    }

    fn special(&self, s: &str) -> Result<u32, SpeechError> {
        self.special.get(s).copied().ok_or_else(|| SpeechError(format!("Whisper's tokenizer has no {s} token")))
    }

    fn decode(&self, ids: &[u32]) -> String {
        let mut bytes = Vec::new();
        for &id in ids {
            if let Some(Some(t)) = self.tokens.get(id as usize) {
                bytes.extend(t.chars().filter_map(|c| self.byte_of.get(&c).copied()));
            }
        }
        String::from_utf8_lossy(&bytes).trim().to_string()
    }
}

/// GPT-2's reversible map between bytes and printable characters, inverted.
fn byte_decoder() -> HashMap<char, u8> {
    let printable = |b: u8| (b'!'..=b'~').contains(&b) || (0xA1..=0xAC).contains(&b) || (0xAE..=0xFF).contains(&b);
    let mut map = HashMap::new();
    let mut extra = 0u32;
    for b in 0..=255u8 {
        let c = if printable(b) {
            char::from(b)
        } else {
            extra += 1;
            char::from_u32(255 + extra).unwrap_or('\u{FFFD}')
        };
        map.insert(c, b);
    }
    map
}

/// A loaded Whisper model.
pub struct Whisper {
    model: m::model::Whisper,
    device: Device,
    dtype: DType,
    filters: Vec<f32>,
    vocab: Vocab,
    sot: u32,
    transcribe: u32,
    no_timestamps: u32,
    eot: u32,
    no_speech: Option<u32>,
    /// Language tokens: `<|en|>`, `<|ru|>`… (between start-of-transcript and translate).
    languages: Vec<(String, u32)>,
    /// Added to the logits: 0, or −∞ for tokens that may not be produced.
    mask: Vec<f32>,
}

/// Longest transcription of one 30 s window, in tokens (half the text context, as Whisper does).
const MAX_TOKENS: usize = 224;

impl Whisper {
    /// Loads a model folder on the best device: the GPU (Metal) on a Mac, else the CPU.
    pub fn load(dir: &Path) -> Result<Self, SpeechError> {
        let device = best_device();
        let file = |name: &str| dir.join(name);
        let missing = |name: &str| SpeechError(format!("{} has no {name}: choose a Whisper model folder", dir.display()));
        for name in ["config.json", "model.safetensors", "tokenizer.json"] {
            if !file(name).is_file() {
                return Err(missing(name));
            }
        }
        let config: m::Config = serde_json::from_str(&std::fs::read_to_string(file("config.json")).map_err(|e| SpeechError(e.to_string()))?)
            .map_err(|e| SpeechError(format!("config.json: {e}")))?;
        let vocab = Vocab::load(&file("tokenizer.json"))?;
        // Single precision: candle's encoder builds its positional embedding in F32.
        let dtype = m::DTYPE;
        let weights = std::fs::read(file("model.safetensors")).map_err(|e| SpeechError(format!("model.safetensors: {e}")))?;
        let vb = VarBuilder::from_buffered_safetensors(weights, dtype, &device).map_err(cerr)?;
        let n_vocab = config.vocab_size;
        let suppress = config.suppress_tokens.clone();
        let model = m::model::Whisper::load(&vb, config).map_err(cerr)?;
        let sot = vocab.special(m::SOT_TOKEN)?;
        let translate = vocab.special(m::TRANSLATE_TOKEN)?;
        let eot = vocab.special(m::EOT_TOKEN)?;
        let mut languages: Vec<(String, u32)> = vocab
            .special
            .iter()
            .filter(|(_, id)| **id > sot && **id < translate)
            .filter_map(|(s, id)| Some((s.strip_prefix("<|")?.strip_suffix("|>")?.to_string(), *id)))
            .collect();
        languages.sort_by_key(|(_, id)| *id);
        let mut mask: Vec<f32> = (0..n_vocab).map(|id| if id as u32 > eot { f32::NEG_INFINITY } else { 0.0 }).collect();
        for id in suppress {
            if let Some(v) = mask.get_mut(id as usize).filter(|_| id != eot) {
                *v = f32::NEG_INFINITY;
            }
        }
        let n_mels = model.config.num_mel_bins;
        Ok(Self {
            filters: mel_filters(m::SAMPLE_RATE as u32, m::N_FFT, n_mels),
            transcribe: vocab.special(m::TRANSCRIBE_TOKEN)?,
            no_timestamps: vocab.special(m::NO_TIMESTAMPS_TOKEN)?,
            no_speech: m::NO_SPEECH_TOKENS.iter().find_map(|t| vocab.special.get(*t).copied()),
            model,
            device,
            dtype,
            vocab,
            sot,
            eot,
            languages,
            mask,
        })
    }

    /// Transcribes up to 30 s of 16 kHz audio (longer audio is cut there). `language` is a code
    /// such as "en" or "ru"; `None` detects it.
    pub fn transcribe(&mut self, audio_16k: &[f32], language: Option<&str>) -> Result<String, SpeechError> {
        let mut pcm = audio_16k.to_vec();
        pcm.resize(m::N_SAMPLES, 0.0);
        let n_mels = self.model.config.num_mel_bins;
        let mel = audio::pcm_to_mel(&self.model.config, &pcm, &self.filters);
        let frames = mel.len() / n_mels;
        let mel = Tensor::from_vec(mel, (1, n_mels, frames), &self.device)
            .and_then(|t| t.narrow(2, 0, m::N_FRAMES.min(frames)))
            .and_then(|t| t.to_dtype(self.dtype))
            .map_err(cerr)?;
        let encoded = self.model.encoder.forward(&mel, true).map_err(cerr)?;
        let lang = match language.filter(|l| !l.is_empty() && *l != "auto") {
            Some(code) => self
                .languages
                .iter()
                .find(|(c, _)| c == code)
                .map(|(_, id)| *id)
                .ok_or_else(|| SpeechError(format!("this Whisper model doesn't know the language \"{code}\"")))?,
            None => self.detect_language(&encoded)?,
        };
        let mut tokens = vec![self.sot, lang, self.transcribe, self.no_timestamps];
        let prompt = tokens.len();
        let mut no_speech_prob = 0.0f32;
        for step in 0..MAX_TOKENS {
            let input = Tensor::new(tokens.as_slice(), &self.device).and_then(|t| t.unsqueeze(0)).map_err(cerr)?;
            let hidden = self.model.decoder.forward(&input, &encoded, step == 0).map_err(cerr)?;
            if step == 0
                && let Some(ns) = self.no_speech
            {
                // At the start-of-transcript position, as the paper's no-speech probability.
                let first = self.logits(&hidden, 0)?;
                no_speech_prob = softmax_at(&first, ns as usize);
            }
            let mut logits = self.logits(&hidden, tokens.len() - 1)?;
            for (l, m) in logits.iter_mut().zip(&self.mask) {
                *l += m;
            }
            let next = argmax(&logits);
            if next as u32 == self.eot {
                break;
            }
            tokens.push(next as u32);
            if repeats_at_end(&tokens[prompt..]) {
                break;
            }
        }
        let produced = &tokens[prompt..];
        log::debug!("whisper: no-speech {no_speech_prob:.2}, {} tokens", produced.len());
        // Whisper's own rule drops a window only when it is also unsure of its words, but on a short
        // phrase of noise it confidently writes "Thank you." and the like; the voice detector has
        // already found the speech, so a likely-silent phrase is dropped outright.
        if f64::from(no_speech_prob) > m::NO_SPEECH_THRESHOLD {
            return Ok(String::new());
        }
        Ok(self.vocab.decode(produced))
    }

    /// The logits at one position of the decoder's output, as plain numbers.
    fn logits(&self, hidden: &Tensor, position: usize) -> Result<Vec<f32>, SpeechError> {
        let row = hidden.i((..1, position..position + 1)).map_err(cerr)?;
        self.model
            .decoder
            .final_linear(&row)
            .and_then(|t| t.i(0))
            .and_then(|t| t.i(0))
            .and_then(|t| t.to_dtype(DType::F32))
            .and_then(|t| t.to_vec1::<f32>())
            .map_err(cerr)
    }

    fn detect_language(&mut self, encoded: &Tensor) -> Result<u32, SpeechError> {
        let input = Tensor::new(&[self.sot], &self.device).and_then(|t| t.unsqueeze(0)).map_err(cerr)?;
        let hidden = self.model.decoder.forward(&input, encoded, true).map_err(cerr)?;
        let logits = self.logits(&hidden, 0)?;
        let logit = |id: u32| logits.get(id as usize).copied().unwrap_or(f32::NEG_INFINITY);
        self.languages
            .iter()
            .max_by(|a, b| logit(a.1).total_cmp(&logit(b.1)))
            .map(|(_, id)| *id)
            .ok_or_else(|| SpeechError("Whisper's tokenizer lists no languages".into()))
    }
}

/// The Metal GPU on a Mac when there is one, else the CPU.
pub(crate) fn best_device() -> Device {
    #[cfg(target_os = "macos")]
    if let Ok(d) = Device::new_metal(0) {
        return d;
    }
    Device::Cpu
}

fn argmax(logits: &[f32]) -> usize {
    logits.iter().enumerate().max_by(|a, b| a.1.total_cmp(b.1)).map_or(0, |(i, _)| i)
}

fn softmax_at(logits: &[f32], i: usize) -> f32 {
    let max = logits.iter().copied().fold(f32::NEG_INFINITY, f32::max);
    let sum: f32 = logits.iter().map(|v| (v - max).exp()).sum();
    logits.get(i).map_or(0.0, |v| (v - max).exp() / sum)
}

/// Whether the text ends in the same run of 1–8 tokens four times over (Whisper's looping
/// failure on silence or noise).
fn repeats_at_end(tokens: &[u32]) -> bool {
    (1..=8).any(|n| {
        tokens.len() >= 4 * n && {
            let tail = &tokens[tokens.len() - n..];
            (1..4).all(|k| &tokens[tokens.len() - (k + 1) * n..tokens.len() - k * n] == tail)
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mel_filters_cover_the_band_with_one_peak_each_and_rise_in_frequency() {
        let (bins, n) = (201, 80);
        let w = mel_filters(16_000, 400, n);
        let peak = |i: usize| (0..bins).max_by(|a, b| w[i * bins + a].total_cmp(&w[i * bins + b])).unwrap();
        assert!((1..n).all(|i| peak(i) >= peak(i - 1)), "filters move up in frequency");
        assert!((0..n).all(|i| w[i * bins..(i + 1) * bins].iter().any(|v| *v > 0.0)), "no empty filter");
        // Area normalisation: higher (wider) filters are lower.
        assert!(w[(n - 1) * bins + peak(n - 1)] < w[10 * bins + peak(10)]);
    }

    #[test]
    fn the_byte_decoder_inverts_gpt2s_map_for_all_256_bytes() {
        let d = byte_decoder();
        assert_eq!(d.len(), 256);
        assert_eq!(d.get(&'Ġ'), Some(&b' '), "a space is stored as Ġ");
        assert_eq!(d.get(&'a'), Some(&b'a'));
    }

    #[test]
    fn a_looping_tail_is_noticed_and_ordinary_text_is_not() {
        assert!(repeats_at_end(&[9, 1, 2, 1, 2, 1, 2, 1, 2]));
        assert!(!repeats_at_end(&[1, 2, 3, 4, 5, 6, 7, 8, 1, 2]));
    }
}
