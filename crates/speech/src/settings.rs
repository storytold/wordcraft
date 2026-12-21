//! What dictation uses: the speech models the person has (each local or a speech service), which
//! one is in use, the voice activity detector, the language and the microphone. Plain data, so
//! the engine can keep it with the app's options and agents can set it.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use crate::SpeechError;

/// What kind of recognizer a model is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Engine {
    /// OpenAI Whisper on this computer: about 100 languages.
    #[default]
    Whisper,
    /// GigaAM v3 end-to-end CTC (Salute Developers) on this computer: Russian, with punctuation.
    GigaAm,
    /// A speech service with the OpenAI-compatible transcription API ([`crate::api`]), online or
    /// on this computer.
    Api,
}

/// The voice activity detector that finds the pauses between phrases.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum VadKind {
    #[default]
    Silero,
    GigaAm,
}

impl Engine {
    pub fn id(self) -> &'static str {
        match self {
            Engine::Whisper => "whisper",
            Engine::GigaAm => "gigaam",
            Engine::Api => "api",
        }
    }
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "whisper" => Some(Engine::Whisper),
            "gigaam" | "giga" => Some(Engine::GigaAm),
            "api" => Some(Engine::Api),
            _ => None,
        }
    }
}

impl VadKind {
    pub fn id(self) -> &'static str {
        match self {
            VadKind::Silero => "silero",
            VadKind::GigaAm => "gigaam",
        }
    }
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "silero" => Some(VadKind::Silero),
            "gigaam" | "giga" => Some(VadKind::GigaAm),
            _ => None,
        }
    }
}

/// One speech model the person can dictate with.
#[derive(Debug, Clone, PartialEq)]
pub struct Model {
    /// What the person calls it; unique among the models.
    pub name: String,
    pub kind: Engine,
    /// A local model's folder (empty: its default folder under the models folder), or a speech
    /// service's base address (`https://api.openai.com/v1`, `http://localhost:8000/v1`).
    pub location: String,
    /// A speech service's model id (`whisper-1`, `gpt-4o-transcribe`); unused for local models.
    pub model: String,
}

impl Model {
    fn from_json(v: &Value) -> Result<Self, SpeechError> {
        let text = |k: &str| v.get(k).and_then(Value::as_str).map(str::trim).unwrap_or_default().to_string();
        let name = text("name");
        if name.is_empty() {
            return Err(SpeechError("every model needs a name".into()));
        }
        let kind = Engine::parse(&text("kind"))
            .ok_or_else(|| SpeechError(format!("the model \"{name}\" needs a kind: \"whisper\", \"gigaam\" or \"api\"")))?;
        let m = Self { name, kind, location: text("location"), model: text("model") };
        if kind == Engine::Api {
            check_url(&m.location)?;
            if m.model.is_empty() {
                return Err(SpeechError(format!("the model \"{}\" needs the speech service's model name", m.name)));
            }
        }
        Ok(m)
    }

    pub fn to_json(&self) -> Value {
        json!({"name": self.name, "kind": self.kind.id(), "location": self.location, "model": self.model})
    }
}

/// The host of `url` (`https://api.openai.com/v1` → `api.openai.com`).
pub fn host(url: &str) -> &str {
    let rest = url.split_once("://").map_or(url, |(_, r)| r);
    let authority = rest.split(['/', '?', '#']).next().unwrap_or(rest);
    let authority = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
    match authority.strip_prefix('[') {
        Some(v6) => v6.split(']').next().unwrap_or(v6),
        None => authority.split(':').next().unwrap_or(authority),
    }
}

/// Whether `url` is a server on this computer, which needs no key.
pub fn is_local(url: &str) -> bool {
    matches!(host(url), "localhost" | "127.0.0.1" | "::1")
}

/// Refuses a speech service address that isn't `https://`, or `http://` to this computer.
pub fn check_url(url: &str) -> Result<(), SpeechError> {
    let ok = (url.starts_with("https://") || (url.starts_with("http://") && is_local(url))) && !host(url).is_empty();
    if ok { Ok(()) } else { Err(SpeechError(format!("the speech service address \"{url}\" must start with https:// (or be http://localhost)"))) }
}

