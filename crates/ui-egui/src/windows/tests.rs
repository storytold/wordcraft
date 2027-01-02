use std::path::PathBuf;
use std::sync::Arc;

use craft::automation::control::{ControlRequest, Reply};
use craft::host::target::{Caps, Os, ShellInfo};
use craft::host::{Files, Picked, ScriptedFiles};
use craft_ui_test_kit::windows::Windows as Kit;
use egui::{ViewportCommand, ViewportEvent, ViewportId, ViewportInfo};
use serde_json::json;
use wordcraft_doc::StoryRef;
use wordcraft_engine::Session;

use crate::{Services, WordApp};

/// The window kit with the root and child viewports: what each reports about itself and
/// what the frames sent and drew.
struct Rig {
    kit: Kit,
    /// The viewport with OS focus.
    focused: Option<ViewportId>,
    /// Viewports whose next frame carries a close request.
    closing: Vec<ViewportId>,
    /// The window commands of the last frame.
    commands: Vec<(ViewportId, ViewportCommand)>,
    /// The viewports that drew in the last frame, in order.
    drawn: Vec<ViewportId>,
    /// How the viewports asked to open their windows in every frame so far.
    builders: Vec<egui::ViewportBuilder>,
    /// The system cursor each viewport asked for in the last frame.
    cursors: Vec<(ViewportId, egui::CursorIcon)>,
    /// The access tree of each viewport in the last frame.
    trees: Vec<(ViewportId, craft::ui::testing::access::AccessTree)>,
}

impl Rig {
    fn of(kit: Kit) -> Rig {
        Rig {
            kit,
            focused: None,
            closing: Vec::new(),
            commands: Vec::new(),
            drawn: Vec::new(),
            builders: Vec::new(),
            cursors: Vec::new(),
            trees: Vec::new(),
        }
    }

    fn new() -> Rig {
        Rig::of(Kit::new())
    }

    fn with_clipboard() -> Rig {
        let spec = craft::ui::InstallSpec::new(craft::host::target::ShellInfo::default(), Arc::new(craft::ui::testing::windows::FakeSystem::new()))
            .clipboard(craft::platform::clipboard::Clipboard::new(craft::platform::clipboard::MemoryClipboard::default()));
        Rig::of(Kit::with(spec))
    }

    /// A rig whose root is a windowless logical root: every document window is a child.
    fn windowless() -> Rig {
        Self::windowless_on(Os::current())
    }

    fn windowless_on(os: Os) -> Rig {
        let shell = ShellInfo::default().os(os).caps(Caps::native(os));
        let spec = craft::ui::InstallSpec::new(shell, Arc::new(craft::ui::testing::windows::FakeSystem::new()))
            // Use the desktop window model even when the test runs on another platform.
            .windowless_root();
        Rig::of(Kit::with(spec))
    }

    fn ctx(&self) -> egui::Context {
        self.kit.ctx.clone()
    }

    /// Common geometry; child focus and close events are addressed to individual viewports.
    fn info(&self, child: bool) -> ViewportInfo {
        let is_it = |v: &ViewportId| (*v != ViewportId::ROOT) == child;
        let events = if !child && self.closing.contains(&ViewportId::ROOT) { vec![ViewportEvent::Close] } else { Vec::new() };
        // The window host reads a window's facts (focus included) only once it has reported its inner rect.
        let size = if child { egui::vec2(400.0, 300.0) } else { egui::vec2(800.0, 600.0) };
        let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, size);
        ViewportInfo { focused: Some(self.focused.iter().any(is_it)), events, inner_rect: Some(rect), outer_rect: Some(rect), ..Default::default() }
    }

    /// One frame of every window.
    fn frame(&mut self, a: &mut WordApp) {
        self.frame_events(a, Vec::new(), Vec::new());
    }

    /// One frame of every window with explicit root and child input events.
    fn frame_events(&mut self, a: &mut WordApp, root: Vec<egui::Event>, child: Vec<egui::Event>) {
        self.kit.root_info(self.info(false));
        self.kit.child_info(self.info(true));
        self.frame_with_reported_info(a, root, child);
    }

    fn frame_with_reported_info(&mut self, a: &mut WordApp, root: Vec<egui::Event>, child: Vec<egui::Event>) {
        if let Some(focused) = self.focused {
            self.kit.focus(focused);
        }
        for &closing in self.closing.iter().filter(|&&id| id != ViewportId::ROOT) {
            self.kit.close(closing);
        }
        // PLAN: assumed `embed::before_input(ctx, |out| app.frame_input(out))` (sh.A2) from app-hub.
        craft::ui::shell::embed::before_input(&self.kit.ctx, |out| a.frame_input(out));
        let out = self.kit.frame(root, child, |ui| {
            a.logic(ui.ctx());
            // The root window's close request goes through the app's close decision, as the host's frame runs it.
            craft::ui::shell::embed::logic(ui.ctx(), || a.close_decision());
            a.ui(ui);
        });
        self.builders.extend(out.builders.into_iter().map(|(_, b)| b));
        self.commands = out.commands;
        self.drawn = out.trees.iter().map(|(v, _)| *v).collect();
        self.cursors = out.cursors;
        self.trees = out.trees;
        self.closing.clear();
        // A native Close command asks the OS for a close event; the kit records commands
        // without echoing them. Deliver each actual target on the following frame.
        for (viewport, command) in &self.commands {
            if *command == ViewportCommand::Close && !self.closing.contains(viewport) {
                self.closing.push(*viewport);
            }
        }
    }

    fn frames(&mut self, a: &mut WordApp, n: usize) {
        for _ in 0..n {
            self.frame(a);
        }
    }

    /// Focus viewport `id` alone, as the desktop does when a window is clicked.
    fn focus(&mut self, id: ViewportId) {
        self.focused = Some(id);
    }

    /// The window's close button is pressed in the next frame.
    fn close(&mut self, id: ViewportId) {
        self.closing.push(id);
    }

    fn sent(&self, id: ViewportId, cmd: &ViewportCommand) -> bool {
        self.commands.iter().any(|(v, c)| *v == id && c == cmd)
    }
}

fn app(text: &str) -> WordApp {
    let mut a = WordApp::new(Session::new(wordcraft_doc::Document::new()), Services::default());
    a.run("text.insert", json!({"text": text})).unwrap();
    a
}

fn text(a: &WordApp) -> String {
    a.session.doc.plain_text(StoryRef::Body).trim().to_string()
}

#[test]
fn a_reply_draft_keeps_its_target_in_another_window_on_the_same_document() {
    let mut a = app("Shared document");
    let doc = a.session.document_id();
    let first = a.windows.shown();
    let root = a.run("review.newComment", json!({"text": "Original"})).unwrap()["id"].as_u64().unwrap();
    let reply = |a: &mut WordApp, text: &str| {
        u32::try_from(a.run("review.reply", json!({"id": root, "text": text})).unwrap()["id"].as_u64().unwrap()).unwrap()
    };
    let earlier = reply(&mut a, "Earlier reply");
    let target = reply(&mut a, "Target reply");
    crate::panes::set_comment_draft(&mut a, target, "Target draft".into());

    a.new_window();
    assert_ne!(a.windows.shown(), first);
    assert_eq!(a.session.document_id(), doc);
    assert_eq!(a.canvas.comment_draft_id, Some(target));
    assert_eq!(a.canvas.comments.editing.as_ref().unwrap().2, "Target draft");
    a.run("review.resolveComment", json!({"id": root})).unwrap();

    a.show_window(first);
    assert_eq!(a.session.document_id(), doc);
    assert!(a.canvas.comment_draft_id.is_none());
    assert!(a.canvas.comments.editing.is_none());
    let read = |id| a.session.doc.plain_text(StoryRef::Part(a.session.doc.comments[&id].part));
    assert_eq!(read(u32::try_from(root).unwrap()), "Original");
    assert_eq!(read(earlier), "Earlier reply");
    assert_eq!(read(target), "Target draft");
    assert!(a.session.doc.comments.values().all(|comment| comment.resolved));
}

#[test]
fn closing_a_shared_document_window_returns_to_its_peer_not_an_unrelated_document() {
    let mut a = app("Shared draft");
    let doc = a.session.document_id();
    let peer = a.windows.shown();
    a.new_window();
    let closing = a.windows.shown();
    a.run("file.new", json!({})).unwrap();
    a.run("text.insert", json!({"text": "Other draft"})).unwrap();
    let other = a.session.document_id();
    a.show_window(closing);
    a.close_window(closing);
    assert_eq!(a.windows.shown(), peer, "the remaining window on this document comes forward");
    assert_eq!(a.session.document_id(), doc);
    assert_eq!(text(&a), "Shared draft");
    assert!(a.session.dirty && a.session.is_open(other));
    assert_eq!(a.window_count(), 2);
}

#[test]
fn a_second_dirty_window_close_keeps_the_first_windows_save_prompt() {
    let mut a = app("First draft");
    let first = a.windows.shown();
    let first_doc = a.session.document_id();
    a.run("file.new", json!({})).unwrap();
    a.run("text.insert", json!({"text": "Second draft"})).unwrap();
    let second = a.windows.shown();
    let second_doc = a.session.document_id();
    a.close_window(first);
    let original = a.closing.as_ref().unwrap().prompt;
    a.close_window(second);
    let close = a.closing.as_ref().unwrap();
    assert_eq!(close.guard.current(), Some(&first_doc), "a close already asking must not be replaced");
    assert_eq!(close.prompt, original);
    a.show_window(first);
    a.run("ui.saveChanges", json!({"answer": "cancel"})).unwrap();
    assert!(a.closing.is_none());
    assert!(a.session.is_open(first_doc) && a.session.is_open(second_doc));
    a.close_window(second);
    a.run("ui.saveChanges", json!({"answer": "dontSave"})).unwrap();
    assert!(a.session.is_open(first_doc) && !a.session.is_open(second_doc));
    assert_eq!(text(&a), "First draft");
    assert!(a.session.dirty);
}

#[test]
fn an_answer_in_a_parked_windows_prompt_is_consumed_without_losing_either_draft() {
    let mut rig = Rig::new();
    let mut a = app("First draft");
    rig.frames(&mut a, 2);
    let first = a.windows.shown();
    a.run("file.new", json!({})).unwrap();
    a.run("text.insert", json!({"text": "Second draft"})).unwrap();
    let second = a.windows.shown();
    a.close_window(first);
    let id = a.closing.as_ref().unwrap().prompt.unwrap();
    a.dialog_host.cancel_by_id(&rig.ctx(), id);
    a.show_window(second);
    a.pump_close_prompt();
    assert!(a.closing.is_none(), "the answered prompt must not leave a permanent close hold");
    assert_eq!(a.windows.shown(), second, "polling a parked prompt preserves the active window");
    assert_eq!(text(&a), "Second draft");
    assert!(a.session.dirty);
    a.show_window(first);
    assert_eq!(text(&a), "First draft");
    assert!(a.session.dirty);
}

#[test]
fn a_host_without_native_windows_closes_the_document_it_shows() {
    let mut a = app("Behind");
    let behind = a.session.document_id();
    a.ctx = Some(crate::test_harness::context());
    a.run("file.new", json!({})).unwrap();
    a.run("text.insert", json!({"text": "Shown"})).unwrap();
    let shown = a.session.document_id();
    assert_eq!(a.close_decision(), craft::ui::shell::embed::CloseDecision::Hold);
    assert_eq!(a.closing.as_ref().unwrap().guard.current(), Some(&shown));
    a.run("ui.saveChanges", json!({"answer": "dontSave"})).unwrap();
    assert!(!a.session.is_open(shown) && a.session.is_open(behind));
    assert_eq!(text(&a), "Behind");
    assert!(a.session.dirty);
}

#[test]
fn an_embedded_host_does_not_close_a_cached_child_viewport() {
    let mut rig = Rig::new();
    let mut a = app("Behind");
    rig.frames(&mut a, 2);
    a.run("file.new", json!({})).unwrap();
    a.run("text.insert", json!({"text": "Shown"})).unwrap();
    let shown = a.session.document_id();
    rig.frames(&mut a, 2);
    assert_ne!(a.active_viewport(), ViewportId::ROOT);
    rig.ctx().set_embed_viewports(true);
    assert_eq!(a.active_viewport(), ViewportId::ROOT, "the embedded document is drawn in the root, not its old OS viewport");
    assert_eq!(a.close_decision(), craft::ui::shell::embed::CloseDecision::Hold);
    assert_eq!(a.closing.as_ref().unwrap().guard.current(), Some(&shown));
}

#[test]
fn control_close_targets_the_active_child_and_preserves_the_root_document() {
    let mut rig = Rig::new();
    let mut a = app("Root draft");
    let root_doc = a.session.document_id();
    rig.frames(&mut a, 2);
    a.run("file.new", json!({})).unwrap();
    a.run("text.insert", json!({"text": "Child draft"})).unwrap();
    let child_doc = a.session.document_id();
    rig.frames(&mut a, 2);
    let child = a.active_viewport();
    assert_ne!(child, ViewportId::ROOT);
    let (req, _) = ControlRequest::new("ui.closeWindow", json!({}));
    assert!(matches!(crate::control::handle(&mut a, &rig.ctx(), &req), Reply::Done(_)));
    rig.frame(&mut a);
    assert!(rig.sent(child, &ViewportCommand::Close), "the request must reach the active child, not the root");
    rig.frames(&mut a, 2);
    assert_eq!(a.closing.as_ref().unwrap().guard.current(), Some(&child_doc));
    a.run("ui.saveChanges", json!({"answer": "dontSave"})).unwrap();
    assert!(a.session.is_open(root_doc) && !a.session.is_open(child_doc));
    assert_eq!(text(&a), "Root draft");
    assert!(a.session.dirty);
}

