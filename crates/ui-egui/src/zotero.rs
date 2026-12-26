//! Zotero in the app: `ui.zotero.<command>` (`addEditCitation`, `addEditBibliography`, `addNote`,
//! `refresh`, `removeCodes`, `setDocPrefs`), `ui.zotero.status`, and `ui.zotero.answer
//! {"button": n}` to answer a question Zotero is asking (agents; people click the dialog).
//!
//! A command runs on a background thread that holds the socket to Zotero. Each call Zotero makes
//! is handed to the UI thread, answered against the session by [`wordcraft_zotero::Bridge`] in
//! [`poll`], and the answer goes back to the thread. Zotero's questions (`Document_displayAlert`)
//! become a dialog; the thread waits until the user answers.

use std::sync::mpsc::{Receiver, Sender};

use serde_json::{Value, json};
use wordcraft_zotero::{Bridge, Call, Command, Host};

// PLAN: assumed `dialogs::host` is visible to `zotero` (dg.A1, dialogs-w13).
use craft::ui::dialog::{DialogId, PromptChoice, StandardPrompt, dialog_id};
use craft::ui::runtime::windows::{WindowAction, WindowHost};

use crate::WordApp;
use crate::dialogs::host::{DialogHooks, Keyed, Settle, open_with};

/// A call from Zotero waiting for its answer.
struct Pending {
    call: Call,
    reply: Sender<Result<Value, String>>,
}

/// An alert Zotero is waiting on.
struct Alert {
    text: String,
    buttons: i64,
    reply: Sender<Result<Value, String>>,
}

/// The app's Zotero connection state.
#[derive(Default)]
pub struct ZoteroLink {
    /// Where Zotero listens (default `127.0.0.1:23116`).
    pub options: wordcraft_zotero::client::Options,
    bridge: Bridge,
    calls: Option<Receiver<Pending>>,
    done: Option<Receiver<Result<wordcraft_zotero::Outcome, wordcraft_zotero::ZoteroError>>>,
    alert: Option<Alert>,
    /// The command in flight.
    pub busy: Option<Command>,
    /// The document the command in flight started in; its calls are refused once another is open.
    document: u64,
    /// The window that started the command. Two windows can show the same document.
    window: u64,
    /// A successful citation is waiting for this frame's window focus changes.
    return_focus: bool,
    /// How the last command ended.
    pub last: Option<Value>,
    /// Zotero's calls in the command in flight (logged when it ends).
    methods: Vec<String>,
}

/// Focus requests from the bridge.
struct AppHost<'a> {
    ctx: &'a egui::Context,
}

impl Host for AppHost<'_> {
    fn alert(&mut self, text: &str, _icon: i64, _buttons: i64) -> i64 {
        // Alerts are intercepted before the bridge (they wait for the user); this is unreachable
        // in practice and answers like Cancel.
        log::warn!("Zotero alert not shown: {text}");
        0
    }
    fn activate(&mut self) {
        self.ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
    }
}

/// Handle `ui.zotero.*`. `None` when `id` isn't one.
pub fn command(app: &mut WordApp, id: &str, params: &Value, ctx: Option<&egui::Context>) -> Option<Result<Value, String>> {
    let name = id.strip_prefix("ui.zotero.")?;
    if name == "status" {
        return Some(Ok(status(app)));
    }
    if name == "answer" {
        let Some(button) = params.get("button").and_then(Value::as_i64) else {
            return Some(Err("give `button`: Zotero's number for it (OK/Yes 1, No/Cancel 0; with Yes/No/Cancel: Yes 2, No 1, Cancel 0)".into()));
        };
        return Some(answer(app, button));
    }
    let Some(cmd) = Command::from_name(name) else {
        let names: Vec<&str> = Command::ALL.iter().map(|c| c.wire_name()).collect();
        return Some(Err(format!("unknown Zotero command `{name}`; use one of {}", names.join(", "))));
    };
    Some(start(app, cmd, ctx.cloned()))
}

