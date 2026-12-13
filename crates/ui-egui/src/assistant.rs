//! AI Assistant: a chat pane that edits the open document while the person keeps working.
//!
//! The conversation runs on a background thread that talks to the Claude API (Messages API over
//! HTTPS). The model never touches the document directly: each tool call it makes becomes a
//! [`ControlRequest`], the same request an MCP agent sends, which the window runs between frames
//! through [`crate::control::handle`]. So the assistant can do exactly what the automation
//! interface can do, every change goes through the command registry and the undo stack, and the
//! person can type, scroll and edit while the model is thinking.
//!
//! File commands run confined to the agent folders (File › Options › Agents), as they do for an
//! MCP agent; with none usable, nothing can be opened or saved by the assistant.
//!
//! It signs in to the Claude API with the browser through the Claude CLI (`ant auth login`, a
//! Claude Console account), or with an API key: `ANTHROPIC_API_KEY`, or one entered in the pane
//! and kept in `assistant.key` in the settings folder (readable by its owner only). See [`auth`].

mod attach;
mod auth;
mod markdown;

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender};

use craft::automation::control::{ControlRequest, Reply, expired_error};
use craft::behavior::IconId;
use craft::platform::open::DroppedFile;
use craft::ui::buttons::IconButton;
use craft::ui::contract::{Bind, Entry as Choice, Props as _, Show as _};
use craft::ui::pickers::{Select, SelectLook};
use craft::ui::primitives::IconSpec;
use egui::{Color32, Ui};
use serde_json::{Value as Json, json};
use wordcraft_engine::file_access::{AutomationRoots, confine};

use crate::WordApp;
use auth::{Credential, Login};

/// Default model; the pane's picker lets the person pick another one.
pub const DEFAULT_MODEL: &str = "claude-opus-5-5";

const KEY_FILE: &str = "assistant.key";
const MODEL_FILE: &str = "assistant.model";
const EFFORT_FILE: &str = "assistant.effort";

/// The models the picker offers: id and name.
const MODELS: &[(&str, &str)] =
    &[("claude-opus-5-5", "Opus 5.5"), ("claude-sonnet-5-5", "Sonnet 5.5"), ("claude-haiku-5-5", "Haiku 5.5"), ("claude-fable-5-2", "Fable 5.2")];
/// How hard the model thinks: quicker and cheaper at the start, more thorough at the end.
const EFFORTS: &[(&str, &str)] = &[("low", "Low"), ("medium", "Medium"), ("high", "High"), ("xhigh", "Extra high"), ("max", "Max")];
const DEFAULT_EFFORT: &str = "medium";

/// The control methods the assistant's tools stand for; any other method is refused.
const METHODS: &[&str] = &["engine.execute", "engine.commands", "document.inspect"];

/// Commands the assistant may not run: they quit, close the document, answer the person's Save
/// prompt, change the system or the next launch, or close the assistant's own pane. Macros too:
/// their steps run inside the engine, past this list.
const REFUSED_COMMANDS: &[&str] =
    &["ui.quit", "file.close", "ui.saveChanges", "ui.recoveryDiscard", "ui.makeDefaultApp", "ui.displayServer", "ui.assistant", "tools.macros"];

/// Largest request the assistant sends, in bytes of JSON: the conversation with its attachments.
/// Above it the message isn't sent, and its files stay attached so some can be taken off.
const MAX_REQUEST: usize = 30 * 1024 * 1024;

/// One line of the visible conversation.
#[derive(Clone, Debug)]
pub enum Entry {
    User(String),
    Assistant(String),
    /// A command the assistant ran: a short label and whether it worked.
    Action {
        label: String,
        ok: bool,
    },
    Notice(String),
    /// Files the person attached to their next message.
    Files(Vec<String>),
}

/// What the worker thread reports to the window.
enum Event {
    Text(String),
    Action {
        label: String,
        ok: bool,
    },
    /// The turn ended; the conversation as the API must see it next time.
    Finished {
        history: Vec<Json>,
        error: Option<String>,
        /// The browser sign-in no longer works: the pane offers to sign in again.
        signed_out: bool,
    },
}

/// A turn in progress.
struct Job {
    requests: Receiver<ControlRequest>,
    events: Receiver<Event>,
    stop: Arc<AtomicBool>,
    /// The document the turn works on: the active one when it started, or one the assistant itself
    /// switched to. Its requests go there even when the person switches windows meanwhile.
    origin: Option<u64>,
}

/// The pane's state: whether it is open, the conversation, the turn running and how it signs in.
#[derive(Default)]
pub struct Assistant {
    /// The pane is showing (`ui.assistant`).
    pub open: bool,
    pub transcript: Vec<Entry>,
    /// The conversation in API form (user, assistant and tool-result messages).
    history: Vec<Json>,
    pub draft: String,
    key_draft: String,
    pub model: String,
    settings_dir: Option<PathBuf>,
    job: Option<Job>,
    /// Scroll the pane to its end at the next paint.
    stick_to_bottom: bool,
    /// The message field takes the keyboard at the next paint.
    focus_draft: bool,
    /// The API key saved from the pane, read once.
    saved_key: Option<String>,
    /// The Claude CLI when it has a usable browser sign-in.
    profile: Option<PathBuf>,
    /// Whether the sign-in was looked for since the pane opened or a sign-in ended.
    checked: bool,
    check: Option<Receiver<Option<PathBuf>>>,
    login: Option<Receiver<Login>>,
    login_url: Option<String>,
    /// Why the last sign-in or key change didn't work.
    auth_error: Option<String>,
    pub effort: String,
    /// The message box's height at the last paint: the conversation takes the rest of the pane.
    composer_height: f32,
    /// Files attached to the next message.
    pending: Vec<attach::Attachment>,
    /// Whether files dragged over the window were over the pane, at the last paint while they
    /// were: a drop there attaches them.
    drop_over: Option<bool>,
}

impl Assistant {
    /// Where the key, model and effort choices are kept (the app's settings folder).
    pub fn set_settings_dir(&mut self, dir: Option<PathBuf>) {
        self.settings_dir = dir;
        if let Some(m) = self.read_setting(MODEL_FILE) {
            self.model = m;
        }
        self.saved_key = self.read_setting(KEY_FILE);
        if let Some(e) = self.read_setting(EFFORT_FILE) {
            self.effort = e;
        }
    }

    pub fn busy(&self) -> bool {
        self.job.is_some()
    }

    fn model(&self) -> String {
        if self.model.trim().is_empty() { DEFAULT_MODEL.to_string() } else { self.model.trim().to_string() }
    }

    fn read_setting(&self, name: &str) -> Option<String> {
        let path = self.settings_dir.as_ref()?.join(name);
        let s = std::fs::read_to_string(path).ok()?;
        let s = s.trim();
        (!s.is_empty()).then(|| s.to_string())
    }

    /// What requests authenticate with, in [`auth`]'s order.
    fn credential(&self) -> Option<Credential> {
        let env = |k: &str| std::env::var(k).ok().filter(|v| !v.trim().is_empty());
        env("ANTHROPIC_API_KEY")
            .map(Credential::Key)
            .or_else(|| env("ANTHROPIC_AUTH_TOKEN").map(Credential::Token))
            .or_else(|| self.saved_key.clone().map(Credential::Key))
            .or_else(|| self.profile.clone().map(Credential::Profile))
    }

    fn save_key(&mut self, key: &str) -> Result<(), String> {
        let dir = self
            .settings_dir
            .clone()
            .ok_or_else(|| tl!("There is no settings folder to keep the key in; set ANTHROPIC_API_KEY instead.").to_owned())?;
        write_private(&dir.join(KEY_FILE), key.trim())
            .map_err(|e| crate::i18n::fmt(tl!("Couldn't save the key: {error}"), &[("error", &e.to_string())]))?;
        self.saved_key = Some(key.trim().to_string());
        Ok(())
    }

