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
        Err(e) => Listing::Known(Listed { address, models: Vec::new(), has_key: false, problem: Some(e.to_string()) }),
    }
}

fn look(address: String, change: KeyChange, keys: &dyn TokenStore) -> Listed {
    let mut listed = Listed { address, models: Vec::new(), has_key: false, problem: None };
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
        Err(e) => listed.problem = listed.problem.or(Some(explain(&e))),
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

/// `e` in words that say what to do.
pub(super) fn explain(e: &AiError) -> String {
    match e {
        AiError::Rejected(why) if why.starts_with("authentication") => {
            crate::tl!("The server didn't accept the API key. Check it in Options, under Models.").to_string()
        }
        AiError::Rejected(why) if why == "HTTP 402" => crate::tl!("The account at the model server is out of credit.").to_string(),
        AiError::Rejected(why) if why == "HTTP 429" => crate::tl!("The model server is busy or its limit is reached. Try again later.").to_string(),
        e => e.to_string(),
    }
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
        assert!(save("http://127.0.0.1:1/v1").has_key);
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
}