#[test]
fn native_close_events_address_only_the_requested_one_of_three_documents() {
    for close_root in [true, false] {
        let mut rig = Rig::new();
        let mut a = app("Root");
        let root = a.session.document_id();
        rig.frames(&mut a, 2);
        a.run("file.new", json!({})).unwrap();
        a.run("text.insert", json!({"text": "First child"})).unwrap();
        let child_doc = a.session.document_id();
        rig.frames(&mut a, 2);
        let child = a.active_viewport();
        a.run("file.new", json!({})).unwrap();
        a.run("text.insert", json!({"text": "Other child"})).unwrap();
        let other = a.session.document_id();
        rig.frames(&mut a, 2);
        rig.close(if close_root { ViewportId::ROOT } else { child });
        rig.frames(&mut a, 2);
        let target = if close_root { root } else { child_doc };
        assert_eq!(a.closing.as_ref().unwrap().guard.current(), Some(&target));
        a.run("ui.saveChanges", json!({"answer": "dontSave"})).unwrap();
        assert!(!a.session.is_open(target));
        assert!(a.session.is_open(other) && a.session.document_dirty(other));
        let kept = if close_root { child_doc } else { root };
        assert!(a.session.is_open(kept) && a.session.document_dirty(kept));
        assert_eq!(a.window_count(), 2);
    }
}

#[test]
fn replacing_a_guarded_document_does_not_leave_a_permanent_close_hold() {
    let mut a = app("Replaced draft");
    a.run("file.close", json!({})).unwrap();
    a.session.set_document(wordcraft_doc::Document::new());
    a.sync_document();
    assert!(a.closing.is_none(), "a guard cannot keep waiting for a document that no longer exists");
    a.run("text.insert", json!({"text": "Replacement"})).unwrap();
    a.run("file.close", json!({})).unwrap();
    assert_eq!(a.closing.as_ref().unwrap().guard.current(), Some(&a.session.document_id()));
    a.run("ui.saveChanges", json!({"answer": "cancel"})).unwrap();
    assert!(a.closing.is_none() && a.session.dirty);
    assert_eq!(text(&a), "Replacement");
}

#[test]
fn a_queued_request_wakes_the_window_that_must_handle_it() {
    let mut rig = Rig::new();
    let mut a = app("Root");
    let root = a.windows.shown();
    rig.frames(&mut a, 2);
    a.run("file.new", json!({})).unwrap();
    rig.frames(&mut a, 2);
    let (child_doc, child) = (a.session.document_id(), a.active_viewport());
    a.show_window(root);
    let wakes = Arc::new(std::sync::Mutex::new(Vec::new()));
    let callback = wakes.clone();
    rig.ctx().set_repaint_observer(move |request| callback.lock().unwrap().push(request.viewport_id));
    assert!(a.queue_for_window(child_doc, &json!({"document": child_doc, "dialog": "print"})));
    assert!(wakes.lock().unwrap().contains(&child), "an idle child must wake to show its request");
}

#[test]
fn a_second_clean_window_close_waits_for_the_original_prompt() {
    let mut rig = Rig::new();
    let mut a = WordApp::new(Session::new(wordcraft_doc::Document::new()), Services::default());
    let root_doc = a.session.document_id();
    rig.frames(&mut a, 2);
    a.run("file.new", json!({})).unwrap();
    a.run("text.insert", json!({"text": "Child draft"})).unwrap();
    let child_doc = a.session.document_id();
    rig.frames(&mut a, 2);
    a.close_window(a.windows.shown());
    a.close_window(a.windows.root_key());
    rig.frames(&mut a, 3);
    assert_eq!(a.window_count(), 2, "a second close must wait, including an unrelated clean window");
    assert!(a.session.is_open(root_doc));
    assert_eq!(a.closing.as_ref().unwrap().guard.current(), Some(&child_doc));
    let id = a.closing.as_ref().unwrap().prompt.unwrap();
    assert!(a.dialog_host.cancel_by_id(&rig.ctx(), id), "the first window still owns an answerable prompt");
    rig.frame(&mut a);
    assert!(a.closing.is_none() && a.session.dirty);
    assert_eq!(text(&a), "Child draft");
    a.close_window(a.windows.root_key());
    rig.frames(&mut a, 3);
    assert_eq!(a.window_count(), 1, "after Cancel the clean window can close normally");
    assert!(!a.session.is_open(root_doc) && a.session.is_open(child_doc));
}

fn parked_prompt_answer(answer: craft::quit::CloseAnswer, name: &str, saved_text: &str) {
    let path = docx_on_disk(name, "First");
    let mut rig = Rig::new();
    let mut a = app("First");
    a.run("file.save", json!({"path": path.to_string_lossy()})).unwrap();
    // Keep the synthetic edit unsaved while the real per-window logic ticks AutoSave.
    a.run("file.autosave", json!({"value": false})).unwrap();
    a.run("text.insert", json!({"text": " edited"})).unwrap();
    rig.frames(&mut a, 2);
    let (first, first_doc) = (a.windows.shown(), a.session.document_id());
    a.run("file.new", json!({})).unwrap();
    a.run("text.insert", json!({"text": "Second draft"})).unwrap();
    let (second, second_doc) = (a.windows.shown(), a.session.document_id());
    rig.frames(&mut a, 2);
    assert!(a.session.document_dirty(first_doc), "the fixture must retain unsaved work before closing");
    a.close_window(first);
    rig.frame(&mut a);
    assert!(a.enter_window(first), "the recorded prompt owner remains open");
    let id = a.closing.as_ref().unwrap().prompt.unwrap();
    a.dialog_host.get_mut_by_id::<craft::ui::dialog::HostedUnsavedChangesDialog>(id).unwrap().set_answer(answer);
    assert!(a.dialog_host.confirm_by_id(&rig.ctx(), id));
    a.show_window(second);
    rig.frames(&mut a, 3);
    assert!(a.closing.is_none());
    assert!(!a.session.is_open(first_doc) && a.session.is_open(second_doc));
    assert_eq!(text(&a), "Second draft");
    assert!(a.session.dirty, "the other document must not be marked saved");
    let mut saved = Session::new(wordcraft_doc::Document::new());
    saved.run("file.open", &json!({"path": path.to_string_lossy()})).unwrap();
    assert_eq!(saved.doc.plain_text(StoryRef::Body).trim(), saved_text);
    std::fs::remove_dir_all(path.parent().unwrap()).ok();
}

#[test]
fn save_answers_belong_to_the_prompt_window_even_after_another_window_is_shown() {
    parked_prompt_answer(craft::quit::CloseAnswer::Save, "guard-owner-save", "First edited");
}

#[test]
fn discard_answers_belong_to_the_prompt_window_even_after_another_window_is_shown() {
    parked_prompt_answer(craft::quit::CloseAnswer::DontSave, "guard-owner-discard", "First");
}

#[test]
fn a_programmatic_second_close_waits_for_the_original_prompt() {
    let mut a = app("Kept draft");
    let (first, document) = (a.windows.shown(), a.session.document_id());
    a.run("file.new", json!({})).unwrap();
    let clean = a.windows.shown();
    a.close_window(first);
    let prompt = a.closing.as_ref().unwrap().prompt;
    a.show_window(clean);
    let result = a.execute("file.close", json!({})).unwrap();
    assert_eq!(a.window_count(), 2, "a direct close must wait too, even for a clean document");
    assert_eq!(result["done"], false);
    assert_eq!(a.closing.as_ref().unwrap().prompt, prompt);
    assert_eq!(a.closing.as_ref().unwrap().guard.current(), Some(&document));
    a.run("ui.saveChanges", json!({"answer": "cancel"})).unwrap();
    assert!(a.closing.is_none() && a.session.document_dirty(document));
    a.show_window(clean);
    a.execute("file.close", json!({})).unwrap();
    assert_eq!(a.window_count(), 1);
    assert_eq!(text(&a), "Kept draft");
}

#[derive(Clone, Copy, Debug)]
enum RepeatedClose {
    User,
    Guard,
    Direct,
}

fn repeat_close(a: &mut WordApp, call: RepeatedClose) -> serde_json::Value {
    match call {
        RepeatedClose::User => a.run("file.close", json!({})),
        RepeatedClose::Guard => a.begin_closing(craft::quit::CloseScope::Close, vec![a.session.document_id()], "file.close".into(), json!({})),
        RepeatedClose::Direct => a.execute("file.close", json!({})),
    }
    .unwrap()
}

fn close_waiting_in_another_window() -> (WordApp, u64, u64, u64) {
    let mut a = app("Original draft");
    let (owner, original) = (a.windows.shown(), a.session.document_id());
    a.run("file.new", json!({})).unwrap();
    a.run("text.insert", json!({"text": "Other draft"})).unwrap();
    let (other, document) = (a.windows.shown(), a.session.document_id());
    a.close_window(owner);
    a.show_window(other);
    (a, original, other, document)
}

fn assert_stale_close_reports_cancelled(call: RepeatedClose) {
    let (mut a, original, _, document) = close_waiting_in_another_window();
    // An external close can arrive before the next frame reconciles the parked prompt.
    a.session.close_document(original).unwrap();
    assert!(a.closing.is_some());
    let result = repeat_close(&mut a, call);
    assert!(a.closing.is_none(), "{call:?}: the obsolete operation ended");
    assert_eq!(result["done"], false, "{call:?}: {result}");
    assert!(result.get("pending").is_none(), "{call:?}: a cancelled operation cannot still be pending: {result}");
    assert_eq!(a.session.document_id(), document);
    assert!(a.session.is_open(document) && a.session.dirty, "{call:?}: the unrelated draft stays open and unsaved");
    assert_eq!(text(&a), "Other draft");
    let next = a.run("file.close", json!({})).unwrap();
    assert_eq!(next["pending"], "saveChanges", "{call:?}: a later close can ask normally");
    assert_eq!(a.closing.as_ref().unwrap().guard.current(), Some(&document));
    a.run("ui.saveChanges", json!({"answer": "cancel"})).unwrap();
    assert!(a.closing.is_none() && a.session.dirty);
}

#[test]
fn a_stale_user_close_reports_cancellation_without_closing_the_other_draft() {
    assert_stale_close_reports_cancelled(RepeatedClose::User);
}

#[test]
fn a_stale_guard_close_reports_cancellation_without_closing_the_other_draft() {
    assert_stale_close_reports_cancelled(RepeatedClose::Guard);
}

#[test]
fn a_stale_direct_close_reports_cancellation_without_closing_the_other_draft() {
    assert_stale_close_reports_cancelled(RepeatedClose::Direct);
}

#[test]
fn repeated_close_callers_report_pending_only_for_a_live_operation() {
    for call in [RepeatedClose::User, RepeatedClose::Guard, RepeatedClose::Direct] {
        let (mut a, original, other, document) = close_waiting_in_another_window();
        let prompt = a.closing.as_ref().unwrap().prompt;
        let result = repeat_close(&mut a, call);
        assert_eq!(result["done"], false, "{call:?}: {result}");
        assert_eq!(result["pending"], "close", "{call:?}: {result}");
        assert_eq!(a.closing.as_ref().unwrap().prompt, prompt, "{call:?}: keep the original prompt");
        assert_eq!(a.closing.as_ref().unwrap().guard.current(), Some(&original));
        assert!(a.session.is_open(original) && a.session.is_open(document));
        a.show_window(other);
        assert_eq!(text(&a), "Other draft");
        assert!(a.session.dirty);
        a.run("ui.saveChanges", json!({"answer": "cancel"})).unwrap();
        assert!(a.closing.is_none());
    }
}

#[test]
fn native_close_entries_consume_a_stale_operation_without_closing_another_window() {
    for root in [false, true] {
        let (mut a, original, other, document) = close_waiting_in_another_window();
        let mut rig = Rig::new();
        rig.frames(&mut a, 2);
        a.show_window(other);
        a.session.close_document(original).unwrap();
        if root {
            assert!(matches!(a.close_decision(), craft::ui::shell::embed::CloseDecision::Hold));
        } else {
            a.close_window(a.windows.shown());
        }
        assert!(a.closing.is_none(), "the stale operation was consumed");
        assert_eq!(a.session.document_id(), document);
        assert_eq!(text(&a), "Other draft");
        assert!(a.session.is_open(document) && a.session.dirty, "neither native entry closes the unrelated draft");
    }
}

#[test]
fn an_answer_from_another_view_closes_only_the_recorded_prompt_window() {
    let mut a = app("Shared draft");
    let owner = a.windows.shown();
    a.close_window(owner);
    a.new_window();
    let peer = a.windows.shown();
    assert_ne!(peer, owner);
    a.run("ui.saveChanges", json!({"answer": "dontSave"})).unwrap();
    assert_eq!(a.window_count(), 1);
    assert_eq!(a.windows.shown(), peer, "the answer must close the prompt's view, not the active peer");
    assert!(a.closing.is_none() && a.session.dirty);
    assert_eq!(text(&a), "Shared draft");
}

#[test]
fn switching_documents_in_one_window_cancels_its_obsolete_guard() {
    let mut a = app("Kept first draft");
    a.windows.single();
    let first = a.session.document_id();
    a.run("file.close", json!({})).unwrap();
    a.run("file.new", json!({})).unwrap();
    assert!(a.closing.is_none(), "the discarded prompt must not leave a close hold behind");
    assert!(a.session.is_open(first) && a.session.document_dirty(first));
    a.run("text.insert", json!({"text": "Second draft"})).unwrap();
    a.run("file.close", json!({})).unwrap();
    assert_eq!(a.closing.as_ref().unwrap().guard.current(), Some(&a.session.document_id()));
    a.run("ui.saveChanges", json!({"answer": "cancel"})).unwrap();
    assert!(a.closing.is_none() && a.session.dirty);
}

