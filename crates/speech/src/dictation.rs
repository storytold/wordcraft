//! Running dictation: a listening thread (microphone → 16 kHz → voice detector → phrases) and a
//! writing thread (phrases → recognizer → text), so recognizing one phrase never makes the
//! microphone wait. The caller polls [`Dictation::poll`] for status changes and text, and
//! [`Dictation::stop`] lets the phrase under way finish before both threads end.
//!
//! [`transcribe_file`] runs the same steps over a WAV file, for the command line and agents.

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::Duration;

use crate::api::ApiRecognizer;
use crate::gigaam::{GigaAm, GigaAmVad};
use crate::resample::Resampler;
use crate::segmenter::{Params, Segmenter};
use crate::vad::{SileroVad, Vad};
use crate::whisper::Whisper;
use crate::{Engine, SAMPLE_RATE, Settings, SpeechError, VadKind};

/// A recognizer: 16 kHz audio of one phrase in, its text out.
pub trait Recognizer: Send {
    fn transcribe(&mut self, audio: &[f32], language: Option<&str>) -> Result<String, SpeechError>;
}

/// GigaAM recognizes Russian only, so it reads no language.
impl Recognizer for GigaAm {
    fn transcribe(&mut self, audio: &[f32], _language: Option<&str>) -> Result<String, SpeechError> {
        GigaAm::transcribe(self, audio)
    }
}

impl Recognizer for ApiRecognizer {
    fn transcribe(&mut self, audio: &[f32], language: Option<&str>) -> Result<String, SpeechError> {
        ApiRecognizer::transcribe(self, audio, language)
    }
}

impl Recognizer for Whisper {
    fn transcribe(&mut self, audio: &[f32], language: Option<&str>) -> Result<String, SpeechError> {
        Whisper::transcribe(self, audio, language)
    }
}

/// Loads the model in use.
pub fn load_recognizer(s: &Settings) -> Result<Box<dyn Recognizer>, SpeechError> {
    let m = s.active().ok_or_else(|| SpeechError("there is no speech model: add one".into()))?;
    match m.kind {
        Engine::Whisper => Ok(Box::new(Whisper::load(&s.folder(m))?)),
        Engine::GigaAm => Ok(Box::new(GigaAm::load(&s.folder(m))?)),
        Engine::Api => Ok(Box::new(ApiRecognizer::new(&m.location, &m.model)?)),
    }
}

/// Loads the chosen voice activity detector.
pub fn load_vad(s: &Settings) -> Result<Box<dyn Vad>, SpeechError> {
    match s.vad {
        VadKind::Silero => Ok(Box::new(SileroVad::load(&s.silero_model)?)),
        VadKind::GigaAm => Ok(Box::new(GigaAmVad::load(&s.gigaam_vad_model)?)),
    }
}

/// Where dictation is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    /// Loading the models.
    Loading,
    /// Waiting for speech.
    Listening,
    /// Speech under way.
    Hearing,
    /// Recognizing a phrase.
    Writing,
    /// Finished (stopped, or failed: an [`Event::Error`] came first).
    Stopped,
}

impl Status {
    pub fn id(self) -> &'static str {
        match self {
            Status::Loading => "loading",
            Status::Listening => "listening",
            Status::Hearing => "hearing",
            Status::Writing => "writing",
            Status::Stopped => "stopped",
        }
    }
}

/// What dictation reports.
#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    Status(Status),
    /// A recognized phrase, to insert.
    Text(String),
    Error(String),
}

/// Called from the dictation threads after each event, so the caller can poll at once instead of
/// on a timer.
pub type Wake = Arc<dyn Fn() + Send + Sync>;

/// The sending end of the events, which also wakes the caller.
#[derive(Clone)]
struct Events {
    tx: Sender<Event>,
    wake: Wake,
}

impl Events {
    fn send(&self, e: Event) {
        let _ = self.tx.send(e);
        (self.wake)();
    }
}

/// A dictation that is running (or finishing).
pub struct Dictation {
    stop: Arc<AtomicBool>,
    events: Receiver<Event>,
    threads: Vec<JoinHandle<()>>,
}