    /// Removes the saved key; when the file can't be removed the key stays, so the next launch
    /// doesn't bring back a key the pane said was gone.
    fn forget_key(&mut self) -> Result<(), String> {
        if let Some(dir) = &self.settings_dir {
            match std::fs::remove_file(dir.join(KEY_FILE)) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                    return Err(crate::i18n::fmt(tl!("Couldn't remove the saved key: {error}"), &[("error", &e.to_string())]));
                }
                _ => {}
            }
        }
        self.saved_key = None;
        self.checked = false;
        Ok(())
    }

    /// Looks for the CLI's sign-in off the UI thread, once until something changes.
    fn check_sign_in(&mut self) {
        if !self.checked && self.check.is_none() && self.login.is_none() {
            self.checked = true;
            self.check = Some(auth::check());
        }
    }

    /// Takes in the sign-in check and the browser sign-in's progress.
    fn poll_auth(&mut self) {
        use std::sync::mpsc::TryRecvError;
        if let Some(rx) = &self.check {
            match rx.try_recv() {
                Ok(found) => {
                    self.profile = found;
                    self.check = None;
                }
                // The check's thread didn't start or stopped without an answer: no sign-in found.
                Err(TryRecvError::Disconnected) => self.check = None,
                Err(TryRecvError::Empty) => {}
            }
        }
        let mut done = None;
        if let Some(rx) = &self.login {
            loop {
                match rx.try_recv() {
                    Ok(Login::Url(url)) => {
                        if self.login_url.is_none() {
                            self.auth_error = auth::open_in_browser(&url).err();
                        }
                        self.login_url = Some(url);
                    }
                    Ok(Login::Done(r)) => done = Some(r),
                    // The sign-in's thread didn't start or stopped without saying how it ended.
                    Err(TryRecvError::Disconnected) => {
                        if done.is_none() {
                            done = Some(Err(tl!("The browser sign-in stopped before it finished; try again.").to_owned()));
                        }
                        break;
                    }
                    Err(TryRecvError::Empty) => break,
                }
            }
        }
        if let Some(r) = done {
            self.login = None;
            self.login_url = None;
            self.auth_error = r.err();
            self.checked = false;
            self.check_sign_in();
        }
    }

    fn start_login(&mut self, ctx: &egui::Context) {
        self.auth_error = None;
        match auth::find_ant() {
            Some(ant) => self.login = Some(auth::login(&ant, ctx)),
            None => self.auth_error = Some(tl!("The Claude CLI (ant) isn't installed.").to_owned()),
        }
    }

    /// Whether the assistant can answer now: signed in, or with an API key.
    fn ready(&self) -> bool {
        self.credential().is_some()
    }

    fn effort(&self) -> String {
        if EFFORTS.iter().any(|(id, _)| *id == self.effort) { self.effort.clone() } else { DEFAULT_EFFORT.to_string() }
    }

    /// Keeps the model and effort chosen in the pickers.
    fn save_choices(&self) {
        if let Some(dir) = &self.settings_dir {
            let _ = std::fs::create_dir_all(dir);
            let _ = std::fs::write(dir.join(MODEL_FILE), self.model());
            let _ = std::fs::write(dir.join(EFFORT_FILE), self.effort());
        }
    }

    /// Shows the person's message, and the files that go with it, in the conversation.
    fn push_message(&mut self, text: &str, files: Vec<String>) {
        if !files.is_empty() {
            self.transcript.push(Entry::Files(files));
        }
        if !text.is_empty() {
            self.transcript.push(Entry::User(text.to_string()));
        }
    }

    /// Attaches files to the next message; a file that can't be attached says why.
    pub fn attach_paths(&mut self, paths: &[std::path::PathBuf]) {
        for p in paths {
            match attach::load(p) {
                Ok(a) => self.pending.push(a),
                Err(e) => self.transcript.push(Entry::Notice(e)),
            }
        }
        self.stick_to_bottom = true;
    }

    /// Starts a turn with the person's message and the files attached in the pane. When it can't
    /// start, the files stay attached and the reason is shown; the error says why.
    /// `origin` is the window or document the turn works on: the one in front when it starts.
    pub fn send(&mut self, ctx: &egui::Context, text: String, origin: Option<u64>) -> Result<(), String> {
        let text = text.trim().to_string();
        if (text.is_empty() && self.pending.is_empty()) || self.busy() {
            return Err("Nothing to send.".into());
        }
        let files = std::mem::take(&mut self.pending);
        let started = self.start_turn(ctx, &text, &files, origin);
        if let Err(e) = &started {
            self.pending = files;
            self.transcript.push(Entry::Notice(e.clone()));
            self.stick_to_bottom = true;
        }
        started
    }

    /// Starts a turn with `text` and `files`. The message joins the conversation only once its
    /// thread runs; otherwise nothing changes and the error says why.
    fn start_turn(&mut self, ctx: &egui::Context, text: &str, files: &[attach::Attachment], origin: Option<u64>) -> Result<(), String> {
        if self.busy() {
            return Err(tl!("The assistant is still answering the last message.").to_owned());
        }
        let credential = self.credential().ok_or_else(|| tl!("Sign in first.").to_owned())?;
        let mut history = self.history.clone();
        push_user_content(&mut history, text, files.iter().map(attach::Attachment::block).collect());
        let size = serde_json::to_string(&history).map_or(0, |s| s.len());
        if size > MAX_REQUEST {
            let mb = |n: usize| (n / (1024 * 1024)).to_string();
            return Err(crate::i18n::fmt(
                tl!(
                    "This message is too large to send ({size} MB with the conversation; the limit is {limit} MB). Take some files off, or start a new chat."
                ),
                &[("size", &mb(size)), ("limit", &mb(MAX_REQUEST))],
            ));
        }
        let (req_tx, req_rx) = std::sync::mpsc::channel();
        let (ev_tx, ev_rx) = std::sync::mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let lang = crate::i18n::current();
        let window = Window { requests: req_tx, events: ev_tx, ctx: ctx.clone() };
        spawn(Worker {
            credential,
            model: self.model(),
            effort: self.effort(),
            lang,
            history: history.clone(),
            window,
            stop: stop.clone(),
            signed_out: false,
        })?;
        self.history = history;
        self.push_message(text, files.iter().map(|f| f.name.clone()).collect());
        self.job = Some(Job { requests: req_rx, events: ev_rx, stop, origin });
        self.stick_to_bottom = true;
        Ok(())
    }

    pub fn stop(&mut self) {
        if let Some(job) = &self.job {
            job.stop.store(true, Ordering::SeqCst);
        }
    }

    pub fn clear(&mut self) {
        if self.busy() {
            return;
        }
        self.transcript.clear();
        self.history.clear();
        // The files belong to the chat that ends; the draft stays, it may be the next question.
        self.pending.clear();
    }
}

/// Sends a message from the pane. A message that can't start is said as well as shown, since
/// focus stays in the message box: whether it started.
fn send_now(app: &mut WordApp, ctx: &egui::Context, text: String) -> bool {
    let shown = app.assistant.transcript.len();
    match app.assistant.send(ctx, text, Some(app.session.document_id())) {
        Ok(()) => true,
        Err(e) => {
            if app.assistant.transcript.len() > shown {
                crate::announce::say(app, e);
            }
            false
        }
    }
}

/// `ui.assistant {"value"?: bool}`: shows or hides the AI Assistant pane; no value toggles it.
pub(crate) fn command(app: &mut WordApp, p: &Json) -> Json {
    let open = p.get("value").and_then(Json::as_bool).unwrap_or(!app.assistant.open);
    if open && !app.assistant.open {
        app.assistant.focus_draft = true;
        app.assistant.stick_to_bottom = true;
    }
    app.assistant.open = open;
    json!({"assistant": open})
}

/// Runs the assistant's pending tool calls and takes in what its thread reported. Called once per
/// frame from the app's logic pass, right after the control channel's requests.
pub fn poll(app: &mut WordApp, ctx: &egui::Context) {
    app.assistant.poll_auth();
    let Some(mut job) = app.assistant.job.take() else { return };
    if job.origin.is_none() {
        job.origin = Some(app.session.document_id());
    }
    // As for the control channel: a request run before the fonts are warm would see a layout with
    // no usable atlas.
    if app.fonts_frames >= 2 {
        while let Ok(req) = job.requests.try_recv() {
            if !req.dispatch.start() {
                continue;
            }
            // Stop was pressed after the thread asked: the request is answered, not run.
            if job.stop.load(Ordering::SeqCst) {
                let _ = req.reply.send(json!({"ok": false, "error": "Not run: the person stopped the assistant."}));
                continue;
            }
            let before = app.session.document_id();
            let reply = run_request(app, ctx, &req, job.origin);
            // A document the request itself switched to (a new or opened one, or one it brought
            // to the front, even the one the person already looks at) is where the turn goes on.
            let after = app.session.document_id();
            if after != before || (switches_document(&req) && reply.get("ok") == Some(&Json::Bool(true))) {
                job.origin = Some(after);
            }
            let _ = req.reply.send(reply);
        }
    } else {
        ctx.request_repaint_after(std::time::Duration::from_millis(16));
    }
    let mut finished = false;
    loop {
        let ev = match job.events.try_recv() {
            Ok(ev) => ev,
            Err(std::sync::mpsc::TryRecvError::Empty) => break,
            // The thread ended without reporting (it panicked): the turn is over, the conversation
            // stays as it was before it.
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                if !finished {
                    let notice = tl!("The assistant stopped unexpectedly; ask again.").to_owned();
                    crate::announce::say(app, notice.clone());
                    app.assistant.transcript.push(Entry::Notice(notice));
                    finished = true;
                }
                break;
            }
        };
        match ev {
            Event::Text(t) => {
                // Read out away from the focus, which stays where the person works.
                crate::announce::say(app, t.clone());
                app.assistant.transcript.push(Entry::Assistant(t));
            }
            Event::Action { label, ok } => app.assistant.transcript.push(Entry::Action { label, ok }),
            Event::Finished { history, error, signed_out } => {
                app.assistant.history = history;
                if let Some(e) = error {
                    crate::announce::say(app, e.clone());
                    app.assistant.transcript.push(Entry::Notice(e));
                }
                if signed_out {
                    // The pane shows the sign-in form again; the conversation stays. The sign-in is
                    // not looked for again until the person signs in: the CLI may still hand out
                    // the token the API just refused.
                    app.assistant.profile = None;
                    app.assistant.checked = true;
                }
                finished = true;
            }
        }
        app.assistant.stick_to_bottom = true;
    }
    if !finished {
        app.assistant.job = Some(job);
    }
}

/// One tool call from the model, run like an agent's request: confined to the agent folders,
/// only the methods the tools stand for, the refused commands refused, and only replies the
/// window gives at once.
/// Whether a request is a command that opens a document or brings one to the front: the turn
/// goes on there.
fn switches_document(req: &ControlRequest) -> bool {
    if req.method != "engine.execute" {
        return false;
    }
    match req.params.get("command").and_then(Json::as_str) {
        Some("file.new" | "file.open" | "file.newFromTemplate" | "view.newWindow") => true,
        // Only with an `id` does it bring a document to the front; without one it lists them.
        Some("view.switchWindows") => req.params.get("params").and_then(|p| p.get("id")).is_some_and(|id| !id.is_null()),
        _ => false,
    }
}

fn run_request(app: &mut WordApp, ctx: &egui::Context, req: &ControlRequest, origin: Option<u64>) -> Json {
    let refuse = |error: String| json!({"ok": false, "error": error});
    if !METHODS.contains(&req.method.as_str()) {
        return refuse(crate::i18n::fmt(tl!("The assistant may not use `{method}`."), &[("method", &req.method)]));
    }
    if req.method == "engine.execute"
        && let Some(id) = req.params.get("command").and_then(Json::as_str)
        && REFUSED_COMMANDS.contains(&id)
    {
        return refuse(crate::i18n::fmt(tl!("The assistant may not run `{command}`."), &[("command", id)]));
    }
    // Reads and edits go to the turn's document, not whichever the person looks at now; a closed
    // one is an error, never another document.
    // A command that opens or brings a document to the front runs in the window, as the person's
    // would: addressed to a background document, the window would go back to the one it shows.
    let mut addressed;
    let req = match origin {
        Some(doc) if req.method != "engine.commands" && !switches_document(req) => {
            let mut params = req.params.clone();
            if let Some(o) = params.as_object_mut() {
                o.insert("doc".into(), json!(doc));
            }
            addressed = ControlRequest::new(req.method.clone(), params).0;
            addressed.dispatch = req.dispatch.clone();
            &addressed
        }
        _ => req,
    };
    let roots = assistant_roots(app);
    match confine(Some(&roots), || crate::control::handle(app, ctx, req)) {
        Reply::Done(v) => v,
        _ => refuse(
            tl!("The window answers this request later (input, a background job, a screenshot or the access tree), which the assistant can't wait for; anything it started goes on.")
                .to_owned(),
        ),
    }
}

