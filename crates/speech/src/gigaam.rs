//! GigaAM v3 end-to-end CTC recognition (Russian, with punctuation and normalized text) in candle.
//!
//! Written from the published model description: the `config.json` of
//! [ai-sage/GigaAM-v3](https://huggingface.co/ai-sage/GigaAM-v3) (branch `e2e_ctc`, MIT) and the
//! tensor names and shapes in its checkpoint. The model is a Conformer encoder (Gulati et al.,
//! 2020) with rotary position embedding (Su et al., 2021) over 64 log-mel features, a
//! convolutional subsampling by 4 and a CTC head over a SentencePiece vocabulary.
//!
//! The model folder holds `config.json`, `pytorch_model.bin` and `tokenizer.model`.

use std::collections::HashMap;
use std::path::Path;

use candle_core::{DType, Device, Module, Tensor};
use candle_nn::{Conv1d, Conv1dConfig, LayerNorm, Linear, VarBuilder};
use serde_json::Value;

use crate::SpeechError;
use crate::whisper::best_device;

fn cerr(e: candle_core::Error) -> SpeechError {
    SpeechError(e.to_string())
}

struct Encoder {
    d_model: usize,
    sub1: Conv1d,
    sub2: Conv1d,
    layers: Vec<Layer>,
}

struct FeedForward {
    linear1: Linear,
    linear2: Linear,
}

impl FeedForward {
    fn load(vb: VarBuilder, d: usize, hidden: usize) -> candle_core::Result<Self> {
        Ok(Self { linear1: candle_nn::linear(d, hidden, vb.pp("linear1"))?, linear2: candle_nn::linear(hidden, d, vb.pp("linear2"))? })
    }

    fn forward(&self, x: &Tensor) -> candle_core::Result<Tensor> {
        self.linear2.forward(&self.linear1.forward(x)?.silu()?)
    }
}

/// A depthwise convolution (one filter per channel), padded to keep the length. candle runs a
/// grouped convolution as one convolution per group, hundreds of GPU kernels per layer; as `k`
/// shifted multiply-adds over all channels at once it is a handful.
struct Depthwise {
    /// `[1, channels, k]` and `[1, channels, 1]`.
    weight: Tensor,
    bias: Tensor,
}

impl Depthwise {
    fn load(vb: VarBuilder, d: usize, k: usize) -> candle_core::Result<Self> {
        Ok(Self { weight: vb.get((d, 1, k), "weight")?.reshape((1, d, k))?, bias: vb.get(d, "bias")?.reshape((1, d, 1))? })
    }

    /// `x` is `[1, channels, T]`.
    fn forward(&self, x: &Tensor) -> candle_core::Result<Tensor> {
        let (k, t) = (self.weight.dim(2)?, x.dim(2)?);
        let padded = x.pad_with_zeros(2, k / 2, k / 2)?;
        let mut y = self.bias.broadcast_as(x.shape())?.contiguous()?;
        for j in 0..k {
            y = (y + padded.narrow(2, j, t)?.broadcast_mul(&self.weight.narrow(2, j, 1)?)?)?;
        }
        Ok(y)
    }
}

struct Layer {
    norm_ff1: LayerNorm,
    ff1: FeedForward,
    norm_att: LayerNorm,
    q: Linear,
    k: Linear,
    v: Linear,
    out: Linear,
    heads: usize,
    norm_conv: LayerNorm,
    pw1: Conv1d,
    dw: Depthwise,
    conv_norm: LayerNorm,
    pw2: Conv1d,
    norm_ff2: LayerNorm,
    ff2: FeedForward,
    norm_out: LayerNorm,
}

fn layer_norm(vb: VarBuilder, d: usize) -> candle_core::Result<LayerNorm> {
    candle_nn::layer_norm(d, 1e-5, vb)
}