#[test]
fn externally_closing_a_guarded_background_document_releases_the_close_hold() {
    let mut rig = Rig::new();
    let mut a = app("First");
    let (first, first_doc) = (a.windows.shown(), a.session.document_id());
    rig.frames(&mut a, 2);
    a.run("file.new", json!({})).unwrap();
    a.run("text.insert", json!({"text": "Second"})).unwrap();
    let second = a.windows.shown();
    rig.frames(&mut a, 2);
    a.close_window(first);
    rig.frame(&mut a);
    a.show_window(second);
    a.session.close_document(first_doc).unwrap();
    a.sync_document();
    assert!(a.closing.is_none(), "reconcile the obsolete guard before pruning its host or returning early");
    rig.frames(&mut a, 2);
    a.close_window(second);
    a.run("ui.saveChanges", json!({"answer": "cancel"})).unwrap();
    assert!(!a.quit());
    a.run("ui.saveChanges", json!({"answer": "dontSave"})).unwrap();
    assert!(a.quit_requested);
}

/// What the window asks: `saveChanges` while a close waits on the Save prompt, else the key of the
/// first open dialog.
fn prompt(a: &WordApp) -> Option<String> {
    if a.closing.as_ref().is_some_and(|c| c.prompt.is_some()) {
        return Some("saveChanges".to_owned());
    }
    a.dialog_host.open_dialogs().into_iter().find_map(|d| d.key)
}

/// New opens the document in a second native window, focused, with a fresh interface; the
/// first keeps its document, its ribbon tab and its open dialog, and gets them back when it
/// is focused again.
#[test]
fn new_opens_a_second_window_and_each_keeps_its_state() {
    let mut rig = Rig::new();
    let mut a = app("First");
    let first = a.session.document_id();
    rig.frames(&mut a, 3);
    a.ui.tab = "Insert".into();
    a.run("ui.dialog", json!({"name": "paragraph"})).unwrap();
    assert_eq!(prompt(&a).as_deref(), Some("paragraph"));

    a.run("file.new", json!({})).unwrap();
    let second = a.session.document_id();
    assert_ne!(second, first);
    assert_eq!(a.window_count(), 2);
    assert!(a.dialog_host.is_empty() && a.ui.tab == crate::DEFAULT_TAB, "the new window starts afresh");
    rig.frames(&mut a, 3);
    let child = a.active_viewport();
    assert_ne!(child, ViewportId::ROOT, "the new window has a viewport of its own, the one its container names");
    assert!(rig.drawn.contains(&child) && rig.drawn.contains(&ViewportId::ROOT), "both windows draw each frame: {:?}", rig.drawn);
    assert!(a.window_title().starts_with("Document2"), "{}", a.window_title());
    assert_eq!(a.session.document_id(), second);
    a.run("text.insert", json!({"text": "Second"})).unwrap();

    rig.focus(ViewportId::ROOT);
    rig.frames(&mut a, 2);
    assert_eq!(a.active_viewport(), ViewportId::ROOT);
    assert_eq!(a.session.document_id(), first);
    assert_eq!((text(&a), a.ui.tab.as_str(), prompt(&a).as_deref()), ("First".into(), "Insert", Some("paragraph")));
    rig.focus(child);
    rig.frames(&mut a, 2);
    assert_eq!((text(&a), a.ui.tab.as_str(), prompt(&a).as_deref()), ("Second".into(), crate::DEFAULT_TAB, None));
}

/// Each window has its own key, and the root window's stays `main` when it adopts another entry.
#[test]
fn window_keys_differ_and_the_root_keeps_main() {
    let mut rig = Rig::new();
    let mut a = app("First");
    rig.frames(&mut a, 2);
    assert_eq!(a.windows.window_key().as_str(), crate::windows::WindowKey::main().as_str());
    a.run("file.new", json!({})).unwrap();
    rig.frames(&mut a, 2);
    let second = a.windows.window_key();
    assert_eq!(second.as_str(), format!("window-{}", a.windows.shown()));
    assert_ne!(second.as_str(), crate::windows::WindowKey::main().as_str());

    // The root window's close button closes that window alone; its document has unsaved text, so it asks first.
    rig.close(ViewportId::ROOT);
    rig.frame(&mut a);
    assert_eq!(prompt(&a).as_deref(), Some("saveChanges"));
    a.run("ui.saveChanges", json!({"answer": "dontSave"})).unwrap();
    rig.frame(&mut a);
    assert_eq!(a.window_count(), 1);
    assert_eq!(a.windows.window_key().as_str(), crate::windows::WindowKey::main().as_str(), "the adopted entry is the root's");
}

fn docx_on_disk(name: &str, body: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("wordcraft-windows-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(format!("{name}.docx"));
    let mut s = Session::new(wordcraft_doc::Document::new());
    s.run("text.insert", &json!({"text": body})).unwrap();
    s.run("file.save", &json!({"path": path.to_string_lossy()})).unwrap();
    path
}

/// Open of a file a window already shows brings that window to the front; Open with only an
/// untouched blank document open replaces it in its own window.
#[test]
fn open_focuses_the_files_window_or_reuses_a_blank_one() {
    let path = docx_on_disk("report", "Report");
    let mut rig = Rig::new();
    let mut a = WordApp::new(Session::new(wordcraft_doc::Document::new()), Services::default());
    rig.frames(&mut a, 2);
    let window = a.windows.shown();
    a.run("file.open", json!({"path": path.to_string_lossy()})).unwrap();
    assert_eq!((a.window_count(), a.windows.shown(), text(&a).as_str()), (1, window, "Report"), "the blank document's window shows it");
    let report = a.session.document_id();

    a.run("file.new", json!({})).unwrap();
    rig.frames(&mut a, 2);
    assert_eq!(a.window_count(), 2);
    assert_ne!(a.session.document_id(), report);
    let r = a.run("file.open", json!({"path": path.to_string_lossy()})).unwrap();
    assert_eq!(r["alreadyOpen"], true);
    assert_eq!((a.window_count(), a.windows.shown(), a.session.document_id()), (2, window, report));
    rig.frames(&mut a, 1);
    assert!(rig.sent(ViewportId::ROOT, &ViewportCommand::Focus), "the file's window comes to the front");
    assert_eq!(a.session.document_id(), report);
    std::fs::remove_dir_all(path.parent().unwrap()).ok();
}

/// A window's close button closes it, asking first about unsaved changes; after Don't Save the
/// other window comes forward. When the root's window closes, the other window moves into the
/// root viewport and keeps its page's place.
#[test]
fn closing_a_window_asks_first_and_the_root_adopts_another() {
    let mut rig = Rig::new();
    let mut a = app("Kept");
    a.run("file.save", json!({"path": docx_on_disk("kept", "Kept").to_string_lossy()})).unwrap();
    let kept = a.session.document_id();
    rig.frames(&mut a, 2);
    a.run("file.new", json!({})).unwrap();
    a.run("text.insert", json!({"text": "Dropped"})).unwrap();
    rig.frames(&mut a, 2);
    let child = a.active_viewport();

    rig.close(child);
    rig.frame(&mut a);
    assert_eq!(prompt(&a).as_deref(), Some("saveChanges"), "the dirty window asks");
    assert_eq!((a.window_count(), a.active_viewport()), (2, child));
    a.run("ui.saveChanges", json!({"answer": "dontSave"})).unwrap();
    assert_eq!((a.window_count(), a.session.document_id(), text(&a).as_str()), (1, kept, "Kept"));
    assert_eq!(a.active_viewport(), ViewportId::ROOT);
    rig.frames(&mut a, 2);
    assert_eq!(rig.drawn, [ViewportId::ROOT], "the closed window's viewport is gone");

    a.run("file.new", json!({})).unwrap();
    let other = a.windows.shown();
    rig.frames(&mut a, 2);
    let offset = a.canvas.view.offset;
    rig.close(ViewportId::ROOT);
    assert!(a.closes_a_window(), "the host leaves the root's close to the app");
    rig.frame(&mut a);
    assert!(!rig.sent(ViewportId::ROOT, &ViewportCommand::Close), "the app keeps running");
    assert!(!a.quit_requested);
    assert_eq!((a.window_count(), a.windows.shown()), (1, other));
    assert_eq!(a.windows.root.get(), other, "the remaining window is the root's entry");
    assert_eq!(a.active_viewport(), ViewportId::ROOT, "the remaining window moved into the root viewport");
    assert_eq!(a.canvas.view.offset, offset, "its page stays where it was");
    rig.frames(&mut a, 2);
    assert_eq!(rig.drawn, [ViewportId::ROOT]);
    assert!(a.has_document() && a.session.documents().len() == 1);
}

/// A request an agent's command makes for the document of another window is that window's:
/// Print opens the Print page there when it draws, and the active window and document stay
/// as they are, so the agent's next command works where it did.
#[test]
fn a_request_for_another_windows_document_is_handled_there() {
    let mut rig = Rig::new();
    let mut a = app("First");
    let first = a.session.document_id();
    let first_window = a.windows.shown();
    rig.frames(&mut a, 2);
    a.run("file.new", json!({})).unwrap();
    let second = a.session.document_id();
    rig.frames(&mut a, 2);
    let child = a.active_viewport();
    a.session.with_document(first, |s| s.run("file.print", &json!({}))).unwrap().unwrap();
    for req in std::mem::take(&mut a.session.ui_requests) {
        assert_eq!(req["document"], first);
        a.handle_request(&req);
    }
    assert_eq!((a.session.document_id(), a.active_viewport()), (second, child), "the active document stays");
    assert!(!a.ui.backstage);
    rig.frames(&mut a, 2);
    assert_eq!((a.session.document_id(), a.active_viewport()), (second, child));
    assert!(!a.ui.backstage, "the active window keeps its page");
    let other = a.windows.get(first_window).and_then(|w| w.ui.as_ref()).map(|w| (w.backstage, w.backstage_page.as_str()));
    assert_eq!(other, Some((true, "print")), "the Print page opened in the document's window");
}

#[test]
fn finishing_a_mail_merge_dismisses_the_dialog_in_the_source_window() {
    for (command, print) in [("mailings.finish", false), ("mailings.printDocuments", true)] {
        let mut rig = Rig::windowless();
        let mut a = app("Dear ");
        a.run("mailings.recipients", json!({"csv": "Name\nAda"})).unwrap();
        a.run("mailings.insertField", json!({"field": "Name"})).unwrap();
        rig.frames(&mut a, 2);
        let source = a.windows.shown();
        let original = a.session.document_id();
        a.run(command, json!({})).unwrap();
        rig.frames(&mut a, 2);
        let dialog = a.dialog_host.open_dialogs()[0].id;
        let _ = a.dialog_host.confirm_by_id(&rig.ctx(), dialog);

        rig.frames(&mut a, 4);
        assert_ne!(a.windows.shown(), source, "{command} brings the merged document forward");
        assert_ne!(a.session.document_id(), original);
        assert_eq!(text(&a), "Dear Ada");
        assert_eq!(a.ui.backstage, print, "only Merge to Printer opens Backstage");
        if print {
            assert_eq!(a.ui.backstage_page, "print");
        }
        let source_dialogs = a.window_dialog_host_mut(source).unwrap().open_dialogs();
        assert!(source_dialogs.is_empty(), "{command} closes the source dialog");
    }
}

/// Quitting from the Start screen's empty window asks about the documents other windows
/// show (one an agent made and typed in).
#[test]
fn quitting_from_the_empty_window_asks_about_the_other_windows() {
    let mut rig = Rig::new();
    let mut a = WordApp::new(Session::new(wordcraft_doc::Document::new()), Services::default());
    rig.frames(&mut a, 2);
    a.run("file.close", json!({})).unwrap();
    assert!(!a.has_document());
    let empty = a.windows.shown();
    let placeholder = a.session.document_id();
    let other = a.session.with_document(placeholder, |s| s.add_document(wordcraft_doc::Document::new())).unwrap();
    a.session.with_document(other, |s| s.run("text.insert", &json!({"text": "Agent"}))).unwrap().unwrap();
    rig.frames(&mut a, 2);
    assert_eq!((a.window_count(), a.windows.shown()), (2, empty), "the agent's document has a window behind");
    assert!(!a.has_document());

    assert!(!a.quit());
    assert_eq!((a.session.document_id(), prompt(&a).as_deref(), text(&a).as_str()), (other, Some("saveChanges"), "Agent"));
    assert_ne!(a.windows.shown(), empty, "the document's own window asks");
    a.run("ui.saveChanges", json!({"answer": "dontSave"})).unwrap();
    assert!(a.quit_requested);
}

/// A window whose document closed without the windows following (an agent closed it) isn't
/// drawn or made active; the next frame closes it.
#[test]
fn a_window_whose_document_closed_is_not_entered() {
    let mut rig = Rig::new();
    let mut a = app("First");
    let first = a.session.document_id();
    let first_window = a.windows.shown();
    rig.frames(&mut a, 2);
    a.run("file.new", json!({})).unwrap();
    let (second, second_window) = (a.session.document_id(), a.windows.shown());
    rig.frames(&mut a, 2);
    a.session.close_document(first).unwrap();
    assert!(!a.enter_window(first_window));
    assert_eq!((a.windows.shown(), a.session.document_id()), (second_window, second));
    rig.frames(&mut a, 2);
    assert_eq!((a.window_count(), a.session.document_id()), (1, second));
}

/// Quitting with two documents of unsaved changes asks about each in its window, the window
/// coming to the front; Cancel keeps both.
#[test]
fn quitting_asks_about_each_document_in_its_window() {
    let mut rig = Rig::new();
    let mut a = app("One");
    let one = a.session.document_id();
    rig.frames(&mut a, 2);
    a.run("file.new", json!({})).unwrap();
    a.run("text.insert", json!({"text": "Two"})).unwrap();
    let two = a.session.document_id();
    rig.frames(&mut a, 2);
    // Read once the window has drawn: before that it has no viewport and the root stands in.
    let child = a.active_viewport();
    assert_ne!(child, ViewportId::ROOT);

    assert!(!a.quit());
    assert_eq!((a.session.document_id(), prompt(&a).as_deref()), (two, Some("saveChanges")), "the active window asks first");
    a.run("ui.saveChanges", json!({"answer": "cancel"})).unwrap();
    assert!(!a.quit_requested);
    assert_eq!((a.window_count(), a.session.documents().len()), (2, 2), "Cancel keeps both");

    assert!(!a.quit());
    a.run("ui.saveChanges", json!({"answer": "dontSave"})).unwrap();
    assert_eq!((a.session.document_id(), prompt(&a).as_deref()), (one, Some("saveChanges")), "then the other window asks");
    assert_eq!(a.window_count(), 1);
    rig.frame(&mut a);
    assert!(rig.sent(ViewportId::ROOT, &ViewportCommand::Focus), "its window comes to the front");
    assert!(!rig.drawn.contains(&child));
    a.run("ui.saveChanges", json!({"answer": "dontSave"})).unwrap();
    assert!(a.quit_requested);
}

/// The app menu's Quit (`ui.quit`) asks about unsaved documents like the Dock's Quit, instead of
/// closing one window (#8709).
#[test]
fn quit_command_asks_about_each_unsaved_document() {
    let mut rig = Rig::new();
    let mut a = app("One");
    rig.frames(&mut a, 2);
    a.run("file.new", json!({})).unwrap();
    a.run("text.insert", json!({"text": "Two"})).unwrap();
    rig.frames(&mut a, 2);
    a.run("ui.quit", json!({})).unwrap();
    assert_eq!(prompt(&a).as_deref(), Some("saveChanges"));
    a.run("ui.saveChanges", json!({"answer": "dontSave"})).unwrap();
    assert_eq!(prompt(&a).as_deref(), Some("saveChanges"), "the other document asks too");
    assert!(!a.quit_requested);
    a.run("ui.saveChanges", json!({"answer": "dontSave"})).unwrap();
    assert!(a.quit_requested);
}

fn window_labels(a: &WordApp) -> Vec<String> {
    let mut l: Vec<String> = a.switch_windows_entries().into_iter().map(|(_, label, _)| label).collect();
    l.sort();
    l
}

/// View › New Window opens a second window on the document, titled `Name:1` / `Name:2`. Text
/// typed in one shows in the other; each keeps its own caret and zoom. Typing in a window
/// whose caret was in text the other window deleted lands at the end of what is left, and
/// Undo in that window undoes its own typing, then the other window's delete.
#[test]
fn new_window_shows_the_document_twice_each_with_its_own_caret_and_zoom() {
    let mut rig = Rig::new();
    let mut a = app("Hello world");
    let doc = a.session.document_id();
    rig.frames(&mut a, 2);
    a.run("view.newWindow", json!({})).unwrap();
    assert_eq!((a.window_count(), a.session.document_id()), (2, doc));
    rig.frames(&mut a, 3);
    let b = a.active_viewport();
    assert_ne!(b, ViewportId::ROOT);
    assert_eq!(window_labels(&a), ["Document1:1 •", "Document1:2 •"]);
    assert_eq!(a.window_title(), super::title("Document1:2", true));

    a.run("view.zoom", json!({"value": 150})).unwrap();
    a.run("text.insert", json!({"text": "!"})).unwrap();
    rig.focus(ViewportId::ROOT);
    rig.frames(&mut a, 2);
    assert_eq!(a.active_viewport(), ViewportId::ROOT);
    assert_eq!(text(&a), "Hello world!", "the edit shows in the other window");
    assert_eq!((a.session.view.zoom, a.session.sel.focus.off), (1.0, 11), "window A keeps its zoom and caret");

    a.run("select.text", json!({"text": " world!"})).unwrap();
    a.run("text.delete", json!({})).unwrap();
    rig.focus(b);
    rig.frames(&mut a, 2);
    assert_eq!(a.active_viewport(), b);
    assert!((a.session.view.zoom - 1.5).abs() < 1e-6, "window B keeps its zoom");
    a.run("text.insert", json!({"text": "?"})).unwrap();
    assert_eq!(text(&a), "Hello?", "B's caret was clamped into what is left");
    a.run("edit.undo", json!({})).unwrap();
    assert_eq!(text(&a), "Hello");
    a.run("edit.undo", json!({})).unwrap();
    assert_eq!(text(&a), "Hello world!", "Undo in B undoes A's delete");
    rig.frames(&mut a, 2);
    assert_eq!(a.session.documents().len(), 1);
}

/// With two more windows open, one on the same document and one on another, every frame draws all three. A shape clicked in
/// a drawing canvas stays picked through that: a drag moves the shape in its canvas, and Delete takes it and not the whole
/// canvas (#11742).
#[test]
fn other_windows_leave_the_shape_clicked_in_a_canvas_picked() {
    use wordcraft_engine::cmd::canvas::{selected_canvas, selected_member};
    let mut rig = Rig::new();
    let mut a = app("Drawing");
    a.run("insert.canvas", json!({"width": 300, "height": 200})).unwrap();
    for kind in ["rectangle", "ellipse"] {
        a.run("insert.shape", json!({"kind": kind})).unwrap();
    }
    a.run("canvas.member", json!({"index": 0, "x": 20, "y": 20, "width": 60, "height": 40})).unwrap();
    rig.frames(&mut a, 2);
    for open in ["view.newWindow", "file.new"] {
        a.run(open, json!({})).unwrap();
    }
    rig.frames(&mut a, 2);
    rig.focus(ViewportId::ROOT);
    rig.frames(&mut a, 2);
    assert_eq!((a.window_count(), a.active_viewport()), (3, ViewportId::ROOT));

    // Where the canvas is on its page, and the shapes in it.
    let drawing = |a: &mut WordApp| {
        let pos = selected_canvas(&a.session).map(|(pos, _)| pos).expect("the canvas is selected");
        let shapes = a.session.run("canvas.member", &json!({})).unwrap()["members"].as_array().unwrap().clone();
        (a.session.layout().object(&pos, 0).expect("the canvas is laid out").rect, shapes)
    };
    let (canvas, shapes) = drawing(&mut a);
    let on_rectangle = crate::canvas::page_to_screen(&mut a, 0, canvas.x + 50.0, canvas.y + 40.0).expect("the page is on the screen");
    let move_to = egui::Event::PointerMoved;
    let button = |pos, pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE };
    for events in [vec![move_to(on_rectangle), button(on_rectangle, true)], vec![button(on_rectangle, false)], vec![], vec![]] {
        rig.frame_events(&mut a, events, Vec::new());
    }
    assert_eq!(selected_member(&a.session).map(|(_, i, _)| i), Some(0), "the shape is still picked");

    let (halfway, to) = (on_rectangle + egui::vec2(20.0, 15.0), on_rectangle + egui::vec2(40.0, 30.0));
    for events in [vec![button(on_rectangle, true)], vec![move_to(halfway)], vec![move_to(to)], vec![button(to, false)], vec![]] {
        rig.frame_events(&mut a, events, Vec::new());
    }
    let (after, moved) = drawing(&mut a);
    assert_eq!(after, canvas, "the canvas stays where it is");
    assert!(moved[0]["x"].as_f64() > shapes[0]["x"].as_f64(), "the shape moved in it: {moved:?}");

    a.run("text.delete", json!({})).unwrap();
    assert_eq!(drawing(&mut a).1.len(), 1, "Delete took the shape alone");
}

