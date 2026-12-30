//! GeenioAI, the AI assistant pane (Home › GeenioAI, `ui.assistant`) and its margin icon: a chat whose
//! agent writes and edits the open document with WordCraft's own commands, the way Word's
//! Copilot pane and its margin icon do.
//!
//! The pane is thin, like every other one. The account key, the model and the network belong to
//! the host ([`AssistantHost`], injected by the desktop app); without a host (the web build) the
//! pane says the assistant isn't available yet. The agent loop (`wordcraft-assistant`) runs on a
//! worker thread so the interface never waits for the model; its tools reach the document through
//! the control methods, run here on the UI thread ([`tick`]). One turn is one undo step.
//!
//! The key is write-only for the interface: the onboarding stores one when none is set, the
//! settings page can replace it with a new one, and nothing in this crate can read or show it.

use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::Duration;

use craft::automation::control::{ControlChannel, ControlRequest, Reply, result_reply};
use serde_json::{Value, json};
use wordcraft_assistant::{Agent, Config, Delta, Event, Observer, Provider};
use wordcraft_engine::file_access::{AutomationRoots, confine};
use wordcraft_mcp::Backend;

use crate::WordApp;

mod icon;
mod pane;

pub(crate) use icon::floating_icon;
pub(crate) use pane::show;

/// How long a tool may wait for the UI thread to run it.
const TOOL_TIMEOUT: Duration = Duration::from_secs(60);
/// How long a confirmation card waits for an answer before counting as declined.
const CONFIRM_TIMEOUT: Duration = Duration::from_secs(600);
/// Messages kept in the pane; older ones scroll away for good.
const MAX_MESSAGES: usize = 300;
/// Most characters of the selection or the caret's paragraph sent as context with a prompt.
const MAX_CONTEXT_CHARS: usize = 12_000;

/// The account service behind the assistant, as the pane names it. The pane itself doesn't know
/// which service that is: the host says.
#[derive(Clone, Debug, PartialEq)]
pub struct Service {
    /// The service's name, as shown to the user.
    pub name: String,
    /// Where an account key comes from and where the credit is topped up.
    pub url: String,
    /// What an account key starts with, for the onboarding text.
    pub key_prefix: String,
}

impl Service {
    /// The site as it reads in a sentence: the URL without its scheme and trailing slash.
    fn site(&self) -> &str {
        self.url.trim_start_matches("https://").trim_start_matches("http://").trim_end_matches('/')
    }
}

/// A connected account — never the key.
#[derive(Clone, Debug, PartialEq)]
pub struct Account {
    /// The account's identifier: it can be shown and recorded, unlike the key.
    pub conto_id: String,
    /// The model the account service suggests.
    pub model: String,
    pub remaining_usd: Option<f64>,
}

/// A model the account can use.
#[derive(Clone, Debug, PartialEq)]
pub struct ModelInfo {
    /// The id sent with each request, e.g. `anthropic/claude-sonnet-5`.
    pub id: String,
    /// A readable name, when the account service gives one.
    pub name: Option<String>,
    /// The price of a million output tokens, in USD.
    pub output_usd_per_million: Option<f64>,
}

impl ModelInfo {
    /// Batch variants (`…:batch`) can't answer a chat: they are left out of the list.
    pub fn is_chat(id: &str) -> bool {
        !id.to_ascii_lowercase().ends_with(":batch")
    }
}

/// What the host is told.
#[derive(Clone, Debug, PartialEq)]
pub enum AssistantEvent {
    /// Onboarding finished: the key of account `conto_id` is now stored on this computer. The
    /// host records it wherever keys are managed (to be changed or disabled there).
    KeyRegistered { conto_id: String },
    /// The user replaced the key: the stored key now belongs to account `conto_id`.
    KeyChanged { conto_id: String },
}

/// The language the assistant replies in (Assistant settings › Assistant language).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Language {
    /// The language the user writes in.
    #[default]
    Auto,
    /// The interface language (File › Options › Language).
    Interface,
    English,
}

impl Language {
    pub const ALL: [Language; 3] = [Language::Auto, Language::Interface, Language::English];

    /// The code kept in the preferences.
    pub fn code(self) -> &'static str {
        match self {
            Language::Auto => "auto",
            Language::Interface => "interface",
            Language::English => "en",
        }
    }

    pub fn parse(code: &str) -> Option<Language> {
        Language::ALL.into_iter().find(|l| l.code() == code.trim())
    }

    /// The name shown in the settings.
    fn name(self) -> String {
        match self {
            Language::Auto => tl!("Automatic (the language you write in)").to_string(),
            Language::Interface => crate::i18n::fmt(tl!("The interface language ({language})"), &[("language", crate::i18n::current().name())]),
            Language::English => "English".to_string(),
        }
    }

    /// The instruction added to the system prompt.
    fn instruction(self) -> Option<String> {
        match self {
            Language::Auto => None,
            Language::Interface => Some(format!("Always reply in {}, whatever language the user writes in.", crate::i18n::current().name())),
            Language::English => Some("Always reply in English, whatever language the user writes in.".into()),
        }
    }
}

