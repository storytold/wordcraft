//! Sample-rate conversion to the models' 16 kHz: band-limited interpolation with a
//! Blackman-windowed sinc kernel (the textbook method; Smith, "Digital Audio Resampling Home
//! Page", CCRMA). Streaming: [`Resampler::push`] keeps the samples it still needs between calls,
//! so a microphone's blocks of any size come out as one continuous signal.

/// Kernel half-width in input samples at the lower of the two rates.
const HALF_TAPS: usize = 16;

/// Converts a stream of mono samples from one rate to another.
#[derive(Debug, Clone)]
pub struct Resampler {
    /// Input samples per output sample.
    step: f64,
    /// Kernel cutoff as a fraction of the input rate's Nyquist frequency (≤ 1).
    cutoff: f64,
    /// Kernel half-width in input samples.
    half_width: f64,
    /// Input samples not yet fully used.
    buf: Vec<f32>,
    /// Position of the next output sample, in input samples from `buf[0]`.
    pos: f64,
}

impl Resampler {
    /// A converter from `from` Hz to `to` Hz. Rates of 0 are treated as 1.
    pub fn new(from: u32, to: u32) -> Self {
        let (from, to) = (f64::from(from.max(1)), f64::from(to.max(1)));
        let cutoff = (to / from).min(1.0);
        let half_width = HALF_TAPS as f64 / cutoff;
        // Start half a kernel in, as if the stream were preceded by silence.
        Self { step: from / to, cutoff, half_width, buf: vec![0.0; half_width.ceil() as usize], pos: half_width.ceil() }
    }

    /// Whether this converter passes samples through unchanged.
    pub fn is_identity(&self) -> bool {
        (self.step - 1.0).abs() < f64::EPSILON
    }

    /// Feeds input samples; returns the output samples they complete.
    pub fn push(&mut self, input: &[f32]) -> Vec<f32> {
        if self.is_identity() {
            return input.to_vec();
        }
        self.buf.extend_from_slice(input);
        let mut out = Vec::with_capacity((input.len() as f64 / self.step) as usize + 1);
        let reach = self.half_width.ceil();
        while self.pos + reach < self.buf.len() as f64 {
            out.push(self.sample_at(self.pos));
            self.pos += self.step;
        }
        // Drop what no later output sample can reach.
        let keep_from = (self.pos - reach).floor().max(0.0) as usize;
        if keep_from > 0 {
            self.buf.drain(..keep_from);
            self.pos -= keep_from as f64;
        }
        out
    }

    /// Flushes the tail by feeding a kernel's width of silence.
    pub fn finish(&mut self) -> Vec<f32> {
        if self.is_identity() {
            return Vec::new();
        }
        let pad = vec![0.0; self.half_width.ceil() as usize + 1];
        self.push(&pad)
    }

    fn sample_at(&self, t: f64) -> f32 {
        let first = (t - self.half_width).ceil().max(0.0) as usize;
        let last = ((t + self.half_width).floor() as usize).min(self.buf.len().saturating_sub(1));
        let mut acc = 0.0f64;
        for (i, &x) in self.buf.iter().enumerate().take(last + 1).skip(first) {
            let d = i as f64 - t;
            acc += f64::from(x) * self.kernel(d);
        }
        acc as f32
    }

    fn kernel(&self, d: f64) -> f64 {
        let x = d * self.cutoff;
        let sinc = if x.abs() < 1e-9 { 1.0 } else { (std::f64::consts::PI * x).sin() / (std::f64::consts::PI * x) };
        // Blackman window over [-half_width, half_width].
        let n = (d / self.half_width + 1.0) / 2.0;
        let w = if (0.0..=1.0).contains(&n) {
            0.42 - 0.5 * (2.0 * std::f64::consts::PI * n).cos() + 0.08 * (4.0 * std::f64::consts::PI * n).cos()
        } else {
            0.0
        };
        self.cutoff * sinc * w
    }
}

/// Converts a whole signal at once.
pub fn resample(input: &[f32], from: u32, to: u32) -> Vec<f32> {
    let mut r = Resampler::new(from, to);
    let mut out = r.push(input);
    out.extend(r.finish());
    // The flush can run past the signal's length; keep exactly its duration.
    let want = (input.len() as f64 * f64::from(to.max(1)) / f64::from(from.max(1))).round() as usize;
    out.truncate(want);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(freq: f64, rate: u32, secs: f64) -> Vec<f32> {
        (0..(f64::from(rate) * secs) as usize).map(|i| (2.0 * std::f64::consts::PI * freq * i as f64 / f64::from(rate)).sin() as f32).collect()
    }

    fn rms(x: &[f32]) -> f64 {
        (x.iter().map(|v| f64::from(*v) * f64::from(*v)).sum::<f64>() / x.len().max(1) as f64).sqrt()
    }

    #[test]
    fn a_speech_band_tone_keeps_its_level_and_a_tone_above_the_new_nyquist_is_removed() {
        let kept = resample(&tone(440.0, 48_000, 1.0), 48_000, 16_000);
        let removed = resample(&tone(12_000.0, 48_000, 1.0), 48_000, 16_000);
        let middle = |x: &[f32]| rms(&x[x.len() / 4..x.len() * 3 / 4]);
        assert!((middle(&kept) - std::f64::consts::FRAC_1_SQRT_2).abs() < 0.02, "440 Hz passes: {}", middle(&kept));
        assert!(middle(&removed) < 0.02, "12 kHz is above 8 kHz and is filtered: {}", middle(&removed));
    }

    #[test]
    fn streaming_in_odd_blocks_matches_converting_at_once() {
        let input = tone(300.0, 44_100, 0.5);
        let whole = resample(&input, 44_100, 16_000);
        let mut r = Resampler::new(44_100, 16_000);
        let mut streamed = Vec::new();
        for block in input.chunks(333) {
            streamed.extend(r.push(block));
        }
        streamed.extend(r.finish());
        streamed.truncate(whole.len());
        assert_eq!(streamed.len(), whole.len());
        assert!(streamed.iter().zip(&whole).all(|(a, b)| (a - b).abs() < 1e-5));
    }
}