/// #8983: a text field in a second document window on Windows also asks for the painted I-beam, so that window's system
/// cursor is off over it. Other shells keep the system text cursor.
#[test]
fn a_second_windows_text_field_hides_the_windows_system_ibeam() {
    use craft::host::target::{Caps, Os, Runtime, ShellInfo};
    let cursor_over_field = |os: Os| {
        let shell = ShellInfo::default().os(os).runtime(Runtime::Native).caps(Caps::native(os));
        let mut rig = Rig::of(Kit::with(craft::ui::InstallSpec::new(shell, Arc::new(craft::ui::testing::windows::FakeSystem::new()))));
        let mut a = app("Hello");
        rig.frames(&mut a, 2);
        a.run("view.newWindow", json!({})).unwrap();
        rig.frames(&mut a, 3);
        let child = a.active_viewport();
        assert_ne!(child, ViewportId::ROOT);
        rig.focus(child);
        // Wide enough that the dialog's field keeps its width.
        let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1000.0, 700.0));
        rig.kit.child_info(ViewportInfo { focused: Some(true), inner_rect: Some(rect), outer_rect: Some(rect), ..Default::default() });
        a.run("ui.dialog", json!({"name": "link"})).unwrap();
        for _ in 0..4 {
            rig.frame_with_reported_info(&mut a, Vec::new(), Vec::new());
        }
        let (_, tree) = rig.trees.iter().find(|(v, _)| *v == child).expect("the second window draws");
        let address = |k: &_| tree.role_of(*k) == Some(craft::ui::contract::Role::TEXT_INPUT) && tree.name_of(*k) == Some("Address:");
        let field = tree.keys().into_iter().find(address).and_then(|k| tree.bounds_of(k)).expect("the dialog's field is in the second window");
        for _ in 0..2 {
            rig.kit.send(child, vec![egui::Event::PointerMoved(field.center())]);
            rig.frame_with_reported_info(&mut a, Vec::new(), Vec::new());
        }
        rig.cursors.iter().find(|(v, _)| *v == child).map(|(_, icon)| *icon)
    };
    assert_eq!(cursor_over_field(Os::Windows), Some(egui::CursorIcon::None), "the painted I-beam replaces the system one");
    assert_eq!(cursor_over_field(Os::Linux), Some(egui::CursorIcon::Text), "other shells keep the system text cursor");
}

/// Closing one of two windows on a document asks nothing, even with unsaved changes, and the
/// other window goes back to the plain name; closing the last one asks. Quitting with a
/// document in two windows asks once.
#[test]
fn closing_one_of_two_windows_on_a_document_asks_nothing() {
    let mut rig = Rig::new();
    let mut a = app("Kept");
    let doc = a.session.document_id();
    rig.frames(&mut a, 2);
    a.run("view.newWindow", json!({})).unwrap();
    rig.frames(&mut a, 2);
    let child = a.active_viewport();
    rig.close(child);
    rig.frame(&mut a);
    assert_eq!(prompt(&a).as_deref(), None, "no prompt while another window shows the document");
    assert_eq!((a.window_count(), a.session.document_id(), text(&a).as_str()), (1, doc, "Kept"));
    assert!(a.session.dirty);
    rig.frames(&mut a, 2);
    assert_eq!(a.window_title(), super::title("Document1", true));
    a.run("file.close", json!({})).unwrap();
    assert_eq!(prompt(&a).as_deref(), Some("saveChanges"), "the last window asks");
    a.run("ui.saveChanges", json!({"answer": "cancel"})).unwrap();

    a.run("view.newWindow", json!({})).unwrap();
    rig.frames(&mut a, 2);
    assert_eq!(a.window_count(), 2);
    assert!(!a.quit());
    assert_eq!(prompt(&a).as_deref(), Some("saveChanges"));
    a.run("ui.saveChanges", json!({"answer": "dontSave"})).unwrap();
    assert!(a.quit_requested, "one prompt for the document");
}

/// #3274: a programmatic `file.close` on a document shown in two windows closes the window
/// alone, as the window's own close does: the document and its work stay open, so nothing is
/// lost and the control channel must not refuse it as unsaved work it would never lose.
#[test]
fn a_programmatic_close_of_one_of_two_windows_on_a_document_is_accepted() {
    let mut rig = Rig::new();
    let mut a = app("Kept");
    let doc = a.session.document_id();
    rig.frames(&mut a, 2);
    a.run("view.newWindow", json!({})).unwrap();
    rig.frames(&mut a, 2);
    assert_eq!(a.window_count(), 2);
    assert!(a.session.dirty, "the document has unsaved work");

    // The control channel's refusal: it must not stand in the way of a close that keeps the
    // document open.
    let refused = crate::control::close_refused(&a, "file.close", &json!({}));
    assert!(refused.is_none(), "closing a window alone loses nothing: {refused:?}");

    // And the command itself runs, closing the window and leaving the document and its work.
    let (req, _reply) = ControlRequest::new("engine.execute", json!({"command": "file.close"}));
    let r = match crate::control::handle(&mut a, &rig.ctx(), &req) {
        Reply::Done(v) => v,
        _ => json!({"ok": false, "error": "not a reply"}),
    };
    assert_eq!(r["ok"], true, "{r}");
    assert_eq!(a.window_count(), 1, "the window closed");
    assert_eq!(a.session.document_id(), doc, "the document stays open");
    assert!(a.session.dirty, "its work stays");
    assert_eq!(text(&a), "Kept");

    // The last window closes the document, so the same command is refused for its unsaved work.
    let refused = crate::control::close_refused(&a, "file.close", &json!({}));
    assert!(refused.is_some(), "closing the document would lose the work: {refused:?}");
}