/// The folders the assistant's file commands may use: the agent folders of File › Options ›
/// Agents.
#[cfg(not(target_arch = "wasm32"))]
fn assistant_roots(app: &WordApp) -> Arc<AutomationRoots> {
    app.agent_folders()
}

/// The browser build has no folders to give.
#[cfg(target_arch = "wasm32")]
fn assistant_roots(_app: &WordApp) -> Arc<AutomationRoots> {
    AutomationRoots::none()
}

/// Adds the person's message, after its attachments, to the conversation as a user turn; after
/// tool results it joins that user message, so the conversation keeps alternating roles.
fn push_user_content(history: &mut Vec<Json>, text: &str, mut blocks: Vec<Json>) {
    if !text.is_empty() {
        blocks.push(json!({"type": "text", "text": text}));
    }
    if let Some(last) = history.last_mut()
        && last["role"] == "user"
        && let Some(content) = last["content"].as_array_mut()
    {
        content.extend(blocks);
        return;
    }
    history.push(json!({"role": "user", "content": blocks}));
}

// ---------------------------------------------------------------------------------------------
// The pane
// ---------------------------------------------------------------------------------------------

/// Prompts offered on an empty conversation; a click sends one.
const SUGGESTIONS: &[&str] = &["Summarize this document", "Fix spelling and grammar", "Add a title and headings", "Make the tone more formal"];

/// The pane's colours, from the theme, in the roles the pane gives them.
struct Ink {
    text: Color32,
    dim: Color32,
    disabled: Color32,
    /// Accent strokes and fills: the drop target, a hovered suggestion, the send button.
    accent: Color32,
    on_accent: Color32,
    /// Accent-coloured text: links in a reply, the drop target's words.
    link: Color32,
    /// The person's bubbles and the attached files.
    soft: Color32,
    window: Color32,
    input_bg: Color32,
    input_border: Color32,
    hover: Color32,
    menu_bg: Color32,
    separator: Color32,
    danger: Color32,
    warn_bg: Color32,
    warn_border: Color32,
}

impl Ink {
    fn of(ui: &Ui) -> Self {
        let env = craft::ui::runtime::env::Env::of(ui);
        let c = &env.tokens.color;
        let k = craft::ui::style::rgba_color;
        Ink {
            text: k(c.text.normal),
            dim: k(c.text.muted),
            disabled: k(c.text.disabled),
            accent: k(c.accent.solid),
            on_accent: k(c.text.on_accent),
            link: k(c.accent.text),
            soft: k(c.accent.soft),
            window: k(c.surface.background),
            input_bg: k(c.surface.sunken),
            input_border: k(c.line.control_edge),
            hover: k(c.state.hover),
            menu_bg: k(c.surface.raised),
            separator: k(c.line.divider),
            danger: k(c.status.bad.fg),
            warn_bg: k(c.status.warn.bg),
            warn_border: k(c.status.warn.border),
        }
    }
}

/// The pane's semibold face at `size`: headings, the drop target's words and bold in a reply.
fn bold(size: f32) -> egui::FontId {
    egui::FontId::new(size, egui::FontFamily::Name(craft::ui::fonts::SEMIBOLD.into()))
}

/// The pane's body (the pane area draws its frame and title bar; the body scrolls its own
/// conversation): the conversation as bubbles, the person's on the right, and a rounded message box
/// with a send button at the bottom, which keeps its place.
pub fn pane(app: &mut WordApp, ui: &mut Ui) {
    let ink = Ink::of(ui);
    let ctx = ui.ctx().clone();
    if cfg!(target_arch = "wasm32") {
        text(ui, tl!("The AI Assistant is available in the desktop app."));
        return;
    }
    if !app.assistant.ready() {
        // The setup screens scroll too, so a short window never cuts them off.
        egui::ScrollArea::vertical().id_salt("assistant-setup").auto_shrink([false, true]).show(ui, |ui| {
            app.assistant.check_sign_in();
            sign_in_form(app, ui, &ink);
        });
        return;
    }
    let area = ui.available_rect_before_wrap();
    if ctx.input(|i| !i.raw.hovered_files.is_empty()) {
        // Only a drag seen over the pane is for it: with no pointer position, the files open.
        app.assistant.drop_over = Some(ctx.input(|i| i.pointer.latest_pos()).is_some_and(|p| area.contains(p)));
        if app.assistant.drop_over == Some(true) {
            ui.painter().rect_stroke(area, 10.0, egui::Stroke::new(2.0, ink.accent), egui::StrokeKind::Inside);
            ui.painter().text(area.center(), egui::Align2::CENTER_CENTER, tl!("Drop files to attach them"), bold(BODY_SIZE), ink.link);
        }
    }
    let composer_height = if app.assistant.composer_height > 0.0 { app.assistant.composer_height } else { 96.0 };
    let transcript_height = (ui.available_height() - composer_height - 8.0).max(60.0);
    let stick = std::mem::take(&mut app.assistant.stick_to_bottom);
    let mut suggestion = None;
    // A solid scroll bar, drawn all the time beside the conversation (the theme's bars only show on hover).
    ui.style_mut().spacing.scroll = egui::style::ScrollStyle::solid();
    egui::ScrollArea::vertical()
        .id_salt("assistant-transcript")
        .max_height(transcript_height)
        .auto_shrink([false, false])
        .stick_to_bottom(true)
        // Always shown, so a long conversation plainly has more above.
        .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysVisible)
        .show(ui, |ui| {
            if app.assistant.transcript.is_empty() {
                suggestion = welcome(ui, &ink);
            }
            for (i, e) in app.assistant.transcript.iter().enumerate() {
                // Each entry its own id scope, so the tables of two replies keep their own state.
                ui.push_id(i, |ui| entry(ui, &ink, e));
                ui.add_space(6.0);
            }
            if app.assistant.busy() {
                ui.horizontal(|ui| {
                    spark(ui, 16.0);
                    ui.spinner();
                    text(ui, egui::RichText::new(tl!("Working on it…")).color(ink.dim));
                });
            }
            if stick {
                ui.scroll_to_cursor(Some(egui::Align::BOTTOM));
            }
        });
    if let Some(text) = suggestion {
        // Why it didn't start is shown in the conversation, and said.
        send_now(app, &ctx, text);
    }
    ui.add_space(6.0);
    composer(app, ui, &ink, &ctx);
}

/// Whether `ui` is the layout that shows: the pane area also lays a body out to measure it, in the
/// same pass and scope, where an interactive widget would take the shown one's id.
fn live(ui: &Ui) -> bool {
    ui.is_visible() && !ui.is_sizing_pass()
}

/// A label; its text can be selected only in the layout that shows ([`live`]).
fn text(ui: &mut Ui, text: impl Into<egui::WidgetText>) {
    let selectable = live(ui);
    ui.add(egui::Label::new(text).selectable(selectable));
}

/// The assistant's mark, `size` points square: a large blue and a small violet four-pointed star
/// (the shapes of `icons/sparkle.svg`). Decoration: it has no name of its own.
fn spark(ui: &mut Ui, size: f32) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(size, size), egui::Sense::hover());
    let at = |x: f32, y: f32| rect.min + egui::vec2(x, y) * (size / 20.0);
    // A star of four concave sides, each a quadratic curve from one tip to the next around the
    // centre; star-shaped about its centre, so a fan from there fills it.
    let star = |cx: f32, cy: f32, r: f32, pull: f32, color: Color32| {
        let tips = [(cx, cy - r), (cx + r, cy), (cx, cy + r), (cx - r, cy)];
        let mut mesh = egui::Mesh::default();
        mesh.colored_vertex(at(cx, cy), color);
        let steps = 8;
        for i in 0..4 {
            let (a, b) = (tips[i], tips[(i + 1) % 4]);
            // The control point sits close to the centre, which makes the sides curve inward.
            let ctrl = (cx + (a.0 + b.0 - 2.0 * cx) * pull, cy + (a.1 + b.1 - 2.0 * cy) * pull);
            for s in 0..steps {
                let t = s as f32 / steps as f32;
                let u = 1.0 - t;
                let x = u * u * a.0 + 2.0 * u * t * ctrl.0 + t * t * b.0;
                let y = u * u * a.1 + 2.0 * u * t * ctrl.1 + t * t * b.1;
                mesh.colored_vertex(at(x, y), color);
            }
        }
        let ring = 4 * steps as u32;
        for i in 0..ring {
            mesh.add_triangle(0, 1 + i, 1 + (i + 1) % ring);
        }
        ui.painter().add(egui::Shape::mesh(mesh));
    };
    star(8.0, 11.0, 7.0, 0.14, crate::icons::ART_SPARK_BLUE);
    star(15.0, 5.0, 3.5, 0.14, crate::icons::ART_SPARK_VIOLET);
}