impl Layer {
    fn load(vb: VarBuilder, d: usize, heads: usize, ff: usize, kernel: usize) -> candle_core::Result<Self> {
        let att = vb.pp("self_attn");
        let conv = vb.pp("conv");
        let one = Conv1dConfig::default();
        Ok(Self {
            norm_ff1: layer_norm(vb.pp("norm_feed_forward1"), d)?,
            ff1: FeedForward::load(vb.pp("feed_forward1"), d, d * ff)?,
            norm_att: layer_norm(vb.pp("norm_self_att"), d)?,
            q: candle_nn::linear(d, d, att.pp("linear_q"))?,
            k: candle_nn::linear(d, d, att.pp("linear_k"))?,
            v: candle_nn::linear(d, d, att.pp("linear_v"))?,
            out: candle_nn::linear(d, d, att.pp("linear_out"))?,
            heads,
            norm_conv: layer_norm(vb.pp("norm_conv"), d)?,
            pw1: candle_nn::conv1d(d, 2 * d, 1, one, conv.pp("pointwise_conv1"))?,
            dw: Depthwise::load(conv.pp("depthwise_conv"), d, kernel)?,
            // Named `batch_norm` in the checkpoint, but it has no running statistics: the config
            // says `conv_norm_type: layer_norm`.
            conv_norm: layer_norm(conv.pp("batch_norm"), d)?,
            pw2: candle_nn::conv1d(d, d, 1, one, conv.pp("pointwise_conv2"))?,
            norm_ff2: layer_norm(vb.pp("norm_feed_forward2"), d)?,
            ff2: FeedForward::load(vb.pp("feed_forward2"), d, d * ff)?,
            norm_out: layer_norm(vb.pp("norm_out"), d)?,
        })
    }

    /// `x` is `[1, T, d]`; `cos`, `sin` are `[T, head_dim / 2]`.
    fn forward(&self, x: &Tensor, cos: &Tensor, sin: &Tensor) -> candle_core::Result<Tensor> {
        let x = (x + (self.ff1.forward(&self.norm_ff1.forward(x)?)? * 0.5)?)?;
        let x = (&x + self.attention(&self.norm_att.forward(&x)?, cos, sin)?)?;
        let x = (&x + self.convolution(&self.norm_conv.forward(&x)?)?)?;
        let x = (&x + (self.ff2.forward(&self.norm_ff2.forward(&x)?)? * 0.5)?)?;
        self.norm_out.forward(&x)
    }

    /// Multi-head self-attention. The rotary embedding turns the normalized input, split into
    /// heads, before the query and key projections.
    fn attention(&self, x: &Tensor, cos: &Tensor, sin: &Tensor) -> candle_core::Result<Tensor> {
        let (b, t, d) = x.dims3()?;
        let h = self.heads;
        let hd = d / h;
        let split = |x: Tensor| x.reshape((b, t, h, hd))?.transpose(1, 2)?.contiguous();
        let turned = candle_nn::rotary_emb::rope(&split(x.clone())?, cos, sin)?.transpose(1, 2)?.reshape((b, t, d))?;
        let q = split(self.q.forward(&turned)?)?;
        let k = split(self.k.forward(&turned)?)?;
        let val = split(self.v.forward(x)?)?;
        let scores = (q.matmul(&k.t()?)? / (hd as f64).sqrt())?;
        let probs = candle_nn::ops::softmax_last_dim(&scores)?;
        let ctx = probs.matmul(&val)?.transpose(1, 2)?.reshape((b, t, d))?;
        self.out.forward(&ctx)
    }

    fn convolution(&self, x: &Tensor) -> candle_core::Result<Tensor> {
        let d = x.dim(2)?;
        let y = self.pw1.forward(&x.transpose(1, 2)?)?;
        // Gated linear unit over the channels.
        let y = (y.narrow(1, 0, d)? * candle_nn::ops::sigmoid(&y.narrow(1, d, d)?)?)?;
        let y = self.dw.forward(&y)?;
        let y = self.conv_norm.forward(&y.transpose(1, 2)?)?.silu()?;
        self.pw2.forward(&y.transpose(1, 2)?)?.transpose(1, 2)
    }
}

impl Encoder {
    /// `features` is `[1, n_mels, T]`; the result is `[1, T / 4, d]`.
    fn forward(&self, features: &Tensor) -> candle_core::Result<Tensor> {
        let x = self.sub2.forward(&self.sub1.forward(features)?.relu()?)?.relu()?;
        let mut x = x.transpose(1, 2)?.contiguous()?;
        let t = x.dim(1)?;
        let hd = self.d_model / self.layers.first().map_or(1, |l| l.heads);
        let (cos, sin) = rotary(t, hd, x.device())?;
        for layer in &self.layers {
            x = layer.forward(&x, &cos, &sin)?;
        }
        Ok(x)
    }
}