impl Dictation {
    /// Starts listening with `settings`. Models load on the worker threads: the first events are
    /// [`Status::Loading`], then [`Status::Listening`], or an error and [`Status::Stopped`];
    /// `wake` is called after each.
    pub fn start(settings: Settings, wake: Wake) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let (tx, events) = mpsc::channel();
        let events_tx = Events { tx, wake };
        let (phrases_tx, phrases_rx) = mpsc::channel::<Vec<f32>>();
        // The listener waits for the recognizer to load, so speech isn't queued for a model that
        // may never come.
        let ready = Arc::new((Mutex::new(None::<bool>), std::sync::Condvar::new()));
        events_tx.send(Event::Status(Status::Loading));
        let writer = {
            let (settings, events, ready) = (settings.clone(), events_tx.clone(), Arc::clone(&ready));
            std::thread::Builder::new().name("dictation-writer".into()).spawn(move || write_phrases(&settings, &phrases_rx, &events, &ready))
        };
        let listener = {
            let (stop, events) = (Arc::clone(&stop), events_tx.clone());
            std::thread::Builder::new().name("dictation-listener".into()).spawn(move || listen(&settings, &stop, &phrases_tx, &events, &ready))
        };
        let mut threads = Vec::new();
        for t in [writer, listener] {
            match t {
                Ok(h) => threads.push(h),
                Err(e) => {
                    stop.store(true, Ordering::SeqCst);
                    events_tx.send(Event::Error(format!("couldn't start dictation: {e}")));
                }
            }
        }
        Self { stop, events, threads }
    }

    /// Asks dictation to stop; the phrase under way is still written down.
    pub fn stop(&self) {
        self.stop.store(true, Ordering::SeqCst);
    }

    /// Whether [`Dictation::stop`] was called.
    pub fn stopping(&self) -> bool {
        self.stop.load(Ordering::SeqCst)
    }

    /// The events since the last poll.
    pub fn poll(&self) -> Vec<Event> {
        self.events.try_iter().collect()
    }

    /// Whether both threads have ended.
    pub fn finished(&self) -> bool {
        self.threads.iter().all(JoinHandle::is_finished)
    }
}

impl Drop for Dictation {
    fn drop(&mut self) {
        self.stop();
    }
}

type Ready = Arc<(Mutex<Option<bool>>, std::sync::Condvar)>;

fn set_ready(ready: &Ready, ok: bool) {
    let (lock, cv) = &**ready;
    *lock.lock().unwrap_or_else(PoisonError::into_inner) = Some(ok);
    cv.notify_all();
}

fn wait_ready(ready: &Ready, stop: &AtomicBool) -> bool {
    let (lock, cv) = &**ready;
    let mut state = lock.lock().unwrap_or_else(PoisonError::into_inner);
    loop {
        if let Some(ok) = *state {
            return ok;
        }
        if stop.load(Ordering::SeqCst) {
            return false;
        }
        state = cv.wait_timeout(state, Duration::from_millis(100)).unwrap_or_else(PoisonError::into_inner).0;
    }
}

fn write_phrases(settings: &Settings, phrases: &Receiver<Vec<f32>>, events: &Events, ready: &Ready) {
    let mut recognizer = match load_recognizer(settings) {
        Ok(r) => r,
        Err(e) => {
            events.send(Event::Error(e.to_string()));
            set_ready(ready, false);
            return;
        }
    };
    set_ready(ready, true);
    // Ends when the listener drops its sender, after the last phrase.
    for phrase in phrases {
        events.send(Event::Status(Status::Writing));
        match recognizer.transcribe(&phrase, settings.language.as_deref()) {
            Ok(text) if !text.trim().is_empty() => {
                events.send(Event::Text(text.trim().to_string()));
            }
            Ok(_) => {}
            Err(e) => {
                events.send(Event::Error(e.to_string()));
            }
        }
        // Back to waiting; the listener reports the next phrase's speech as it starts.
        events.send(Event::Status(Status::Listening));
    }
    events.send(Event::Status(Status::Stopped));
}