/// `file.close {"save": true}` on a document shown in two windows closes the window alone but
/// still writes the document first.
#[test]
fn a_saving_close_of_one_of_two_windows_writes_the_document() {
    let mut rig = Rig::new();
    let mut a = app("");
    let path = docx_on_disk("saving-close", "First");
    a.run("file.open", json!({"path": path.to_string_lossy()})).unwrap();
    rig.frames(&mut a, 2);
    a.run("text.insert", json!({"text": " more"})).unwrap();
    a.run("view.newWindow", json!({})).unwrap();
    rig.frames(&mut a, 2);
    assert_eq!(a.window_count(), 2);
    assert!(a.session.dirty);
    let before = std::fs::read(&path).unwrap();

    let (req, _reply) = ControlRequest::new("engine.execute", json!({"command": "file.close", "params": {"save": true}}));
    let r = match crate::control::handle(&mut a, &rig.ctx(), &req) {
        Reply::Done(v) => v,
        _ => json!({"ok": false, "error": "not a reply"}),
    };
    assert_eq!(r["ok"], true, "{r}");
    assert_eq!(a.window_count(), 1, "the window closed");
    assert!(!a.session.dirty, "the document was saved");
    assert_ne!(std::fs::read(&path).unwrap(), before, "the file on disk changed");
}

/// The file picks the app asked for, answered when the test says so.
type Shown = Arc<ScriptedFiles>;

/// Two windows, the second (focused) on an untouched blank document: an app whose host
/// answers file dialogs only when the test does.
fn blank_beside_a_document() -> (Rig, WordApp, Shown, u64) {
    let files: Shown = Arc::new(ScriptedFiles::held());
    let mut rig = Rig::new();
    let host = Arc::new(craft::host::Host::builder(crate::APP).files(files.clone()).build());
    let mut a = WordApp::new(Session::new(wordcraft_doc::Document::new()), Services::default()).with_host(host);
    rig.frames(&mut a, 2);
    a.run("file.open", json!({"path": docx_on_disk("first", "First").to_string_lossy()})).unwrap();
    a.run("file.new", json!({})).unwrap();
    rig.frames(&mut a, 2);
    assert!(a.window_count() == 2 && a.session.is_untouched_blank());
    let blank = a.windows.shown();
    (rig, a, files, blank)
}

#[test]
fn queued_save_as_stays_with_its_requesting_window() {
    let (mut rig, app, files, second) = blank_beside_a_document();
    let mut a = app.with_window_file_panels();
    let first = a.windows.root_key();
    assert_ne!(first, second);
    assert!(a.enter_window(first));
    a.run("file.saveAs", json!({})).unwrap();
    assert_eq!(a.file_panel_owner(), Some(first));
    assert!(files.pending_pick().is_none());
    a.submit_file_panel(first);
    assert!(files.pending_pick().is_some());

    assert!(a.enter_window(second));
    a.run("file.saveAs", json!({})).unwrap();
    assert_eq!(a.file_panel_owner(), Some(first));
    a.submit_file_panel(second);
    assert!(files.answer(Picked::Cancelled).is_some());
    rig.frames(&mut a, 2);
    assert!(files.pending_pick().is_none(), "the second request still needs its own window");

    assert!(a.enter_window(first));
    assert_eq!(a.file_panel_owner(), Some(second));
    a.submit_file_panel(second);
    assert_eq!(a.file_panel_owner(), Some(second));
    assert!(files.answer(Picked::Cancelled).is_some());
    rig.frames(&mut a, 2);
    assert_eq!(a.file_panel_owner(), None);
}

#[test]
fn queued_insert_picture_answers_only_the_requesting_document() {
    let (mut rig, app, files, second) = blank_beside_a_document();
    let mut a = app.with_window_file_panels();
    let first = a.windows.root_key();
    assert_ne!(first, second);
    assert_eq!(a.window_viewport(first), Some(ViewportId::ROOT));
    assert!(a.window_viewport(second).is_some_and(|viewport| viewport != ViewportId::ROOT));

    let picture = image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(2, 2, image::Rgba([200, 30, 30, 255])));
    let png = wordcraft_geom::picture::encode_format(&picture, image::ImageFormat::Png).unwrap();
    let count_objects = |a: &mut WordApp| a.session.run("arrange.selectionPane", &json!({})).unwrap().as_array().unwrap().len();

    for (answer, expected) in [(Picked::Contents(vec![("picture.png".into(), png)]), 1), (Picked::Cancelled, 1)] {
        assert!(a.enter_window(second));
        a.run("insert.picture", json!({})).unwrap();
        assert!(a.enter_window(first));
        assert_eq!(a.file_panel_owner(), Some(second));
        a.submit_file_panel(first);
        assert!(files.pending_pick().is_none());
        a.submit_file_panel(second);
        assert!(files.answer(answer).is_some());

        rig.frames(&mut a, 2);
        assert_eq!(a.file_panel_owner(), None);
        assert!(a.enter_window(first));
        assert_eq!(text(&a), "First");
        assert_eq!(count_objects(&mut a), 0);
        assert!(a.enter_window(second));
        assert_eq!(count_objects(&mut a), expected);
    }
}

/// Each way of opening a file replaces an untouched blank document in its own window, even
/// when the file arrives while another window draws: File › Open, ⌘O and the File page's
/// Browse (an asynchronous dialog), the File page's and Start screen's recent list, and
/// Finder (between frames, in the focused window).
#[test]
fn every_open_replaces_an_untouched_blank_document_in_its_window() {
    let second = docx_on_disk("second", "Second");
    let path = second.to_string_lossy().to_string();
    let opens: [(&str, fn(&mut WordApp, &mut Rig, &Shown, &str)); 3] = [
        ("dialog", |a, rig, files, path| {
            a.run("ui.backstage", json!({"value": true, "page": "open"})).unwrap();
            a.run("ui.openFileDialog", json!({})).unwrap();
            rig.frames(a, 2);
            assert!(files.answer(Picked::Paths(vec![PathBuf::from(path)])).is_some(), "the dialog asked for a file");
            rig.frames(a, 3);
        }),
        ("recent", |a, rig, _, path| {
            crate::backstage::open_recent(a, path).unwrap();
            rig.frames(a, 2);
        }),
        ("finder", |a, rig, _, path| {
            a.open_file(path, None).unwrap();
            rig.frames(a, 2);
        }),
    ];
    for (how, open) in opens {
        let (mut rig, mut a, files, blank) = blank_beside_a_document();
        open(&mut a, &mut rig, &files, &path);
        assert_eq!(a.window_count(), 2, "{how}: no third window");
        assert!(a.enter_window(blank), "{how}: the blank document's window is still open");
        assert_eq!(text(&a), "Second", "{how}: it shows the opened file");
    }
    std::fs::remove_dir_all(second.parent().unwrap()).ok();
}

/// Open a new document after the focused root reports its geometry. Return the actual opening
/// request recorded by the simulated native viewport and the configured cascade step.
fn new_document_builder(inner_rect: Option<egui::Rect>, outer_rect: Option<egui::Rect>) -> (egui::ViewportBuilder, f32) {
    use craft::behavior::{Monitor, MonitorKey};

    // A 1200 by 900 point desktop at 150% scaling.
    let system = Arc::new(craft::ui::testing::windows::FakeSystem::new());
    let pixels = [1800, 1350];
    system.set_monitors(vec![Monitor::new(MonitorKey::new("Display", pixels), [0, 0], pixels, 1.5)]);
    let kit = Kit::with(craft::ui::InstallSpec::new(craft::host::target::ShellInfo::default(), system));
    let mut rig = Rig::of(kit);
    let mut a = app("First draft");
    rig.kit.root_info(ViewportInfo { inner_rect, outer_rect, native_pixels_per_point: Some(1.5), focused: Some(true), ..Default::default() });
    rig.kit.child_info(rig.info(true));
    for _ in 0..3 {
        rig.frame_with_reported_info(&mut a, Vec::new(), Vec::new());
    }
    let step = super::StyleCx::with_root(&rig.ctx(), |cx| cx.tokens.size.window.cascade);
    a.run("file.new", json!({})).unwrap();
    assert_eq!(a.window_count(), 2);
    let title = a.window_title();
    rig.frame_with_reported_info(&mut a, Vec::new(), Vec::new());
    let builder = rig.builders.into_iter().find(|b| b.title.as_ref() == Some(&title)).expect("the new document opened a native window");
    (builder, step)
}

#[test]
fn new_document_cascade_keeps_the_predecessors_client_size_and_outer_origin() {
    let origin = egui::pos2(50.0, 70.0);
    let client = egui::vec2(800.0, 600.0);
    for (inset, frame) in [(egui::Vec2::ZERO, egui::Vec2::ZERO), (egui::vec2(8.0, 30.0), egui::vec2(16.0, 38.0))] {
        let outer = egui::Rect::from_min_size(origin, client + frame);
        let inner = egui::Rect::from_min_size(origin + inset, client);
        let (builder, step) = new_document_builder(Some(inner), Some(outer));
        assert_eq!(builder.inner_size, Some(client), "client size with frame {frame:?}");
        assert_eq!(builder.position, Some(origin + egui::Vec2::splat(step)), "cascade uses the outer origin");
    }
}

/// #11593: new document windows inherit maximization once from the most recent window,
/// and opening another from a restored window leaves it in the normal state.
#[test]
fn new_document_window_inherits_the_last_active_maximized_state() {
    let mut rig = Rig::new();
    let mut a = app("First draft");
    let mut root = rig.info(false);
    root.maximized = Some(true);
    root.focused = Some(true);
    rig.kit.root_info(root.clone());
    rig.kit.child_info(rig.info(true));
    rig.frame_with_reported_info(&mut a, Vec::new(), Vec::new());

    a.run("file.new", json!({})).unwrap();
    let second = a.windows.shown();
    rig.frame_with_reported_info(&mut a, Vec::new(), Vec::new());
    let second_viewport = a.window_viewport(second).expect("new native window");
    assert!(rig.sent(second_viewport, &ViewportCommand::Maximized(true)), "the new window is maximized");
    assert!(!rig.sent(ViewportId::ROOT, &ViewportCommand::Maximized(true)), "the existing window is untouched");

    // The second window was restored by the user. The first is still maximized.
    root.focused = Some(false);
    rig.kit.root_info(root);
    let mut child = rig.info(true);
    child.maximized = Some(false);
    child.focused = Some(true);
    rig.kit.child_info(child);
    rig.focus(second_viewport);
    rig.frame_with_reported_info(&mut a, Vec::new(), Vec::new());
    assert!(!rig.sent(second_viewport, &ViewportCommand::Maximized(true)), "restoring the new window is respected");
    assert_eq!(a.windows.active(), Some(second));

    a.run("file.new", json!({})).unwrap();
    let third = a.windows.shown();
    rig.frame_with_reported_info(&mut a, Vec::new(), Vec::new());
    let third_viewport = a.window_viewport(third).expect("third native window");
    assert!(!rig.sent(third_viewport, &ViewportCommand::Maximized(true)), "opening from a normal window stays normal");
}

#[test]
fn new_document_cascade_wraps_only_the_axis_where_the_frame_would_cross_the_edge() {
    let client = egui::vec2(800.0, 600.0);
    let frame = egui::vec2(16.0, 38.0);
    for (origin, right) in [(egui::pos2(360.0, 70.0), true), (egui::pos2(50.0, 260.0), false)] {
        let borderless = egui::Rect::from_min_size(origin, client);
        let (plain, step) = new_document_builder(Some(borderless), Some(borderless));
        let offset = origin + egui::Vec2::splat(step);
        assert_eq!(plain.position, Some(offset), "the client alone fits");

        let outer = egui::Rect::from_min_size(origin, client + frame);
        let inner = egui::Rect::from_min_size(origin + egui::vec2(8.0, 30.0), client);
        let (framed, _) = new_document_builder(Some(inner), Some(outer));
        let wrapped = if right { egui::pos2(0.0, offset.y) } else { egui::pos2(offset.x, 0.0) };
        assert_eq!(framed.position, Some(wrapped), "frame at {origin:?}");
        assert_eq!(framed.inner_size, Some(client));
    }
}

#[test]
fn new_document_cascade_without_predecessor_geometry_uses_default_placement() {
    let rect = egui::Rect::from_min_size(egui::pos2(50.0, 70.0), egui::vec2(800.0, 600.0));
    let zero = egui::Rect::from_min_size(egui::pos2(50.0, 70.0), egui::Vec2::ZERO);
    let infinite_size = egui::Rect::from_min_size(egui::pos2(50.0, 70.0), egui::vec2(f32::INFINITY, 600.0));
    let nan_origin = egui::Rect::from_min_size(egui::pos2(f32::NAN, 70.0), egui::vec2(800.0, 600.0));
    for (label, inner, outer) in [
        ("missing outer", Some(rect), None),
        ("missing inner", None, Some(rect)),
        ("zero outer", Some(rect), Some(zero)),
        ("zero inner", Some(zero), Some(rect)),
        ("infinite outer size", Some(rect), Some(infinite_size)),
        ("infinite inner size", Some(infinite_size), Some(rect)),
        ("nan outer origin", Some(rect), Some(nan_origin)),
        ("nan inner origin", Some(nan_origin), Some(rect)),
    ] {
        let (builder, _) = new_document_builder(inner, outer);
        assert_eq!(builder.position, None, "{label}: the platform picks the initial position without a usable predecessor");
        assert_eq!(builder.inner_size, None, "{label}: no predecessor client size is carried over");
    }
}

