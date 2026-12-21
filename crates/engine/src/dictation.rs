//! Dictate (Home › Voice): speech from the microphone written at the caret, recognized on this
//! computer by `wordcraft-speech` (Whisper or GigaAM, Silero or GigaAM voice detection) or by a
//! speech service the person adds. The settings are preferences; a running dictation lives here,
//! and the front end runs `dictation.poll` while it is on, which writes each recognized phrase
//! through `dictation.write` (one undo step per phrase).

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use wordcraft_speech::Settings;
/// Whether a speech service address is on this computer (it then needs no key).
pub use wordcraft_speech::settings::is_local as is_local_service;

/// Dictation preferences (File › Options › Dictation and `dictation.settings`); unset keys use
/// the defaults.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct DictationPrefs {
    /// The person's speech models; `None`: the built-in Whisper and GigaAM.
    pub models: Option<Vec<ModelPref>>,
    /// The name of the model in use; `None`: the first.
    pub model: Option<String>,
    pub vad: Option<String>,
    pub language: Option<String>,
    /// The folder the models are looked for in; `None`: [`default_models_folder`].
    pub models_folder: Option<String>,
    pub silero_model: Option<String>,
    pub gigaam_vad_model: Option<String>,
    /// The input device's name; `None`: the system default.
    pub microphone: Option<String>,
}

/// One speech model, as [`wordcraft_speech::settings::Model`] reads it: `kind` is `whisper`,
/// `gigaam` or `api`; `location` a folder or a service's address; `model` a service's model id.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ModelPref {
    pub name: String,
    pub kind: String,
    pub location: String,
    pub model: String,
}

impl DictationPrefs {
    /// The preferences as settings keys (unset ones left out).
    fn as_settings(&self) -> Value {
        let mut v = serde_json::to_value(self).unwrap_or_default();
        if let Some(keys) = v.as_object_mut() {
            keys.retain(|_, x| !x.is_null());
        }
        v
    }

    /// The settings these preferences give.
    pub fn settings(&self) -> Settings {
        let root = self.models_folder.as_ref().map(PathBuf::from).or_else(default_models_folder).unwrap_or_default();
        let mut s = Settings::under(&root);
        // Preferences were checked when set; an edited file's bad value falls back to defaults.
        let set = self.as_settings();
        if s.apply(&set).is_err() {
            log::warn!("dictation preferences {set} were refused; using the defaults");
        }
        s
    }

    /// Changes the preferences named in `v` (a value sets; `null`, or "" for a string, resets
    /// to the default); refuses bad values and then changes nothing.
    pub fn update(&mut self, v: &Value) -> Result<(), String> {
        let mut merged = serde_json::to_value(&*self).map_err(|e| e.to_string())?;
        for (k, val) in v.as_object().into_iter().flatten() {
            if let Some(slot) = merged.get_mut(k) {
                *slot = match val {
                    Value::String(s) if s.trim().is_empty() => Value::Null,
                    Value::String(s) => Value::String(s.trim().to_string()),
                    other => other.clone(),
                };
            }
        }
        let mut next: Self = serde_json::from_value(merged).map_err(|e| e.to_string())?;
        // A removed or renamed model in use gives way to the first, unless `model` names one.
        if v.get("models").is_some() && v.get("model").is_none() {
            let names: Vec<String> = match &next.models {
                Some(list) => list.iter().map(|m| m.name.trim().to_string()).collect(),
                None => Settings::under(Path::new("")).models.into_iter().map(|m| m.name).collect(),
            };
            next.model = next.model.filter(|m| names.contains(m));
        }
        // Validate through the settings: a bad model, language code or detector is refused here.
        Settings::under(Path::new("")).apply(&next.as_settings()).map_err(|e| e.to_string())?;
        *self = next;
        Ok(())
    }
}

/// Where models are looked for by default: `WORDCRAFT_SPEECH_MODELS`, else `speech-models` in
/// the profile folder (`WORDCRAFT_PROFILE_DIR`) or the per-user data folder.
pub fn default_models_folder() -> Option<PathBuf> {
    let abs = |k: &str| Some(PathBuf::from(std::env::var_os(k)?)).filter(|p| p.is_absolute());
    if let Some(p) = abs("WORDCRAFT_SPEECH_MODELS") {
        return Some(p);
    }
    if let Some(p) = abs("WORDCRAFT_PROFILE_DIR") {
        return Some(p.join("speech-models"));
    }
    if cfg!(target_os = "macos") {
        return abs("HOME").map(|h| h.join("Library/Application Support/WordCraft/speech-models"));
    }
    if cfg!(windows) {
        return abs("APPDATA").or_else(|| abs("LOCALAPPDATA")).map(|r| r.join("WordCraft").join("speech-models"));
    }
    abs("XDG_DATA_HOME").or_else(|| abs("HOME").map(|h| h.join(".local").join("share"))).map(|d| d.join("wordcraft").join("speech-models"))
}

/// Called from the dictation threads after each event ([`Dictation::set_wake`]).
pub type Wake = std::sync::Arc<dyn Fn() + Send + Sync>;