/// Dictation settings.
#[derive(Debug, Clone, PartialEq)]
pub struct Settings {
    /// The models, in the order the person sees them.
    pub models: Vec<Model>,
    /// The name of the model in use.
    pub model: String,
    pub vad: VadKind,
    /// A language code ("en", "ru"…), or `None` to detect it (Whisper only).
    pub language: Option<String>,
    /// The folder local models without a folder of their own are looked for in.
    pub models_folder: PathBuf,
    /// `silero_vad.onnx`.
    pub silero_model: PathBuf,
    /// A GigaAM VAD model folder.
    pub gigaam_vad_model: PathBuf,
    /// The input device's name, or `None` for the system default.
    pub microphone: Option<String>,
}

impl Settings {
    /// The defaults: Whisper and GigaAM in their folders under `models`, Silero voice detection.
    pub fn under(models: &Path) -> Self {
        let local = |name: &str, kind| Model { name: name.into(), kind, location: String::new(), model: String::new() };
        Self {
            models: vec![local("Whisper", Engine::Whisper), local("GigaAM", Engine::GigaAm)],
            model: "Whisper".into(),
            vad: VadKind::default(),
            language: None,
            models_folder: models.to_path_buf(),
            silero_model: models.join("silero-vad").join("silero_vad.onnx"),
            gigaam_vad_model: models.join("gigaam-vad"),
            microphone: None,
        }
    }

    /// The model in use: the one named [`Settings::model`], else the first.
    pub fn active(&self) -> Option<&Model> {
        self.models.iter().find(|m| m.name == self.model).or(self.models.first())
    }

    /// A local model's folder.
    pub fn folder(&self, m: &Model) -> PathBuf {
        if !m.location.is_empty() {
            return PathBuf::from(&m.location);
        }
        self.models_folder.join(match m.kind {
            Engine::GigaAm => "gigaam-v3-e2e-ctc",
            _ => "whisper",
        })
    }

    /// The model files and folders the model in use and the voice detector read.
    pub fn needed(&self) -> Vec<PathBuf> {
        let mut need: Vec<PathBuf> = match self.active() {
            Some(m) if m.kind == Engine::Whisper => {
                let dir = self.folder(m);
                ["config.json", "model.safetensors", "tokenizer.json"].iter().map(|f| dir.join(f)).collect()
            }
            Some(m) if m.kind == Engine::GigaAm => vec![self.folder(m)],
            _ => Vec::new(),
        };
        need.push(match self.vad {
            VadKind::Silero => self.silero_model.clone(),
            VadKind::GigaAm => self.gigaam_vad_model.clone(),
        });
        need
    }

    /// The [`Settings::needed`] files that aren't there.
    pub fn missing(&self) -> Vec<PathBuf> {
        self.needed().into_iter().filter(|p| !p.exists()).collect()
    }