/// The host side of the assistant. Nothing here returns the key: the interface can store one or
/// replace it with a new one, never read it.
pub trait AssistantHost: Send + Sync {
    /// The account service: its name, its site and what its keys look like.
    fn service(&self) -> Service;
    fn has_key(&self) -> bool;
    /// Check `key` with the account service and store it, if no key is stored yet. Blocking: runs
    /// on a worker thread.
    fn connect(&self, key: String) -> Result<Account, String>;
    /// Check `key` with the account service and put it in place of the stored one. Blocking.
    fn change_key(&self, key: String) -> Result<Account, String>;
    /// The account of the stored key, when it can be read. Blocking.
    fn account(&self) -> Option<Account>;
    /// The models the account can use for a chat. Blocking.
    fn models(&self) -> Result<Vec<ModelInfo>, String>;
    /// A model endpoint for a conversation and the model to ask for. Blocking.
    fn provider(&self) -> Result<(Box<dyn Provider + Send>, String), String>;
    /// The credit left, when it can be read. Blocking.
    fn balance(&self) -> Option<f64>;
    fn event(&self, event: &AssistantEvent);
    /// What the user has to agree to before anything is sent, while they haven't: the pane asks
    /// before the turn and records a yes with [`agree`](Self::agree). Blocking.
    fn consent(&self) -> Option<Consent> {
        None
    }
    /// Record the agreement [`consent`](Self::consent) asked for. Blocking.
    fn agree(&self) -> Result<(), String> {
        Ok(())
    }
}

/// What a turn sends, and where, for the user to agree to once.
#[derive(Clone, Debug, PartialEq)]
pub struct Consent {
    /// The service, as the user knows it.
    pub service: String,
    /// The service's address. Which provider serves the chosen model is the service's business,
    /// so the question names none.
    pub destination: String,
}

/// The question that asks for [`Consent`].
fn consent_text(c: &Consent) -> String {
    crate::i18n::fmt(
        tl!(
            "To answer, GeenioAI sends your requests, the document text it reads and what its commands return to {service} ({destination}) and to the provider of the chosen model. Allow this for WordCraft?"
        ),
        &[("service", &c.service), ("destination", &c.destination)],
    )
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Role {
    User,
    Assistant,
    Notice,
    Error,
    /// A link to the account site; the text is its label.
    Link,
}

#[derive(Clone, Debug)]
pub(crate) struct Message {
    pub(crate) role: Role,
    pub(crate) text: String,
}

/// What the assistant is doing right now, in plain words: shown next to the spinner while a turn
/// runs, gone when it ends. The chat keeps what was said, never what was run.
#[derive(Clone, Debug, PartialEq)]
struct Activity {
    text: String,
    /// The last command was refused; the agent reads the error and usually tries another way.
    failed: bool,
}

/// A conversation: the agent (with its history) and the model endpoint (with its key in memory).
struct Conversation {
    agent: Agent,
    provider: Box<dyn Provider + Send>,
}

/// From the worker threads to the pane.
enum Update {
    Connected(Result<Account, String>),
    KeyChanged(Result<Account, String>),
    Account(Option<Account>),
    /// The credit, read again on request.
    Balance(Option<f64>),
    Models(Result<Vec<ModelInfo>, String>),
    Text(String),
    /// A reply starts streaming (text shown for an earlier attempt is stale).
    StreamStart,
    /// The next piece of the streaming reply.
    StreamText(String),
    /// The agent asked for a tool.
    Step {
        name: String,
        args: Value,
    },
    /// The last tool was refused.
    StepFailed,
    Declined {
        name: String,
    },
    Confirm {
        name: String,
        args: Value,
        reply: Sender<bool>,
    },
    /// Nothing has been sent: the user is asked to agree first.
    Consent {
        consent: Consent,
        reply: Sender<bool>,
    },
    Done {
        conversation: Option<Conversation>,
        error: Option<String>,
        balance: Option<f64>,
        /// The step budget ran out; the reply says what was done.
        stopped: bool,
    },
}

/// The settings page of the pane.
#[derive(Default)]
struct Settings {
    open: bool,
    new_key: String,
    busy: bool,
    /// The outcome of the last key change: `Ok` message or error.
    result: Option<Result<String, String>>,
    /// The model list: `None` until asked for, then the list or why it couldn't be read.
    models: Option<Result<Vec<ModelInfo>, String>>,
    models_requested: bool,
}

/// The one read of the stored key's account.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum AccountRead {
    #[default]
    NotAsked,
    Reading,
    /// It could not be read; the settings offer to try again.
    Failed,
}