/// A running dictation and what it last reported.
pub struct Dictation {
    #[cfg(not(target_arch = "wasm32"))]
    run: Option<wordcraft_speech::dictation::Dictation>,
    wake: Option<Wake>,
    status: &'static str,
    error: Option<String>,
}

impl Default for Dictation {
    fn default() -> Self {
        Self {
            #[cfg(not(target_arch = "wasm32"))]
            run: None,
            wake: None,
            status: "off",
            error: None,
        }
    }
}

impl Dictation {
    /// Whether dictation is listening, or finishing its last phrase.
    pub fn is_on(&self) -> bool {
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.run.is_some()
        }
        #[cfg(target_arch = "wasm32")]
        {
            false
        }
    }

    /// Calls `wake` from the dictation threads after each event, so the front end polls at once
    /// instead of on a timer, which a window in the background doesn't get. From the next start.
    pub fn set_wake(&mut self, wake: impl Fn() + Send + Sync + 'static) {
        self.wake = Some(std::sync::Arc::new(wake));
    }

    /// Whether [`Dictation::set_wake`] was called.
    pub fn wakes(&self) -> bool {
        self.wake.is_some()
    }

    /// `off`, `loading`, `listening`, `hearing`, `writing` or `stopping`.
    pub fn status(&self) -> &'static str {
        self.status
    }

    /// The last error, until dictation starts again.
    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    /// Starts listening. Missing models are reported at once, without opening the microphone.
    pub fn start(&mut self, settings: Settings) -> Result<(), String> {
        let missing = settings.missing();
        if let Some(first) = missing.first() {
            let e = format!("the speech model file {} isn't there: download the model, or choose its folder in Dictation settings", first.display());
            self.error = Some(e.clone());
            return Err(e);
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.stop();
            let wake = self.wake.clone().unwrap_or_else(|| std::sync::Arc::new(|| {}));
            self.run = Some(wordcraft_speech::dictation::Dictation::start(settings, wake));
            self.status = "loading";
            self.error = None;
            Ok(())
        }
        #[cfg(target_arch = "wasm32")]
        {
            Err("Dictate needs the desktop app".into())
        }
    }

    /// Asks dictation to stop; the phrase under way is still written down (keep polling). While
    /// the models load nothing was heard, and asked a second time the person won't wait, so then
    /// it is off at once and its threads end by themselves.
    pub fn stop(&mut self) {
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(r) = &self.run {
            r.stop();
            if matches!(self.status, "loading" | "stopping") {
                self.run = None;
                self.status = "off";
            } else {
                self.status = "stopping";
            }
        }
    }

    /// Stops dictation because of `error`, which the front end then reports.
    pub fn fail(&mut self, error: String) {
        self.error = Some(error);
        self.stop();
    }

    /// Takes the worker's news: the recognized phrases to insert, in order.
    pub fn take_phrases(&mut self) -> Vec<String> {
        let mut out = Vec::new();
        #[cfg(not(target_arch = "wasm32"))]
        {
            use wordcraft_speech::dictation::{Event, Status};
            let Some(run) = &self.run else { return out };
            // Read before polling: once both threads have ended, this poll has all they sent.
            let finished = run.finished();
            for e in run.poll() {
                match e {
                    Event::Text(t) => out.push(t),
                    Event::Error(e) => {
                        self.error = Some(e);
                        run.stop();
                    }
                    Event::Status(st) if st != Status::Stopped && !run.stopping() => self.status = st.id(),
                    Event::Status(_) => {}
                }
            }
            if finished {
                self.run = None;
                self.status = "off";
            }
        }
        out
    }

    pub fn to_json(&self, prefs: &DictationPrefs) -> Value {
        let settings = prefs.settings();
        json!({
            "on": self.is_on(),
            "status": self.status,
            "error": self.error,
            "settings": settings.to_json(),
            "missing": settings.missing().iter().map(|p| p.display().to_string()).collect::<Vec<_>>(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_refused_update_keeps_the_preferences_and_an_empty_value_resets_one() {
        let mut p = DictationPrefs::default();
        p.update(&json!({"model": "GigaAM", "language": "ru", "modelsFolder": "/m"})).unwrap();
        let before = p.clone();
        assert!(p.update(&json!({"language": "not a code!"})).is_err());
        assert!(p.update(&json!({"models": [{"name": "Service", "kind": "api", "location": "https://example.com/v1"}]})).is_err());
        assert_eq!(p, before);
        let s = p.settings();
        assert_eq!(s.active().map(|m| s.folder(m)), Some(PathBuf::from("/m/gigaam-v3-e2e-ctc")));
        p.update(&json!({"models": [{"name": "Local server", "kind": "api", "location": "http://localhost:8000/v1", "model": "m"}]})).unwrap();
        assert_eq!(p.settings().model, "Local server", "the removed model in use gives way");
        p.update(&json!({"language": ""})).unwrap();
        assert_eq!(p.language, None);
        assert_eq!(p.settings().language, None);
    }
}