/// Rotary angles for positions `0..t`: `[t, hd / 2]` cosines and sines.
fn rotary(t: usize, hd: usize, device: &Device) -> candle_core::Result<(Tensor, Tensor)> {
    let half = hd / 2;
    let inv: Vec<f32> = (0..half).map(|i| 1.0 / 10_000f32.powf(2.0 * i as f32 / hd as f32)).collect();
    let angles: Vec<f32> = (0..t).flat_map(|p| inv.iter().map(move |f| p as f32 * f)).collect();
    let a = Tensor::from_vec(angles, (t, half), device)?;
    Ok((a.cos()?, a.sin()?))
}

/// The GigaAM network: log-mel features, the Conformer encoder and a 1×1 convolution head.
/// Recognition and voice detection are the same network at different sizes.
struct Network {
    device: Device,
    encoder: Encoder,
    head: Conv1d,
    classes: usize,
    /// `[n_fft, n_bins]` windowed cosine and sine bases of the short-time Fourier transform.
    dft_cos: Tensor,
    dft_sin: Tensor,
    /// `[n_bins, n_mels]`.
    mel: Tensor,
    n_fft: usize,
    hop: usize,
}

impl Network {
    /// Builds the network that `cfg` (with `preprocessor`, `encoder` and `head`) describes from
    /// `tensors`, named as in the checkpoint without its `model.` prefix.
    fn load(cfg: &Value, tensors: Vec<(String, Tensor)>, device: Device) -> Result<Self, SpeechError> {
        let get = |v: &Value, key: &str| v[key].as_u64().map(|n| n as usize).ok_or_else(|| SpeechError(format!("the GigaAM config has no {key}")));
        let enc = &cfg["encoder"];
        let pre = &cfg["preprocessor"];
        let (feat_in, d, n_layers, heads) = (get(enc, "feat_in")?, get(enc, "d_model")?, get(enc, "n_layers")?, get(enc, "n_heads")?);
        let (ff, kernel, subs_kernel) = (get(enc, "ff_expansion_factor")?, get(enc, "conv_kernel_size")?, get(enc, "subs_kernel_size")?);
        let classes = get(&cfg["head"], "num_classes")?;
        let (n_fft, hop) = (get(pre, "n_fft")?, get(pre, "hop_length")?);
        if enc["subsampling"].as_str() != Some("conv1d")
            || enc["self_attention_model"].as_str() != Some("rotary")
            || get(enc, "subsampling_factor")? != 4
            || heads == 0
            || hop == 0
            || n_fft == 0
        {
            return Err(SpeechError("this GigaAM model's encoder isn't supported: choose GigaAM v3 or the GigaAM voice detector".into()));
        }
        let mut map = HashMap::new();
        for (name, t) in tensors {
            let name = name.strip_prefix("model.").unwrap_or(&name).to_string();
            map.insert(name, t.to_dtype(DType::F32).map_err(cerr)?.to_device(&device).map_err(cerr)?);
        }
        let take = |name: &str| map.get(name).cloned().ok_or_else(|| SpeechError(format!("the GigaAM weights have no {name}")));
        let window = take("preprocessor.featurizer.0.spectrogram.window")?.to_vec1::<f32>().map_err(cerr)?;
        let mel = take("preprocessor.featurizer.0.mel_scale.fb")?;
        let (dft_cos, dft_sin) = dft_bases(&window, n_fft, &device).map_err(cerr)?;
        let vb = VarBuilder::from_tensors(map, DType::F32, &device);
        let sub = Conv1dConfig { padding: subs_kernel / 2, stride: 2, ..Default::default() };
        let e = vb.pp("encoder");
        let encoder = Encoder {
            d_model: d,
            sub1: candle_nn::conv1d(feat_in, d, subs_kernel, sub, e.pp("pre_encode.conv.0")).map_err(cerr)?,
            sub2: candle_nn::conv1d(d, d, subs_kernel, sub, e.pp("pre_encode.conv.2")).map_err(cerr)?,
            layers: (0..n_layers).map(|i| Layer::load(e.pp(format!("layers.{i}")), d, heads, ff, kernel)).collect::<Result<_, _>>().map_err(cerr)?,
        };
        let head = candle_nn::conv1d(d, classes, 1, Conv1dConfig::default(), vb.pp("head.decoder_layers.0")).map_err(cerr)?;
        Ok(Self { device, encoder, head, classes, dft_cos, dft_sin, mel, n_fft, hop })
    }