#[test]
fn new_document_cascade_skips_ineligible_recent_window_to_earlier_predecessor() {
    let root_origin = egui::pos2(50.0, 70.0);
    let root_client = egui::vec2(800.0, 600.0);
    let root_outer = egui::Rect::from_min_size(root_origin, root_client + egui::vec2(16.0, 38.0));
    let root_inner = egui::Rect::from_min_size(root_origin + egui::vec2(8.0, 30.0), root_client);
    let child_origin = egui::pos2(200.0, 220.0);
    let child_client = egui::vec2(700.0, 520.0);
    let child_outer = egui::Rect::from_min_size(child_origin, child_client + egui::vec2(12.0, 34.0));
    let child_inner = egui::Rect::from_min_size(child_origin + egui::vec2(6.0, 28.0), child_client);
    let zero = egui::Rect::from_min_size(child_origin, egui::Vec2::ZERO);
    let infinite_size = egui::Rect::from_min_size(child_origin, egui::vec2(f32::INFINITY, 400.0));

    for (label, inner, outer, expected_client, expected_origin) in [
        ("valid child", Some(child_inner), Some(child_outer), child_client, child_origin),
        ("zero outer", Some(child_inner), Some(zero), root_client, root_origin),
        ("zero inner", Some(zero), Some(child_outer), root_client, root_origin),
        ("infinite outer size", Some(child_inner), Some(infinite_size), root_client, root_origin),
    ] {
        let mut rig = Rig::new();
        let mut a = app("First draft");
        rig.kit.root_info(ViewportInfo { inner_rect: Some(root_inner), outer_rect: Some(root_outer), focused: Some(true), ..Default::default() });
        rig.kit.child_info(rig.info(true));
        for _ in 0..3 {
            rig.frame_with_reported_info(&mut a, Vec::new(), Vec::new());
        }
        let step = super::StyleCx::with_root(&rig.ctx(), |cx| cx.tokens.size.window.cascade);

        a.run("file.new", json!({})).unwrap();
        assert_eq!(a.window_count(), 2);
        rig.kit.root_info(ViewportInfo { inner_rect: Some(root_inner), outer_rect: Some(root_outer), focused: Some(false), ..Default::default() });
        rig.kit.child_info(ViewportInfo { inner_rect: inner, outer_rect: outer, focused: Some(true), ..Default::default() });
        for _ in 0..3 {
            rig.frame_with_reported_info(&mut a, Vec::new(), Vec::new());
        }

        a.run("file.new", json!({})).unwrap();
        assert_eq!(a.window_count(), 3);
        let third_title = a.window_title();
        rig.frame_with_reported_info(&mut a, Vec::new(), Vec::new());
        let builder = rig.builders.into_iter().find(|b| b.title.as_ref() == Some(&third_title)).expect("the third document opened a native window");
        assert_eq!(builder.inner_size, Some(expected_client), "{label}: third window client size");
        assert_eq!(builder.position, Some(expected_origin + egui::Vec2::splat(step)), "{label}: third window origin");
    }
}

/// #3634: a NUL in the document title never reaches an OS window title (X11 and Wayland panic on
/// it): not a native window's builder, not a `Title` command, not the window menu. Checks what the
/// frames send, so a new title source that skips `display_title` fails here.
#[test]
fn nul_in_the_document_title_never_reaches_an_os_window_title() {
    for raw in ["\u{0}", "a\u{0}b"] {
        let mut rig = Rig::new();
        let mut a = app("x");
        a.run("file.properties", json!({"title": raw})).unwrap();
        let mut sent = Vec::new();
        for i in 0..6 {
            if i == 3 {
                a.run("view.newWindow", json!({})).unwrap();
                assert_eq!(a.window_count(), 2);
            }
            rig.frame(&mut a);
            sent.extend(rig.commands.iter().filter_map(|(_, c)| if let ViewportCommand::Title(t) = c { Some(t.clone()) } else { None }));
        }
        sent.extend(rig.builders.iter().filter_map(|b| b.title.clone()));
        sent.extend(a.switch_windows_entries().into_iter().map(|e| e.1));
        assert!(rig.builders.iter().any(|b| b.title.is_some()), "the new window's builder carries a title");
        for t in &sent {
            assert!(std::ffi::CString::new(t.as_str()).is_ok(), "an OS window title without NUL ({raw:?}): {t:?}");
        }
    }
}

/// Issue #117: a viewport command schedules a repaint, so resending an unchanged window title every
/// frame would keep the app redrawing at the monitor's refresh rate while idle. WordCraft supplies
/// a stable `window_title()` to `AppShell` every frame so `craft-libs` (`ui-contract` windows
/// `native.rs`) deduplicates `SetTitle` per viewport and idle frames emit no
/// `ViewportCommand::Title`.
#[test]
fn window_title_is_sent_only_when_it_changes() {
    let mut rig = Rig::new();
    let mut a = WordApp::new(Session::new(wordcraft_doc::Document::new()), Services::default());
    let titles = |rig: &mut Rig, a: &mut WordApp| -> Vec<(ViewportId, String)> {
        rig.frame(a);
        rig.commands
            .iter()
            .filter_map(|(v, c)| match c {
                ViewportCommand::Title(t) => Some((*v, t.clone())),
                _ => None,
            })
            .collect()
    };
    let initial_title = a.window_title();
    // The title goes out on the first frame that sets it.
    assert_eq!(titles(&mut rig, &mut a), vec![(ViewportId::ROOT, initial_title.clone())], "first frame sends the window title");
    assert!(titles(&mut rig, &mut a).is_empty(), "subsequent idle frame sends no title");
    assert!(titles(&mut rig, &mut a).is_empty(), "steady idle sends no title");
    a.run("text.insert", json!({"text": "edit"})).unwrap();
    let dirty_title = a.window_title();
    assert_ne!(dirty_title, initial_title, "editing the document changes the window title");
    assert_eq!(titles(&mut rig, &mut a), vec![(ViewportId::ROOT, dirty_title)], "dirty document changes the title stem, sending it once");
    assert!(titles(&mut rig, &mut a).is_empty(), "steady state after edit sends no title");
}

/// When the root window closes and WordCraft promotes another open window into the root viewport,
/// `WordApp::paint_window` supplies the promoted window's `window_title()` every frame so
/// `ViewportId::ROOT` receives the new title once and emits no further `ViewportCommand::Title`
/// while idle (per-viewport deduplication lives in `craft-libs` `ui-contract` windows `native.rs`).
#[test]
fn root_viewport_receives_promoted_windows_title_after_root_closes() {
    let mut rig = Rig::new();
    let mut a = WordApp::new(Session::new(wordcraft_doc::Document::new()), Services::default());
    rig.frames(&mut a, 2);
    assert_eq!(a.window_title(), super::title("Document1", false));

    a.run("file.new", json!({})).unwrap();
    let promoted = a.windows.shown();
    let promoted_title = a.window_title();
    assert_eq!(promoted_title, super::title("Document2", false));
    rig.frames(&mut a, 2);
    assert_eq!(a.window_count(), 2);

    rig.close(ViewportId::ROOT);
    rig.frame(&mut a);
    assert_eq!((a.window_count(), a.windows.root.get()), (1, promoted), "the remaining window moves into the root viewport");
    let root_titles: Vec<&str> = rig
        .commands
        .iter()
        .filter_map(|(v, c)| match c {
            ViewportCommand::Title(t) if *v == ViewportId::ROOT => Some(t.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(root_titles, [promoted_title.as_str()], "root viewport receives the promoted window's title");

    rig.frame(&mut a);
    let idle_titles = rig.commands.iter().filter(|(v, c)| *v == ViewportId::ROOT && matches!(c, ViewportCommand::Title(_))).count();
    assert_eq!(idle_titles, 0, "idle frame after promotion sends no duplicate title");
}

/// Mod+Shift+V with nothing copied pastes the clipboard as text in desktop windows other than
/// the first, even when quickly tapped so modifiers release before `run_fired`.
#[test]
fn mod_shift_v_with_nothing_copied_pastes_text_in_second_window() {
    use craft::ui::runtime::commands::{ClipItem, ClipboardHandle};

    let mut rig = Rig::with_clipboard();
    let mut a = app("First");
    rig.frames(&mut a, 2);

    a.run("file.new", json!({})).unwrap();
    rig.frames(&mut a, 2);
    let child = a.active_viewport();
    assert_ne!(child, ViewportId::ROOT);
    rig.focus(child);
    rig.frames(&mut a, 2);
    assert_eq!(text(&a), "");

    let _ = ClipboardHandle::of(&rig.ctx()).offer(&[ClipItem::Text("pasted".into())]).expect("clipboard takes offer");
    let chord = if cfg!(target_os = "macos") {
        egui::Modifiers { mac_cmd: true, command: true, shift: true, ..Default::default() }
    } else {
        egui::Modifiers { ctrl: true, command: true, shift: true, ..Default::default() }
    };
    let press_and_release = vec![
        egui::Event::ModifiersChanged(chord),
        egui::Event::Key { key: egui::Key::V, physical_key: Some(egui::Key::V), pressed: true, repeat: false, modifiers: chord },
        egui::Event::Key { key: egui::Key::V, physical_key: Some(egui::Key::V), pressed: false, repeat: false, modifiers: egui::Modifiers::NONE },
        egui::Event::ModifiersChanged(egui::Modifiers::NONE),
    ];
    rig.frame_events(&mut a, Vec::new(), press_and_release);
    rig.frame(&mut a);
    assert_eq!(text(&a), "pasted", "Mod+Shift+V with nothing copied pastes text in the second OS window");
}

/// A control-channel request, answered as the channel answers it.
fn ctl(a: &mut WordApp, rig: &Rig, method: &str, params: serde_json::Value) -> serde_json::Value {
    let (req, _) = ControlRequest::new(method, params);
    match crate::control::handle(a, &rig.ctx(), &req) {
        Reply::Done(v) => v,
        _ => json!({"ok": false, "error": "not a reply"}),
    }
}

/// Spec rule 8: `file.close` on unsaved work needs `save` (write, then close) or `force`; a
/// document with no file can't be saved without asking, so `save` refuses it.
#[test]
fn file_close_over_control_needs_save_or_force_and_save_writes_first() {
    let path = docx_on_disk("close-save", "First");
    let mut rig = Rig::new();
    let mut a = app("First");
    a.run("file.save", json!({"path": path.to_string_lossy()})).unwrap();
    a.run("file.autosave", json!({"value": false})).unwrap();
    a.run("text.insert", json!({"text": " edited"})).unwrap();
    let first = a.session.document_id();
    a.run("file.new", json!({})).unwrap();
    a.run("text.insert", json!({"text": "Draft"})).unwrap();
    let draft = a.session.document_id();
    rig.frames(&mut a, 2);
    a.show_window(a.windows.of_doc(first).unwrap());
    let r = ctl(&mut a, &rig, "engine.execute", json!({"command": "file.close"}));
    assert_eq!(r["ok"], false);
    assert!(r["error"].as_str().unwrap().contains("pass save or force"), "{r}");
    assert!(a.session.is_open(first) && a.closing.is_none(), "refused: nothing closes and nothing asks");
    let r = ctl(&mut a, &rig, "engine.execute", json!({"command": "file.close", "params": {"save": true}}));
    assert_eq!(r["ok"], true, "{r}");
    assert!(!a.session.is_open(first) && a.closing.is_none());
    let mut saved = Session::new(wordcraft_doc::Document::new());
    saved.run("file.open", &json!({"path": path.to_string_lossy()})).unwrap();
    assert_eq!(saved.doc.plain_text(StoryRef::Body).trim(), "First edited");
    std::fs::remove_dir_all(path.parent().unwrap()).ok();

    let r = ctl(&mut a, &rig, "engine.execute", json!({"command": "file.close", "params": {"save": true}}));
    assert_eq!(r["ok"], false, "a never-saved document has nowhere to save: {r}");
    assert!(a.session.is_open(draft) && a.closing.is_none());
    let r = ctl(&mut a, &rig, "engine.execute", json!({"command": "file.close", "params": {"force": true}}));
    assert_eq!(r["ok"], true, "{r}");
    assert!(!a.session.is_open(draft));
}

/// Spec rule 8: `ui.closeWindow` closes the active window, or the one `window` names.
#[test]
fn ui_closewindow_closes_the_active_window_or_the_one_named() {
    let mut rig = Rig::new();
    let mut a = app("One");
    rig.frames(&mut a, 2);
    a.run("file.new", json!({})).unwrap();
    rig.frames(&mut a, 2);
    let middle = a.windows.shown();
    let middle_vp = a.active_viewport();
    a.run("file.new", json!({})).unwrap();
    rig.frames(&mut a, 2);
    let active_vp = a.active_viewport();
    assert_ne!(middle_vp, active_vp);
    let r = ctl(&mut a, &rig, "ui.closeWindow", json!({"window": middle}));
    assert_eq!(r["ok"], true, "{r}");
    rig.frame(&mut a);
    assert!(rig.sent(middle_vp, &ViewportCommand::Close) && !rig.sent(active_vp, &ViewportCommand::Close), "only the named window");
    ctl(&mut a, &rig, "ui.closeWindow", json!({}));
    rig.frame(&mut a);
    assert!(rig.sent(active_vp, &ViewportCommand::Close), "no `window`: the active one");
    assert_eq!(ctl(&mut a, &rig, "ui.closeWindow", json!({"window": 9999}))["ok"], false);
}

/// Spec rule 3: clicking another window while the Save prompt is up brings the prompt back
/// (existing focus handling already does; this pins it).
#[test]
fn clicking_another_window_while_a_prompt_is_up_raises_the_prompt() {
    let mut rig = Rig::new();
    let mut a = app("First");
    rig.frames(&mut a, 2);
    let first = a.windows.shown();
    a.run("file.new", json!({})).unwrap();
    a.run("text.insert", json!({"text": "Second"})).unwrap();
    rig.frames(&mut a, 2);
    let child = a.active_viewport();
    a.close_window(first);
    rig.frame(&mut a);
    let owner = a.closing.as_ref().unwrap().window;
    assert_eq!(owner, first);
    rig.focus(child);
    let mut raised = false;
    for _ in 0..3 {
        rig.frame(&mut a);
        raised |= rig.sent(ViewportId::ROOT, &ViewportCommand::Focus);
    }
    assert!(raised, "the prompt's window comes to the front");
    assert_eq!(a.closing.as_ref().map(|c| c.window), Some(first), "still the one prompt, still its window's");
}

/// Spec rule 6: Quit asks about each unsaved document in turn; Cancel on the second stops the
/// quit and leaves the remaining windows as they were. A following quit then asks again.
#[test]
fn quit_with_three_modified_documents_asks_three_times_and_cancel_keeps_two() {
    let mut rig = Rig::new();
    let mut a = app("One");
    rig.frames(&mut a, 2);
    for t in ["Two", "Three"] {
        a.run("file.new", json!({})).unwrap();
        a.run("text.insert", json!({"text": t})).unwrap();
        rig.frames(&mut a, 2);
    }
    assert_eq!(a.window_count(), 3);
    assert!(!a.quit());
    assert_eq!(prompt(&a).as_deref(), Some("saveChanges"));
    a.run("ui.saveChanges", json!({"answer": "dontSave"})).unwrap();
    assert_eq!(prompt(&a).as_deref(), Some("saveChanges"), "the second asks");
    a.run("ui.saveChanges", json!({"answer": "cancel"})).unwrap();
    assert!(!a.quit_requested && a.closing.is_none());
    rig.frames(&mut a, 2);
    assert_eq!((a.window_count(), a.session.documents().len()), (2, 2), "Cancel keeps the two that are left");
    assert!(!a.quit(), "the next quit asks again");
    a.run("ui.saveChanges", json!({"answer": "dontSave"})).unwrap();
    a.run("ui.saveChanges", json!({"answer": "dontSave"})).unwrap();
    assert!(a.quit_requested);
}

/// Spec rule 1 with the windowless root: the first window is a child like the rest, nothing draws in the root, and
/// closing the first of two windows closes that window's document and leaves the other as it was.
#[test]
fn windowless_root_draws_every_document_in_a_child_and_closes_exactly_the_requested_one() {
    let mut rig = Rig::windowless();
    let mut a = app("First");
    let first_doc = a.session.document_id();
    rig.frames(&mut a, 2);
    a.run("file.new", json!({})).unwrap();
    a.run("text.insert", json!({"text": "Second"})).unwrap();
    let second_doc = a.session.document_id();
    rig.frames(&mut a, 3);
    let viewports = a.windows.viewports(&rig.ctx());
    assert_eq!(viewports.len(), 2);
    assert!(!viewports.contains(&ViewportId::ROOT), "the root is no document window");
    assert_ne!(a.active_viewport(), ViewportId::ROOT);
    let first_vp = viewports[0];
    rig.close(first_vp);
    rig.frames(&mut a, 2);
    assert_eq!(a.closing.as_ref().unwrap().guard.current(), Some(&first_doc), "the window closed is the one asked about");
    a.run("ui.saveChanges", json!({"answer": "dontSave"})).unwrap();
    rig.frames(&mut a, 2);
    assert!(!a.session.is_open(first_doc) && a.session.is_open(second_doc));
    assert_eq!(text(&a), "Second");
    assert_eq!(a.window_count(), 1);
}

/// With the windowless root (macOS, Windows, Wayland) a document's page is in a child viewport, and focus is kept per
/// viewport. A click on a ribbon tab gives the page the keyboard back there too, so typing goes on in the document: in
/// the body, then in the footnote the tab's button makes.
#[test]
fn typing_after_a_ribbon_tab_click_goes_into_a_child_windows_document() {
    let mut rig = Rig::windowless();
    let mut a = app("Body");
    // The size the first window opens at has room for the tab's buttons.
    let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1440.0, 920.0));
    rig.kit.child_info(ViewportInfo { focused: Some(true), inner_rect: Some(rect), outer_rect: Some(rect), ..Default::default() });
    let mut frame = |a: &mut WordApp, events| rig.frame_with_reported_info(a, Vec::new(), events);
    frame(&mut a, vec![]);
    frame(&mut a, vec![]);
    assert_ne!(a.active_viewport(), ViewportId::ROOT);
    let mut click_and_type = |a: &mut WordApp, name: &str, typed: &str| {
        let controls = a.chrome.last_ribbon.as_ref().and_then(|ribbon| ribbon.controls.clone()).expect("the window shows a ribbon");
        let called = |said: &str| said.split_whitespace().eq(name.split_whitespace());
        let shown = controls.elements.iter().find(|e| e.facts.as_ref().and_then(|f| f.name.as_deref()).is_some_and(called));
        let pos = shown.unwrap_or_else(|| panic!("the ribbon shows {name}")).rect.center();
        let button = |pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE };
        for events in [vec![egui::Event::PointerMoved(pos), button(true)], vec![button(false)], vec![], vec![egui::Event::Text(typed.into())]] {
            frame(a, events);
        }
    };
    click_and_type(&mut a, "References", " text");
    assert_eq!(text(&a), "Body text", "the typing after the tab click goes on in the body");
    click_and_type(&mut a, "Insert Footnote", "A note");
    let note = a.session.sel.focus.story;
    assert_ne!(note, StoryRef::Body, "the caret is in the new note");
    assert!(a.session.doc.plain_text(note).contains("A note"), "and the typing goes there");
}

