//! The model server the person set: the models it lists, and its API key. The key is kept in the system's keychain
//! (RFC-0025), one entry per address, and goes to that address only. It is never in WordCraft's settings, in a
//! command's result or in a message.

use std::sync::mpsc::{Receiver, channel};

use craft::ai::{AiError, OpenAiCompat, Provider as _};
use craft::suite_account::accounts::{allowed_service_base, handle};
use craft::suite_account::{Keychain, Secret, TokenStore};

/// OpenRouter: many hosted models behind one address.
pub(crate) const OPENROUTER: &str = "https://openrouter.ai/api/v1";

/// What a look at the server found.
pub(crate) struct Listed {
    /// The address asked, as set.
    pub address: String,
    pub models: Vec<String>,
    /// The keychain has a key for this address.
    pub has_key: bool,
    /// What went wrong, if something did.
    pub problem: Option<String>,
    /// The server couldn't be reached, and the person hasn't been shown others yet.
    pub find: bool,
}

/// A change to the saved key.
pub(crate) enum KeyChange {
    Keep,
    Save(Secret),
    Remove,
}

/// The models of the server set, as far as they are known.
#[derive(Default)]
pub(crate) enum Listing {
    #[default]
    Unknown,
    Asking(String, Receiver<Listed>),
    Known(Listed),
}

impl Listing {
    /// The address this is about.
    pub fn address(&self) -> Option<&str> {
        match self {
            Self::Unknown => None,
            Self::Asking(address, _) => Some(address),
            Self::Known(listed) => Some(&listed.address),
        }
    }

    /// Whether the server couldn't be reached and Find hasn't been run for that yet.
    pub fn lost(&mut self) -> Option<&mut bool> {
        match self {
            Self::Known(listed) if listed.find => Some(&mut listed.find),
            _ => None,
        }
    }
}

/// Asks the server at `address` for its models on a thread of its own, after `change`: the keychain may ask the person
/// to unlock it first.
pub(crate) fn list(address: String, change: KeyChange, ctx: egui::Context) -> Listing {
    let (tx, rx) = channel();
    let asked = address.clone();
    let look = move || {
        let _ = tx.send(look(asked, change, &Keychain));
        ctx.request_repaint();
    };
    match std::thread::Builder::new().name("list-ai-models".into()).spawn(look) {
        Ok(_) => Listing::Asking(address, rx),
        Err(e) => Listing::Known(Listed { address, models: Vec::new(), has_key: false, problem: Some(e.to_string()), find: false }),
    }
}

fn look(address: String, change: KeyChange, keys: &dyn TokenStore) -> Listed {
    let mut listed = Listed { address, models: Vec::new(), has_key: false, problem: None, find: false };
    let base = match super::base_url(&listed.address) {
        Ok(base) => base,
        Err(e) => return Listed { problem: Some(e), ..listed },
    };
    let changed = match change {
        KeyChange::Keep => Ok(()),
        KeyChange::Save(_) if !allowed_service_base(&base) => {
            Err(crate::tl!("A key is only sent to an https address or to this computer.").to_string())
        }
        KeyChange::Save(key) => keys.put(&entry(&base), &key),
        KeyChange::Remove => keys.remove(&entry(&base)),
    };
    let saved = changed.and_then(|()| key(&base, keys));
    let key = match saved {
        Ok(key) => key,
        Err(e) => {
            listed.problem = Some(crate::i18n::fmt(crate::tl!("The system's keychain can't be used: {error}"), &[("error", &e)]));
            None
        }
    };
    listed.has_key = key.is_some();
    match OpenAiCompat::new(base, key.map(|k| k.expose().to_string()), "").test() {
        Ok(info) => {
            listed.models = info.models;
            // OpenRouter marks its free models by name; they lead the list.
            listed.models.sort_by_key(|model| (!model.ends_with(":free"), model.to_lowercase()));
        }
        Err(e) => {
            listed.find = matches!(e, AiError::Http(_));
            listed.problem = listed.problem.or(Some(explain(&e, &listed.address, "")));
        }
    }
    listed
}

/// The keychain entry of the key for the server at `base`.
fn entry(base: &str) -> String {
    handle(base, "ai-api-key")
}

/// The key saved for the server at `base`. None for an address a key may not be sent to. A computer without a
/// keychain has no keys, which is no problem for a server that needs none.
pub(super) fn key(base: &str, keys: &dyn TokenStore) -> Result<Option<Secret>, String> {
    if !allowed_service_base(base) || keys.available().is_err() {
        return Ok(None);
    }
    keys.get(&entry(base))
}