pub struct Assistant {
    /// The pane is shown (Home › GeenioAI, `ui.assistant`).
    pub open: bool,
    host: Option<Arc<dyn AssistantHost>>,
    pub(crate) messages: Vec<Message>,
    pub(crate) input: String,
    /// The margin icon's own prompt box ("Draft with GeenioAI").
    pub(crate) quick_prompt: String,
    pub(crate) key_input: String,
    pub(crate) busy: bool,
    /// The current action while `busy`, for the status line under the messages.
    activity: Option<Activity>,
    /// The reply streaming in, shown as a bubble that fills up; replaced by the whole text when
    /// the step ends.
    pub(crate) streaming: Option<String>,
    conversation: Option<Conversation>,
    /// A question to the user (what the assistant wants to do) and where its answer goes.
    pub(crate) confirm: Option<(String, Sender<bool>)>,
    account: Option<Account>,
    account_read: AccountRead,
    pub(crate) balance: Option<f64>,
    /// The credit is being read again (a click on it).
    balance_busy: bool,
    /// The margin icon's menu is open.
    icon_open: bool,
    /// The input field takes the keyboard on the next frame (the pane just opened for a question).
    focus_input: bool,
    /// The undo depth when the running turn's first tool ran: later changes of the turn join
    /// that undo step, so one Undo takes the whole turn back.
    turn_undo_depth: Option<usize>,
    /// The reply language, kept in the preferences.
    pub language: Language,
    /// The model chosen in the settings, kept in the preferences; `None` follows the account's
    /// suggestion.
    pub model: Option<String>,
    /// The model went back to the suggestion, or the key changed, while a turn had the
    /// conversation: drop it when the turn returns, so the next one asks the account again.
    drop_conversation_after_turn: bool,
    settings: Settings,
    updates_tx: Sender<Update>,
    updates_rx: Option<Receiver<Update>>,
    tools_tx: Sender<ControlRequest>,
    tools: Option<ControlChannel>,
}

impl Default for Assistant {
    fn default() -> Self {
        let (updates_tx, updates_rx) = channel();
        let (tools_tx, tools_rx) = channel();
        Self {
            open: false,
            host: None,
            messages: Vec::new(),
            input: String::new(),
            quick_prompt: String::new(),
            key_input: String::new(),
            busy: false,
            activity: None,
            streaming: None,
            conversation: None,
            confirm: None,
            account: None,
            account_read: AccountRead::default(),
            balance: None,
            balance_busy: false,
            icon_open: false,
            focus_input: false,
            turn_undo_depth: None,
            language: Language::default(),
            model: None,
            drop_conversation_after_turn: false,
            settings: Settings::default(),
            updates_tx,
            updates_rx: Some(updates_rx),
            tools_tx,
            tools: Some(ControlChannel::new(tools_rx)),
        }
    }
}

impl Assistant {
    /// Give the assistant its host (the desktop app does, at startup).
    pub fn set_host(&mut self, host: Arc<dyn AssistantHost>) {
        self.host = Some(host);
    }

    pub fn available(&self) -> bool {
        self.host.is_some()
    }

    /// Whether an account key is stored: the assistant can be asked.
    pub fn ready(&self) -> bool {
        self.host.as_ref().is_some_and(|h| h.has_key())
    }

    /// Change the reply language; a conversation in hand follows it from the next turn (one on a
    /// worker thread follows it when it comes back).
    pub fn set_language(&mut self, language: Language) {
        self.language = language;
        if let Some(c) = &mut self.conversation {
            c.agent.set_instructions(language.instruction());
        }
    }

    /// Choose the model (`None`: the account's suggestion). A conversation in hand switches at
    /// its next turn; a new one starts with it.
    pub fn set_model(&mut self, model: Option<String>) {
        let model = model.map(|m| m.trim().to_string()).filter(|m| !m.is_empty() && ModelInfo::is_chat(m));
        if let (Some(m), Some(c)) = (&model, &mut self.conversation) {
            c.agent.set_model(m.clone());
        }
        // Back to the suggestion: the next conversation asks the account again. During a turn the
        // worker has the conversation; it is dropped when the turn hands it back.
        if model.is_none() && self.model.is_some() {
            self.conversation = None;
            self.drop_conversation_after_turn = self.busy;
        }
        self.model = model;
    }

    /// Show the settings page in the conversation's place, or put the conversation back.
    pub(crate) fn show_settings(&mut self, open: bool) {
        self.settings.open = open;
        self.settings.result = None;
        self.settings.new_key.clear();
    }

    fn push(&mut self, role: Role, text: impl Into<String>) {
        self.messages.push(Message { role, text: text.into() });
        if self.messages.len() > MAX_MESSAGES {
            let extra = self.messages.len() - MAX_MESSAGES;
            self.messages.drain(..extra);
        }
    }