/// A ribbon tab opened with the keys keeps the focus, in a child window too: the next keys go on through the ribbon and
/// not into the document.
#[test]
fn a_ribbon_tab_opened_with_the_keys_keeps_the_focus_in_a_child_window() {
    let mut rig = Rig::windowless();
    let mut a = app("Body");
    let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1440.0, 920.0));
    rig.kit.child_info(ViewportInfo { focused: Some(true), inner_rect: Some(rect), outer_rect: Some(rect), ..Default::default() });
    // The name of the node with the focus after `key`.
    let mut press = |a: &mut WordApp, key| {
        let event = |pressed| egui::Event::Key { key, physical_key: None, pressed, repeat: false, modifiers: egui::Modifiers::NONE };
        for events in [vec![event(true)], vec![event(false)], vec![]] {
            rig.frame_with_reported_info(a, Vec::new(), events);
        }
        assert_ne!(a.active_viewport(), ViewportId::ROOT);
        let (_, tree) = rig.trees.iter().find(|(v, _)| *v == a.active_viewport()).expect("the document's window draws");
        tree.name_of(craft::ui::testing::access::focused_key(tree)).map(str::to_owned)
    };
    let on_tabs = (0..4).any(|_| press(&mut a, egui::Key::F6).as_deref() == Some("Home"));
    assert!(on_tabs, "F6 goes through the window's regions, the ribbon's tabs among them");
    press(&mut a, egui::Key::ArrowRight);
    let focused = press(&mut a, egui::Key::Enter);
    assert_eq!(a.ui.tab, "Insert", "Enter opens the tab beside Home");
    assert_eq!(focused.as_deref(), Some("Insert"), "the focus stays on the tab");
}

/// #10142: releases from separate ribbon passes can share a single app command drain.
#[test]
fn queued_format_painter_clicks_keep_their_originating_windows() {
    use craft::ui::runtime::commands::{CommandRef, FirePhase, FireSource, Fired};
    use craft::ui::runtime::frame::FrameOutput;

    for windowless in [false, true] {
        let mut rig = if windowless { Rig::windowless() } else { Rig::new() };
        let mut a = app("Bold source");
        rig.frames(&mut a, 2);
        let first = a.windows.shown();
        a.run("select.text", json!({"text": "Bold"})).unwrap();
        a.run("format.bold", json!({})).unwrap();
        a.run("file.new", json!({})).unwrap();
        a.run("text.insert", json!({"text": "Italic source"})).unwrap();
        a.run("select.text", json!({"text": "Italic"})).unwrap();
        a.run("format.italic", json!({})).unwrap();
        rig.frames(&mut a, 2);
        let second = a.windows.shown();
        assert_ne!(second, first);
        let ctx = rig.ctx();
        let viewports = a.windows.viewports(&ctx);
        assert_eq!(viewports.len(), 2);
        assert_eq!(viewports.contains(&ViewportId::ROOT), !windowless);

        let click = || Fired::new(CommandRef::with_params("edit.formatPainter", json!({})), FireSource::Pointer, FirePhase::Press, 0.0);

        assert!(a.enter_window(first));
        a.note_format_painter_release(&ctx, false);
        a.focus_window(second);
        let mut output = FrameOutput::default();
        output.fired.push(click());
        a.run_fired(&ctx, &output);
        let (format, _, sticky) = a.session.painter.as_ref().expect("the first window armed the brush");
        assert!(format.bold == Some(true) && format.italic != Some(true) && !sticky);
        assert_eq!(a.windows.shown(), second, "the active window resumes after the queued click");

        // Two releases from separate ribbon passes share one drain: the first window's ordinary click
        // turns the armed brush off, the second window's double-click arms it sticky from its own source.
        assert!(a.enter_window(first));
        a.note_format_painter_release(&ctx, false);
        assert!(a.enter_window(second));
        a.note_format_painter_release(&ctx, true);
        a.focus_window(first);
        let mut output = FrameOutput::default();
        output.fired.push(click());
        output.fired.push(click());
        a.run_fired(&ctx, &output);
        let (format, _, sticky) = a.session.painter.as_ref().expect("the second release survives the shared drain");
        assert!(format.italic == Some(true) && format.bold != Some(true) && *sticky);
        assert_eq!(a.windows.shown(), first, "arming the detached brush does not switch the active window");
    }
}

#[test]
fn macos_last_document_close_keeps_new_open_and_quit_available() {
    let mut rig = Rig::windowless_on(Os::Mac);
    let files = Arc::new(ScriptedFiles::held());
    let host = Arc::new(craft::host::Host::builder(crate::APP).files(files.clone()).build());
    let mut a = app("Unsaved draft").with_host(host);
    a.ui.start_screen = true;
    a.ui.backstage_page = "print".into();
    rig.frames(&mut a, 2);
    let viewport = a.active_viewport();
    assert_ne!(viewport, ViewportId::ROOT);

    rig.close(viewport);
    rig.frames(&mut a, 2);
    assert_eq!(prompt(&a).as_deref(), Some("saveChanges"));
    a.run("ui.saveChanges", json!({"answer": "cancel"})).unwrap();
    assert_eq!(text(&a), "Unsaved draft");
    assert!(!a.ui.backstage);

    rig.close(a.active_viewport());
    rig.frame(&mut a);
    a.run("ui.saveChanges", json!({"answer": "dontSave"})).unwrap();
    rig.frames(&mut a, 2);
    assert!(!a.has_document() && !a.quit_requested);
    assert!(a.ui.backstage && a.ui.backstage_page == "home", "the red close button returns to File › Home");
    assert_eq!(a.active_viewport(), viewport, "the document window now shows Home");

    a.run("file.new", json!({})).unwrap();
    rig.frame(&mut a);
    assert!(a.has_document() && !a.ui.backstage, "New opens the editor from File › Home");
    a.run("file.close", json!({})).unwrap();
    rig.frame(&mut a);
    assert!(!a.has_document() && !a.quit_requested);
    assert!(a.ui.backstage && a.ui.backstage_page == "home", "File › Close also returns to Home");

    let path = docx_on_disk("macos-reopen", "Reopened");
    a.run("file.open", json!({})).unwrap();
    rig.frame(&mut a);
    assert!(files.answer(Picked::Paths(vec![path.clone()])).is_some(), "Open asks for a file from Start");
    rig.frames(&mut a, 2);
    assert_eq!(text(&a), "Reopened");
    assert!(!a.ui.backstage);

    a.run("text.insert", json!({"text": "Saved edit"})).unwrap();
    let edited = text(&a);
    rig.close(a.active_viewport());
    rig.frame(&mut a);
    assert_eq!(prompt(&a).as_deref(), Some("saveChanges"));
    a.run("ui.saveChanges", json!({"answer": "save"})).unwrap();
    rig.frames(&mut a, 2);
    assert!(!a.has_document() && !a.quit_requested);
    assert!(a.ui.backstage && a.ui.backstage_page == "home", "Save also returns to Home after closing");
    a.run("file.open", json!({"path": path.to_string_lossy()})).unwrap();
    assert_eq!(text(&a), edited, "Save wrote the edits before closing");
    assert!(!a.ui.backstage, "a named Open from Home reveals the editor");
    std::fs::remove_dir_all(path.parent().unwrap()).ok();

    assert!(a.quit(), "explicit Quit still ends the app");
    assert!(a.quit_requested);
    assert!(matches!(a.close_decision(), craft::ui::shell::embed::CloseDecision::Close));
}