    /// Log-mel features `[1, n_mels, frames]` of 16 kHz audio.
    fn features(&self, audio: &[f32]) -> candle_core::Result<Tensor> {
        let mut pcm = audio.to_vec();
        if pcm.len() < self.n_fft {
            pcm.resize(self.n_fft, 0.0);
        }
        let frames = 1 + (pcm.len() - self.n_fft) / self.hop;
        let framed: Vec<f32> = (0..frames).flat_map(|f| pcm[f * self.hop..f * self.hop + self.n_fft].iter().copied()).collect();
        let x = Tensor::from_vec(framed, (frames, self.n_fft), &self.device)?;
        let power = (x.matmul(&self.dft_cos)?.sqr()? + x.matmul(&self.dft_sin)?.sqr()?)?;
        let mel = power.matmul(&self.mel)?.clamp(1e-9f32, 1e9f32)?.log()?;
        mel.t()?.unsqueeze(0)?.contiguous()
    }

    /// The head's output, `[classes, audio frames / 4]` (one column per 40 ms).
    fn forward(&self, audio: &[f32]) -> candle_core::Result<Tensor> {
        let enc = self.encoder.forward(&self.features(audio)?)?;
        self.head.forward(&enc.transpose(1, 2)?)?.squeeze(0)
    }
}

fn read_json(path: &Path) -> Result<Value, SpeechError> {
    let text = std::fs::read_to_string(path).map_err(|e| SpeechError(format!("{}: {e}", path.display())))?;
    serde_json::from_str(&text).map_err(|e| SpeechError(format!("{}: {e}", path.display())))
}

fn require(dir: &Path, names: &[&str], what: &str) -> Result<(), SpeechError> {
    match names.iter().find(|n| !dir.join(n).is_file()) {
        Some(name) => Err(SpeechError(format!("{} has no {name}: choose a {what} folder", dir.display()))),
        None => Ok(()),
    }
}

/// GigaAM v3 end-to-end CTC recognition (Russian).
pub struct GigaAm {
    net: Network,
    pieces: Vec<String>,
}

impl GigaAm {
    /// Loads a model folder (`config.json`, `pytorch_model.bin`, `tokenizer.model`) on the best
    /// device: the GPU (Metal) on a Mac, else the CPU.
    pub fn load(dir: &Path) -> Result<Self, SpeechError> {
        require(dir, &["config.json", "pytorch_model.bin", "tokenizer.model"], "GigaAM v3 model")?;
        let config = read_json(&dir.join("config.json"))?;
        let tensors = candle_core::pickle::read_all(dir.join("pytorch_model.bin")).map_err(cerr)?;
        let net = Network::load(&config["cfg"]["model"]["cfg"], tensors, best_device())?;
        let pieces = sentencepiece_pieces(&std::fs::read(dir.join("tokenizer.model")).map_err(|e| SpeechError(format!("tokenizer.model: {e}")))?)?;
        if pieces.len() + 1 != net.classes {
            return Err(SpeechError(format!("tokenizer.model has {} pieces for {} classes", pieces.len(), net.classes)));
        }
        Ok(Self { net, pieces })
    }

    /// Transcribes 16 kHz audio.
    pub fn transcribe(&mut self, audio_16k: &[f32]) -> Result<String, SpeechError> {
        let logits = self.net.forward(audio_16k).map_err(cerr)?;
        let ids: Vec<u32> = logits.argmax(0).map_err(cerr)?.to_vec1().map_err(cerr)?;
        Ok(self.decode(&ids))
    }

    fn decode(&self, ids: &[u32]) -> String {
        ctc_decode(ids, self.net.classes - 1, &self.pieces)
    }
}

/// The GigaAM voice detector: one speech probability per 320 ms.
///
/// The network reads whole windows of audio, so each frame is scored with up to
/// [`VAD_CONTEXT`] samples of what came before it. It gives one output per 40 ms; a frame's
/// probability is the highest of its [`VAD_STEP`] outputs, so a word's start is never missed,
/// and running the window once per 320 ms rather than per 40 ms keeps it well ahead of the
/// microphone on a busy CPU. It runs on the CPU: it is small, and the GPU stays free for
/// recognition.
pub struct GigaAmVad {
    net: Network,
    recent: Vec<f32>,
}