/// The greeting and suggestion chips of an empty conversation; the chip picked, if any.
fn welcome(ui: &mut Ui, ink: &Ink) -> Option<String> {
    let mut picked = None;
    ui.add_space(16.0);
    ui.vertical_centered(|ui| {
        spark(ui, 40.0);
        ui.add_space(8.0);
        text(ui, egui::RichText::new(tl!("How can I help with this document?")).font(bold(16.0)).color(ink.text));
        text(ui, egui::RichText::new(tl!("Ask for a change and keep working: I edit the open document while you do.")).color(ink.dim));
        text(ui, egui::RichText::new(tl!("Attach pictures, PDFs or documents with + or by dropping them here.")).small().color(ink.dim));
    });
    ui.add_space(12.0);
    for s in SUGGESTIONS {
        let label = tl!(*s);
        let chip = egui::Frame::NONE
            .fill(ink.window)
            .stroke(egui::Stroke::new(1.0, ink.input_border))
            .corner_radius(12.0)
            .inner_margin(egui::Margin::symmetric(10, 7))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                text(ui, egui::RichText::new(label).color(ink.text));
            })
            .response
            .interact(if live(ui) { egui::Sense::click() } else { egui::Sense::hover() })
            .on_hover_cursor(egui::CursorIcon::PointingHand);
        chip.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, label));
        // Focus shows the same ring as the pointer, so the keyboard sees which chip it is on.
        if chip.hovered() || chip.has_focus() {
            ui.painter().rect_stroke(chip.rect, 12.0, egui::Stroke::new(1.0, ink.accent), egui::StrokeKind::Inside);
        }
        if chip.clicked() {
            // The model gets the English prompt only when the interface is English; otherwise what
            // the person saw.
            picked = Some(label.to_string());
        }
        ui.add_space(6.0);
    }
    picked
}

/// The rounded message box: the attached files, the text field with a round send (or stop) button
/// in its corner, and under them the + menu (attach files, new chat), the settings menu and the
/// model and effort pickers.
fn composer(app: &mut WordApp, ui: &mut Ui, ink: &Ink, ctx: &egui::Context) {
    let busy = app.assistant.busy();
    let field_id = egui::Id::unique("wordcraft_assistant_draft");
    // Enter sends: taken before the field sees it, so it never adds a line where the caret is.
    // Shift+Enter still reaches the field and adds one. Only the layout that shows takes it.
    let mut send = !busy
        && live(ui)
        && ui.memory(|m| m.has_focus(field_id))
        && ui.input_mut(|i| {
            let hit = i.modifiers.is_none() && i.key_pressed(egui::Key::Enter);
            if hit {
                i.consume_key(egui::Modifiers::NONE, egui::Key::Enter);
            }
            hit
        });
    let top = ui.cursor().top();
    egui::Frame::NONE
        .fill(ink.input_bg)
        .stroke(egui::Stroke::new(1.0, ink.input_border))
        .corner_radius(14.0)
        .inner_margin(egui::Margin::symmetric(10, 8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            attachment_chips(app, ui, ink);
            // The send button first, from the end, so the field takes exactly the width left. Top
            // aligned: a row aligned to the bottom would stretch down to the end of the pane.
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
                let can = busy || !app.assistant.draft.trim().is_empty() || !app.assistant.pending.is_empty();
                if send_button(ui, ink, busy, can) {
                    if busy {
                        app.assistant.stop();
                    } else {
                        send = true;
                    }
                }
                let width = ui.available_width();
                let live = live(ui);
                egui::ScrollArea::vertical().id_salt("assistant-draft").max_height(160.0).show(ui, |ui| {
                    ui.add_enabled(
                        !busy,
                        egui::TextEdit::multiline(&mut app.assistant.draft)
                            .id(field_id)
                            .interactive(live)
                            .hint_text(tl!("Ask anything about this document"))
                            .font(egui::FontId::proportional(BODY_SIZE))
                            .frame(egui::Frame::NONE)
                            .desired_rows(2)
                            .desired_width(width - 4.0),
                    )
                });
            });
            ui.horizontal_wrapped(|ui| {
                plus_menu(app, ui, busy);
                // The settings open from the theme's gear: the interface fonts have no ⚙.
                let settings = IconButton::new(IconSpec::svg(IconId::new("options"))).label(tl!("Assistant settings").to_owned()).show(ui);
                if live(ui) {
                    egui::Popup::menu(&settings.response).show(|ui| settings_menu(app, ui, ink));
                }
                pickers(app, ui, busy);
            });
        });
    let height = ui.cursor().top() - top;
    if live(ui) && (height - app.assistant.composer_height).abs() > 0.5 {
        app.assistant.composer_height = height;
        ctx.request_repaint();
    }
    if send {
        // The draft is cleared only once the message is on its way; otherwise it stays to retry.
        if send_now(app, ctx, app.assistant.draft.clone()) {
            app.assistant.draft.clear();
        }
        app.assistant.focus_draft = true;
    }
    if std::mem::take(&mut app.assistant.focus_draft) {
        ctx.memory_mut(|m| m.request_focus(field_id));
    }
}

/// The + button's menu: attach files (where the host has a file picker) and start a new chat. The
/// layout measured beside the shown one ([`live`]) gets a button of the same size and no menu.
fn plus_menu(app: &mut WordApp, ui: &mut Ui, busy: bool) {
    let plus = egui::RichText::new("+").size(16.0);
    if !live(ui) {
        ui.add_enabled(false, egui::Button::new(plus).frame(false));
        return;
    }
    let (mut attach, mut new_chat) = (false, false);
    let can_attach = app.services.pick_attachments.is_some();
    let menu = ui.menu_button(plus, |ui| {
        if can_attach && ui.button(tl!("Attach files…")).on_hover_text(tl!("Pictures, PDFs, documents or text files")).clicked() {
            attach = true;
            ui.close();
        }
        if ui.add_enabled(!busy, egui::Button::new(tl!("New chat"))).clicked() {
            new_chat = true;
            ui.close();
        }
    });
    menu.response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, tl!("Attach files or start a new chat")));
    menu.response.on_hover_text(tl!("Attach files, or start a new chat"));
    if attach && let Some(pick) = &app.services.pick_attachments {
        let paths = pick();
        app.assistant.attach_paths(&paths);
        app.assistant.focus_draft = true;
    }
    if new_chat {
        app.assistant.clear();
        app.assistant.focus_draft = true;
    }
}

/// The mark before an attached file's name: the theme's file icon (decoration: the name follows).
fn file_mark(ui: &mut Ui) {
    craft::ui::display::Icon::new(IconSpec::svg(crate::icons::id("file"))).show(ui);
}

/// The files attached to the next message, each with a button that takes it off.
fn attachment_chips(app: &mut WordApp, ui: &mut Ui, ink: &Ink) {
    if app.assistant.pending.is_empty() {
        return;
    }
    let mut remove = None;
    let live = live(ui);
    ui.horizontal_wrapped(|ui| {
        for (i, a) in app.assistant.pending.iter().enumerate() {
            egui::Frame::NONE.fill(ink.soft).corner_radius(8.0).inner_margin(egui::Margin::symmetric(6, 3)).show(ui, |ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                // The file's mark is the theme's file icon: the interface fonts have no 📎.
                file_mark(ui);
                ui.label(egui::RichText::new(&a.name).color(ink.text));
                let x = ui.add_enabled(live, egui::Button::new("×").small());
                let name = crate::i18n::fmt(tl!("Remove {name}"), &[("name", &a.name)]);
                x.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &name));
                if x.on_hover_text(tl!("Remove")).clicked() {
                    remove = Some(i);
                }
            });
        }
    });
    if let Some(i) = remove {
        app.assistant.pending.remove(i);
    }
    ui.add_space(4.0);
}

/// Files dropped on the window: while the assistant's pane is open and ready, those dropped on it
/// are attached to the next message; the others are given back, to open or insert as usual.
pub(crate) fn take_drops(app: &mut WordApp, files: Vec<DroppedFile>) -> Vec<DroppedFile> {
    // Only a drop the window saw dragged over the pane is attached. One it saw no drag for (some
    // platforms report none) may be meant for the page: it opens, as it did before the pane.
    let over = app.assistant.drop_over.take();
    if files.is_empty() || !app.assistant.open || !app.assistant.ready() || over != Some(true) {
        return files;
    }
    let (paths, rest): (Vec<DroppedFile>, Vec<DroppedFile>) = files.into_iter().partition(|f| f.path.is_some() || f.bytes.is_some());
    for f in &paths {
        match (&f.path, &f.bytes) {
            (Some(p), _) => app.assistant.attach_paths(std::slice::from_ref(p)),
            (None, Some(bytes)) => match attach::from_bytes(&f.name, bytes) {
                Ok(a) => app.assistant.pending.push(a),
                Err(e) => app.assistant.transcript.push(Entry::Notice(e)),
            },
            (None, None) => {}
        }
    }
    app.assistant.stick_to_bottom = true;
    rest
}

/// `assistant.ask {text, files?}` from a script or agent: opens the pane and sends the message, with
/// the files (each must be readable under the request's file confinement) attached.
pub fn ask(app: &mut WordApp, ctx: &egui::Context, p: &Json) -> Result<Json, String> {
    let text = p.get("text").and_then(Json::as_str).unwrap_or("").trim().to_string();
    let files: Vec<String> = p.get("files").and_then(Json::as_array).into_iter().flatten().filter_map(|f| f.as_str().map(str::to_string)).collect();
    if text.is_empty() && files.is_empty() {
        return Err("missing `text`".into());
    }
    command(app, &json!({"value": true}));
    let a = &mut app.assistant;
    if a.busy() {
        return Err("The assistant is still answering the last message.".into());
    }
    if !a.ready() {
        // The browser sign-in is looked for when the pane first shows; an ask before that starts
        // the look, and the next ask finds it.
        a.poll_auth();
        a.check_sign_in();
        if a.check.is_some() {
            return Err("The assistant is looking for the browser sign-in; ask again in a moment.".into());
        }
        if !a.ready() {
            return Err("The assistant isn't ready: open its pane and sign in first.".into());
        }
    }
    for f in &files {
        wordcraft_engine::file_access::check_read(f)?;
    }
    // This request's files only: none of the pane's attachments, and nothing kept if one fails.
    let attached = files.iter().map(|f| attach::load(std::path::Path::new(f))).collect::<Result<Vec<_>, _>>()?;
    a.start_turn(ctx, &text, &attached, Some(app.session.document_id()))?;
    Ok(json!({"sent": true}))
}

