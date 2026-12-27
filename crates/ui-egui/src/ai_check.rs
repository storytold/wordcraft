//! Review › AI Grammar Checker: asks the AI model set in File › Options › Models for mistakes in the paragraph, the
//! chapter or the document, and lists each as a card in its pane. The model only suggests: a fix goes into the
//! document when the person accepts it, as a tracked change, and only while its words are still there.
//!
//! The text goes to that one address and nowhere else, and only when a check is asked for. Requests run on a thread
//! of their own ([`run`]); the window reads their answers once per pass ([`tick`]).

use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, TryRecvError, channel};

use serde_json::{Value, json};
use wordcraft_doc::{Pos, StoryRef};

use crate::{WordApp, i18n};

mod changes;
#[cfg(not(target_arch = "wasm32"))]
pub(crate) mod connection;
mod halt;
mod pane;
#[cfg(not(target_arch = "wasm32"))]
pub(crate) mod servers;
#[cfg(test)]
mod tests;
mod text;

use halt::Halt;
pub(crate) use pane::{Connected, connection, show};
use text::{Fix, Piece, Scope};

/// Something that answers a request about the document.
pub(crate) trait Model: Send {
    /// The answer, `None` for one that can't be used, or why no more requests are worth sending.
    /// `halt` can end the wait for it.
    fn ask(&mut self, prompt: &str, halt: &Arc<Halt>) -> Result<Option<String>, String>;
}

/// The model at the address the person set.
#[cfg(not(target_arch = "wasm32"))]
struct Remote {
    client: craft::ai::OpenAiCompat,
    /// The key was looked up. The first request does it, on the check's thread: the keychain may ask to be unlocked.
    ready: bool,
}