fn status(app: &WordApp) -> Value {
    let z = &app.zotero;
    json!({"busy": z.busy.map(Command::wire_name), "waitingForAnswer": z.alert.as_ref().map(|a| a.text.clone()), "last": z.last})
}

#[cfg(target_arch = "wasm32")]
fn start(_app: &mut WordApp, _cmd: Command, _ctx: Option<egui::Context>) -> Result<Value, String> {
    Err("Zotero works with the WordCraft desktop app".into())
}

#[cfg(not(target_arch = "wasm32"))]
fn start(app: &mut WordApp, cmd: Command, ctx: Option<egui::Context>) -> Result<Value, String> {
    use std::sync::mpsc::channel;
    if let Some(b) = app.zotero.busy {
        return Err(format!("Zotero is still working on {}; finish in Zotero's window first", b.wire_name()));
    }
    let document = app.session.document_id();
    let (call_tx, call_rx) = channel::<Pending>();
    let (done_tx, done_rx) = channel();
    let wake = ctx.clone();
    let opts = app.zotero.options.clone();
    app.host.jobs().spawn(
        "zotero",
        Box::new(move || {
            let r = wordcraft_zotero::client::run_command(&opts, cmd, &mut |call| {
                let (tx, rx) = channel();
                if call_tx.send(Pending { call: call.clone(), reply: tx }).is_err() {
                    return Err("WordCraft closed the document".into());
                }
                if let Some(c) = &wake {
                    c.request_repaint();
                }
                rx.recv().unwrap_or_else(|_| Err("WordCraft closed the document".into()))
            });
            let _ = done_tx.send(r);
            if let Some(c) = &wake {
                c.request_repaint();
            }
        }),
    );
    let z = &mut app.zotero;
    z.calls = Some(call_rx);
    z.done = Some(done_rx);
    z.busy = Some(cmd);
    z.document = document;
    z.window = app.windows.shown();
    z.return_focus = false;
    log::info!("Zotero: {} started", cmd.wire_name());
    app.status(tl!("Waiting for Zotero…"));
    Ok(json!({"started": cmd.wire_name()}))
}

/// Answer the question Zotero is waiting on with `button` (Zotero's numbering).
pub fn answer(app: &mut WordApp, button: i64) -> Result<Value, String> {
    let Some(a) = app.zotero.alert.take() else { return Err("Zotero isn't asking anything".into()) };
    let max = match a.buttons {
        3 => 2,
        _ => 1,
    };
    if !(0..=max).contains(&button) {
        let text = a.text.clone();
        app.zotero.alert = Some(a);
        return Err(format!("button must be 0–{max} for this question: {text}"));
    }
    let _ = a.reply.send(Ok(json!(button)));
    if let Some(c) = &app.ctx {
        c.request_repaint();
    }
    Ok(json!({"answered": button}))
}