/// The network's outputs scored per frame, each four 10 ms feature frames (40 ms).
const VAD_STEP: usize = 8;
const VAD_FRAME: usize = 640 * VAD_STEP;
/// Audio before the frame the voice detector looks at (2 s).
const VAD_CONTEXT: usize = 32_000;

impl GigaAmVad {
    /// Loads a folder with `vad_config.json` and `vad.safetensors`.
    pub fn load(dir: &Path) -> Result<Self, SpeechError> {
        require(dir, &["vad_config.json", "vad.safetensors"], "GigaAM voice detector")?;
        let config = read_json(&dir.join("vad_config.json"))?;
        let bytes = std::fs::read(dir.join("vad.safetensors")).map_err(|e| SpeechError(format!("vad.safetensors: {e}")))?;
        let tensors = candle_core::safetensors::load_buffer(&bytes, &Device::Cpu).map_err(cerr)?;
        let net = Network::load(&config, tensors.into_iter().collect(), Device::Cpu)?;
        if net.classes != 1 {
            return Err(SpeechError("vad_config.json doesn't describe a voice detector".into()));
        }
        Ok(Self { net, recent: Vec::with_capacity(VAD_CONTEXT + VAD_FRAME) })
    }
}

impl crate::vad::Vad for GigaAmVad {
    fn frame_len(&self) -> usize {
        VAD_FRAME
    }

    fn speech_probability(&mut self, frame: &[f32]) -> Result<f32, SpeechError> {
        if frame.len() != VAD_FRAME {
            return Err(SpeechError(format!("the GigaAM voice detector reads {VAD_FRAME}-sample frames, got {}", frame.len())));
        }
        self.recent.extend_from_slice(frame);
        let excess = self.recent.len().saturating_sub(VAD_CONTEXT + VAD_FRAME);
        self.recent.drain(..excess);
        let out = self.net.forward(&self.recent).map_err(cerr)?;
        let probs: Vec<f32> = candle_nn::ops::sigmoid(&out).map_err(cerr)?.squeeze(0).map_err(cerr)?.to_vec1().map_err(cerr)?;
        let new = &probs[probs.len().saturating_sub(VAD_STEP)..];
        Ok(new.iter().copied().fold(0.0, f32::max).clamp(0.0, 1.0))
    }
}

/// Greedy CTC: merges repeated ids, drops `blank`, joins the pieces (`▁` starts a word).
fn ctc_decode(ids: &[u32], blank: usize, pieces: &[String]) -> String {
    let mut out = String::new();
    let mut prev = None;
    for &id in ids {
        let id = id as usize;
        if Some(id) != prev
            && id != blank
            && let Some(p) = pieces.get(id)
        {
            out.push_str(p);
        }
        prev = Some(id);
    }
    out.replace('\u{2581}', " ").trim().to_string()
}

/// Windowed real-DFT bases: `[n_fft, n_fft / 2 + 1]` cosines and sines.
fn dft_bases(window: &[f32], n_fft: usize, device: &Device) -> candle_core::Result<(Tensor, Tensor)> {
    let bins = n_fft / 2 + 1;
    let mut c = Vec::with_capacity(n_fft * bins);
    let mut s = Vec::with_capacity(n_fft * bins);
    for n in 0..n_fft {
        let w = window.get(n).copied().unwrap_or(0.0);
        for k in 0..bins {
            let a = -2.0 * std::f64::consts::PI * (n * k) as f64 / n_fft as f64;
            c.push(w * a.cos() as f32);
            s.push(w * a.sin() as f32);
        }
    }
    Ok((Tensor::from_vec(c, (n_fft, bins), device)?, Tensor::from_vec(s, (n_fft, bins), device)?))
}