/// `assistant.inspect`: the conversation as the pane shows it, and whether a turn is running.
pub fn inspect(app: &WordApp) -> Json {
    let a = &app.assistant;
    let entries: Vec<Json> = a
        .transcript
        .iter()
        .map(|e| match e {
            Entry::User(t) => json!({"user": t}),
            Entry::Assistant(t) => json!({"assistant": t}),
            Entry::Action { label, ok } => json!({"action": label, "ok": ok}),
            Entry::Files(names) => json!({"files": names}),
            Entry::Notice(t) => json!({"notice": t}),
        })
        .collect();
    json!({"busy": a.busy(), "ready": a.ready(), "model": a.model(), "effort": a.effort(), "pending": a.pending.iter().map(|f| f.name.clone()).collect::<Vec<_>>(), "transcript": entries})
}

/// The model and effort pickers of the message box. craft's `Select`, not egui's combo box, which
/// this repository's lints refuse (its menu can't grow back while open).
fn pickers(app: &mut WordApp, ui: &mut Ui, busy: bool) {
    let a = &mut app.assistant;
    let model = a.model();
    let models: Vec<Choice<String>> = MODELS.iter().map(|(id, name)| Choice::new((*id).to_owned(), (*name).to_owned())).collect();
    let picked_model = Select::new(tl!("Model").to_owned(), Bind::given(model.clone()), &models)
        .look(SelectLook::Fitted)
        // A model id typed into an older version's settings shows as itself.
        .unlisted_label(model.clone())
        .tooltip(tl!("Model").to_owned())
        .enabled(!busy)
        .show(ui)
        .value()
        .cloned();
    let effort = a.effort();
    let efforts: Vec<Choice<String>> = EFFORTS.iter().map(|(id, name)| Choice::new((*id).to_owned(), tl!(*name).to_owned())).collect();
    let picked_effort = Select::new(tl!("Effort").to_owned(), Bind::given(effort.clone()), &efforts)
        .look(SelectLook::Fitted)
        .tooltip(tl!("Effort: how hard the model thinks. Higher is more thorough and slower.").to_owned())
        .enabled(!busy)
        .show(ui)
        .value()
        .cloned();
    let mut changed = false;
    if let Some(m) = picked_model.filter(|m| *m != model) {
        a.model = m;
        changed = true;
    }
    if let Some(e) = picked_effort.filter(|e| *e != effort) {
        a.effort = e;
        changed = true;
    }
    if changed {
        a.save_choices();
    }
}

/// The round button in the message box's corner: an arrowhead that sends, or while a turn runs a
/// square that stops it. Drawn, so every font stack shows it. Whether it was pressed.
fn send_button(ui: &mut Ui, ink: &Ink, busy: bool, enabled: bool) -> bool {
    let name = if busy { tl!("Stop") } else { tl!("Send (Enter)") };
    let sense = if enabled && live(ui) { egui::Sense::click() } else { egui::Sense::hover() };
    let (rect, response) = ui.allocate_exact_size(egui::vec2(28.0, 28.0), sense);
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, name));
    let fill = if enabled { ink.accent } else { ink.disabled };
    let p = ui.painter();
    p.circle_filled(rect.center(), 14.0, fill);
    if response.has_focus() {
        p.circle_stroke(rect.center(), 15.5, egui::Stroke::new(1.5, ink.text));
    }
    let c = rect.center();
    if busy {
        p.rect_filled(egui::Rect::from_center_size(c, egui::vec2(8.0, 8.0)), 0.0, ink.on_accent);
    } else {
        // An arrowhead pointing to the end, notched at its back: the message goes out.
        let pt = |x: f32, y: f32| c + egui::vec2(x, y);
        for half in [[pt(-5.0, -5.5), pt(5.5, 0.0), pt(-2.5, 0.0)], [pt(-2.5, 0.0), pt(5.5, 0.0), pt(-5.0, 5.5)]] {
            p.add(egui::Shape::convex_polygon(half.to_vec(), ink.on_accent, egui::Stroke::NONE));
        }
    }
    let response = response.on_hover_text(name);
    enabled && response.clicked()
}

/// The text size of the conversation and the message field.
const BODY_SIZE: f32 = 14.0;

/// How replies are drawn: the pane's fonts and the theme's colours.
fn look(ink: &Ink) -> markdown::Look {
    markdown::Look {
        body: egui::FontId::proportional(BODY_SIZE),
        bold: bold(BODY_SIZE),
        mono: egui::FontId::monospace(BODY_SIZE - 1.0),
        text: ink.text,
        dim: ink.dim,
        link: ink.link,
        code_bg: ink.hover,
    }
}

/// A wrapped label of the conversation at `size`, which can be selected and copied in the layout
/// that shows ([`live`]).
fn said(ui: &mut Ui, s: &str, size: f32, color: Color32) {
    let selectable = live(ui);
    ui.add(egui::Label::new(egui::RichText::new(s).size(size).color(color)).wrap().selectable(selectable));
}

/// One entry of the conversation; everything wraps to the pane's width.
fn entry(ui: &mut Ui, ink: &Ink, e: &Entry) {
    let width = ui.available_width();
    match e {
        Entry::User(s) => {
            ui.with_layout(egui::Layout::top_down(egui::Align::Max), |ui| {
                egui::Frame::NONE
                    .fill(ink.soft)
                    .corner_radius(egui::CornerRadius { nw: 14, ne: 4, sw: 14, se: 14 })
                    .inner_margin(egui::Margin::symmetric(12, 8))
                    .show(ui, |ui| {
                        ui.set_max_width(width * 0.85);
                        // The bubble sits on the right; its text still reads from the left.
                        ui.with_layout(egui::Layout::top_down(egui::Align::Min), |ui| {
                            said(ui, s, BODY_SIZE, ink.text);
                        });
                    });
            });
        }
        Entry::Assistant(s) => {
            ui.vertical(|ui| {
                ui.set_width(width);
                markdown::show(ui, s, &look(ink));
            });
        }
        Entry::Action { label, ok } => {
            // The mark and the word say whether it worked, not only the colour. ×: the interface
            // fonts have no ✕.
            let line = if *ok { format!("✓ {label}") } else { format!("× {} {label}", tl!("Failed:")) };
            said(ui, &line, BODY_SIZE - 1.5, if *ok { ink.dim } else { ink.danger });
        }
        Entry::Files(names) => {
            ui.with_layout(egui::Layout::top_down(egui::Align::Max), |ui| {
                for n in names {
                    egui::Frame::NONE
                        .fill(ink.menu_bg)
                        .stroke(egui::Stroke::new(1.0, ink.separator))
                        .corner_radius(8.0)
                        .inner_margin(egui::Margin::symmetric(8, 4))
                        .show(ui, |ui| {
                            ui.set_max_width(width * 0.85);
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 4.0;
                                file_mark(ui);
                                ui.add(egui::Label::new(egui::RichText::new(n).size(BODY_SIZE - 1.0).color(ink.text)).truncate());
                            });
                        });
                }
            });
        }
        Entry::Notice(s) => {
            egui::Frame::NONE.fill(ink.warn_bg).stroke(egui::Stroke::new(1.0, ink.warn_border)).corner_radius(8.0).inner_margin(8.0).show(ui, |ui| {
                ui.set_width(ui.available_width());
                said(ui, s, BODY_SIZE, ink.text);
            });
        }
    }
}

fn sign_in_form(app: &mut WordApp, ui: &mut Ui, ink: &Ink) {
    let a = &mut app.assistant;
    text(ui, tl!("The assistant uses the Claude API. Sign in with your Claude Console account in the browser, or use an API key."));
    text(
        ui,
        egui::RichText::new(tl!("API use is billed to the Console organization, separately from a Claude subscription.")).small().color(ink.dim),
    );
    ui.add_space(8.0);
    if a.check.is_some() {
        ui.horizontal(|ui| {
            ui.spinner();
            text(ui, tl!("Looking for a sign-in…"));
        });
    } else if a.login.is_some() {
        ui.horizontal(|ui| {
            ui.spinner();
            text(ui, tl!("Approve the sign-in in your browser…"));
        });
        if let Some(url) = a.login_url.clone() {
            sign_in_link(ui, ink, &url, &mut a.auth_error);
        }
    } else if auth::find_ant().is_some() {
        if live_button(ui, tl!("Sign in with browser")) {
            let ctx = ui.ctx().clone();
            a.start_login(&ctx);
        }
    } else {
        text(ui, tl!("To sign in with the browser, install the Claude CLI (ant), then open this pane again."));
        ui.hyperlink_to(tl!("How to install the Claude CLI"), auth::CLI_DOCS);
        if live_button(ui, tl!("Check again")) {
            a.checked = false;
        }
    }
    if let Some(e) = &a.auth_error {
        text(ui, egui::RichText::new(tl!(e.as_str())).color(ink.text));
    }
    ui.add_space(10.0);
    ui.separator();
    text(ui, tl!("Or use an API key (or set ANTHROPIC_API_KEY before starting the app):"));
    let live = live(ui);
    ui.add(egui::TextEdit::singleline(&mut a.key_draft).interactive(live).password(true).hint_text(tl!("API key")).desired_width(f32::INFINITY));
    if let Some(dir) = &a.settings_dir {
        let path = dir.join(KEY_FILE).display().to_string();
        text(ui, egui::RichText::new(crate::i18n::fmt(tl!("Kept in {path} (readable only by you)."), &[("path", &path)])).small().color(ink.dim));
    }
    if ui.add_enabled(live && !a.key_draft.trim().is_empty(), egui::Button::new(tl!("Save key"))).clicked() {
        let key = std::mem::take(&mut a.key_draft);
        a.auth_error = a.save_key(&key).err();
    }
}

/// A button of a setup screen; only the layout that shows ([`live`]) takes clicks. Whether it was
/// clicked.
fn live_button(ui: &mut Ui, label: &str) -> bool {
    let live = live(ui);
    ui.add_enabled(live, egui::Button::new(label)).clicked()
}

/// The settings menu: how the assistant is signed in to the Claude API, and the saved key.
fn settings_menu(app: &mut WordApp, ui: &mut Ui, ink: &Ink) {
    let a = &mut app.assistant;
    ui.label(egui::RichText::new(tl!("Claude API")).strong());
    if let Some(c) = a.credential() {
        ui.label(egui::RichText::new(tl!(c.describe())).small());
    }
    ui.label(egui::RichText::new(tl!("API use is billed to the Console organization.")).small().color(ink.dim));
    if a.saved_key.is_some() && ui.button(tl!("Forget the saved API key")).clicked() {
        if let Err(e) = a.forget_key() {
            a.transcript.push(Entry::Notice(e));
            a.stick_to_bottom = true;
        }
        ui.close();
    }
}