/// Answer Zotero's calls (each frame).
pub fn poll(app: &mut WordApp, ctx: &egui::Context) {
    if app.zotero.busy.is_none() {
        return;
    }
    // Each window polls as it draws: the window showing the document the command started in
    // answers it.
    if app.windows.native() && app.session.document_id() != app.zotero.document && app.session.is_open(app.zotero.document) {
        return;
    }
    let mut changed = false;
    // One alert at a time: Zotero sends nothing else while it waits for the answer.
    while app.zotero.alert.is_none() {
        let Some(p) = app.zotero.calls.as_ref().and_then(|rx| rx.try_recv().ok()) else { break };
        if p.call.method == "Document_displayAlert" && app.session.document_id() == app.zotero.document {
            let text = p.call.args.get(1).and_then(Value::as_str).unwrap_or("").to_string();
            let buttons = p.call.args.get(3).and_then(Value::as_i64).unwrap_or(0);
            app.zotero.methods.push(p.call.method.clone());
            app.zotero.alert = Some(Alert { text, buttons, reply: p.reply });
            continue;
        }
        app.zotero.methods.push(p.call.method.clone());
        if app.session.document_id() != app.zotero.document {
            // New or Open replaced the document this command started in: its edits must not land in the new one.
            let _ = p.reply.send(Err("WordCraft replaced the document this command started in".into()));
            continue;
        }
        let rev = app.session.rev();
        let mut host = AppHost { ctx };
        let r = app.zotero.bridge.handle(&mut app.session, &mut host, &p.call);
        changed |= app.session.rev() != rev || p.call.method == "Field_select";
        let _ = p.reply.send(r);
    }
    if changed {
        app.canvas.scroll_to_caret = true;
        app.canvas.glide.restart(craft::platform::clock::monotonic_ms());
    }
    let done = app.zotero.done.as_ref().and_then(|rx| rx.try_recv().ok());
    if let Some(r) = done {
        let cmd = app.zotero.busy.take();
        app.zotero.calls = None;
        app.zotero.done = None;
        app.zotero.alert = None;
        let name = cmd.map(Command::wire_name).unwrap_or("");
        let methods = std::mem::take(&mut app.zotero.methods).join(", ");
        match &r {
            Ok(o) => log::info!(
                "Zotero: {name} {} after {} calls ({methods}){}",
                if o.completed { "completed" } else { "ended without completing" },
                o.calls,
                if o.errors.is_empty() { String::new() } else { format!("; errors: {}", o.errors.join(" | ")) }
            ),
            Err(e) => log::warn!("Zotero: {name} failed: {e}"),
        }
        match r {
            Ok(o) => {
                let first_err = o.errors.first().cloned();
                app.zotero.last = Some(json!({"command": name, "completed": o.completed, "calls": o.calls, "errors": o.errors}));
                if let Some(err) = first_err {
                    app.status(format!("{}: {err}", tl!("Zotero")));
                } else {
                    app.status(if o.completed { tl!("Zotero: done") } else { tl!("Zotero: cancelled") });
                    // Zotero can finish its citation dialog without calling Document_activate.
                    app.zotero.return_focus = o.completed && cmd == Some(Command::AddEditCitation);
                }
                // PLAN: assumed `CanvasState::focus_page(&mut self, &Context)` (cv.A10, canvas-w9).
                if app.dialog_host.is_empty() {
                    app.canvas.focus_page(ctx);
                }
            }
            Err(e) => {
                let detail = e.to_string();
                app.zotero.last = Some(json!({"command": name, "error": detail}));
                app.status(detail.clone());
                let dialog_msg = match e {
                    wordcraft_zotero::ZoteroError::NotRunning(_) => tl!("Could not connect to Zotero. Please start Zotero and try again.").to_owned(),
                    _ => detail,
                };
                show_error(app, &dialog_msg);
            }
        }
    }
}

/// Polling can precede a click or focus change in another window. Decide once, after every
/// window has reported its events, and address the original viewport in this same frame.
pub(crate) fn after_windows(app: &mut WordApp) {
    if std::mem::take(&mut app.zotero.return_focus)
        && app.windows.active() == Some(app.zotero.window)
        && app.session.document_id() == app.zotero.document
        && app.window_has_document(app.zotero.window, app.zotero.document)
        && let Some(viewport) = app.window_viewport(app.zotero.window)
        && let Some(ctx) = &app.ctx
    {
        WindowHost::of(ctx).act(viewport, WindowAction::Focus);
    }
}

/// The value Zotero expects for the prompt's `choice`, given its question kind (`buttons`): a
/// Yes/No/Cancel question answers Yes 2, No 1, Cancel 0; the others answer the default 1 and Cancel 0.
fn answer_value(buttons: i64, choice: PromptChoice) -> i64 {
    match (buttons, choice) {
        (3, PromptChoice::Proceed) => 2,
        (3, PromptChoice::Alternate) => 1,
        (_, PromptChoice::Proceed) => 1,
        _ => 0,
    }
}

