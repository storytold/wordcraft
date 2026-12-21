//! Dictate (Home › Voice): `tools.dictate` turns dictation on and off or transcribes a WAV file;
//! the front end runs `dictation.poll` while dictation is on, and each recognized phrase is written
//! at the caret by `dictation.write`. Recognition runs in [`crate::dictation`].

use serde_json::{Value, json};
use wordcraft_speech::Engine;

use super::paste;
use crate::dictation::DictationPrefs;
use crate::{CmdError, CmdResult, CommandSpec, Session, p};

pub fn specs() -> Vec<CommandSpec> {
    vec![
        CommandSpec::new("tools.dictate", "Dictate", "Home › Voice", dictate)
            .params(
                r#"{"path"?: string (a WAV file to transcribe and write at the caret, a phrase per undo step; inside the automation read root), "language"?: string (for "path": a code like "en" or "ru", or "auto")} — without "path", turns dictation from the microphone on or off (an agent can only turn it off). Returns dictation.status, plus "text": [phrases] for "path"."#,
            )
            // Turning dictation on or off is no edit, so Repeat and macros don't replay it.
            .pure()
            .when(desktop),
        CommandSpec::new("dictation.write", "Dictation", "Home › Voice", write)
            .params(r#"{"text": string} — writes a recognized phrase at the caret, with a space before it when it follows a word"#),
        CommandSpec::new("dictation.poll", "Write Dictated Text", "Home › Voice", poll)
            .params(r#"{} — writes the phrases recognized since the last poll at the caret (each through dictation.write) and returns dictation.status. The app runs it while dictation is on."#)
            // A poll that heard nothing is no edit; each phrase is written by its own command.
            .pure(),
        CommandSpec::new("dictation.microphones", "Microphones", "Home › Voice › Dictate", microphones)
            .params(r#"{} — {"microphones": [names of the input devices], "current": the chosen name or "default"}; choose one with dictation.settings {"microphone": name} ("default" or "" for the system's)"#)
            .pure(),
        CommandSpec::new("dictation.apiKey", "Speech Service Key", "File › Options › Dictation", api_key)
            .params(r#"{"model"?: string (a speech service model's name; default the one in use), "key"?: string (keeps it in the macOS Keychain for that service's host, "" removes it; never in the preferences; without "key" nothing changes)} — returns {"host", "ready" (a key is there, or the service is on this computer and needs none)}"#)
            .pure()
            .when(desktop),
        CommandSpec::new("dictation.stop", "Stop Dictation", "Home › Voice", stop).pure(),
        CommandSpec::new("dictation.status", "Dictation Status", "Home › Voice", status)
            .params(r#"{} — {"on", "status" (off, loading, listening, hearing, writing, stopping), "error", "settings", "missing" (model files not there)}"#)
            .pure(),
        CommandSpec::new("dictation.settings", "Dictation Settings", "File › Options › Dictation", settings)
            .params(r#"{"models"?: [{"name": string, "kind": "whisper" | "gigaam" (on this computer) | "api" (a speech service with the OpenAI-compatible transcription API: the voice is sent to it), "location"?: string (a local model's folder, "" for the default one; a service's address such as "https://api.openai.com/v1" or "http://localhost:8000/v1"; an agent can't add or change one), "model"?: string (a service's model id, e.g. "whisper-1")}] (replaces the list; null restores Whisper and GigaAM), "model"?: string (the name of the model to dictate with), "vad"?: "silero" | "gigaam", "language"?: string ("auto" or a code like "en"), "modelsFolder"?, "sileroModel"?, "gigaamVadModel"?: string (folders or files; "" resets to the default), "microphone"?: string (an input device's name from dictation.microphones; "default" or "" for the system's)} — saves the preferences (used the next time dictation starts); returns dictation.status"#)
            .pure(),
    ]
}

fn desktop(_: &Session) -> Option<&'static str> {
    if cfg!(target_arch = "wasm32") { Some("Dictate needs the desktop app") } else { None }
}

/// Whether an agent runs this command (automation roots are in force): it may not open the
/// microphone or choose where the person's voice is sent.
fn agent() -> bool {
    crate::file_access::current().is_some()
}

fn status(s: &mut Session, _: &Value) -> CmdResult {
    Ok(s.dictation.to_json(&s.prefs.dictation))
}

fn dictate(s: &mut Session, v: &Value) -> CmdResult {
    if let Some(path) = p::str(v, "path") {
        return transcribe_file(s, path, v);
    }
    if s.dictation.is_on() {
        s.dictation.stop();
    } else if agent() {
        return Err(CmdError::Disabled("an agent can't turn on the microphone: transcribe a WAV file with \"path\"".into()));
    } else {
        let settings = s.prefs.dictation.settings();
        s.dictation.start(settings).map_err(CmdError::Failed)?;
    }
    status(s, v)
}

fn poll(s: &mut Session, v: &Value) -> CmdResult {
    for phrase in s.dictation.take_phrases() {
        if let Err(e) = s.run("dictation.write", &json!({"text": phrase})) {
            // A document that refuses the text (restricted editing, say) stops dictation and says why.
            s.dictation.fail(e.to_string());
            break;
        }
    }
    status(s, v)
}

fn stop(s: &mut Session, v: &Value) -> CmdResult {
    s.dictation.stop();
    status(s, v)
}

fn microphones(s: &mut Session, _: &Value) -> CmdResult {
    #[cfg(not(target_arch = "wasm32"))]
    let list = wordcraft_speech::mic::list();
    #[cfg(target_arch = "wasm32")]
    let list: Vec<String> = Vec::new();
    let current = s.prefs.dictation.microphone.clone().filter(|m| m != "default").unwrap_or_else(|| "default".into());
    Ok(json!({"microphones": list, "current": current}))
}

fn api_key(s: &mut Session, v: &Value) -> CmdResult {
    let settings = s.prefs.dictation.settings();
    let model = match p::str(v, "model") {
        Some(name) => settings.models.iter().find(|m| m.name == name),
        None => settings.active(),
    };
    let model = model.filter(|m| m.kind == Engine::Api).ok_or_else(|| CmdError::Params("choose a speech service model".into()))?;
    let host = wordcraft_speech::settings::host(&model.location).to_string();
    #[cfg(not(target_arch = "wasm32"))]
    {
        if let Some(key) = p::str(v, "key") {
            wordcraft_speech::api::store_key(&host, key).map_err(|e| CmdError::Failed(e.to_string()))?;
        }
        Ok(json!({"host": host, "ready": wordcraft_speech::api::has_key(&model.location)}))
    }
    #[cfg(target_arch = "wasm32")]
    {
        Err(CmdError::Failed(format!("keys for {host} need the desktop app")))
    }
}

fn settings(s: &mut Session, v: &Value) -> CmdResult {
    let mut next = s.prefs.dictation.clone();
    next.update(v).map_err(CmdError::Params)?;
    let services = |p: &DictationPrefs| p.settings().models.into_iter().filter(|m| m.kind == Engine::Api).map(|m| m.location).collect::<Vec<_>>();
    if agent() && services(&next).iter().any(|url| !services(&s.prefs.dictation).contains(url)) {
        return Err(CmdError::Disabled("an agent can't add or change a speech service's address: do that in File › Options › Dictation".into()));
    }
    s.prefs.dictation = next;
    status(s, v)
}

/// Writes a recognized phrase at the caret, with a space before it when it follows a word.
fn write(s: &mut Session, v: &Value) -> CmdResult {
    let text = p::req_str(v, "text")?.trim();
    if text.is_empty() {
        return Ok(json!({}));
    }
    let (at, _) = s.sel.ordered();
    let before = paste::read_before(&s.doc, &at, 1).first().copied();
    let joins = text.starts_with([',', '.', ';', ':', '!', '?', ')', ']', '}', '…', '»']);
    let opens = |c: char| c.is_whitespace() || matches!(c, '(' | '[' | '{' | '"' | '«' | '\u{201C}' | '\u{2018}');
    let spaced = if before.is_some_and(|c| !opens(c)) && !joins { format!(" {text}") } else { text.to_string() };
    super::type_text(s, &spaced)?;
    Ok(json!({}))
}

#[cfg(not(target_arch = "wasm32"))]
fn transcribe_file(s: &mut Session, path: &str, v: &Value) -> CmdResult {
    crate::file_access::check_read(path).map_err(CmdError::Failed)?;
    let mut settings = s.prefs.dictation.settings();
    if let Some(lang) = p::str(v, "language") {
        settings.apply(&json!({"language": lang})).map_err(|e| CmdError::Params(e.to_string()))?;
    }
    // The models are read too, so an agent's must be inside its read root as well.
    for model in settings.needed() {
        crate::file_access::check_read(&model.display().to_string()).map_err(CmdError::Failed)?;
    }
    if let Some(first) = settings.missing().first() {
        return Err(CmdError::Failed(format!("the speech model file {} isn't there", first.display())));
    }
    let texts = wordcraft_speech::dictation::transcribe_file(&settings, std::path::Path::new(path)).map_err(|e| CmdError::Failed(e.to_string()))?;
    for t in &texts {
        s.run("dictation.write", &json!({"text": t}))?;
    }
    let mut out = status(s, v)?;
    out["text"] = json!(texts);
    Ok(out)
}

#[cfg(target_arch = "wasm32")]
fn transcribe_file(_: &mut Session, _: &str, _: &Value) -> CmdResult {
    Err(CmdError::Failed("Dictate needs the desktop app".into()))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use crate::Session;

    fn text(s: &Session) -> String {
        s.doc.plain_text(wordcraft_doc::StoryRef::Body)
    }

    #[test]
    fn polling_and_toggling_leave_the_document_and_repeat_alone() {
        let mut s = Session::new(wordcraft_doc::Document::new());
        let empty = std::env::temp_dir().join(format!("wc-repeat-models-{}", std::process::id()));
        s.run("dictation.settings", &json!({"modelsFolder": empty.display().to_string()})).unwrap();
        s.run("dictation.write", &json!({"text": "Hello"})).unwrap();
        let rev = s.rev();
        // The app polls ten times a second while Dictate is on; the button turns it on and off.
        for id in ["dictation.poll", "dictation.poll", "tools.dictate", "dictation.stop"] {
            let _ = s.run(id, &json!({}));
        }
        assert_eq!(s.rev(), rev, "polling and toggling are not edits");
        s.run("edit.repeat", &json!({})).unwrap();
        assert_eq!(text(&s).trim_end(), "Hello Hello", "Repeat repeats the last phrase, not the button");
    }

    #[test]
    fn phrases_are_spaced_after_words_and_joined_before_punctuation() {
        let mut s = Session::new(wordcraft_doc::Document::new());
        for phrase in ["Hello there.", "Second phrase", ", and a comma"] {
            s.run("dictation.write", &json!({"text": phrase})).unwrap();
        }
        assert_eq!(text(&s).trim_end(), "Hello there. Second phrase, and a comma");
        assert!(s.run("edit.undo", &json!({})).is_ok());
        assert_eq!(text(&s).trim_end(), "Hello there. Second phrase", "each phrase is its own undo step");
    }

    #[test]
    fn missing_models_are_reported_and_dictation_stays_off() {
        let mut s = Session::new(wordcraft_doc::Document::new());
        let dir = std::env::temp_dir().join(format!("wc-no-models-{}", std::process::id()));
        s.run("dictation.settings", &json!({"modelsFolder": dir.display().to_string()})).unwrap();
        let st = s.run("dictation.status", &json!({})).unwrap();
        assert!(!st["missing"].as_array().unwrap().is_empty(), "the model files are listed as missing");
        let err = s.run("tools.dictate", &json!({})).unwrap_err().to_string();
        assert!(err.contains("isn't there"), "{err}");
        assert_eq!(s.run("dictation.status", &json!({})).unwrap()["on"], json!(false));
    }

    /// A session whose models are there but can't load: an empty GigaAM folder and a voice
    /// detector file that isn't ONNX. Remove `dir` afterwards.
    fn with_broken_models(dir: &std::path::Path) -> Session {
        std::fs::create_dir_all(dir.join("gigaam-v3-e2e-ctc")).unwrap();
        std::fs::create_dir_all(dir.join("silero-vad")).unwrap();
        std::fs::write(dir.join("silero-vad/silero_vad.onnx"), b"not a model").unwrap();
        let mut s = Session::new(wordcraft_doc::Document::new());
        s.run("dictation.settings", &json!({"modelsFolder": dir.display().to_string(), "model": "GigaAM"})).unwrap();
        s
    }

    #[test]
    fn a_model_that_fails_to_load_turns_dictation_off_and_says_why() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let dir = std::env::temp_dir().join(format!("wc-bad-models-{}", std::process::id()));
        let mut s = with_broken_models(&dir);
        let woken = std::sync::Arc::new(AtomicUsize::new(0));
        let w = woken.clone();
        s.dictation.set_wake(move || {
            w.fetch_add(1, Ordering::SeqCst);
        });
        s.run("tools.dictate", &json!({})).unwrap();
        let mut st = json!({});
        for _ in 0..100 {
            st = s.run("dictation.poll", &json!({})).unwrap();
            if st["on"] == json!(false) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(st["on"], json!(false), "dictation ends when its models can't load: {st}");
        assert!(st["error"].is_string(), "and reports why: {st}");
        assert!(woken.load(Ordering::SeqCst) > 0, "the front end is woken for each event, not left to a timer");
    }

    #[test]
    fn pressing_dictate_while_the_models_load_stops_it_at_once() {
        let dir = std::env::temp_dir().join(format!("wc-loading-models-{}", std::process::id()));
        let mut s = with_broken_models(&dir);
        assert_eq!(s.run("tools.dictate", &json!({})).unwrap()["status"], json!("loading"));
        let st = s.run("tools.dictate", &json!({})).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(st["on"], json!(false), "nothing was heard, so there is nothing to wait for: {st}");
    }

    #[test]
    fn an_agent_can_neither_open_the_microphone_nor_choose_where_the_voice_goes() {
        let root = std::env::temp_dir().join(format!("wc-agent-root-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let roots = crate::file_access::AutomationRoots::new(Some(&root), Some(&root)).unwrap();
        let mut s = Session::new(wordcraft_doc::Document::new());
        let service = json!({"models": [{"name": "Service", "kind": "api", "location": "https://example.com/v1", "model": "m"}]});
        crate::file_access::confine(roots.as_ref(), || {
            assert!(s.run("tools.dictate", &json!({})).is_err(), "no microphone for an agent");
            assert!(s.run("dictation.settings", &service).is_err(), "no new speech service from an agent");
            assert!(s.run("dictation.settings", &json!({"language": "en"})).is_ok(), "other settings are the agent's to change");
        });
        let _ = std::fs::remove_dir_all(&root);
        assert!(s.run("dictation.settings", &service).is_ok(), "the person can add one");
    }
}
