//! Cutting a stream of 16 kHz audio into phrases with a voice activity detector's
//! per-frame speech probabilities.
//!
//! Two thresholds (hysteresis): a phrase starts at a frame whose probability reaches
//! [`Params::threshold`], and only frames below [`Params::neg_threshold`] count as silence, so a
//! word that dips between the two doesn't end it. A phrase ends after [`Params::min_silence_ms`]
//! of silence and keeps [`Params::pad_ms`] of audio on both sides, so the first and last sounds
//! aren't clipped. A phrase with less than [`Params::min_speech_ms`] of speech (a click, a
//! cough) is dropped, and one that reaches [`Params::max_phrase_ms`] is cut there so a recognizer
//! never gets more than it can take (Whisper reads 30 s at a time).

use std::collections::VecDeque;

/// Phrase-cutting settings, in milliseconds of 16 kHz audio.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Params {
    pub threshold: f32,
    pub neg_threshold: f32,
    pub min_silence_ms: u32,
    pub pad_ms: u32,
    pub min_speech_ms: u32,
    pub max_phrase_ms: u32,
}

impl Default for Params {
    /// The values GigaAM's long-form transcription uses (0.5 / 0.35, a 0.7 s gap, 0.2 s padding),
    /// with phrases capped below Whisper's 30 s window.
    fn default() -> Self {
        Self { threshold: 0.5, neg_threshold: 0.35, min_silence_ms: 700, pad_ms: 200, min_speech_ms: 250, max_phrase_ms: 25_000 }
    }
}

const RATE_PER_MS: usize = crate::SAMPLE_RATE as usize / 1000;

/// Turns frames and their speech probabilities into phrases.
#[derive(Debug, Clone)]
pub struct Segmenter {
    params: Params,
    /// Audio before the phrase, kept for the leading pad.
    before: VecDeque<f32>,
    /// The phrase so far.
    phrase: Vec<f32>,
    in_speech: bool,
    /// Trailing samples below `neg_threshold`.
    silence: usize,
    /// Samples at or above `threshold` in this phrase: what counts towards `min_speech_ms`.
    speech: usize,
}

impl Segmenter {
    pub fn new(params: Params) -> Self {
        Self { params, before: VecDeque::new(), phrase: Vec::new(), in_speech: false, silence: 0, speech: 0 }
    }

    /// Whether a phrase is under way (for a "hearing you" indicator).
    pub fn in_speech(&self) -> bool {
        self.in_speech
    }

    fn ms(ms: u32) -> usize {
        ms as usize * RATE_PER_MS
    }

    /// Adds one frame with its probability of speech; returns a phrase when one ends.
    pub fn push(&mut self, frame: &[f32], probability: f32) -> Option<Vec<f32>> {
        let p = self.params;
        if !self.in_speech {
            if probability >= p.threshold {
                self.in_speech = true;
                self.phrase = self.before.drain(..).collect();
                self.phrase.extend_from_slice(frame);
                self.silence = 0;
                self.speech = frame.len();
            } else {
                self.before.extend(frame.iter().copied());
                let pad = Self::ms(p.pad_ms);
                while self.before.len() > pad {
                    self.before.pop_front();
                }
            }
            return None;
        }
        self.phrase.extend_from_slice(frame);
        if probability < p.neg_threshold {
            self.silence += frame.len();
        } else {
            self.silence = 0;
        }
        // Only confident frames are speech: breaths and clicks hover between the thresholds, and a
        // phrase of them is where a recognizer invents words.
        if probability >= p.threshold {
            self.speech += frame.len();
        }
        if self.silence >= Self::ms(p.min_silence_ms) {
            return self.end_phrase();
        }
        if self.phrase.len() >= Self::ms(p.max_phrase_ms) {
            // Cut here and carry on: the speaker hasn't paused.
            let phrase = std::mem::take(&mut self.phrase);
            let enough = self.speech >= Self::ms(p.min_speech_ms);
            self.speech = 0;
            return enough.then_some(phrase);
        }
        None
    }

    /// Ends the stream: the phrase under way, if it has enough speech.
    pub fn finish(&mut self) -> Option<Vec<f32>> {
        if self.in_speech { self.end_phrase() } else { None }
    }