/// Zotero's question, as a dialog on the host. It shows in the window showing the document Zotero
/// works on, once.
pub(crate) fn show_question(app: &mut WordApp) {
    let Some(a) = app.zotero.alert.as_ref() else { return };
    if app.windows.native() && app.session.document_id() != app.zotero.document && app.session.is_open(app.zotero.document) {
        return;
    }
    if app.dialog_host.stack().contains(dialog_id(QUESTION_KEY)) {
        return;
    }
    // The footer orders the buttons for the platform.
    let (proceed, alternate, cancel) = match a.buttons {
        1 => ("OK", None, Some("Cancel")),
        2 => ("Yes", None, Some("No")),
        3 => ("Yes", Some("No"), Some("Cancel")),
        _ => ("OK", None, None),
    };
    let mut prompt = StandardPrompt::custom(a.text.trim_end().to_owned()).title("Zotero").button(PromptChoice::Proceed, tl!(proceed));
    if let Some(label) = alternate {
        prompt = prompt.button(PromptChoice::Alternate, tl!(label));
    }
    if let Some(label) = cancel {
        prompt = prompt.button(PromptChoice::Cancel, tl!(label));
    }
    open_with(app, None, Keyed::new(QUESTION_KEY, prompt), DialogHooks { prepare: None, settle: settle_question });
}

/// The key of Zotero's question on the dialog host.
const QUESTION_KEY: &str = "zotero";
/// The key of Zotero's error prompt on the dialog host.
const ERROR_KEY: &str = "zoteroError";

fn show_error(app: &mut WordApp, message: &str) {
    let prompt = StandardPrompt::custom(message.to_owned()).title("Zotero").button(PromptChoice::Proceed, tl!("OK")).instance(ERROR_KEY);
    let id = open_with(app, None, Keyed::new(ERROR_KEY, prompt), DialogHooks { prepare: None, settle: settle_error });
    // Replacing an already-open error prompt stores a `Cancel` result for `id`; drop it so `settle_error` stays active for the new prompt.
    let _ = app.dialog_host.take_by_id::<Keyed<StandardPrompt>>(id);
}

fn settle_error(app: &mut WordApp, _ctx: &egui::Context, id: DialogId) -> Settle {
    while app.dialog_host.take_by_id::<Keyed<StandardPrompt>>(id).is_some() {}
    if app.dialog_host.get_by_id::<Keyed<StandardPrompt>>(id).is_some() { Settle::Keep } else { Settle::Done }
}

fn settle_question(app: &mut WordApp, _ctx: &egui::Context, id: DialogId) -> Settle {
    let Some(result) = app.dialog_host.take_by_id::<Keyed<StandardPrompt>>(id) else {
        return Settle::Keep;
    };
    let buttons = app.zotero.alert.as_ref().map_or(0, |a| a.buttons);
    let value = result.ok().map_or(0, |a| answer_value(buttons, a.choice));
    let _ = answer(app, value);
    Settle::Done
}

#[cfg(test)]
mod tests {
    use std::net::TcpListener;

    use serde_json::{Value, json};
    use wordcraft_doc::{Document, StoryRef};
    use wordcraft_engine::Session;
    use wordcraft_zotero::wire;

    use crate::{Services, WordApp};

    /// A fake Zotero making `calls`; returns the replies.
    fn fake_zotero(calls: Vec<Value>) -> (std::net::SocketAddr, std::thread::JoinHandle<Vec<String>>) {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap();
        let h = std::thread::spawn(move || {
            let (mut s, _) = l.accept().unwrap();
            let _command = wire::read_frame(&mut s).unwrap().unwrap();
            let mut replies = Vec::new();
            for (i, c) in calls.into_iter().enumerate() {
                wire::write_frame(&mut s, 1 + i as u32, &serde_json::to_vec(&c).unwrap()).unwrap();
                replies.push(String::from_utf8(wire::read_frame(&mut s).unwrap().unwrap().payload).unwrap());
            }
            replies
        });
        (addr, h)
    }