/// `e`, from the server at `address` asked for `model` (empty for its list), in words that say what went wrong and what
/// to do. The client gives no more than the status of an answer, so a cause it can't tell apart isn't named.
pub(super) fn explain(e: &AiError, address: &str, model: &str) -> String {
    let status = match e {
        AiError::Rejected(why) => why.strip_prefix("HTTP ").and_then(|code| code.parse::<u16>().ok()),
        _ => None,
    };
    let code = status.map(|code| code.to_string()).unwrap_or_default();
    let error = e.to_string();
    let words = [("address", address), ("model", model), ("code", code.as_str()), ("error", error.as_str())];
    let text = match (e, status) {
        (AiError::Http(why), _) if why.contains("refused") => crate::tl!("No AI server is running at {address}. Start it, or change the AI server."),
        (AiError::Http(why), _) if why.contains("timeout") => {
            crate::tl!("{address} took too long to answer. Try a smaller or faster model, or check that the server isn't stuck.")
        }
        (AiError::Http(_), _) => crate::tl!("Can't reach {address}. Check the address and your network connection. ({error})"),
        (AiError::Rejected(why), _) if why.starts_with("authentication") => {
            crate::tl!("{address} didn't accept your API key. Remove it in Options, under Models, and enter it again.")
        }
        (AiError::Rejected(why), _) if why.starts_with("model or endpoint") => {
            crate::tl!("{address} doesn't have the model {model}. Pick another one.")
        }
        (_, Some(402)) => crate::tl!("Your account at {address} is out of credit for {model}. Add credit, or pick a free model."),
        (_, Some(429)) if model.ends_with(":free") => {
            crate::tl!(
                "Your API key works, but the free model {model} is busy or has reached its limit of free requests. Wait a minute, or pick another model."
            )
        }
        (_, Some(429)) => crate::tl!("The model {model} is busy or over its limit. Wait a minute, or pick another model."),
        (_, Some(500..)) => crate::tl!("The model {model} had a problem on the server's side (error {code}). Try again, or pick another model."),
        (_, Some(_)) => crate::tl!("The server refused the request for {model} (error {code}). Pick another model."),
        _ => return error,
    };
    crate::i18n::fmt(text, &words)
}

#[cfg(test)]
mod tests {
    use craft::suite_account::Memory;

    use super::*;

    /// The key goes to the address it was saved for and to no other, and never over plain http to another computer.
    #[test]
    fn a_key_belongs_to_one_address() {
        let keys = Memory::new();
        let save = |address: &str| look(address.into(), KeyChange::Save(Secret::new("k")), &keys);
        // Nothing listens on port 1.
        let saved = save("http://127.0.0.1:1/v1");
        assert!(saved.has_key && saved.problem.is_some_and(|p| p.contains("127.0.0.1:1")), "it says which server doesn't answer");
        let has = |base: &str| key(base, &keys).unwrap().is_some();
        assert!(has("http://127.0.0.1:1/v1") && !has("http://127.0.0.1:2/v1") && !has(OPENROUTER));
        assert!(!save("http://192.0.2.1/v1").has_key);
        assert_eq!(keys.count(), 1);
        assert!(!look("http://127.0.0.1:1/v1".into(), KeyChange::Remove, &keys).has_key);
        assert_eq!(keys.count(), 0);
    }

    /// A key that couldn't be saved is said, not shown as saved.
    #[test]
    fn a_locked_keychain_is_reported() {
        let listed = look("http://127.0.0.1:1".into(), KeyChange::Save(Secret::new("k")), &Memory::refusing("locked"));
        assert!(!listed.has_key && listed.problem.is_some_and(|p| p.contains("locked")));
    }

    /// Each way a request fails has its own words, with the model or the server it is about.
    #[test]
    fn errors_say_what_to_do() {
        let rejected = |why: &str, model: &str| explain(&AiError::Rejected(why.into()), "http://host/v1", model);
        let all = [
            rejected("authentication failed — check the API token", "small-1"),
            rejected("model or endpoint not found — check both fields", "small-1"),
            rejected("HTTP 402", "small-1"),
            rejected("HTTP 429", "small-1"),
            rejected("HTTP 429", "small-1:free"),
            rejected("HTTP 502", "small-1"),
            rejected("HTTP 400", "small-1"),
            explain(&AiError::Http("io: Connection refused (os error 111)".into()), "http://host/v1", "small-1"),
            explain(&AiError::Http("timeout: receive response".into()), "http://host/v1", "small-1"),
            explain(&AiError::Http("host not found".into()), "http://host/v1", "small-1"),
        ];
        let different: std::collections::HashSet<&String> = all.iter().collect();
        assert_eq!(different.len(), all.len());
        assert!(all.iter().all(|text| !text.contains('{') && (text.contains("http://host/v1") || text.contains("small-1"))));
    }
}