    /// Applies the keys of a JSON object (`models`, `model`, `vad`, `language`, `microphone`,
    /// `sileroModel`, `gigaamVadModel`); a bad value is refused and nothing changes.
    pub fn apply(&mut self, v: &Value) -> Result<(), SpeechError> {
        let mut next = self.clone();
        if let Some(list) = v.get("models") {
            let list = list.as_array().ok_or_else(|| SpeechError("`models` must be a list".into()))?;
            next.models = list.iter().map(Model::from_json).collect::<Result<_, _>>()?;
            if next.models.is_empty() {
                return Err(SpeechError("keep at least one model".into()));
            }
            for (i, m) in next.models.iter().enumerate() {
                if next.models[..i].iter().any(|o| o.name == m.name) {
                    return Err(SpeechError(format!("two models are called \"{}\"", m.name)));
                }
            }
        }
        if let Some(name) = v.get("model").and_then(Value::as_str) {
            next.model = name.trim().to_string();
        }
        if !next.models.iter().any(|m| m.name == next.model) {
            if v.get("model").is_some() {
                return Err(SpeechError(format!("there is no model called \"{}\"", next.model)));
            }
            // The model in use was removed or renamed: the first one takes over.
            next.model = next.models.first().map(|m| m.name.clone()).unwrap_or_default();
        }
        if let Some(k) = v.get("vad").and_then(Value::as_str) {
            next.vad = VadKind::parse(k).ok_or_else(|| SpeechError(format!("unknown voice detector \"{k}\": use \"silero\" or \"gigaam\"")))?;
        }
        if let Some(l) = v.get("language") {
            next.language = match l.as_str().map(str::trim) {
                None | Some("") | Some("auto") => None,
                Some(code) if code.len() <= 8 && code.chars().all(|c| c.is_ascii_alphabetic() || c == '-') => Some(code.to_ascii_lowercase()),
                Some(code) => return Err(SpeechError(format!("\"{code}\" is not a language code"))),
            };
        }
        if let Some(m) = v.get("microphone") {
            next.microphone = m.as_str().map(str::trim).filter(|m| !m.is_empty() && *m != "default").map(str::to_string);
        }
        for (key, slot) in [("sileroModel", &mut next.silero_model), ("gigaamVadModel", &mut next.gigaam_vad_model)] {
            if let Some(p) = v.get(key).and_then(Value::as_str) {
                *slot = PathBuf::from(p);
            }
        }
        *self = next;
        Ok(())
    }

    pub fn to_json(&self) -> Value {
        json!({
            "models": self.models.iter().map(Model::to_json).collect::<Vec<_>>(),
            "model": self.model,
            "vad": self.vad.id(),
            "language": self.language.as_deref().unwrap_or("auto"),
            "modelsFolder": self.models_folder.display().to_string(),
            "sileroModel": self.silero_model.display().to_string(),
            "gigaamVadModel": self.gigaam_vad_model.display().to_string(),
            "microphone": self.microphone.as_deref().unwrap_or("default"),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bad_value_changes_nothing_and_good_ones_round_trip() {
        let mut s = Settings::under(Path::new("/m"));
        let before = s.clone();
        assert!(s.apply(&json!({"model": "GigaAM", "vad": "nope"})).is_err());
        assert_eq!(s, before, "a refused change leaves every setting as it was");
        s.apply(&json!({"model": "GigaAM", "vad": "gigaam", "language": "RU"})).unwrap();
        let mut back = Settings::under(Path::new("/m"));
        back.apply(&s.to_json()).unwrap();
        assert_eq!(back, s);
        s.apply(&json!({"language": "auto"})).unwrap();
        assert_eq!(s.language, None);
    }

    #[test]
    fn models_are_checked_and_removing_the_one_in_use_falls_back() {
        let mut s = Settings::under(Path::new("/m"));
        let service = json!({"name": "Service", "kind": "api", "location": "https://api.example.com/v1", "model": "whisper-1"});
        s.apply(&json!({"models": [{"name": "Whisper", "kind": "whisper"}, service], "model": "Service"})).unwrap();
        assert_eq!(s.active().map(|m| m.kind), Some(Engine::Api));
        let before = s.clone();
        for bad in [
            json!({"models": [{"name": "A", "kind": "api", "location": "http://example.com/v1", "model": "m"}]}),
            json!({"models": [{"name": "A", "kind": "api", "location": "https://example.com/v1"}]}),
            json!({"models": [{"name": "A", "kind": "whisper"}, {"name": "A", "kind": "gigaam"}]}),
            json!({"models": []}),
            json!({"model": "Missing"}),
        ] {
            assert!(s.apply(&bad).is_err(), "{bad}");
            assert_eq!(s, before);
        }
        s.apply(&json!({"models": [{"name": "Local", "kind": "api", "location": "http://localhost:8000/v1", "model": "m"}]})).unwrap();
        assert_eq!(s.model, "Local", "the removed model in use gives way to the first");
    }

    #[test]
    fn host_and_local_ignore_port_path_and_credentials() {
        assert_eq!(host("https://api.openai.com/v1"), "api.openai.com");
        assert_eq!(host("http://user@localhost:8000/v1"), "localhost");
        assert!(is_local("http://[::1]:9000/v1"));
        assert!(!is_local("https://localhost.example.com/v1"));
    }
}
