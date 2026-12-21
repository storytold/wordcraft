//! Recognition by a speech service with the OpenAI-compatible transcription API
//! (`POST {url}/audio/transcriptions`, a WAV file and a model name, answering `{"text": …}`):
//! OpenAI itself, other online services, or a server on this computer.
//!
//! Unlike the local recognizers this sends the user's voice to `url`. The key is read from
//! `WORDCRAFT_SPEECH_API_KEY`, else (on a Mac) from the login Keychain, under the service
//! [`KEYCHAIN_SERVICE`] with the URL's host as the account; a server on this computer needs none.

use serde_json::Value;

use crate::settings::{check_url, host, is_local};
use crate::{SAMPLE_RATE, SpeechError};

/// The Keychain service API keys are kept under.
pub const KEYCHAIN_SERVICE: &str = "WordCraft speech API";

/// The longest one phrase may take, so a service that never answers can't hold dictation open.
const TIMEOUT: std::time::Duration = std::time::Duration::from_secs(60);

pub struct ApiRecognizer {
    agent: ureq::Agent,
    endpoint: String,
    model: String,
    key: Option<String>,
}

impl ApiRecognizer {
    pub fn new(url: &str, model: &str) -> Result<Self, SpeechError> {
        let url = url.trim().trim_end_matches('/');
        check_url(url)?;
        if model.trim().is_empty() {
            return Err(SpeechError("choose the speech service's model".into()));
        }
        let key = api_key(host(url));
        if key.is_none() && !is_local(url) {
            return Err(SpeechError(format!(
                "no key for {}: add it in File › Options › Dictation (or with dictation.apiKey), or set WORDCRAFT_SPEECH_API_KEY",
                host(url)
            )));
        }
        let agent = ureq::Agent::config_builder().timeout_global(Some(TIMEOUT)).build().into();
        Ok(Self { agent, endpoint: format!("{url}/audio/transcriptions"), model: model.trim().to_string(), key })
    }

    pub fn transcribe(&mut self, audio_16k: &[f32], language: Option<&str>) -> Result<String, SpeechError> {
        let boundary = "wordcraft-speech-boundary-7f3a9c";
        let mut body = Vec::new();
        let mut field = |name: &str, value: &str| {
            body.extend(format!("--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n").as_bytes());
        };
        field("model", &self.model);
        field("response_format", "json");
        if let Some(code) = language {
            field("language", code);
        }
        body.extend(
            format!("--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"phrase.wav\"\r\nContent-Type: audio/wav\r\n\r\n")
                .as_bytes(),
        );
        body.extend(crate::wav::encode_16bit(audio_16k, SAMPLE_RATE));
        body.extend(format!("\r\n--{boundary}--\r\n").as_bytes());

        let mut request = self.agent.post(&self.endpoint).header("Content-Type", format!("multipart/form-data; boundary={boundary}"));
        if let Some(key) = &self.key {
            request = request.header("Authorization", format!("Bearer {key}"));
        }
        let failed = |e: ureq::Error| SpeechError(format!("the speech service at {} answered: {e}", host(&self.endpoint)));
        let mut response = request.send(&body[..]).map_err(failed)?;
        let text = response.body_mut().read_to_string().map_err(failed)?;
        let reply: Value = serde_json::from_str(&text).unwrap_or_default();
        reply["text"].as_str().map(|t| t.trim().to_string()).ok_or_else(|| SpeechError("the speech service's answer has no text".into()))
    }
}

fn api_key(host: &str) -> Option<String> {
    if let Some(k) = std::env::var("WORDCRAFT_SPEECH_API_KEY").ok().filter(|k| !k.trim().is_empty()) {
        return Some(k.trim().to_string());
    }
    #[cfg(target_os = "macos")]
    if let Ok(bytes) = security_framework::passwords::get_generic_password(KEYCHAIN_SERVICE, host) {
        return String::from_utf8(bytes).ok().filter(|k| !k.trim().is_empty());
    }
    let _ = host;
    None
}

/// Keeps `key` for `host` in the login Keychain (an empty key removes it). Other systems keep no
/// keys: there the key comes from `WORDCRAFT_SPEECH_API_KEY`.
pub fn store_key(host: &str, key: &str) -> Result<(), SpeechError> {
    #[cfg(target_os = "macos")]
    {
        use security_framework::passwords::{delete_generic_password, set_generic_password};
        /// `errSecItemNotFound`: there was no key to remove.
        const NOT_FOUND: i32 = -25300;
        let key = key.trim();
        let result = if key.is_empty() {
            delete_generic_password(KEYCHAIN_SERVICE, host).or_else(|e| if e.code() == NOT_FOUND { Ok(()) } else { Err(e) })
        } else {
            set_generic_password(KEYCHAIN_SERVICE, host, key.as_bytes())
        };
        result.map_err(|e| SpeechError(format!("the Keychain refused the key: {e}")))
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (host, key);
        Err(SpeechError("keys are kept only on macOS; set WORDCRAFT_SPEECH_API_KEY".into()))
    }
}

/// Whether a key is available for `url` (or none is needed).
pub fn has_key(url: &str) -> bool {
    is_local(url) || api_key(host(url)).is_some()
}