/// A sign-in page's link: a button that opens it again, and the link to copy.
fn sign_in_link(ui: &mut Ui, ink: &Ink, url: &str, error: &mut Option<String>) {
    if live_button(ui, tl!("Open the sign-in page again")) {
        *error = auth::open_in_browser(url).err();
    }
    text(ui, egui::RichText::new(tl!("Or copy this link into your browser:")).small().color(ink.dim));
    let mut shown = url.to_owned();
    ui.add(egui::TextEdit::singleline(&mut shown).desired_width(f32::INFINITY));
}

// ---------------------------------------------------------------------------------------------
// The worker thread: the tool-use loop against the Messages API
// ---------------------------------------------------------------------------------------------

struct Worker {
    credential: Credential,
    model: String,
    effort: String,
    /// The interface language, for what the thread reports to the person.
    lang: crate::i18n::Lang,
    history: Vec<Json>,
    window: Window,
    stop: Arc<AtomicBool>,
    /// The browser sign-in gave no token, or the API refused it.
    signed_out: bool,
}

/// The way back to the window from a thread: tool calls to run there, and what to show.
#[derive(Clone)]
struct Window {
    requests: Sender<ControlRequest>,
    events: Sender<Event>,
    ctx: egui::Context,
}

impl Window {
    fn emit(&self, ev: Event) {
        let _ = self.events.send(ev);
        self.ctx.request_repaint();
    }

    /// Runs one of the assistant's tools in the window, noting commands and failures in the
    /// conversation: the output, and whether it worked.
    fn run_tool(&self, name: &str, input: &Json) -> (String, bool) {
        match request_for(name, input) {
            Err(e) => (e, false),
            Ok((method, params, label)) => {
                let (out, ok) = self.call(&method, params);
                if name == "run_command" || !ok {
                    self.emit(Event::Action { label: if ok { label } else { format!("{label}: {}", first_line(&out)) }, ok });
                }
                (out, ok)
            }
        }
    }

    /// Sends one request to the window and waits for its reply.
    fn call(&self, method: &str, params: Json) -> (String, bool) {
        let (req, rx) = ControlRequest::new(method, params);
        let dispatch = req.dispatch.clone();
        if self.requests.send(req).is_err() {
            return ("The window closed.".into(), false);
        }
        self.ctx.request_repaint();
        let reply = match rx.recv_timeout(std::time::Duration::from_secs(60)) {
            Ok(v) => v,
            Err(_) => {
                // Not run yet: dropped, so it never runs late. Already running: its reply comes.
                let why = dispatch.give_up();
                if why == expired_error() {
                    return ("The window didn't answer in time (it may not be drawing); the command was not run.".into(), false);
                }
                match rx.recv() {
                    Ok(v) => v,
                    Err(_) => return ("The window closed.".into(), false),
                }
            }
        };
        let ok = reply["ok"].as_bool().unwrap_or(false);
        let out = if ok { reply["result"].to_string() } else { reply["error"].as_str().unwrap_or("failed").to_string() };
        (cap(out), ok)
    }
}

/// Runs the turn on its own thread. The browser build has none: the turn ends at once, with the
/// reason ([`post`]).
fn spawn(w: Worker) -> Result<(), String> {
    if cfg!(target_arch = "wasm32") {
        w.run();
        return Ok(());
    }
    std::thread::Builder::new()
        .name("assistant".into())
        .spawn(move || w.run())
        .map(|_| ())
        .map_err(|e| crate::i18n::fmt(tl!("Couldn't start the assistant: {error}"), &[("error", &e.to_string())]))
}

/// Longest tool result passed back to the model, in bytes; a larger one is cut with a note so the
/// model can ask for less.
const MAX_TOOL_RESULT: usize = 200_000;
/// Model turns in one exchange before the assistant stops and says so.
const MAX_STEPS: usize = 60;

const SYSTEM_PROMPT: &str = "You are the AI Assistant built into WordCraft, a word processor. You work on the document that is open in the window, through tools that run WordCraft's own commands. The person can keep editing the document while you work, so inspect the text you are about to change right before changing it, and don't overwrite what they did meanwhile unless they asked.

How to work:
- Use inspect_document to read the document: its blocks (paragraphs with their index, style and text; tables with their cells), headers and footers, sections, the current selection and the pages.
- Use list_commands with a search word to find the right command id and its parameters before running an unfamiliar command; run_command runs it.
- To write text: select.text {text, occurrence?} selects existing text, and text.insert {text} then types over the selection; with a caret it inserts there. caret.docEnd or caret.docStart moves the caret to an end first. text.insert with paragraphs: true makes each line its own paragraph in one undo step. edit.replaceAll {text, with} replaces every match. Positions (caret.set, select.range) are {\"story\": \"body\", \"path\": [blockIndex], \"off\": byteOffset}.
- Formatting commands such as format.bold, para.style {style} and para.alignCenter act on the selection, so select first.
- Every change goes on the undo stack: the person can undo it.
- If a command fails, read the error and try a different way; if something can't be done with the available commands, say so plainly instead of pretending it worked.
- Keep replies short. Answer in the language the person writes in.";

fn tools() -> Json {
    json!([
        {
            "name": "inspect_document",
            "description": "The open document: its blocks (paragraphs with index, style, text, runs and lists; tables with their cells), headers, footers and other parts, sections, the current selection and the pages. Set text to false to leave the paragraph text out of a long document.",
            "input_schema": {"type": "object", "properties": {"text": {"type": "boolean"}}, "additionalProperties": false}
        },
        {
            "name": "list_commands",
            "description": "WordCraft's commands: id, label, ribbon place, shortcut, parameter docs and whether it can run now. Always pass a search word (matched against id, label, place and parameters), e.g. \"insert\", \"style\", \"bold\", \"replace\", \"table.\".",
            "input_schema": {"type": "object", "properties": {"search": {"type": "string"}}, "required": ["search"], "additionalProperties": false}
        },
        {
            "name": "run_command",
            "description": "Runs one WordCraft command by id with its parameters (see list_commands), on the active document, and returns its result or error.",
            "input_schema": {"type": "object", "properties": {
                "command": {"type": "string", "description": "Command id, e.g. text.insert, select.text, edit.replaceAll, para.style, format.bold."},
                "params": {"type": "object", "description": "The command's parameters; {} for none."}
            }, "required": ["command"], "additionalProperties": false}
        }
    ])
}

/// The control request a tool call stands for, and a short label for the transcript.
fn request_for(name: &str, input: &Json) -> Result<(String, Json, String), String> {
    let s = |k: &str| input.get(k).and_then(Json::as_str).unwrap_or("").to_string();
    Ok(match name {
        "inspect_document" => {
            let text = input.get("text").and_then(Json::as_bool).unwrap_or(true);
            ("document.inspect".into(), json!({"text": text}), tl!("Read the document").to_owned())
        }
        "list_commands" => {
            let search = s("search");
            ("engine.commands".into(), json!({"search": search}), crate::i18n::fmt(tl!("Looked up commands: {search}"), &[("search", &search)]))
        }
        "run_command" => {
            let command = s("command");
            if command.is_empty() {
                return Err("missing `command`".into());
            }
            let params = input.get("params").cloned().filter(Json::is_object).unwrap_or_else(|| json!({}));
            let label = format!("{command} {}", compact(&params)).trim_end().to_string();
            ("engine.execute".into(), json!({"command": command, "params": params}), label)
        }
        other => return Err(format!("unknown tool `{other}`")),
    })
}

/// A one-line, shortened rendering of a command's parameters for the transcript.
fn compact(v: &Json) -> String {
    let s = v.to_string();
    if s == "{}" {
        return String::new();
    }
    if s.chars().count() > 80 { format!("{}…", s.chars().take(80).collect::<String>()) } else { s }
}

impl Worker {
    fn emit(&self, ev: Event) {
        self.window.emit(ev);
    }

    fn run(mut self) {
        // What the thread says to the person is in the interface language, bound per thread.
        crate::i18n::apply_language(self.lang);
        let error = self.converse().err();
        let history = std::mem::take(&mut self.history);
        self.emit(Event::Finished { history, error, signed_out: self.signed_out });
    }

    fn converse(&mut self) -> Result<(), String> {
        let base = std::env::var("ANTHROPIC_BASE_URL").unwrap_or_else(|_| "https://api.anthropic.com".into());
        let url = endpoint(&base)?;
        for _ in 0..MAX_STEPS {
            if self.stop.load(Ordering::SeqCst) {
                return Err(tl!("Stopped.").to_owned());
            }
            let mut body = json!({
                "model": self.model,
                "max_tokens": 16000,
                "system": SYSTEM_PROMPT,
                "tools": tools(),
                "thinking": {"type": "adaptive"},
                "output_config": {"effort": self.effort},
                "cache_control": {"type": "ephemeral"},
                "messages": self.history,
            });
            // On a safety decline, let the API retry the request on a suitable model.
            let fallbacks =
                matches!(self.model.as_str(), "claude-opus-5-5" | "claude-opus-5" | "claude-sonnet-5-5" | "claude-fable-5-1" | "claude-fable-5-2");
            if fallbacks {
                body["fallbacks"] = json!("default");
            }
            let beta = fallbacks.then_some("server-side-fallback-2026-07-01");
            let profile = matches!(self.credential, Credential::Profile(_));
            let auth = self.credential.header().map_err(|e| {
                self.signed_out = profile;
                tl!(e.as_str()).to_owned()
            })?;
            let (status, text) = post(&url, auth, beta, body.to_string())?;
            // A sign-in the API refuses has run out or been revoked: the pane offers to sign in again.
            self.signed_out = profile && status == 401;
            let status_text = status.to_string();
            let msg: Json = serde_json::from_str(&text)
                .map_err(|_| crate::i18n::fmt(tl!("The Claude API answered with HTTP {status}."), &[("status", &status_text)]))?;
            if status != 200 {
                let detail = msg["error"]["message"].as_str().unwrap_or("");
                return Err(match status {
                    401 => tl!("The Claude API refused the sign-in or key. Sign in again, or check the key.").to_owned(),
                    429 => crate::i18n::fmt(tl!("The Claude API is rate-limiting requests; try again shortly. {detail}"), &[("detail", detail)]),
                    _ => {
                        crate::i18n::fmt(tl!("The Claude API answered with HTTP {status}: {detail}"), &[("status", &status_text), ("detail", detail)])
                    }
                });
            }
            let content = msg["content"].as_array().cloned().unwrap_or_default();
            self.history.push(json!({"role": "assistant", "content": content}));
            for b in &content {
                if b["type"] == "text"
                    && let Some(t) = b["text"].as_str()
                    && !t.trim().is_empty()
                {
                    self.emit(Event::Text(t.trim().to_string()));
                }
            }
            match msg["stop_reason"].as_str().unwrap_or("") {
                "tool_use" => {
                    let results = self.run_tools(&content);
                    self.history.push(json!({"role": "user", "content": results}));
                }
                "pause_turn" => {}
                "refusal" => return Err(tl!("The model declined this request.").to_owned()),
                "max_tokens" => {
                    // A tool call cut off has no result to go with it, which the API refuses in the
                    // next request: that answer is left out of the conversation.
                    if content.iter().any(|b| b["type"] == "tool_use") {
                        self.history.pop();
                    }
                    return Err(tl!("The answer was cut off at the length limit.").to_owned());
                }
                _ => return Ok(()),
            }
        }
        Err(crate::i18n::fmt(tl!("Stopped after {steps} steps; ask again to continue."), &[("steps", &MAX_STEPS.to_string())]))
    }

    /// Runs every tool call of one model turn, in order, in the window; one result per call.
    fn run_tools(&self, content: &[Json]) -> Vec<Json> {
        let mut results = Vec::new();
        for b in content.iter().filter(|b| b["type"] == "tool_use") {
            let id = b["id"].clone();
            let name = b["name"].as_str().unwrap_or("");
            if self.stop.load(Ordering::SeqCst) {
                results.push(
                    json!({"type": "tool_result", "tool_use_id": id, "content": "Not run: the person stopped the assistant.", "is_error": true}),
                );
                continue;
            }
            let (out, ok) = self.window.run_tool(name, &b["input"]);
            let mut r = json!({"type": "tool_result", "tool_use_id": id, "content": out});
            if !ok {
                r["is_error"] = json!(true);
            }
            results.push(r);
        }
        results
    }
}

fn first_line(s: &str) -> String {
    s.lines().next().unwrap_or("").chars().take(120).collect()
}

fn cap(mut s: String) -> String {
    if s.len() > MAX_TOOL_RESULT {
        let mut end = MAX_TOOL_RESULT;
        while !s.is_char_boundary(end) {
            end -= 1;
        }
        s.truncate(end);
        s.push_str("\n[cut here: the result is too long; inspect with text: false, or search for less]");
    }
    s
}

/// The Messages API's address under `base` (`ANTHROPIC_BASE_URL`). The key or token goes only over
/// HTTPS, or in plain HTTP to a proxy on this computer.
fn endpoint(base: &str) -> Result<String, String> {
    let base = base.trim().trim_end_matches('/');
    let lower = base.to_ascii_lowercase();
    // The host is all up to the path, and only a port may follow it: `user@host` is refused, so
    // `http://localhost:80@example.com` doesn't pass for this computer.
    let local = lower.strip_prefix("http://").is_some_and(|rest| {
        let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
        ["localhost", "127.0.0.1", "[::1]"].iter().any(|host| {
            authority
                .strip_prefix(host)
                .is_some_and(|port| port.is_empty() || port.strip_prefix(':').is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit())))
        })
    });
    if lower.starts_with("https://") || local {
        Ok(format!("{base}/v1/messages"))
    } else {
        Err(tl!("ANTHROPIC_BASE_URL must start with https:// (plain http only to this computer); nothing was sent.").to_owned())
    }
}