    fn greet(&mut self) {
        if !self.messages.is_empty() {
            return;
        }
        self.push(
            Role::Assistant,
            tl!("Hi! I'm GeenioAI. Ask me to draft, rewrite, summarize or format, and I'll do it in the document with WordCraft's commands."),
        );
        if let Some(host) = self.host.clone()
            && !host.has_key()
        {
            let s = host.service();
            self.push(
                Role::Assistant,
                crate::i18n::fmt(
                    tl!("To start, connect your {service} account: paste its account key (it starts with {prefix}). The key stays on this computer and is never shown again."),
                    &[("service", &s.name), ("prefix", &s.key_prefix)],
                ),
            );
            self.push(Role::Link, crate::i18n::fmt(tl!("Get an account key or top up your credit at {site}"), &[("site", s.site())]));
        }
    }
}

/// Home › GeenioAI, `ui.assistant`: show the pane.
pub fn open(app: &mut WordApp) {
    app.assistant.open = true;
    app.assistant.greet();
}

/// Runs GeenioAI's interface commands:
/// - `ui.assistant {value?}` shows or hides the pane; none toggles.
/// - `ui.assistant.ask {prompt, draft?}` opens the pane and sends `prompt` with the document context (the selection, or
///   where the caret is). `draft` asks for the answer in the document.
/// - `ui.assistant.new` forgets the conversation and starts over; the pane asks first.
/// - `ui.assistant.settings {open?, language?, model?}` shows or hides the settings page and sets the reply language
///   (`auto`, `interface` or `en`) and the model's id (an empty one follows the account's suggestion).
pub(crate) fn command(app: &mut WordApp, id: &str, params: &Value) -> Result<Value, String> {
    let text = |key: &str| params.get(key).and_then(Value::as_str);
    let flag = |key: &str| params.get(key).and_then(Value::as_bool);
    match id {
        "ui.assistant.ask" => {
            let prompt = text("prompt").map(str::trim).filter(|t| !t.is_empty()).ok_or("missing `prompt`")?;
            let ctx = app.ctx.clone().unwrap_or_default();
            open(app);
            ask(app, &ctx, prompt, flag("draft").unwrap_or(false))?;
            Ok(json!({"sent": true}))
        }
        "ui.assistant.new" => {
            if app.assistant.busy {
                return Err(tl!("The assistant is still working on the last request.").into());
            }
            new_conversation(&mut app.assistant);
            Ok(json!({}))
        }
        "ui.assistant.settings" => {
            let language = text("language").map(|code| Language::parse(code).ok_or("`language` must be auto, interface or en")).transpose()?;
            let a = &mut app.assistant;
            if let Some(language) = language {
                a.set_language(language);
            }
            if let Some(model) = text("model") {
                a.set_model(Some(model.to_owned()));
            }
            if let Some(open) = flag("open") {
                a.show_settings(open);
            }
            Ok(json!({"language": a.language.code(), "model": a.model}))
        }
        _ => {
            if flag("value").unwrap_or(!app.assistant.open) {
                open(app);
            } else {
                app.assistant.open = false;
            }
            Ok(json!({"open": app.assistant.open, "available": app.assistant.available(), "connected": app.assistant.ready()}))
        }
    }
}

/// Run on a worker thread, or report that this build can't.
fn spawn(work: impl FnOnce() + Send + 'static) -> Result<(), String> {
    #[cfg(not(target_arch = "wasm32"))]
    {
        std::thread::Builder::new().name("wordcraft-assistant".into()).spawn(work).map(|_| ()).map_err(|e| e.to_string())
    }
    #[cfg(target_arch = "wasm32")]
    {
        drop(work);
        Err(tl!("GeenioAI is not available in this version yet.").to_string())
    }
}

/// The agent's way into the document: control methods, queued for the UI thread.
struct UiBackend {
    tx: Sender<ControlRequest>,
    ctx: egui::Context,
}

impl Backend for UiBackend {
    fn call(&mut self, method: &str, params: Value) -> Result<Value, String> {
        let (req, rx) = ControlRequest::new(method, params);
        let dispatch = req.dispatch.clone();
        self.tx.send(req).map_err(|_| "WordCraft is closing".to_string())?;
        self.ctx.request_repaint();
        let v = match rx.recv_timeout(TOOL_TIMEOUT) {
            Ok(v) => v,
            Err(_) => {
                let expired = dispatch.give_up();
                // Given up before it ran: it never will, so the failure the model hears is true.
                if !dispatch.start() {
                    return Err(expired);
                }
                // It is running on the UI thread: its answer, and what it changed, are on the way.
                rx.recv().map_err(|_| "WordCraft is closing".to_string())?
            }
        };
        if v.get("ok").and_then(Value::as_bool) == Some(true) {
            Ok(v.get("result").cloned().unwrap_or(Value::Null))
        } else {
            Err(v.get("error").and_then(Value::as_str).unwrap_or("error").to_string())
        }
    }
    /// Command-level tools only: the assistant doesn't drive the pointer.
    fn has_ui(&self) -> bool {
        false
    }
    fn describe(&self) -> String {
        "WordCraft".into()
    }
}

/// The agent's progress and confirmations, sent to the pane.
struct UiObserver {
    tx: Sender<Update>,
    ctx: egui::Context,
}