    fn end_phrase(&mut self) -> Option<Vec<f32>> {
        let p = self.params;
        let pad = Self::ms(p.pad_ms);
        let trailing = self.silence.saturating_sub(pad);
        let keep = self.phrase.len() - trailing.min(self.phrase.len());
        let mut phrase = std::mem::take(&mut self.phrase);
        // The silence after the kept pad becomes the next phrase's leading pad.
        self.before = phrase[keep..].iter().copied().collect();
        while self.before.len() > pad {
            self.before.pop_front();
        }
        phrase.truncate(keep);
        let enough = self.speech >= Self::ms(p.min_speech_ms);
        self.in_speech = false;
        self.silence = 0;
        self.speech = 0;
        enough.then_some(phrase)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FRAME: usize = 512;

    /// Feeds `ms` of frames at one probability; returns the phrases that ended.
    fn feed(s: &mut Segmenter, ms: usize, p: f32, out: &mut Vec<Vec<f32>>) {
        for _ in 0..(ms * RATE_PER_MS).div_ceil(FRAME) {
            out.extend(s.push(&[p; FRAME], p));
        }
    }

    #[test]
    fn a_pause_longer_than_the_gap_splits_phrases_and_a_short_dip_does_not() {
        let mut s = Segmenter::new(Params::default());
        let mut out = Vec::new();
        feed(&mut s, 500, 0.0, &mut out);
        feed(&mut s, 1000, 0.9, &mut out);
        feed(&mut s, 300, 0.1, &mut out); // a breath: shorter than 0.7 s
        feed(&mut s, 1000, 0.9, &mut out);
        assert!(out.is_empty(), "no phrase ends while speaking");
        feed(&mut s, 1000, 0.1, &mut out);
        assert_eq!(out.len(), 1, "the long pause ends one phrase");
        let phrase = &out[0];
        // Both stretches of speech and the breath are in it, with padding and not the long silence.
        let speech = phrase.iter().filter(|v| **v > 0.5).count();
        assert!(speech >= 2 * 16_000 - FRAME, "both seconds of speech are kept");
        assert!(phrase.len() < speech + 16_000 * 3 / 4, "the trailing silence is trimmed to the pad");
        assert!(phrase[..FRAME].iter().all(|v| *v == 0.0), "the leading pad is the audio before speech");
    }

    #[test]
    fn values_between_the_thresholds_keep_a_phrase_going_and_clicks_are_dropped() {
        let mut s = Segmenter::new(Params::default());
        let mut out = Vec::new();
        feed(&mut s, 600, 0.9, &mut out);
        feed(&mut s, 2000, 0.4, &mut out); // between 0.35 and 0.5: still speech
        assert!(out.is_empty() && s.in_speech());
        feed(&mut s, 1000, 0.0, &mut out);
        assert_eq!(out.len(), 1);
        let mut s = Segmenter::new(Params::default());
        let mut clicks = Vec::new();
        feed(&mut s, 64, 0.9, &mut clicks);
        feed(&mut s, 1000, 0.0, &mut clicks);
        assert!(clicks.is_empty(), "64 ms of speech is shorter than the 250 ms minimum");
    }

    #[test]
    fn non_stop_speech_is_cut_at_the_maximum_and_the_rest_comes_at_the_end() {
        let params = Params { max_phrase_ms: 2000, ..Params::default() };
        let mut s = Segmenter::new(params);
        let mut out = Vec::new();
        feed(&mut s, 5000, 0.9, &mut out);
        assert_eq!(out.len(), 2, "two full phrases in five seconds");
        assert!(out.iter().all(|p| p.len() <= 2000 * RATE_PER_MS + FRAME));
        out.extend(s.finish());
        assert_eq!(out.len(), 3, "the last second comes out when the stream ends");
    }

    #[test]
    fn a_phrase_of_uncertain_frames_is_not_speech() {
        let mut s = Segmenter::new(Params::default());
        let mut out = Vec::new();
        // One confident frame opens a phrase; then a second of sounds the detector isn't sure of.
        feed(&mut s, 32, 0.9, &mut out);
        feed(&mut s, 1000, 0.4, &mut out);
        feed(&mut s, 1000, 0.0, &mut out);
        assert!(out.is_empty(), "no phrase from frames between the thresholds");
        feed(&mut s, 600, 0.9, &mut out);
        feed(&mut s, 1000, 0.0, &mut out);
        assert_eq!(out.len(), 1, "confident speech still makes a phrase");
    }
}