    /// Run frames until `done` or a few seconds pass.
    fn pump(app: &mut WordApp, ctx: &egui::Context, done: impl Fn(&WordApp) -> bool) {
        for _ in 0..500 {
            super::poll(app, ctx);
            if done(app) {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        panic!("timed out");
    }

    /// Run harness frames until `done` or a few seconds pass.
    fn pump_harness(h: &mut egui_kittest::Harness<'static, WordApp>, done: impl Fn(&WordApp) -> bool) {
        for _ in 0..500 {
            h.run_steps(1);
            if done(h.state()) {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        panic!("timed out");
    }

    #[test]
    fn a_zotero_session_runs_through_the_app_with_a_question() {
        let (addr, server) = fake_zotero(vec![
            json!(["Application_getActiveDocument", [3]]),
            json!(["Document_insertField", [1, "ReferenceMark", 0]]),
            json!(["Field_setCode", [1, 1, "ITEM CSL_CITATION {}"]]),
            json!(["Document_displayAlert", [1, "Keep going?", 1, 2]]),
            json!(["Field_setText", [1, 1, "{\\rtf (Doe, {\\i 2020})}", true]]),
            json!(["Document_complete", [1]]),
        ]);
        let mut app = WordApp::new(Session::new(Document::from_text("Cite: ")), Services::default());
        app.session.sel = wordcraft_engine::Selection::caret(wordcraft_doc::Pos::body(0, 6));
        app.zotero.options.addr = addr;
        let ctx = egui::Context::default();
        app.ctx = Some(ctx.clone());
        assert_eq!(app.run("ui.zotero.addEditCitation", json!({})).unwrap(), json!({"started": "addEditCitation"}));
        assert!(app.run("ui.zotero.refresh", json!({})).is_err(), "one session at a time");
        pump(&mut app, &ctx, |a| a.zotero.alert.is_some());
        let st = app.run("ui.zotero.status", json!({})).unwrap();
        assert_eq!(st["waitingForAnswer"], "Keep going?");
        assert!(app.run("ui.zotero.answer", json!({"button": 7})).is_err());
        assert_eq!(app.run("ui.zotero.answer", json!({"button": 1})).unwrap(), json!({"answered": 1}));
        pump(&mut app, &ctx, |a| a.zotero.busy.is_none());
        let replies = server.join().unwrap();
        assert_eq!(replies[3], "1");
        assert_eq!(app.session.doc.plain_text(StoryRef::Body), "Cite: (Doe, 2020)");
        assert_eq!(app.run("ui.zotero.status", json!({})).unwrap()["last"]["completed"], true);
        assert!(app.run("ui.zotero.answer", json!({"button": 1})).is_err());
        assert!(app.run("ui.zotero.nope", json!({})).is_err());
        // One undo step.
        app.run("edit.undo", json!({})).unwrap();
        assert_eq!(app.session.doc.plain_text(StoryRef::Body), "Cite: ");
    }

    #[test]
    fn only_a_successful_citation_raises_its_still_active_window() {
        use egui::{ViewportCommand, ViewportId};

        let kit = craft_ui_test_kit::windows::Windows::new();
        let raised = |app: &mut WordApp| {
            let out = kit.frame(Vec::new(), Vec::new(), |ui| {
                app.logic(ui.ctx());
                app.ui(ui);
            });
            out.commands.into_iter().filter(|(_, cmd)| *cmd == ViewportCommand::Focus).map(|(id, _)| id).collect::<Vec<_>>()
        };
        let mut app = WordApp::new(Session::new(Document::from_text("Cite: ")), Services::default());
        let first = app.windows.shown();
        app.new_window();
        for _ in 0..3 {
            let _ = raised(&mut app);
        }
        let second = app.active_viewport();
        assert_ne!(second, ViewportId::ROOT);

        let finish = |app: &mut WordApp, command: &str, calls: Vec<Value>| {
            let (addr, server) = fake_zotero(calls);
            app.zotero.options.addr = addr;
            app.run(command, json!({})).unwrap();
            pump(app, &kit.ctx, |a| a.zotero.busy.is_none());
            server.join().unwrap();
            raised(app)
        };
        let cite = "ui.zotero.addEditCitation";
        let done = json!(["Document_complete", [1]]);
        assert_eq!(finish(&mut app, cite, vec![done.clone()]), [second]);
        assert!(finish(&mut app, cite, vec![]).is_empty(), "cancelled");
        let bad = json!(["Field_setText", [1, 999, "text", false]]);
        assert!(finish(&mut app, cite, vec![bad, done.clone()]).is_empty(), "bridge error");
        assert!(finish(&mut app, "ui.zotero.refresh", vec![done.clone()]).is_empty());

        // Switch to another view of the same document before handling completion.
        let (addr, server) = fake_zotero(vec![done.clone()]);
        app.zotero.options.addr = addr;
        app.run(cite, json!({})).unwrap();
        app.focus_window(first);
        pump(&mut app, &kit.ctx, |a| a.zotero.busy.is_none());
        server.join().unwrap();
        assert_eq!(app.windows.active(), Some(first));
        assert_eq!(raised(&mut app), [ViewportId::ROOT]);

        // The OS reports a switch back to the first document in the frame that handles
        // completion. The active window still points at the new document when poll runs.
        let original = app.session.document_id();
        let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 600.0));
        let root = |focused| egui::ViewportInfo { focused: Some(focused), inner_rect: Some(rect), outer_rect: Some(rect), ..Default::default() };
        kit.root_info(root(false));
        app.run("file.new", json!({})).unwrap();
        for _ in 0..3 {
            let _ = raised(&mut app);
        }
        assert_ne!(app.session.document_id(), original);
        assert_ne!(app.active_viewport(), ViewportId::ROOT);
        kit.root_info(root(true));
        kit.focus(ViewportId::ROOT);
        assert!(finish(&mut app, cite, vec![done]).is_empty());
        assert_eq!(app.windows.active(), Some(first));
        assert_eq!(app.session.document_id(), original);
        assert!(raised(&mut app).is_empty(), "no delayed request to steal focus back");
    }

    #[test]
    fn a_pending_citation_does_not_insert_into_a_replacement_document() {
        let (addr, server) = fake_zotero(vec![
            json!(["Application_getActiveDocument", [3]]),
            json!(["Document_insertField", [1, "ReferenceMark", 0]]),
            json!(["Field_setCode", [1, 1, "ITEM CSL_CITATION {}"]]),
            json!(["Field_setText", [1, 1, "(Sample, 2020)", false]]),
            json!(["Document_complete", [1]]),
        ]);
        let mut app = WordApp::new(Session::new(Document::new()), Services::default());
        // One window showing each document in turn (the web app); with a window per document,
        // the first document's window carries on with the citation.
        app.windows.single();
        app.zotero.options.addr = addr;
        let ctx = egui::Context::default();
        app.ctx = Some(ctx.clone());
        app.run("ui.zotero.addEditCitation", json!({})).unwrap();
        app.run("file.new", json!({"template": "blank"})).unwrap();
        pump(&mut app, &ctx, |a| a.zotero.busy.is_none());
        server.join().unwrap();
        assert_eq!(app.session.doc.plain_text(StoryRef::Body), "");
        assert!(!app.session.can_undo(), "the old command left no undo step in the new document");
    }

    #[test]
    fn no_zotero_is_a_clear_error() {
        let free = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap();
        let mut app = WordApp::new(Session::new(Document::new()), Services::default());
        app.zotero.options.addr = free;
        let ctx = egui::Context::default();
        app.run("ui.zotero.refresh", json!({})).unwrap();
        pump(&mut app, &ctx, |a| a.zotero.busy.is_none());
        let status = app.run("ui.zotero.status", json!({})).unwrap();
        assert!(status["busy"].is_null(), "the refused connection ends the command");
        let last = status["last"].clone();
        assert!(last["error"].as_str().is_some_and(|e| !e.is_empty()), "{last}");
    }

    #[test]
    fn not_running_opens_error_dialog() {
        let free = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap();
        let mut app = WordApp::new(Session::new(Document::new()), Services::default());
        app.zotero.options.addr = free;
        let ctx = egui::Context::default();
        app.run("ui.zotero.addEditCitation", json!({})).unwrap();
        pump(&mut app, &ctx, |a| a.zotero.busy.is_none());
        let open = app.dialog_host.open_dialogs();
        assert!(open.iter().any(|d| d.key.as_deref() == Some("zoteroError")), "expected Zotero error dialog, got {open:?}");
    }

    #[test]
    fn error_dialog_has_distinct_instance_from_other_prompts() {
        let free = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap();
        let mut app = WordApp::new(Session::new(Document::new()), Services::default());
        crate::dialogs::prompts::open_embedded_file(
            &mut app,
            wordcraft_engine::cmd::objects::EmbeddedFile {
                part: "word/embeddings/a.bin".into(),
                name: "a.bin".into(),
                bytes: std::sync::Arc::new(vec![1, 2, 3]),
            },
        );
        app.zotero.options.addr = free;
        let ctx = egui::Context::default();
        app.run("ui.zotero.addEditCitation", json!({})).unwrap();
        pump(&mut app, &ctx, |a| a.zotero.busy.is_none());
        let open = app.dialog_host.open_dialogs();
        assert!(open.iter().any(|d| d.key.as_deref() == Some("embeddedFile")), "embeddedFile prompt should stay open: {open:?}");
        assert!(open.iter().any(|d| d.key.as_deref() == Some("zoteroError")), "zoteroError prompt should also open: {open:?}");
    }

    #[test]
    fn second_error_replaces_existing_error_dialog_message() {
        use std::io::Write as _;

        let free = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let bad_addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            let _ = wire::read_frame(&mut s);
            s.write_all(&[1, 2, 3]).unwrap();
        });

        let mut app = WordApp::new(Session::new(Document::new()), Services::default());
        app.zotero.options.addr = free;
        let mut h = crate::dialogs::host::testing::harness(app);
        h.state_mut().run("ui.zotero.addEditCitation", json!({})).unwrap();
        pump_harness(&mut h, |a| a.zotero.busy.is_none());

        let first_msg = h
            .state()
            .dialog_host
            .get_by_id::<super::Keyed<super::StandardPrompt>>(super::dialog_id(super::ERROR_KEY))
            .expect("first error dialog should be open")
            .inner()
            .shown_message(&h.state().host);
        assert!(first_msg.contains("Could not connect to Zotero"), "unexpected first message: {first_msg:?}");

        h.state_mut().zotero.options.addr = bad_addr;
        h.state_mut().run("ui.zotero.refresh", json!({})).unwrap();
        pump_harness(&mut h, |a| a.zotero.busy.is_none());
        server.join().unwrap();
        // Run additional passes to ensure `settle_error` does not drop the hook due to the replaced dialog's Cancel.
        h.run_steps(2);

        let open = h.state().dialog_host.open_dialogs();
        let err_count = open.iter().filter(|d| d.key.as_deref() == Some(super::ERROR_KEY)).count();
        assert_eq!(err_count, 1, "should replace without duplicating: {open:?}");

        let second_msg = h
            .state()
            .dialog_host
            .get_by_id::<super::Keyed<super::StandardPrompt>>(super::dialog_id(super::ERROR_KEY))
            .expect("updated error dialog should be open")
            .inner()
            .shown_message(&h.state().host);
        assert_ne!(second_msg, first_msg, "error message should update to the latest failure");
        assert!(second_msg.contains("unexpected data from Zotero"), "unexpected second message: {second_msg:?}");

        crate::dialogs::host::testing::confirm(&mut h, super::dialog_id(super::ERROR_KEY));
        assert!(h.state().dialog_host.is_empty(), "confirming should close the replaced error dialog");
        assert!(h.state().dialog_hooks.is_empty(), "settle hook should settle and clear cleanly");
    }