impl UiObserver {
    fn send(&self, u: Update) -> bool {
        let sent = self.tx.send(u).is_ok();
        self.ctx.request_repaint();
        sent
    }
}

fn clip(s: &str, max: usize) -> String {
    match s.char_indices().nth(max) {
        Some((at, _)) => format!("{}…", s.get(..at).unwrap_or(s)),
        None => s.to_string(),
    }
}

/// The translated label of the command `id` names, without a menu ellipsis.
fn command_label(app_registry: &wordcraft_engine::Registry, id: &str) -> Option<String> {
    let spec = app_registry.get(id.trim())?;
    Some(tl!(spec.label).trim_end_matches(['.', '…']).to_string())
}

/// What a tool call does, in the user's words: the command it runs, never its parameters.
fn describe(registry: &wordcraft_engine::Registry, name: &str, args: &Value) -> String {
    match name {
        "execute" => match args.get("command").and_then(Value::as_str).and_then(|c| command_label(registry, c)) {
            Some(c) => crate::i18n::fmt(tl!("Running {command}…"), &[("command", &c)]),
            None => tl!("Working…").to_string(),
        },
        "batch" => tl!("Running commands…").to_string(),
        "type_text" => tl!("Writing…").to_string(),
        "select_text" => tl!("Selecting text…").to_string(),
        "get_text" | "inspect_document" => tl!("Reading the document…").to_string(),
        "list_commands" => tl!("Looking up commands…").to_string(),
        "new_document" => tl!("Starting a new document…").to_string(),
        "open_document" => tl!("Opening a document…").to_string(),
        "save_document" => tl!("Saving the document…").to_string(),
        _ => tl!("Working…").to_string(),
    }
}

/// A path as a question shows it: whole, since a part left out would be allowed unseen, with the characters that
/// could hide or reorder it written as escapes.
fn shown_path(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    for c in path.trim().chars() {
        let hides = matches!(c, '\u{061c}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}');
        if c.is_control() || hides { out.extend(c.escape_unicode()) } else { out.push(c) }
    }
    out
}

/// The question a confirmation card asks, in words: what the tool does and every file it touches.
fn confirm_text(registry: &wordcraft_engine::Registry, name: &str, args: &Value) -> String {
    let path_in = |v: &Value| v.get("path").and_then(Value::as_str).map(shown_path).filter(|p| !p.is_empty());
    let label = |id: &str| command_label(registry, id).unwrap_or_else(|| clip(&shown_path(id), 60));
    let opens = |p: &str| crate::i18n::fmt(tl!("The assistant wants to open {path}."), &[("path", p)]);
    let saves = |p: &str| crate::i18n::fmt(tl!("The assistant wants to save the document to {path}."), &[("path", p)]);
    let runs = |tool: &str| crate::i18n::fmt(tl!("The assistant wants to run {tool}."), &[("tool", tool)]);
    // One file command: the command, and the file it touches.
    let command = |c: &Value| {
        let id = c.get("command").and_then(Value::as_str).unwrap_or("").trim();
        match c.get("params").and_then(path_in) {
            Some(p) if id == "file.open" => opens(&p),
            Some(p) if id.starts_with("file.save") || id.starts_with("file.export") => saves(&p),
            Some(p) => runs(&format!("{} ({p})", label(id))),
            None => runs(&label(id)),
        }
    };
    match (name, path_in(args)) {
        ("execute", _) => command(args),
        // Every file command of the batch, one per line.
        ("batch", _) => {
            let is_file = |c: &&Value| c.get("command").and_then(Value::as_str).is_some_and(|id| id.trim().starts_with("file."));
            let commands = args.get("commands").and_then(Value::as_array).into_iter().flatten();
            commands.filter(is_file).map(command).collect::<Vec<_>>().join("\n")
        }
        ("new_document", _) => tl!("The assistant wants to start a new document.").to_string(),
        ("open_document", Some(p)) => opens(&p),
        ("open_document", None) => tl!("The assistant wants to open a document.").to_string(),
        ("save_document", Some(p)) => saves(&p),
        ("save_document", None) => tl!("The assistant wants to save the document.").to_string(),
        _ => runs(name),
    }
}

impl Observer for UiObserver {
    fn confirm(&mut self, name: &str, arguments: &Value) -> bool {
        let (reply, answer) = channel();
        if !self.send(Update::Confirm { name: name.to_string(), args: arguments.clone(), reply }) {
            return false;
        }
        answer.recv_timeout(CONFIRM_TIMEOUT).unwrap_or(false)
    }
    fn event(&mut self, event: Event<'_>) {
        let u = match event {
            Event::Text(t) => Update::Text(t.to_string()),
            Event::ToolCall { name, arguments } => Update::Step { name: name.to_string(), args: arguments.clone() },
            Event::ToolResult { ok: false, name, text } => {
                // The error goes back to the model, not into the chat.
                log::debug!("GeenioAI: {name} was refused: {}", clip(text, 300));
                Update::StepFailed
            }
            Event::ToolResult { .. } => return,
            Event::Declined { name } => Update::Declined { name: name.to_string() },
            Event::Stream(Delta::Start) => Update::StreamStart,
            Event::Stream(Delta::Text(t)) => Update::StreamText(t.to_string()),
        };
        self.send(u);
    }
}