/// One Messages API request: the HTTP status and the body.
#[cfg(not(target_arch = "wasm32"))]
fn post(url: &str, auth: (&str, String), beta: Option<&str>, body: String) -> Result<(u16, String), String> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(std::time::Duration::from_secs(600)))
        .http_status_as_error(false)
        // Trust what the operating system trusts, and follow the environment's proxy, as the
        // suite's other hosted-AI calls do.
        .tls_config(ureq::tls::TlsConfig::builder().root_certs(ureq::tls::RootCerts::PlatformVerifier).build())
        .proxy(ureq::Proxy::try_from_env())
        .build()
        .into();
    let mut req = agent.post(url).header(auth.0, &auth.1).header("anthropic-version", "2026-10-21").header("content-type", "application/json");
    if let Some(beta) = beta {
        req = req.header("anthropic-beta", beta);
    }
    let mut resp = req.send(body).map_err(|e| crate::i18n::fmt(tl!("Couldn't reach the Claude API: {error}"), &[("error", &e.to_string())]))?;
    let status = resp.status().as_u16();
    let text = resp
        .body_mut()
        .with_config()
        .limit(64 * 1024 * 1024)
        .read_to_string()
        .map_err(|e| crate::i18n::fmt(tl!("The Claude API's answer couldn't be read: {error}"), &[("error", &e.to_string())]))?;
    Ok((status, text))
}

#[cfg(target_arch = "wasm32")]
fn post(_url: &str, _auth: (&str, String), _beta: Option<&str>, _body: String) -> Result<(u16, String), String> {
    Err(tl!("The AI Assistant is available in the desktop app.").to_owned())
}

/// Writes `text` to a file only its owner can read. It is written to a new file beside it, which
/// then replaces it: an older file's wider permissions don't carry over, and a failed write leaves
/// the old file as it was.
fn write_private(path: &std::path::Path, text: &str) -> std::io::Result<()> {
    use std::io::Write;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    // Named for this process: another instance saving at the same moment has its own file, and
    // neither moves or removes the other's.
    name.push(format!(".{}.new", std::process::id()));
    let temp = path.with_file_name(name);
    // A leftover from an interrupted write would keep its own permissions: start afresh.
    match std::fs::remove_file(&temp) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o600);
    }
    let written = o.open(&temp).and_then(|mut f| {
        f.write_all(text.as_bytes())?;
        f.sync_all()
    });
    let replaced = written.and_then(|()| std::fs::rename(&temp, path));
    if replaced.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    replaced
}