    #[test]
    fn error_dialog_does_not_steal_focus_back_to_canvas_while_open() {
        let free = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap();
        let mut app = WordApp::new(Session::new(Document::new()), Services::default());
        app.zotero.options.addr = free;
        let mut h = crate::dialogs::host::testing::harness(app);
        let ctx = h.ctx.clone();
        h.state_mut().canvas.focus_page(&ctx);
        h.run_steps(2);
        assert!(h.state().canvas.focused(&ctx), "canvas starts focused");

        h.state_mut().run("ui.zotero.addEditCitation", json!({})).unwrap();
        pump_harness(&mut h, |a| a.zotero.busy.is_none());
        h.run_steps(3);

        let open = h.state().dialog_host.open_dialogs();
        assert!(open.iter().any(|d| d.key.as_deref() == Some(super::ERROR_KEY)), "error dialog should be open: {open:?}");
        assert!(!h.state().canvas.focused(&ctx), "canvas must not keep/steal focus while error dialog is open");
        assert!(!h.state().canvas.focus_pending, "canvas should not queue pending focus behind modal dialog");

        crate::dialogs::host::testing::confirm(&mut h, super::dialog_id(super::ERROR_KEY));
        assert!(h.state().dialog_host.is_empty(), "error dialog should close on OK");
        assert!(h.state().canvas.focused(&ctx), "closing the dialog restores focus to the canvas");
    }