fn connect(app: &mut WordApp) {
    let a = &mut app.assistant;
    let key = std::mem::take(&mut a.key_input).trim().to_string();
    let Some(host) = a.host.clone() else { return };
    if key.is_empty() || a.busy {
        return;
    }
    a.busy = true;
    a.activity = Some(Activity { text: tl!("Checking the key…").to_string(), failed: false });
    let tx = a.updates_tx.clone();
    if let Err(e) = spawn(move || {
        let _ = tx.send(Update::Connected(host.connect(key)));
    }) {
        a.busy = false;
        a.activity = None;
        a.push(Role::Error, e);
    }
}

/// Where the user is in the document, for the model: the selection (which `type_text`
/// replaces), an empty paragraph the caret is on, or the paragraph around the caret.
pub(crate) fn context(app: &WordApp) -> Option<String> {
    let s = &app.session;
    let cut = |t: &str| {
        let t = t.trim();
        match t.char_indices().nth(MAX_CONTEXT_CHARS) {
            Some((at, _)) => format!("{}…", t.get(..at).unwrap_or("")),
            None => t.to_string(),
        }
    };
    if !s.sel.is_collapsed() {
        let text = s.selected_text();
        if !text.trim().is_empty() {
            return Some(format!("Context: the user has selected this text in the document (type_text replaces it):\n«{}»", cut(&text)));
        }
    }
    let para = s.doc.para_at(&s.sel.focus)?.plain_text().to_string();
    if para.trim().is_empty() {
        Some("Context: the caret is on an empty paragraph; type_text inserts there.".to_string())
    } else {
        Some(format!(
            "Context: nothing is selected; the caret is inside this paragraph (select_text with an excerpt of it, then type_text, to change it):\n«{}»",
            cut(&para)
        ))
    }
}

/// Send `prompt` as a turn. `draft` says it came from the margin icon's Draft box: the answer
/// goes into the document, not the chat. Errors say why nothing was sent.
pub(crate) fn ask(app: &mut WordApp, ctx: &egui::Context, prompt: &str, draft: bool) -> Result<(), String> {
    let prompt = prompt.trim().to_string();
    let Some(host) = app.assistant.host.clone() else { return Err(tl!("GeenioAI is not available in this version yet.").to_string()) };
    if !host.has_key() {
        return Err(tl!("Connect your account first: paste its account key in the GeenioAI pane.").to_string());
    }
    if prompt.is_empty() {
        return Err("the prompt is empty".into());
    }
    if app.assistant.busy {
        return Err(tl!("The assistant is still working on the last request.").to_string());
    }
    let mut context = context(app).unwrap_or_default();
    if draft {
        context.push_str("\nThe user typed this in the Draft box on the page: write the requested text into the document at the caret with type_text (paragraphs: true for several paragraphs); don't answer in the chat only.");
    }
    let a = &mut app.assistant;
    a.push(Role::User, prompt.clone());
    a.busy = true;
    a.activity = None;
    a.streaming = None;
    a.drop_conversation_after_turn = false;
    let conversation = a.conversation.take();
    let instructions = a.language.instruction();
    let chosen = a.model.clone();
    let (updates, tools, ctx) = (a.updates_tx.clone(), a.tools_tx.clone(), ctx.clone());
    let started = spawn(move || {
        let done = |conversation, error, balance, stopped| {
            let _ = updates.send(Update::Done { conversation, error, balance, stopped });
            ctx.request_repaint();
        };
        // Agreement comes before anything leaves the computer; a no keeps the conversation as it was.
        if let Some(consent) = host.consent() {
            let (reply, answer) = channel();
            let _ = updates.send(Update::Consent { consent, reply });
            ctx.request_repaint();
            if !answer.recv_timeout(CONFIRM_TIMEOUT).unwrap_or(false) {
                return done(conversation, Some(tl!("Nothing was sent: GeenioAI needs your agreement first.").to_string()), None, false);
            }
            if let Err(e) = host.agree() {
                return done(conversation, Some(e), None, false);
            }
        }
        let mut conv = match conversation {
            Some(c) => c,
            None => match host.provider() {
                Ok((provider, suggested)) => {
                    let model = chosen.unwrap_or(suggested);
                    Conversation { agent: Agent::new(Config { instructions, ..Config::new(model) }), provider }
                }
                Err(e) => return done(None, Some(e), None, false),
            },
        };
        let mut backend = UiBackend { tx: tools, ctx: ctx.clone() };
        let mut observer = UiObserver { tx: updates.clone(), ctx: ctx.clone() };
        let r = conv.agent.send_with_context(conv.provider.as_mut(), &mut backend, &prompt, Some(&context), &mut observer);
        // Messages the pane can translate: the endpoint's own text, or a fixed sentence.
        let (error, stopped) = match r {
            Ok(t) => (None, t.stopped),
            Err(wordcraft_assistant::Error::StepLimit { .. }) => (None, true),
            Err(wordcraft_assistant::Error::Provider(m)) => (Some(m), false),
            Err(other) => (Some(other.to_string()), false),
        };
        done(Some(conv), error, host.balance(), stopped);
    });
    if let Err(e) = started {
        let a = &mut app.assistant;
        a.busy = false;
        a.push(Role::Error, e);
        return Err(a.messages.last().map(|m| m.text.clone()).unwrap_or_default());
    }
    Ok(())
}