/// Answers with a saved key, as after the person saved one: the pane shows the conversation and
/// the message box.
#[cfg(test)]
impl Assistant {
    pub(crate) fn answer_with_key(&mut self, key: &str) {
        self.saved_key = Some(key.to_owned());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app_with_job() -> (WordApp, Sender<ControlRequest>, Sender<Event>) {
        let mut app = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::from_text("Hello")), crate::Services::default());
        // Past the font warm-up, as a window that has drawn.
        app.fonts_frames = 2;
        let (req_tx, req_rx) = std::sync::mpsc::channel();
        let (ev_tx, ev_rx) = std::sync::mpsc::channel();
        app.assistant.job = Some(Job { requests: req_rx, events: ev_rx, stop: Arc::default(), origin: None });
        (app, req_tx, ev_tx)
    }

    /// Sends a tool call as the worker thread does and runs the window's next pass: the reply.
    fn call(app: &mut WordApp, requests: &Sender<ControlRequest>, tool: &str, input: Json) -> Json {
        let (method, params, _) = request_for(tool, &input).expect("a known tool");
        let (req, reply) = ControlRequest::new(method, params);
        requests.send(req).expect("the job is listening");
        poll(app, &crate::test_harness::context());
        reply.try_recv().expect("answered in the same pass")
    }

    /// Stop pressed after the thread asked for a change: the change is answered as not run.
    #[test]
    fn a_request_queued_before_stop_is_not_run() {
        let (mut app, requests, _events) = app_with_job();
        let rev = app.session.rev();
        app.assistant.stop();
        let reply = call(&mut app, &requests, "run_command", json!({"command": "text.insert", "params": {"text": " world"}}));
        assert_eq!(reply["ok"], json!(false));
        assert_eq!(app.session.rev(), rev, "the document is as it was");
    }

    /// The person switches to another document while the assistant works: its edits still go to
    /// the document the turn started on.
    #[test]
    fn a_turn_keeps_to_the_document_it_started_on() {
        let (mut app, requests, _events) = app_with_job();
        poll(&mut app, &crate::test_harness::context());
        let first = app.session.document_id();
        app.session.run("file.new", &json!({})).expect("a second document");
        assert_ne!(app.session.document_id(), first, "the new document is in front");
        let reply = call(&mut app, &requests, "run_command", json!({"command": "edit.replaceAll", "params": {"text": "Hello", "with": "Goodbye"}}));
        assert_eq!(reply["ok"], json!(true), "{reply}");
        assert!(!body_text(&app).contains("Goodbye"), "the document in front is untouched");
        let read = call(&mut app, &requests, "inspect_document", json!({}));
        assert!(read.to_string().contains("Goodbye"), "{read}");
        // A document the assistant makes comes to the front, and the turn goes on there.
        let second = app.session.document_id();
        let made = call(&mut app, &requests, "run_command", json!({"command": "file.new", "params": {}}));
        assert_eq!(made["ok"], json!(true), "{made}");
        assert_ne!(app.session.document_id(), second, "the new document is in front");
        let typed = call(&mut app, &requests, "run_command", json!({"command": "text.insert", "params": {"text": "Fresh"}}));
        assert_eq!(typed["ok"], json!(true), "{typed}");
        assert!(body_text(&app).contains("Fresh"), "{}", body_text(&app));
        // Listing the documents is no switch: the turn keeps its document.
        app.session.run("view.switchWindows", &json!({"id": second})).expect("the person goes back");
        let listed = call(&mut app, &requests, "run_command", json!({"command": "view.switchWindows", "params": {}}));
        assert_eq!(listed["ok"], json!(true), "{listed}");
        let typed = call(&mut app, &requests, "run_command", json!({"command": "text.insert", "params": {"text": "Again"}}));
        assert_eq!(typed["ok"], json!(true), "{typed}");
        assert!(!body_text(&app).contains("Again"), "the document in front is untouched");
    }

    /// A browser sign-in the API refused: the pane offers the sign-in again, and keeps the chat.
    #[test]
    fn a_sign_in_that_ran_out_brings_back_the_sign_in_form() {
        let (mut app, _requests, events) = app_with_job();
        app.assistant.profile = Some(PathBuf::from("ant"));
        app.assistant.checked = true;
        app.assistant.transcript.push(Entry::User("hi".into()));
        events.send(Event::Finished { history: Vec::new(), error: Some("refused".into()), signed_out: true }).expect("listening");
        poll(&mut app, &crate::test_harness::context());
        assert!(app.assistant.profile.is_none());
        app.assistant.check_sign_in();
        assert!(app.assistant.check.is_none(), "the refused sign-in isn't taken up again by itself");
        assert!(matches!(app.assistant.transcript.first(), Some(Entry::User(_))));
    }

    /// A thread that ends without its last report doesn't leave the pane busy.
    #[test]
    fn a_thread_that_dies_ends_the_turn() {
        let (mut app, requests, events) = app_with_job();
        drop((requests, events));
        poll(&mut app, &crate::test_harness::context());
        assert!(!app.assistant.busy());
        assert!(matches!(app.assistant.transcript.last(), Some(Entry::Notice(_))));
    }

    /// `assistant.ask` with a file that can't be attached sends nothing, attaches none of its
    /// files, and leaves the files the person attached in the pane alone.
    #[test]
    fn a_failed_ask_keeps_no_files() {
        let (mut app, _requests, _events) = app_with_job();
        app.assistant.job = None;
        app.assistant.answer_with_key("test-key");
        app.assistant.pending.push(attach::from_bytes("mine.txt", b"notes").expect("a text file"));
        let dir = std::env::temp_dir().join(format!("wordcraft-assistant-ask-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("a temporary folder");
        let good = dir.join("good.txt");
        std::fs::write(&good, "outline").expect("written");
        let missing = dir.join("missing.txt");
        let files = json!([good.to_string_lossy(), missing.to_string_lossy()]);
        let r = ask(&mut app, &crate::test_harness::context(), &json!({"text": "Use these", "files": files}));
        let _ = std::fs::remove_dir_all(&dir);
        assert!(r.is_err());
        assert!(!app.assistant.busy());
        assert_eq!(app.assistant.pending.iter().map(|f| f.name.as_str()).collect::<Vec<_>>(), ["mine.txt"]);
        assert!(app.assistant.history.is_empty());
    }

    /// A drop the window saw no drag over the pane for opens as usual, even with the pane ready;
    /// one dragged over the pane is attached.
    #[test]
    fn only_a_drop_seen_over_the_pane_is_attached() {
        let (mut app, _requests, _events) = app_with_job();
        app.assistant.open = true;
        app.assistant.saved_key = Some("test-key".into());
        let dropped = || vec![DroppedFile { name: "notes.txt".into(), path: None, bytes: Some(Arc::from(&b"notes"[..])), handle: None }];
        assert_eq!(take_drops(&mut app, dropped()).len(), 1, "no drag seen: the file opens");
        assert!(app.assistant.pending.is_empty());
        app.assistant.drop_over = Some(true);
        assert!(take_drops(&mut app, dropped()).is_empty());
        assert_eq!(app.assistant.pending.len(), 1);
    }

    /// A message that can't start is said, not only shown: focus stays in the message box.
    #[test]
    fn a_message_that_cannot_start_is_said() {
        let (mut app, _requests, _events) = app_with_job();
        app.assistant.job = None;
        app.assistant.saved_key = Some("test-key".into());
        app.assistant.history = vec![json!({"role": "user", "content": "x".repeat(MAX_REQUEST)})];
        app.announcement = None;
        assert!(!send_now(&mut app, &crate::test_harness::context(), "hi".into()));
        assert!(app.announcement.is_some(), "the reason is said");
        assert!(!app.assistant.busy());
    }

    /// Replacing a saved key leaves a file only its owner can read, whatever the old one allowed.
    #[cfg(unix)]
    #[test]
    fn a_replaced_key_file_is_private() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("wordcraft-assistant-key-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("a temporary folder");
        let path = dir.join(KEY_FILE);
        std::fs::write(&path, "old").expect("written");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).expect("permissions set");
        write_private(&path, "new").expect("replaced");
        let mode = std::fs::metadata(&path).expect("there").permissions().mode() & 0o777;
        let text = std::fs::read_to_string(&path).expect("readable");
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(mode & 0o077, 0, "{mode:o}");
        assert_eq!(text, "new");
    }

    /// The key goes over HTTPS, or in plain HTTP only to this computer.
    #[test]
    fn requests_need_https_except_to_this_computer() {
        assert!(endpoint("https://api.anthropic.com/").is_ok());
        assert!(endpoint("http://localhost:8080").is_ok());
        assert!(endpoint("http://127.0.0.1").is_ok());
        assert!(endpoint("http://example.com").is_err());
        assert!(endpoint("http://localhost.example.com").is_err());
        assert!(endpoint("http://localhost:80@example.com").is_err());
        assert!(endpoint("http://127.0.0.1@example.com/").is_err());
        assert!(endpoint("http://[::1]:8080/proxy").is_ok());
    }

    fn body_text(app: &WordApp) -> String {
        app.session.doc.body.iter().filter_map(|b| b.as_para().map(|p| p.plain_text())).collect::<Vec<_>>().join("\n")
    }

    /// A tool call from the worker thread changes the open document at the window's next pass, as
    /// an agent's request does, and the reply goes back to the thread.
    #[test]
    fn tool_calls_change_the_document_between_frames() {
        let (mut app, requests, _events) = app_with_job();
        let ctx = crate::test_harness::context();
        let before = body_text(&app);
        let (method, params, _) = request_for("run_command", &json!({"command": "caret.docEnd", "params": {}})).expect("a known tool");
        let (req, reply) = ControlRequest::new(method, params);
        requests.send(req).expect("the job is listening");
        poll(&mut app, &ctx);
        assert_eq!(reply.try_recv().expect("answered in the same pass")["ok"], json!(true));
        let (method, params, _) = request_for("run_command", &json!({"command": "text.insert", "params": {"text": " world"}})).expect("a known tool");
        let (req, reply) = ControlRequest::new(method, params);
        requests.send(req).expect("the job is listening");
        poll(&mut app, &ctx);
        assert_eq!(reply.try_recv().expect("answered")["ok"], json!(true));
        assert_ne!(body_text(&app), before, "the document changed");
        let (method, params, _) = request_for("inspect_document", &json!({})).expect("a known tool");
        let (req, reply) = ControlRequest::new(method, params);
        requests.send(req).expect("the job is listening");
        poll(&mut app, &ctx);
        let inspected = reply.try_recv().expect("answered");
        assert!(inspected["result"].to_string().contains("world"), "{inspected}");
        assert!(app.assistant.busy(), "the turn goes on until the thread reports it finished");
    }

    /// The assistant can't quit or close the document, and can't reach control methods beyond
    /// reading and running commands (synthetic input, screenshots, quitting).
    #[test]
    fn refused_commands_and_methods_do_not_run() {
        let (mut app, requests, _events) = app_with_job();
        let ctx = crate::test_harness::context();
        let rev = app.session.rev();
        for (method, params) in [
            ("engine.execute", json!({"command": "ui.quit", "params": {"force": true}})),
            ("engine.execute", json!({"command": "file.close", "params": {}})),
            (
                "engine.execute",
                json!({"command": "tools.macros", "params": {"define": {"name": "m", "steps": [{"command": "file.close", "params": {}}]}, "run": "m"}}),
            ),
            ("ui.type", json!({"text": "x"})),
            ("ui.screenshot", json!({})),
            ("app.quit", json!({"force": true})),
        ] {
            let (req, reply) = ControlRequest::new(method, params);
            requests.send(req).expect("the job is listening");
            poll(&mut app, &ctx);
            assert_eq!(reply.try_recv().expect("answered")["ok"], json!(false), "{method}");
        }
        assert!(!app.quit_requested, "nothing asked the window to quit");
        assert_eq!(app.session.rev(), rev, "the document is as it was");
    }

    /// The thread's last report ends the turn and hands back the conversation.
    #[test]
    fn finishing_hands_back_the_history() {
        let (mut app, _requests, events) = app_with_job();
        let history = vec![json!({"role": "user", "content": [{"type": "text", "text": "hi"}]})];
        events.send(Event::Text("Hello".into())).expect("listening");
        events.send(Event::Finished { history: history.clone(), error: None, signed_out: false }).expect("listening");
        poll(&mut app, &egui::Context::default());
        assert!(!app.assistant.busy());
        assert_eq!(app.assistant.history, history);
        assert!(matches!(app.assistant.transcript.last(), Some(Entry::Assistant(t)) if t == "Hello"));
    }

    /// A message asked for through the control channel while a turn runs is refused, not queued
    /// or sent into the running turn, and `assistant.inspect` says why.
    #[test]
    fn ask_is_refused_while_a_turn_runs() {
        let (mut app, _requests, _events) = app_with_job();
        let ctx = crate::test_harness::context();
        assert!(ask(&mut app, &ctx, &json!({"text": "Add a title"})).is_err());
        assert!(app.assistant.transcript.is_empty(), "nothing was sent");
        assert!(app.assistant.open, "the pane opens to show the running turn");
        assert_eq!(inspect(&app)["busy"], json!(true));
    }

    /// After tool results, the person's next message joins that user turn instead of making two
    /// user turns in a row.
    #[test]
    fn a_message_after_tool_results_joins_their_turn() {
        let mut h = vec![json!({"role": "user", "content": [{"type": "tool_result", "tool_use_id": "t", "content": "ok"}]})];
        push_user_content(&mut h, "next", Vec::new());
        assert_eq!(h.len(), 1);
        h.push(json!({"role": "assistant", "content": [{"type": "text", "text": "done"}]}));
        push_user_content(&mut h, "again", Vec::new());
        assert_eq!(h.len(), 3);
    }
}