    #[test]
    fn success_while_modal_open_does_not_steal_focus_to_canvas() {
        let free = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap();
        let (ok_addr, server) = fake_zotero(vec![json!(["Application_getActiveDocument", [3]]), json!(["Document_complete", [1]])]);
        let mut app = WordApp::new(Session::new(Document::new()), Services::default());
        app.zotero.options.addr = free;
        let mut h = crate::dialogs::host::testing::harness(app);
        let ctx = h.ctx.clone();
        h.state_mut().canvas.focus_page(&ctx);
        h.run_steps(2);

        h.state_mut().run("ui.zotero.addEditCitation", json!({})).unwrap();
        pump_harness(&mut h, |a| a.zotero.busy.is_none());
        h.run_steps(2);
        assert!(!h.state().dialog_host.is_empty(), "error dialog should be open");

        h.state_mut().zotero.options.addr = ok_addr;
        h.state_mut().run("ui.zotero.refresh", json!({})).unwrap();
        pump_harness(&mut h, |a| a.zotero.busy.is_none());
        server.join().unwrap();
        h.run_steps(2);

        assert!(!h.state().dialog_host.is_empty(), "error dialog should still be open");
        assert!(!h.state().canvas.focused(&ctx), "canvas must not steal focus while modal is open");
        assert!(!h.state().canvas.focus_pending, "canvas should not queue pending focus behind modal dialog");

        crate::dialogs::host::testing::confirm(&mut h, super::dialog_id(super::ERROR_KEY));
        assert!(h.state().dialog_host.is_empty(), "error dialog should close on OK");
        assert!(h.state().canvas.focused(&ctx), "closing the dialog restores focus to the canvas");
    }

    #[test]
    fn failed_bridge_call_surfaces_error_in_status() {
        let (addr, server) = fake_zotero(vec![
            json!(["Application_getActiveDocument", [3]]),
            json!(["Field_setText", [1, 999, "text", false]]),
            json!(["Document_complete", [1]]),
        ]);
        let mut app = WordApp::new(Session::new(Document::from_text("Hello")), Services::default());
        app.zotero.options.addr = addr;
        let ctx = egui::Context::default();
        app.run("ui.zotero.addEditBibliography", json!({})).unwrap();
        pump(&mut app, &ctx, |a| a.zotero.busy.is_none());
        server.join().unwrap();
        let last = app.run("ui.zotero.status", json!({})).unwrap()["last"].clone();
        assert_eq!(last["errors"].as_array().map(Vec::len), Some(1));
        assert!(
            app.status.as_ref().is_some_and(|s| s.text.contains("no field with id 999")),
            "status was {:?}",
            app.status.as_ref().map(|s| &s.text)
        );
    }
}