#[cfg(not(target_arch = "wasm32"))]
impl Remote {
    fn send(&mut self, prompt: &str, opts: &craft::ai::GenOpts, halt: &Arc<Halt>) -> Result<String, craft::ai::AiError> {
        use craft::ai::{AiError, Provider as _};
        if self.client.is_local() && self.client.endpoint.starts_with("http://") {
            let mut client = craft::ai::OpenAiCompat::new("", self.client.token.clone(), self.client.model.clone());
            let through = halt.through(&self.client.endpoint, |at| {
                client.endpoint = at;
                client.complete(prompt, opts)
            });
            through.unwrap_or_else(|e| Err(AiError::Http(e.to_string())))
        } else {
            self.client.complete(prompt, opts)
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl Model for Remote {
    fn ask(&mut self, prompt: &str, halt: &Arc<Halt>) -> Result<Option<String>, String> {
        use craft::ai::{AiError, GenOpts, Provider as _};
        if !self.ready {
            let key = connection::key(&self.client.endpoint, &craft::suite_account::Keychain);
            let key = key.map_err(|e| i18n::fmt(tl!("The system's keychain can't be used: {error}"), &[("error", &e)]))?;
            self.client.token = key.map(|key| key.expose().to_string());
            self.ready = true;
        }
        // Stopped while the keychain waited to be unlocked.
        if halt.stopped() {
            return Ok(None);
        }
        if self.client.model.is_empty() {
            let models = self.client.test().map_err(|e| connection::explain(&e, &self.client.endpoint, &self.client.model))?.models;
            self.client.model = models.into_iter().next().ok_or(tl!("The server lists no models."))?;
        }
        if halt.stopped() {
            return Ok(None);
        }
        // Room for a model that thinks before it answers.
        let opts = GenOpts { max_tokens: 16_384, temperature: 0.0 };
        let mut done = self.send(prompt, &opts, halt);
        // A shared model has a limit per minute: wait for the next one, unless stopped.
        for seconds in [5, 20, 40] {
            if !matches!(&done, Err(AiError::Rejected(why)) if why == "HTTP 429") || !halt.wait(std::time::Duration::from_secs(seconds)) {
                break;
            }
            done = self.send(prompt, &opts, halt);
        }
        match done {
            Ok(answer) => Ok(Some(answer)),
            Err(AiError::BadResponse(e)) => {
                log::warn!("AI Grammar Checker: {e}");
                Ok(None)
            }
            Err(e) => Err(connection::explain(&e, &self.client.endpoint, &self.client.model)),
        }
    }
}

/// What the thread of a check says.
enum Said {
    Answer(Option<String>),
    Failed(String),
}

/// Asks `model` about each part until all are done, `halt` is stopped or a request fails.
fn run(mut model: Box<dyn Model>, prompts: Vec<String>, halt: &Arc<Halt>, say: &Sender<Said>, wake: impl Fn()) {
    for prompt in prompts {
        if halt.stopped() {
            return;
        }
        let mut answer = model.ask(&prompt, halt);
        // Small models lose the form now and then: ask once more.
        if matches!(&answer, Ok(text) if !text.as_deref().is_some_and(text::readable)) && !halt.stopped() {
            answer = model.ask(&prompt, halt);
        }
        let said = match answer {
            Ok(answer) => Said::Answer(answer),
            Err(e) => Said::Failed(e),
        };
        let failed = matches!(said, Said::Failed(_));
        let heard = say.send(said).is_ok();
        wake();
        if failed || !heard {
            return;
        }
    }
}

/// A check under way. Dropping it stops the thread, and the model where that is possible ([`halt`]).
struct Check {
    answers: Receiver<Said>,
    halt: Arc<Halt>,
    /// The parts not answered yet, the next first.
    parts: std::collections::VecDeque<Vec<Piece>>,
    total: usize,
    /// Where the text goes, whatever the settings say by now.
    address: String,
    /// What is being checked, and the skill's name.
    name: String,
    /// The skill edits more than spelling and grammar.
    wide: bool,
    dropped: usize,
    unread: usize,
    /// Paragraphs an accepted fix has changed since the check began: their change counter then, and what they are now.
    edited: std::collections::HashMap<u64, text::Para>,
}

impl Drop for Check {
    fn drop(&mut self) {
        self.halt.stop();
    }
}

/// A suggested fix in the pane.
pub(crate) struct Card {
    id: u64,
    fix: Fix,
    /// The suggestion word by word, for the card.
    changes: Vec<(changes::Change, String)>,
    /// The person is changing the suggested words.
    editing: bool,
}

/// The search for servers on this computer.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Default)]
pub(crate) enum Search {
    #[default]
    Idle,
    Looking(Receiver<Vec<servers::Server>>),
    Done(Vec<servers::Server>),
}

/// The checker of one window.
#[derive(Default)]
pub(crate) struct AiCheck {
    pub open: bool,
    check: Option<Check>,
    /// The document the cards are for.
    document: u64,
    cards: Vec<Card>,
    last_id: u64,
    /// How the last check went, or what is wrong.
    message: Option<(String, bool)>,
    #[cfg(not(target_arch = "wasm32"))]
    pub search: Search,
    /// The pane shows the connection until the person is done with it.
    setup: bool,
    /// The API key being typed; it goes to the keychain and is wiped here.
    #[cfg(not(target_arch = "wasm32"))]
    typed_key: wordcraft_engine::io::Password,
    #[cfg(not(target_arch = "wasm32"))]
    listing: connection::Listing,
}

impl AiCheck {
    fn say(&mut self, text: impl Into<String>, bad: bool) {
        self.message = Some((text.into(), bad));
    }

    /// Text from the document, the model and the servers, which is not interface wording.
    #[cfg(test)]
    pub fn content_text(&self) -> Vec<String> {
        let mut all: Vec<String> = Vec::new();
        for card in &self.cards {
            let (before, after) = card.fix.para.around(&card.fix.quote, pane::AROUND);
            all.extend(card.changes.iter().map(|(_, text)| text.clone()));
            all.extend([before, after, card.fix.quote.clone(), card.fix.fix.clone(), card.fix.kind.clone(), card.fix.why.clone()]);
        }
        all
    }
}

/// `address` as typed, as a base URL: `http://` when it has no scheme and `/v1` when it has no path. An address with
/// a password in it, or none at all, is an error.
pub(crate) fn base_url(address: &str) -> Result<String, String> {
    let address = address.trim();
    let wrong = || tl!("The model's address isn't usable. Try one like http://localhost:11434/v1.").to_string();
    let (scheme, rest) = address.split_once("://").unwrap_or(("http", address));
    let rest = rest.trim_end_matches('/');
    if !matches!(scheme, "http" | "https") || rest.is_empty() || rest.contains(['@', '?', '#', ' ']) {
        return Err(wrong());
    }
    let rest = rest.trim_end_matches("/chat/completions").trim_end_matches("/models");
    let path = if rest.contains('/') { "" } else { "/v1" };
    Ok(format!("{scheme}://{rest}{path}"))
}

/// Whether text sent to `address` stays on this computer.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn stays_here(address: &str) -> bool {
    use craft::ai::Provider as _;
    base_url(address).is_ok_and(|url| craft::ai::OpenAiCompat::new(url, None, "").is_local())
}

#[cfg(target_arch = "wasm32")]
pub(crate) fn stays_here(_address: &str) -> bool {
    false
}

/// Whether text sent to `address` crosses a network unencrypted.
pub(crate) fn in_the_clear(address: &str) -> bool {
    !stays_here(address) && base_url(address).is_ok_and(|url| url.starts_with("http://"))
}

#[cfg(not(target_arch = "wasm32"))]
fn model(app: &WordApp) -> Result<Box<dyn Model>, String> {
    let models = &app.ui.models;
    if models.address.is_empty() {
        return Err(tl!("Choose your AI model first.").to_string());
    }
    // A service lists hundreds, some of them costly: which one is the person's choice.
    if models.default_model.is_empty() && !stays_here(&models.address) {
        return Err(tl!("Pick a model first.").to_string());
    }
    let client = craft::ai::OpenAiCompat::new(base_url(&models.address)?, None, models.default_model.clone());
    Ok(Box::new(Remote { client, ready: false }))
}

#[cfg(target_arch = "wasm32")]
fn model(_app: &WordApp) -> Result<Box<dyn Model>, String> {
    Err(tl!("The AI Grammar Checker is available in the desktop app.").to_string())
}

/// `ui.aiCheck`: `{"scope"}` starts a check and shows the pane; `{"stop": true}`, `{"accept": id, "text"?}`,
/// `{"ignore": id}` and `{"show": id}` act on it; every call answers with the state and the fixes.
pub(crate) fn command(app: &mut WordApp, params: &Value) -> Result<Value, String> {
    let id = |key: &str| params.get(key).and_then(Value::as_u64);
    if let Some(scope) = params.get("scope") {
        let scope = match scope.as_str() {
            Some("paragraph") => Scope::Paragraph,
            Some("chapter") => Scope::Chapter,
            Some("document") => Scope::Document,
            _ => return Err("`scope` is \"paragraph\", \"chapter\" or \"document\"".into()),
        };
        app.ai_check.open = true;
        let started = model(app).and_then(|model| start(app, scope, model));
        if let Err(e) = started {
            // Without an address the pane shows how to set one.
            if !app.ui.models.address.is_empty() {
                app.ai_check.say(e.clone(), true);
            }
            return Err(e);
        }
    } else if params.get("stop").and_then(Value::as_bool) == Some(true) {
        stop(app);
    } else if let Some(card) = id("accept") {
        accept(app, card, params.get("text").and_then(Value::as_str))?;
    } else if let Some(card) = id("ignore") {
        app.ai_check.cards.retain(|c| c.id != card);
    } else if let Some(card) = id("show") {
        select(app, card)?;
    }
    if let Some(open) = params.get("pane").and_then(Value::as_bool) {
        app.ai_check.open = open;
    }
    let state = &app.ai_check;
    // Another document may be in the window by now: what is quoted from the checked one isn't told then.
    let here = state.document == app.session.document_id();
    let fixes: Vec<Value> = state
        .cards
        .iter()
        .filter(|_| here)
        .map(|c| json!({"id": c.id, "paragraph": c.fix.para.index, "quote": c.fix.quote, "fix": c.fix.fix, "kind": c.fix.kind, "why": c.fix.why}))
        .collect();
    let message = state.message.as_ref().filter(|_| here || state.cards.is_empty()).map(|(text, _)| text);
    Ok(json!({"pane": state.open, "running": state.check.is_some(), "message": message, "document": state.document, "fixes": fixes}))
}

/// Starts a check of `scope` with `model`, in place of the last one's cards.
fn start(app: &mut WordApp, scope: Scope, model: Box<dyn Model>) -> Result<(), String> {
    if app.ai_check.check.is_some() {
        return Err(tl!("A check is running. Stop it first.").to_string());
    }
    let caret = &app.session.sel.focus;
    if scope != Scope::Document && caret.story != StoryRef::Body {
        return Err(tl!("Click in the main text first. Notes, headers and text boxes aren't checked.").to_string());
    }
    let at = caret.path.0.first().map_or(0, |i| *i as usize);
    let all = text::paragraphs(&app.session.doc);
    let paras = text::covered(all.clone(), scope, at);
    if paras.is_empty() {
        return Err(tl!("There's no text to check there. Tables aren't checked.").to_string());
    }
    let skill = app.ui.models.current_skill();
    let (rules, wide) = skill.instructions()?;
    let what = match (scope, text::heading(&paras)) {
        (Scope::Paragraph, _) => tl!("this paragraph").to_string(),
        (Scope::Document, _) => tl!("the whole document").to_string(),
        (Scope::Chapter, Some(heading)) => format!("“{}”", heading.chars().take(60).collect::<String>()),
        (Scope::Chapter, None) => tl!("the text before the first heading").to_string(),
    };
    let name = i18n::fmt(tl!("{text} ({skill})"), &[("text", &what), ("skill", &skill.name)]);
    let parts = text::parts(paras, &all);
    let prompts = parts.iter().map(|part| text::prompt(&rules, part)).collect();
    let (say, answers) = channel();
    let halt = Arc::new(Halt::default());
    let (held, ctx) = (Arc::clone(&halt), app.ctx.clone());
    let wake = move || {
        if let Some(ctx) = &ctx {
            ctx.request_repaint();
        }
    };
    let work = move || run(model, prompts, &held, &say, wake);
    std::thread::Builder::new().name("ai-grammar-checker".into()).spawn(work).map_err(|e| e.to_string())?;
    let address = app.ui.models.address.clone();
    let state = &mut app.ai_check;
    state.cards.clear();
    state.message = None;
    // The connection works out: make room for the cards.
    state.setup = false;
    state.document = app.session.document_id();
    state.check = Some(Check {
        answers,
        halt,
        total: parts.len(),
        parts: parts.into(),
        address,
        name,
        wide,
        dropped: 0,
        unread: 0,
        edited: Default::default(),
    });
    Ok(())
}

fn stop(app: &mut WordApp) {
    if let Some(check) = app.ai_check.check.take() {
        finish(app, &check, tl!("Stopped early, so this isn't all of it."), false);
    }
}

/// Takes the answers that have come in; once per pass.
pub(crate) fn tick(app: &mut WordApp) {
    #[cfg(not(target_arch = "wasm32"))]
    if let Search::Looking(found) = &app.ai_check.search {
        match found.try_recv() {
            Ok(servers) => app.ai_check.search = Search::Done(servers),
            Err(TryRecvError::Disconnected) => app.ai_check.search = Search::Done(Vec::new()),
            Err(TryRecvError::Empty) => {}
        }
    }
    #[cfg(not(target_arch = "wasm32"))]
    if let connection::Listing::Asking(_, answer) = &app.ai_check.listing
        && let Ok(listed) = answer.try_recv()
    {
        app.ai_check.listing = connection::Listing::Known(listed);
    }
    while let Some(mut check) = app.ai_check.check.take() {
        match check.answers.try_recv() {
            Ok(Said::Answer(answer)) => {
                let part = check.parts.pop_front().unwrap_or_default();
                match answer.and_then(|answer| text::fixes(&answer, &part, check.wide)) {
                    Some((fixes, dropped)) => {
                        check.dropped += dropped;
                        for mut fix in fixes {
                            if let Some(now) = check.edited.get(&fix.para.rev()) {
                                fix.para = now.clone();
                            }
                            app.ai_check.last_id += 1;
                            let changes = changes::changes(&fix.quote, &fix.fix);
                            app.ai_check.cards.push(Card { id: app.ai_check.last_id, fix, changes, editing: false });
                        }
                    }
                    None => check.unread += 1,
                }
                if check.parts.is_empty() {
                    finish(app, &check, tl!("Done."), false);
                    return;
                }
                app.ai_check.check = Some(check);
            }
            Ok(Said::Failed(why)) => {
                // The pane asks the server again, and looks for others if it is gone.
                #[cfg(not(target_arch = "wasm32"))]
                {
                    app.ai_check.listing = connection::Listing::Unknown;
                }
                let text = i18n::fmt(tl!("The check didn't finish: {error}"), &[("error", &why)]);
                finish(app, &check, &text, true);
                return;
            }
            Err(TryRecvError::Disconnected) => {
                finish(app, &check, tl!("The check didn't finish."), true);
                return;
            }
            Err(TryRecvError::Empty) => {
                app.ai_check.check = Some(check);
                return;
            }
        }
    }
}

/// Says how a check ended, in the pane and to a screen reader.
fn finish(app: &mut WordApp, check: &Check, how: &str, bad: bool) {
    let mut text = how.to_string();
    let mut add = |more: String| {
        text.push(' ');
        text.push_str(&more);
    };
    let count = app.ai_check.cards.len().to_string();
    // A check that failed on its first request checked nothing.
    if check.parts.len() < check.total {
        add(i18n::fmt(tl!("Checked {text}. {count} to review."), &[("text", &check.name), ("count", &count)]));
    }
    if check.dropped > 0 {
        add(i18n::fmt(tl!("Left out {count} that didn't match your text."), &[("count", &check.dropped.to_string())]));
    }
    if check.unread > 0 {
        let numbers = [("count", check.unread.to_string()), ("total", check.total.to_string())];
        let numbers = numbers.each_ref().map(|(k, v)| (*k, v.as_str()));
        add(i18n::fmt(
            tl!(
                "{count} of {total} parts were not checked: the model's answers were cut off or not in the form WordCraft asks for, also when asked again. Smaller models do this more. Check again, or pick another model."
            ),
            &numbers,
        ));
    }
    app.ai_check.say(text.clone(), bad || check.unread > 0);
    crate::announce::say(app, text);
}

/// Changes the words card `id` suggests. A fix stays inside its paragraph, so a line break becomes a space.
fn edit(app: &mut WordApp, id: u64, text: &str) {
    if let Some(card) = app.ai_check.cards.iter_mut().find(|c| c.id == id) {
        card.fix.fix = one_line(text);
        card.changes = changes::changes(&card.fix.quote, &card.fix.fix);
    }
}

fn one_line(text: &str) -> String {
    text.replace(text::BREAKS, " ")
}

/// Selects the words card `id` is about, where they are now: the document may have changed since the check. Returns
/// the fix and its paragraph's place.
fn select(app: &mut WordApp, id: u64) -> Result<(Fix, usize), String> {
    let fix = app.ai_check.cards.iter().find(|c| c.id == id).map(|c| c.fix.clone()).ok_or("no such fix")?;
    let changed = || tl!("That spot has changed since the check, so nothing was done. Check it again.").to_string();
    if app.ai_check.document != app.session.document_id() {
        return Err(tl!("These suggestions are for another document.").to_string());
    }
    let now = text::paragraphs(&app.session.doc);
    let para = text::locate(&fix.para, &now);
    let (index, (from, to)) = para.and_then(|p| Some((p.index, p.find(&fix.quote)?))).ok_or_else(changed)?;
    let range = json!({"anchor": Pos::body(index, from), "focus": Pos::body(index, to)});
    app.execute("select.range", range)?;
    app.canvas.scroll_to_caret = true;
    Ok((fix, index))
}

/// Puts the fix of card `id` in the document as a tracked change, in one undo step, and takes the card away. `instead` replaces
/// the suggested words.
fn accept(app: &mut WordApp, id: u64, instead: Option<&str>) -> Result<(), String> {
    let (fix, index) = select(app, id)?;
    // The card keeps the words it had if this fails.
    let words = instead.map_or_else(|| fix.fix.clone(), one_line);
    let tracked = app.session.doc.settings.track_changes;
    if !tracked {
        app.execute("review.trackChanges", json!({"value": true}))?;
        app.session.join_next_undo();
    }
    let done = if words.is_empty() {
        app.execute("text.delete", json!({}))
    } else {
        // This isn't typing: the words are replaced even with "Typing replaces selected text" off.
        let replaces = std::mem::replace(&mut app.session.prefs.typing_replaces_selection, true);
        let done = app.execute("text.insert", json!({"text": words, "raw": true}));
        app.session.prefs.typing_replaces_selection = replaces;
        done
    };
    if !tracked {
        app.session.join_next_undo();
        app.execute("review.trackChanges", json!({"value": false}))?;
    }
    // What is typed next is a step of its own.
    app.session.close_typing();
    done?;
    app.ai_check.cards.retain(|c| c.id != id);
    // The other fixes in this paragraph are now for its new text.
    if let Some(now) = text::paragraphs(&app.session.doc).into_iter().find(|p| p.index == index) {
        for card in app.ai_check.cards.iter_mut().filter(|c| c.fix.para == fix.para) {
            card.fix.para = now.clone();
        }
        // So are those still to come.
        if let Some(check) = &mut app.ai_check.check {
            check.edited.values_mut().filter(|p| **p == fix.para).for_each(|p| *p = now.clone());
            check.edited.insert(fix.para.rev(), now);
        }
    }
    let left = app.ai_check.cards.len().to_string();
    app.ai_check.say(i18n::fmt(tl!("Fixed, as a tracked change. {count} left."), &[("count", &left)]), false);
    Ok(())
}