/// Settings › Change key: check the new key and put it in place of the stored one.
fn change_key(app: &mut WordApp) {
    let a = &mut app.assistant;
    let key = std::mem::take(&mut a.settings.new_key).trim().to_string();
    let Some(host) = a.host.clone() else { return };
    if key.is_empty() || a.settings.busy || a.busy {
        return;
    }
    a.settings.busy = true;
    a.settings.result = None;
    let tx = a.updates_tx.clone();
    if let Err(e) = spawn(move || {
        let _ = tx.send(Update::KeyChanged(host.change_key(key)));
    }) {
        a.settings.busy = false;
        a.settings.result = Some(Err(e));
    }
}

/// Read the credit again (a click on it in the header).
fn refresh_balance(a: &mut Assistant, ctx: &egui::Context) {
    let Some(host) = a.host.clone() else { return };
    // During a turn the conversation is on the worker thread, and the turn's end brings a
    // fresh reading anyway.
    if a.balance_busy || a.busy || !host.has_key() {
        return;
    }
    a.balance_busy = true;
    let (tx, ctx) = (a.updates_tx.clone(), ctx.clone());
    let started = spawn(move || {
        let _ = tx.send(Update::Balance(host.balance()));
        ctx.request_repaint();
    });
    if started.is_err() {
        a.balance_busy = false;
    }
}

/// Forget the conversation and start over with the greeting (`ui.assistant.new`).
fn new_conversation(a: &mut Assistant) {
    a.conversation = None;
    a.messages.clear();
    a.greet();
}

/// Read the account of the stored key, for the credit and the settings: once by itself, and again when the person
/// asks after it failed.
fn request_account(a: &mut Assistant, ctx: &egui::Context) {
    let Some(host) = a.host.clone() else { return };
    if a.account_read != AccountRead::NotAsked || a.account.is_some() || !host.has_key() {
        return;
    }
    a.account_read = AccountRead::Reading;
    let (tx, ctx) = (a.updates_tx.clone(), ctx.clone());
    let started = spawn(move || {
        let _ = tx.send(Update::Account(host.account()));
        ctx.request_repaint();
    });
    if started.is_err() {
        a.account_read = AccountRead::Failed;
    }
}

/// Read the model list once, when the settings first show it.
fn request_models(a: &mut Assistant, ctx: &egui::Context) {
    let Some(host) = a.host.clone() else { return };
    if a.settings.models_requested || !host.has_key() {
        return;
    }
    a.settings.models_requested = true;
    let (tx, ctx) = (a.updates_tx.clone(), ctx.clone());
    if let Err(e) = spawn(move || {
        let _ = tx.send(Update::Models(host.models()));
        ctx.request_repaint();
    }) {
        a.settings.models = Some(Err(e));
    }
}

/// The folders a tool request is confined to: none at all, except for the `file.*` commands, whose files the person
/// was asked about.
fn roots_of(req: &ControlRequest) -> Option<Arc<AutomationRoots>> {
    let asked = req.params.get("command").and_then(Value::as_str).is_some_and(|id| id.trim().starts_with("file."));
    (!asked).then(AutomationRoots::none)
}

/// Per frame: run the tools the agent asked for, and take in its progress.
pub fn tick(app: &mut WordApp, ctx: &egui::Context) {
    if let Some(mut tools) = app.assistant.tools.take() {
        // A request its sender gave up on was reported as failed: `next_request` skips it, since running it now
        // would change the document behind the model's back.
        while let Some(req) = tools.next_request() {
            // One turn is one undo step: from the second change on, the command joins the step
            // the turn's first change made.
            match app.assistant.turn_undo_depth {
                Some(start) if app.session.undo_depth() > start => app.session.join_next_undo(),
                Some(_) => {}
                None => app.assistant.turn_undo_depth = Some(app.session.undo_depth()),
            }
            let answer = match confine(roots_of(&req).as_ref(), || crate::control::handle(app, ctx, &req)) {
                Reply::Done(v) => v,
                _ => result_reply(Err("this command is not available to the assistant".into())),
            };
            let _ = req.reply.send(answer);
            ctx.request_repaint();
        }
        app.assistant.tools = Some(tools);
    }
    let Some(rx) = app.assistant.updates_rx.take() else { return };
    let registry = app.session.registry.clone();
    while let Ok(u) = rx.try_recv() {
        if update(&mut app.assistant, u, &registry) {
            // The turn's typing is over: what the user types next is a new undo step.
            app.session.close_typing();
            app.assistant.turn_undo_depth = None;
        }
    }
    app.assistant.updates_rx = Some(rx);
}