#[test]
fn macos_can_close_home_and_use_new_open_and_quit_without_a_window() {
    let mut rig = Rig::windowless_on(Os::Mac);
    let files = Arc::new(ScriptedFiles::held());
    let host = Arc::new(craft::host::Host::builder(crate::APP).files(files.clone()).build());
    let mut a = WordApp::new(Session::new(wordcraft_doc::Document::new()), Services::default()).with_host(host).with_window_file_panels();
    a.ui.start_screen = true;
    assert!(a.start_screen());
    rig.frames(&mut a, 2);

    let home = a.active_viewport();
    assert_ne!(home, ViewportId::ROOT);
    rig.close(home);
    rig.frames(&mut a, 2);
    assert_eq!(a.window_count(), 0);
    assert!(!rig.drawn.contains(&home));
    assert!(!a.quit_requested);
    // The windowless runtime asks the logical root to close after the last window goes.
    assert!(rig.sent(ViewportId::ROOT, &ViewportCommand::Close));
    rig.frame(&mut a);
    assert!(rig.sent(ViewportId::ROOT, &ViewportCommand::CancelClose), "closing Home keeps the app alive");
    assert_eq!(a.close_decision(), craft::ui::shell::embed::CloseDecision::Close, "a later system quit is allowed");

    a.run("file.new", json!({})).unwrap();
    rig.frame(&mut a);
    assert!(a.has_document() && !a.ui.backstage);
    assert_ne!(a.active_viewport(), ViewportId::ROOT);

    a.run("file.close", json!({})).unwrap();
    rig.frame(&mut a);
    assert!(a.ui.backstage && a.ui.backstage_page == "home");
    assert!(a.can_close_empty_window(), "File › Close is available when Home is the only window");
    assert_eq!(a.run("file.close", json!({})).unwrap()["closed"], true);
    rig.frames(&mut a, 2);
    assert_eq!(a.window_count(), 0);
    assert!(!a.can_close_empty_window(), "File › Close is unavailable with no window");
    assert!(rig.sent(ViewportId::ROOT, &ViewportCommand::CancelClose), "File › Close keeps the app alive too");

    let path = docx_on_disk("macos-windowless-open", "Opened without Home");
    a.run("file.open", json!({})).unwrap();
    let owner = a.file_panel_owner().expect("Open was queued from the windowless app");
    assert!(a.window_viewport(owner).is_none(), "the Open dialog has no document window to attach to");
    a.submit_file_panel(owner);
    assert!(files.answer(Picked::Paths(vec![path.clone()])).is_some());
    rig.frames(&mut a, 2);
    assert_eq!(text(&a), "Opened without Home");
    assert_ne!(a.active_viewport(), ViewportId::ROOT);
    std::fs::remove_dir_all(path.parent().unwrap()).ok();

    a.run("file.close", json!({})).unwrap();
    rig.frame(&mut a);
    rig.close(a.active_viewport());
    rig.frames(&mut a, 2);
    assert_eq!(a.window_count(), 0);
    assert!(a.quit());
    assert!(a.quit_requested);
    assert_eq!(a.close_decision(), craft::ui::shell::embed::CloseDecision::Close, "explicit Quit can still close the logical root");
}

#[test]
fn macos_reopening_home_preserves_only_the_queued_root_close() {
    let mut rig = Rig::windowless_on(Os::Mac);
    let mut a = WordApp::new(Session::new(wordcraft_doc::Document::new()), Services::default());
    a.ui.start_screen = true;
    assert!(a.start_screen());
    rig.frames(&mut a, 2);
    // Reopening in the same pass never removes the child, so the runtime queues nothing.
    a.run("file.close", json!({})).unwrap();
    a.run("ui.backstage", json!({"page": "home", "value": true})).unwrap();
    rig.frame(&mut a);
    assert!(!rig.sent(ViewportId::ROOT, &ViewportCommand::Close));
    assert_eq!(a.close_decision(), craft::ui::shell::embed::CloseDecision::Close);

    a.run("file.close", json!({})).unwrap();
    rig.frame(&mut a);
    assert!(rig.sent(ViewportId::ROOT, &ViewportCommand::Close));
    a.run("ui.backstage", json!({"page": "home", "value": true})).unwrap();
    // On macOS both Hold and a platform Quit can send CancelClose. Check the decision itself.
    assert_eq!(a.close_decision(), craft::ui::shell::embed::CloseDecision::Hold);
    assert!(a.ui.backstage && !a.quit_requested);
    assert_eq!(a.window_count(), 1);
    assert_eq!(a.close_decision(), craft::ui::shell::embed::CloseDecision::Close, "a subsequent system quit must go through");
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn macos_dismissing_home_stops_queued_agent_commands_but_not_launch_control() {
    for agent in [true, false] {
        let mut rig = Rig::windowless_on(Os::Mac);
        let mut a = WordApp::new(Session::new(wordcraft_doc::Document::new()), Services::default());
        a.ui.start_screen = true;
        assert!(a.start_screen());
        rig.frames(&mut a, 2);
        if agent {
            a = a.with_agents(crate::agents::Agents::confined_for_test());
        }
        let (tx, rx) = std::sync::mpsc::channel();
        a = a.with_control(craft::automation::control::ControlChannel::new(rx));
        let (close, closed) = ControlRequest::new("file.close", json!({}));
        let (new, _created) = ControlRequest::new("file.new", json!({}));
        tx.send(close).unwrap();
        tx.send(new).unwrap();
        a.control_logic(&rig.ctx());
        assert_eq!(closed.try_recv().unwrap()["ok"], true);
        assert_eq!(a.has_document(), !agent, "only explicit launch control can create a document after dismissing Home");
    }
}

#[test]
fn macos_reopening_home_cancels_a_modal_deferred_close_before_quit() {
    let mut rig = Rig::windowless_on(Os::Mac);
    let mut a = WordApp::new(Session::new(wordcraft_doc::Document::new()), Services::default());
    a.ui.start_screen = true;
    assert!(a.start_screen());
    rig.frames(&mut a, 2);
    a.run("file.close", json!({})).unwrap();
    rig.frames(&mut a, 2);

    a.run("ui.dialog", json!({"name": "about"})).unwrap();
    rig.frames(&mut a, 2);
    a.run("ui.closeDialog", json!({})).unwrap();
    rig.frame(&mut a);
    assert_eq!(a.window_count(), 0);
    assert!(!rig.sent(ViewportId::ROOT, &ViewportCommand::Close), "the modal still blocks the automatic close");

    a.run("ui.backstage", json!({"page": "home", "value": true})).unwrap();
    rig.frames(&mut a, 2);
    assert_eq!(a.window_count(), 1);
    assert_eq!(a.close_decision(), craft::ui::shell::embed::CloseDecision::Close, "the first system Quit must go through");
}

#[test]
fn macos_about_only_borrows_the_dismissed_window() {
    let mut rig = Rig::windowless_on(Os::Mac);
    let mut a = WordApp::new(Session::new(wordcraft_doc::Document::new()), Services::default());
    a.ui.start_screen = true;
    assert!(a.start_screen());
    rig.frames(&mut a, 2);
    a.run("file.close", json!({})).unwrap();
    rig.frames(&mut a, 2);
    assert_eq!(a.window_count(), 0);

    a.run("ui.dialog", json!({"name": "about"})).unwrap();
    rig.frames(&mut a, 2);
    assert_ne!(a.active_viewport(), ViewportId::ROOT);
    assert!(!a.dialog_host.is_empty());
    assert!(!a.can_close_empty_window());
    a.run("ui.closeDialog", json!({})).unwrap();
    // The last modal can defer the automatic close until its viewport leaves the stack.
    let mut cancelled = false;
    for _ in 0..4 {
        rig.frame(&mut a);
        cancelled |= rig.sent(ViewportId::ROOT, &ViewportCommand::CancelClose);
    }
    assert!(cancelled, "dismissing About holds the automatic root close");
    assert_eq!(a.window_count(), 0);
    assert_eq!(a.close_decision(), craft::ui::shell::embed::CloseDecision::Close, "the next Quit still works");
}

#[test]
fn macos_windowless_open_reports_failures_and_stays_hidden_on_cancel() {
    let mut rig = Rig::windowless_on(Os::Mac);
    let files = Arc::new(ScriptedFiles::held());
    let host = Arc::new(craft::host::Host::builder(crate::APP).files(files.clone()).build());
    let mut a = WordApp::new(Session::new(wordcraft_doc::Document::new()), Services::default()).with_host(host);
    rig.frames(&mut a, 2);
    a.run("file.close", json!({})).unwrap();
    a.run("file.close", json!({})).unwrap();
    rig.frames(&mut a, 2);
    assert_eq!(a.window_count(), 0);
    a.run("file.open", json!({})).unwrap();
    assert!(files.answer(Picked::Cancelled).is_some());
    rig.frames(&mut a, 2);
    assert!(a.dialog_host.is_empty() && a.window_count() == 0);

    let missing = std::env::temp_dir().join(format!("missing-{}.docx", std::process::id()));
    for (answer, cause) in [
        (Picked::Paths(vec![missing]), "missing-"),
        (Picked::Failed("Picker failed".into()), "Picker failed"),
        (Picked::Unavailable("No picker".into()), "No picker"),
    ] {
        a.run("file.open", json!({})).unwrap();
        assert!(files.answer(answer).is_some());
        rig.frames(&mut a, 2);
        let alert = a.dialog_host.open_dialogs().into_iter().find(|d| d.key.as_deref() == Some("alert")).expect("a visible Open error");
        assert!(alert.fields.unwrap()["message"].as_str().unwrap().contains(cause));
        assert_ne!(a.active_viewport(), ViewportId::ROOT);
        assert!(!a.has_document());
        a.run("ui.closeDialog", json!({})).unwrap();
        rig.frames(&mut a, 2);
        assert_eq!(a.window_count(), 0);
        assert!(!a.quit_requested);
    }
}

#[test]
fn macos_last_document_close_respects_the_start_screen_preference() {
    let mut rig = Rig::windowless_on(Os::Mac);
    let mut a = WordApp::new(Session::new(wordcraft_doc::Document::new()), Services::default());
    a.ui.start_screen = false;
    rig.frames(&mut a, 2);

    rig.close(a.active_viewport());
    rig.frames(&mut a, 2);

    assert!(!a.has_document() && !a.quit_requested);
    assert!(!a.ui.backstage, "closing the last document keeps the empty editor when Start is disabled");
}

#[test]
fn windows_last_window_still_requests_quit() {
    let mut rig = Rig::windowless_on(Os::Windows);
    let mut a = WordApp::new(Session::new(wordcraft_doc::Document::new()), Services::default());
    rig.frames(&mut a, 2);
    rig.close(a.active_viewport());
    rig.frame(&mut a);
    assert!(rig.sent(ViewportId::ROOT, &ViewportCommand::Close));
}

/// `ui.closeWindow` says so when nothing was asked: a Save prompt is already up (spec rule 4).
#[test]
fn ui_closewindow_reports_not_requested_while_a_prompt_is_up() {
    let mut rig = Rig::new();
    let mut a = app("One");
    rig.frames(&mut a, 2);
    a.run("file.new", json!({})).unwrap();
    a.run("text.insert", json!({"text": "Two"})).unwrap();
    rig.frames(&mut a, 2);
    let first = a.windows.root_key();
    a.close_window(first);
    rig.frame(&mut a);
    assert!(a.closing.is_some());
    let r = ctl(&mut a, &rig, "ui.closeWindow", json!({}));
    assert_eq!(r["result"]["requested"], false, "{r}");
}

/// #9128: a desktop that keeps focus on the first window when New opens a second (GNOME on Wayland) sends the first
/// no focus change when it is clicked again. The click still makes it the active window, so the command it fires
/// (View › New Window) runs there and copies its document, not the blank one.
#[test]
fn a_click_in_a_window_that_kept_focus_runs_its_command_there() {
    use craft::ui::runtime::commands::{CommandRef, FirePhase, FireSource, Fired};
    use craft::ui::runtime::frame::FrameOutput;
    let mut rig = Rig::new();
    let mut a = app("Typed");
    rig.focus(ViewportId::ROOT);
    rig.frames(&mut a, 2);
    let typed = a.windows.shown();
    a.run("file.new", json!({})).unwrap();
    rig.frames(&mut a, 2);
    let blank = a.windows.shown();
    assert_ne!(blank, typed);
    assert_eq!(a.windows.active(), Some(blank), "New makes the blank window active while the desktop keeps focus on the first");

    let at = egui::pos2(100.0, 100.0);
    let press = |pressed| egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE };
    rig.frame_events(&mut a, vec![egui::Event::PointerMoved(at), press(true), press(false)], Vec::new());
    let mut out = FrameOutput::default();
    out.fired.push(Fired::new(CommandRef::new("view.newWindow"), FireSource::Pointer, FirePhase::Press, 0.0));
    a.run_fired(&rig.ctx(), &out);
    rig.frames(&mut a, 2);
    assert_eq!(a.window_count(), 3);
    assert_eq!(text(&a), "Typed", "the new window shows the clicked window's document");
}

/// #8823: Open With's app chooser opens over the window it was asked from, not behind another
/// window: each window passes the portal its own name.
#[test]
fn the_app_chooser_opens_over_the_window_that_asked() {
    let (_rig, mut a, _files, second) = blank_beside_a_document();
    let first = a.windows.root_key();
    let second_viewport = a.window_viewport(second).unwrap();
    a.set_chooser_parents(vec![(ViewportId::ROOT, "x11:1".into()), (second_viewport, "x11:2".into())]);
    assert!(a.enter_window(first));
    assert_eq!(a.chooser_parent(), "x11:1");
    assert!(a.enter_window(second));
    assert_eq!(a.chooser_parent(), "x11:2");
    a.set_chooser_parents(Vec::new());
    assert_eq!(a.chooser_parent(), "", "no name (Wayland, the web): the system places the chooser");
}