/// The pieces of a SentencePiece model file (a protobuf `ModelProto`: field 1 is each piece,
/// whose field 1 is its text), in id order.
fn sentencepiece_pieces(bytes: &[u8]) -> Result<Vec<String>, SpeechError> {
    let bad = || SpeechError("tokenizer.model isn't a SentencePiece model".into());
    let mut pieces = Vec::new();
    let mut r = Reader(bytes);
    while !r.0.is_empty() {
        let (field, wire) = r.key().ok_or_else(bad)?;
        if field == 1 && wire == 2 {
            let mut p = Reader(r.bytes().ok_or_else(bad)?);
            let mut text = None;
            while !p.0.is_empty() {
                let (f, w) = p.key().ok_or_else(bad)?;
                if f == 1 && w == 2 {
                    text = Some(String::from_utf8_lossy(p.bytes().ok_or_else(bad)?).into_owned());
                } else {
                    p.skip(w).ok_or_else(bad)?;
                }
            }
            pieces.push(text.ok_or_else(bad)?);
        } else {
            r.skip(wire).ok_or_else(bad)?;
        }
    }
    Ok(pieces)
}

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn varint(&mut self) -> Option<u64> {
        let mut v = 0u64;
        for shift in (0..64).step_by(7) {
            let (&b, rest) = self.0.split_first()?;
            self.0 = rest;
            v |= u64::from(b & 0x7f) << shift;
            if b & 0x80 == 0 {
                return Some(v);
            }
        }
        None
    }

    fn key(&mut self) -> Option<(u64, u64)> {
        let k = self.varint()?;
        Some((k >> 3, k & 7))
    }

    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let (head, rest) = self.0.split_at_checked(n)?;
        self.0 = rest;
        Some(head)
    }

    fn bytes(&mut self) -> Option<&'a [u8]> {
        let n = usize::try_from(self.varint()?).ok()?;
        self.take(n)
    }

    fn skip(&mut self, wire: u64) -> Option<()> {
        match wire {
            0 => self.varint().map(|_| ()),
            1 => self.take(8).map(|_| ()),
            2 => self.bytes().map(|_| ()),
            5 => self.take(4).map(|_| ()),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_depthwise_convolution_matches_a_grouped_one() {
        let dev = Device::Cpu;
        let (d, k, t) = (3, 5, 9);
        let w = (Tensor::arange(0f32, (d * k) as f32, &dev).unwrap().reshape((d, 1, k)).unwrap() * 0.1).unwrap();
        let b = Tensor::new(&[0.5f32, -1.0, 2.0], &dev).unwrap();
        let x = Tensor::arange(0f32, (d * t) as f32, &dev).unwrap().sin().unwrap().reshape((1, d, t)).unwrap();
        let cfg = Conv1dConfig { padding: k / 2, groups: d, ..Default::default() };
        let grouped = Conv1d::new(w.clone(), Some(b.clone()), cfg).forward(&x).unwrap();
        let ours = Depthwise { weight: w.reshape((1, d, k)).unwrap(), bias: b.reshape((1, d, 1)).unwrap() }.forward(&x).unwrap();
        let diff: f32 = (grouped - ours).unwrap().abs().unwrap().max_all().unwrap().to_scalar().unwrap();
        assert!(diff < 1e-5, "{diff}");
    }

    #[test]
    fn ctc_merges_repeats_but_a_blank_keeps_a_doubled_letter() {
        let pieces: Vec<String> = ["▁пр", "и", "в", "е", "т", "."].map(String::from).into();
        let blank = pieces.len() as u32;
        let ids = [blank, 0, 0, 1, 2, 2, blank, 3, 4, 4, 5, blank];
        assert_eq!(ctc_decode(&ids, blank as usize, &pieces), "привет.");
        assert_eq!(ctc_decode(&[2, blank, 2], blank as usize, &pieces), "вв");
    }

    #[test]
    fn sentencepiece_pieces_are_read_in_order_and_unknown_fields_skipped() {
        // ModelProto { pieces: [{piece: "▁a", score: 0.5}, {piece: "b"}], trainer_spec (field 2): {} }
        let mut m = vec![0x0a, 11, 0x0a, 4];
        m.extend("▁a".as_bytes());
        m.extend([0x15, 0, 0, 0, 0x3f]);
        m.extend([0x0a, 3, 0x0a, 1, b'b', 0x12, 0]);
        assert_eq!(sentencepiece_pieces(&m).unwrap(), vec!["▁a", "b"]);
        assert!(sentencepiece_pieces(&[0x0a, 5, 0x0a]).is_err());
    }
}