fn listen(settings: &Settings, stop: &AtomicBool, phrases: &Sender<Vec<f32>>, events: &Events, ready: &Ready) {
    let fail = |e: SpeechError| {
        events.send(Event::Error(e.to_string()));
    };
    let mut vad = match load_vad(settings) {
        Ok(v) => v,
        Err(e) => return fail(e),
    };
    if !wait_ready(ready, stop) {
        return;
    }
    let (blocks_tx, blocks) = mpsc::channel();
    let mic = match crate::mic::open(settings.microphone.as_deref(), blocks_tx) {
        Ok(m) => m,
        Err(e) => return fail(e),
    };
    log::info!("dictation: listening on {} at {} Hz", mic.name, mic.rate);
    events.send(Event::Status(Status::Listening));
    let mut resampler = Resampler::new(mic.rate, SAMPLE_RATE);
    let mut segmenter = Segmenter::new(Params::default());
    let mut pending: Vec<f32> = Vec::new();
    let mut hearing = false;
    let n = vad.frame_len();
    let mut process = |audio: Vec<f32>, segmenter: &mut Segmenter, hearing: &mut bool| -> Result<(), SpeechError> {
        pending.extend(audio);
        let whole = pending.len() / n * n;
        for frame in pending[..whole].chunks_exact(n) {
            let p = vad.speech_probability(frame)?;
            if let Some(phrase) = segmenter.push(frame, p) {
                let _ = phrases.send(phrase);
            }
            if segmenter.in_speech() != *hearing {
                *hearing = segmenter.in_speech();
                events.send(Event::Status(if *hearing { Status::Hearing } else { Status::Listening }));
            }
        }
        pending.drain(..whole);
        Ok(())
    };
    while !stop.load(Ordering::SeqCst) {
        match blocks.recv_timeout(Duration::from_millis(100)) {
            Ok(block) => {
                if let Err(e) = process(resampler.push(&block), &mut segmenter, &mut hearing) {
                    return fail(e);
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => {
                fail(SpeechError("the microphone stopped".into()));
                break;
            }
        }
    }
    drop(mic);
    // What the microphone already delivered, then the phrase under way.
    let mut rest: Vec<f32> = blocks.try_iter().flatten().collect();
    rest = resampler.push(&rest);
    rest.extend(resampler.finish());
    let _ = process(rest, &mut segmenter, &mut hearing);
    if let Some(phrase) = segmenter.finish() {
        let _ = phrases.send(phrase);
    }
}

/// Transcribes a WAV file with `settings`: the phrases' texts in order.
pub fn transcribe_file(settings: &Settings, path: &Path) -> Result<Vec<String>, SpeechError> {
    let bytes = std::fs::read(path).map_err(|e| SpeechError(format!("{}: {e}", path.display())))?;
    let audio = crate::wav::decode(&bytes)?;
    let samples = crate::resample::resample(&audio.samples, audio.rate, SAMPLE_RATE);
    let mut vad = load_vad(settings)?;
    let mut recognizer = load_recognizer(settings)?;
    let n = vad.frame_len();
    let mut segmenter = Segmenter::new(Params::default());
    let mut texts = Vec::new();
    let mut write = |phrase: Vec<f32>, texts: &mut Vec<String>| -> Result<(), SpeechError> {
        let text = recognizer.transcribe(&phrase, settings.language.as_deref())?;
        if !text.trim().is_empty() {
            texts.push(text.trim().to_string());
        }
        Ok(())
    };
    for chunk in samples.chunks(n) {
        // The last frame is padded with silence.
        let mut frame = chunk.to_vec();
        frame.resize(n, 0.0);
        if let Some(phrase) = segmenter.push(&frame, vad.speech_probability(&frame)?) {
            write(phrase, &mut texts)?;
        }
    }
    if let Some(phrase) = segmenter.finish() {
        write(phrase, &mut texts)?;
    }
    Ok(texts)
}