/// Take in one update. True when a turn just ended. `registry` words the status line.
fn update(a: &mut Assistant, u: Update, registry: &wordcraft_engine::Registry) -> bool {
    match u {
        Update::Connected(Ok(account)) => {
            a.busy = false;
            a.activity = None;
            a.push(Role::Assistant, crate::i18n::fmt(tl!("Connected to account {conto}."), &[("conto", &account.conto_id)]));
            if let Some(host) = &a.host {
                host.event(&AssistantEvent::KeyRegistered { conto_id: account.conto_id.clone() });
            }
            a.balance = account.remaining_usd;
            a.account = Some(account);
            a.push(Role::Assistant, tl!("What shall we write?"));
            a.focus_input = true;
        }
        Update::Connected(Err(e)) => {
            a.busy = false;
            a.activity = None;
            a.push(Role::Error, tl!(&e).to_string());
        }
        Update::KeyChanged(Ok(account)) => {
            a.settings.busy = false;
            if let Some(host) = &a.host {
                host.event(&AssistantEvent::KeyChanged { conto_id: account.conto_id.clone() });
            }
            let text = crate::i18n::fmt(tl!("The account key was changed: now connected to account {conto}."), &[("conto", &account.conto_id)]);
            a.settings.result = Some(Ok(text.clone()));
            a.push(Role::Notice, text);
            // The conversation's endpoint holds the old key: the next turn starts with the new one.
            a.conversation = None;
            // A turn that started meanwhile has it on its worker thread.
            a.drop_conversation_after_turn = a.busy;
            // Another account may offer other models.
            a.settings.models = None;
            a.settings.models_requested = false;
            a.balance = account.remaining_usd;
            a.account = Some(account);
        }
        Update::KeyChanged(Err(e)) => {
            a.settings.busy = false;
            a.settings.result = Some(Err(tl!(&e).to_string()));
        }
        Update::Models(models) => {
            a.settings.models = Some(models.map(|list| list.into_iter().filter(|m| ModelInfo::is_chat(&m.id)).collect()));
        }
        Update::Account(Some(account)) => {
            a.account_read = AccountRead::NotAsked;
            // A key changed meanwhile brought its own account.
            if a.account.is_none() {
                a.balance = account.remaining_usd.or(a.balance);
                a.account = Some(account);
            }
        }
        Update::Account(None) => a.account_read = AccountRead::Failed,
        Update::Balance(balance) => {
            a.balance_busy = false;
            if let Some(b) = balance {
                a.balance = Some(b);
            }
        }
        Update::Text(t) => {
            a.streaming = None;
            a.push(Role::Assistant, t)
        }
        Update::StreamStart => a.streaming = Some(String::new()),
        Update::StreamText(t) => a.streaming.get_or_insert_with(String::new).push_str(&t),
        Update::Step { name, args } => {
            a.activity = Some(Activity { text: describe(registry, &name, &args), failed: false });
        }
        Update::StepFailed => {
            if let Some(s) = &mut a.activity {
                s.failed = true;
            }
        }
        Update::Declined { name } => a.push(Role::Notice, crate::i18n::fmt(tl!("Declined: {tool}"), &[("tool", &name)])),
        Update::Confirm { name, args, reply } => {
            // A new question replaces an unanswered one, which counts as declined.
            if let Some((_, old)) = a.confirm.replace((confirm_text(registry, &name, &args), reply)) {
                let _ = old.send(false);
            }
        }
        Update::Consent { consent, reply } => {
            if let Some((_, old)) = a.confirm.replace((consent_text(&consent), reply)) {
                let _ = old.send(false);
            }
        }
        Update::Done { conversation, error, balance, stopped } => {
            a.busy = false;
            a.activity = None;
            a.streaming = None;
            a.conversation = if std::mem::take(&mut a.drop_conversation_after_turn) { None } else { conversation };
            // The language and the model may have changed while the turn ran.
            let language = a.language;
            a.set_language(language);
            if let (Some(m), Some(c)) = (a.model.clone(), &mut a.conversation) {
                c.agent.set_model(m);
            }
            if let Some(b) = balance {
                a.balance = Some(b);
            }
            if stopped {
                a.push(Role::Notice, tl!("The assistant ran out of steps for this turn and stopped; the document keeps what it did."));
            }
            if let Some(e) = error {
                a.push(Role::Error, tl!(&e).to_string());
            }
            if let Some((_, reply)) = a.confirm.take() {
                let _ = reply.send(false);
            }
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests;
