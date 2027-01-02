//! What a failed command puts back when the failure comes after its handler succeeded: in the
//! after-command hooks, while settling in another document, or in the Normal template's write
//! (#3721). The panics are injected.

use std::sync::Arc;

use serde_json::{Value, json};
use wordcraft_doc::{Document, Pos};

use super::run;
use crate::normal_template::{MemoryStore, NormalStore};
use crate::session::{PANIC_AFTER_COMMAND, PANIC_SETTLING_ELSEWHERE};
use crate::{CmdResult, CommandSpec, Registry, Selection, Session};

fn add_command(s: &mut Session, id: &'static str, f: fn(&mut Session, &Value) -> CmdResult) {
    let mut specs = s.registry.all().to_vec();
    specs.push(CommandSpec::new(id, id, "Test", f));
    s.registry = Arc::new(Registry::new(specs));
}

fn session(store: &Arc<MemoryStore>) -> Session {
    let mut s = Session::new(Document::from_text("Some text"));
    s.normal_store = Some(store.clone());
    s
}

/// The stored template's default font and space after.
fn saved(store: &MemoryStore) -> (Option<String>, Option<f32>) {
    let d = crate::normal_template::parse(&store.get().expect("a template was written")).unwrap();
    (d.styles.default_chr.font.clone(), d.styles.default_para.space_after)
}

/// The template is a file no rollback takes back, so a Set As Default whose hooks panic must not
/// have written it yet, nor leave its change queued for the next command.
#[test]
fn panic_after_set_as_default_never_writes_the_template() {
    let store = MemoryStore::new();
    let mut s = session(&store);
    let styles = s.doc.styles.clone();
    // Edits the document and the template; changes the template only; deletes it.
    for (id, params) in [
        ("format.setDefault", json!({"props": {"font": "Georgia"}})),
        ("layout.setDefault", json!({})),
        ("design.setDefault", json!({})),
        ("defaults.reset", json!({})),
    ] {
        let kept = (id == "defaults.reset").then(|| b"kept".to_vec());
        store.put(kept.clone());
        PANIC_AFTER_COMMAND.with(|f| f.set(true));
        let e = s.run(id, &params).unwrap_err().to_string();
        assert!(e.contains("injected after-command panic"), "{id}: {e}");
        assert_eq!(store.get(), kept, "{id}: the template is as it was");
        assert!(s.pending_template.is_empty(), "{id}: nothing was left queued");
        run(&mut s, "text.insert", json!({"text": "x"}));
        assert_eq!(store.get(), kept, "{id}: the next command writes no template");
        run(&mut s, "edit.undo", json!({}));
    }
    assert_eq!(s.doc.styles, styles);
    store.put(None);
    run(&mut s, "format.setDefault", json!({"props": {"font": "Georgia"}}));
    assert_eq!(saved(&store).0.as_deref(), Some("Georgia"));
}

/// A template that can't be written.
struct ReadOnly;

impl NormalStore for ReadOnly {
    fn load(&self) -> Result<Option<Vec<u8>>, String> {
        Ok(None)
    }
    fn save(&self, _: &[u8]) -> Result<(), String> {
        Err("read-only".into())
    }
    fn reset(&self) -> Result<(), String> {
        Err("read-only".into())
    }
}

/// Runs a macro of `steps` whose Normal template can't be written: an error.
fn run_macro_without_a_template(s: &mut Session, steps: Value) {
    s.normal_store = Some(Arc::new(ReadOnly));
    run(s, "tools.macros", json!({"define": {"name": "m", "steps": steps}}));
    let e = s.run("tools.macros", &json!({"run": "m"})).unwrap_err().to_string();
    assert!(e.contains("read-only"), "{e}");
}

/// The template is written after the hooks, so a failed write also takes back what they changed.
#[test]
fn a_failed_template_write_takes_back_the_hooks_changes() {
    let mut s = Session::new(Document::from_text("One\nTwo"));
    s.normal_store = Some(Arc::new(ReadOnly));
    run(&mut s, "text.insert", json!({"text": "x"}));
    run(&mut s, "caret.docEnd", json!({}));
    let before = (s.doc.clone(), s.sel.clone(), s.undo_labels(), s.rev());
    let e = s.run("format.setDefault", &json!({"props": {"font": "Georgia"}})).unwrap_err().to_string();
    assert!(e.contains("read-only"), "{e}");
    assert_eq!((s.doc.clone(), s.sel.clone(), s.undo_labels(), s.rev()), before);
    run(&mut s, "caret.docStart", json!({}));
    assert_eq!(s.go_back(), Some(Pos::body(0, 1)), "Go Back still names the edit before the failed command");
}

/// A command keeps its own queued template change and recorded selection when one it ran fails in
/// its hooks or while settling in another document; the failed one's queue is dropped.
#[test]
fn a_nested_failure_leaves_the_outer_commands_queue_and_edit_selection() {
    fn outer(s: &mut Session, v: &Value) -> CmdResult {
        s.run("para.setDefault", &json!({"props": {"spaceAfter": 30.0}}))?;
        let after = Some(Selection::caret(Pos::body(0, 2)));
        s.edit_after = after.clone();
        let elsewhere = v["elsewhere"] == json!(true);
        let flag = if elsewhere { &PANIC_SETTLING_ELSEWHERE } else { &PANIC_AFTER_COMMAND };
        flag.with(|f| f.set(true));
        let id = if elsewhere { "test.fontThenNew" } else { "format.setDefault" };
        assert!(s.run(id, &json!({"props": {"font": "Georgia"}})).is_err());
        assert_eq!(s.edit_after, after);
        assert_eq!(s.run_depth, 1);
        Ok(json!({}))
    }
    for elsewhere in [false, true] {
        let store = MemoryStore::new();
        let mut s = session(&store);
        add_command(&mut s, "test.fontThenNew", |s, v| {
            // Queued by this command itself, so it is this command's to drop.
            s.run("format.setDefault", v)?;
            s.edit_after = Some(Selection::caret(Pos::body(0, 1)));
            s.add_document(Document::from_text("Other"));
            Ok(json!({}))
        });
        add_command(&mut s, "test.outer", outer);
        run(&mut s, "test.outer", json!({"elsewhere": elsewhere}));
        let (font, space) = saved(&store);
        assert_eq!(space, Some(30.0), "elsewhere: {elsewhere}");
        assert_ne!(font.as_deref(), Some("Georgia"), "elsewhere: {elsewhere}");
        assert_eq!(s.edit_after, None);
        assert!(s.pending_template.is_empty());
    }
}

/// Every way out of `Session::run` leaves no command counted as running: a later Set As Default
/// would otherwise hand its change to a command that isn't there.
#[test]
fn no_failure_leaves_a_command_counted_as_running() {
    let store = MemoryStore::new();
    let mut s = session(&store);
    add_command(&mut s, "test.panics", |_, _| panic!("in the command"));
    add_command(&mut s, "test.new", |s, _| {
        s.add_document(Document::from_text("Other"));
        Ok(json!({}))
    });
    let mut specs = s.registry.all().to_vec();
    specs.push(CommandSpec::new("test.disabled", "Disabled", "Test", |_, _| Ok(json!({}))).when(|_| Some("off")));
    specs.push(CommandSpec::new("test.checkPanics", "Check", "Test", |_, _| Ok(json!({}))).when(|_| panic!("in the check")));
    specs.push(CommandSpec::new("test.preCheckPanics", "PreCheck", "Test", |_, _| Ok(json!({}))).check(|_, _| panic!("in pre-check")));
    s.registry = Arc::new(Registry::new(specs));
    for id in ["no.such.command", "test.disabled", "test.checkPanics", "test.preCheckPanics", "test.panics"] {
        assert!(s.run(id, &json!({})).is_err(), "{id}");
        assert_eq!(s.run_depth, 0, "{id}");
    }
    PANIC_AFTER_COMMAND.with(|f| f.set(true));
    assert!(s.run("text.insert", &json!({"text": "x"})).is_err());
    assert_eq!(s.run_depth, 0);
    PANIC_SETTLING_ELSEWHERE.with(|f| f.set(true));
    assert!(s.run("test.new", &json!({})).is_err());
    assert_eq!(s.run_depth, 0);
    run(&mut s, "format.setDefault", json!({"props": {"font": "Georgia"}}));
    assert_eq!(saved(&store).0.as_deref(), Some("Georgia"));
}

/// Restrict Editing to tracked changes turns tracking on for an edit. One that fails after its
/// handler, here or after it opened another document, leaves the setting off.
#[test]
fn panic_after_an_edit_turns_forced_tracking_off_again() {
    let mut s = Session::new(Document::from_text("Some text"));
    add_command(&mut s, "test.editThenNew", |s, _| {
        s.run("text.insert", &json!({"text": "lost"}))?;
        s.add_document(Document::from_text("Other"));
        Ok(json!({}))
    });
    s.doc.settings.protection = Some("trackedChanges".into());
    let before = s.doc.clone();
    assert!(!before.settings.track_changes);
    PANIC_AFTER_COMMAND.with(|f| f.set(true));
    assert!(s.run("text.insert", &json!({"text": "lost"})).is_err());
    assert_eq!(s.doc, before);
    PANIC_SETTLING_ELSEWHERE.with(|f| f.set(true));
    assert!(s.run("test.editThenNew", &json!({})).is_err());
    assert_eq!(s.doc, before);
    run(&mut s, "text.insert", json!({"text": "kept"}));
    assert!(s.doc.settings.track_changes);
}

/// Find results limited to a selection follow an edit, or are cleared by one. When the edit
/// fails after that, the same matches are shown as before it.
#[test]
fn panic_after_an_edit_restores_the_find_results_in_a_selection() {
    let mut s = Session::new(Document::from_text("cat cat"));
    add_command(&mut s, "test.setTextThenNew", |s, _| {
        s.run("document.setText", &json!({"text": "gone"}))?;
        s.add_document(Document::from_text("Other"));
        Ok(json!({}))
    });
    run(&mut s, "select.range", json!({"anchor": Pos::body(0, 4), "focus": Pos::body(0, 7)}));
    run(&mut s, "edit.advancedFind", json!({"text": "cat", "in": "selection"}));
    run(&mut s, "caret.docStart", json!({}));
    let (bounds, found) = (s.find.results_selection.clone(), s.find_results().to_vec());
    assert_eq!(found, [(Pos::body(0, 4), Pos::body(0, 7))]);
    for (id, params, flag) in [
        ("text.insert", json!({"text": "a "}), &PANIC_AFTER_COMMAND),
        ("document.setText", json!({"text": "gone"}), &PANIC_AFTER_COMMAND),
        ("test.setTextThenNew", json!({}), &PANIC_SETTLING_ELSEWHERE),
    ] {
        flag.with(|f| f.set(true));
        assert!(s.run(id, &params).is_err(), "{id}");
        assert_eq!(s.find.results_selection, bounds, "{id}");
        assert_eq!(s.find_results(), found, "{id}");
    }
    run(&mut s, "text.insert", json!({"text": "a "}));
    assert_eq!(s.find_results(), [(Pos::body(0, 6), Pos::body(0, 9))]);
}

/// A Find in a selection that fails after its work leaves the search before it, also one that was
/// not limited to a selection: its results and the query that made them.
#[test]
fn panic_after_a_find_in_a_selection_keeps_an_unscoped_search() {
    let mut s = Session::new(Document::from_text("cat dog cat dog"));
    run(&mut s, "edit.advancedFind", json!({"text": "dog"}));
    let (found, query) = (s.find_results().to_vec(), s.find.query.clone());
    assert_eq!(found.len(), 2);
    run(&mut s, "select.range", json!({"anchor": Pos::body(0, 0), "focus": Pos::body(0, 3)}));
    PANIC_AFTER_COMMAND.with(|f| f.set(true));
    assert!(s.run("edit.advancedFind", &json!({"text": "cat", "in": "selection"})).is_err());
    assert_eq!(s.find.results_selection, None);
    assert_eq!(s.find.query, query);
    assert_eq!(s.find_results(), found);
}

/// A Find in another selection that fails after its work leaves the one before it.
#[test]
fn panic_after_a_find_in_a_selection_keeps_the_one_before() {
    let mut s = Session::new(Document::from_text("cat cat"));
    let find = json!({"text": "cat", "in": "selection"});
    run(&mut s, "select.range", json!({"anchor": Pos::body(0, 4), "focus": Pos::body(0, 7)}));
    run(&mut s, "edit.advancedFind", find.clone());
    let found = s.find_results().to_vec();
    run(&mut s, "select.range", json!({"anchor": Pos::body(0, 0), "focus": Pos::body(0, 3)}));
    PANIC_AFTER_COMMAND.with(|f| f.set(true));
    assert!(s.run("edit.advancedFind", &find).is_err());
    assert_eq!(s.find_results(), found);
}

/// Close fails after its work, alone or run by another command: the app isn't asked to close, and
/// what it was asked for before stays, also when the queue is full and Close pushed out the oldest.
#[test]
fn panic_after_close_asks_for_no_close() {
    let mut s = Session::new(Document::from_text("Text"));
    s.push_ui_request(json!({"open": "font"}));
    run(&mut s, "file.close", json!({}));
    assert_eq!(s.ui_requests.pop(), Some(json!({"close": true})));
    add_command(&mut s, "test.closeStep", |s, _| s.run("file.close", &json!({})));
    for id in ["file.close", "test.closeStep"] {
        PANIC_AFTER_COMMAND.with(|f| f.set(true));
        assert!(s.run(id, &json!({})).is_err(), "{id}");
        assert_eq!(s.ui_requests, [json!({"open": "font"})], "{id}");
    }
    for i in 0..crate::doc_state::MAX_UI_REQUESTS {
        s.push_ui_request(json!({"request": i}));
    }
    let full = s.ui_requests.clone();
    for id in ["file.close", "test.closeStep"] {
        PANIC_AFTER_COMMAND.with(|f| f.set(true));
        assert!(s.run(id, &json!({})).is_err(), "{id}");
        assert_eq!(s.ui_requests, full, "{id}");
    }
}

/// Bold with nothing selected in an equation waits at the math caret; a failed one doesn't.
#[test]
fn panic_after_bold_in_an_equation_leaves_no_bold_waiting() {
    let mut s = super::s();
    run(&mut s, "insert.equation", json!({"linear": "x+y"}));
    let before = s.math.clone();
    PANIC_AFTER_COMMAND.with(|f| f.set(true));
    assert!(s.run("format.bold", &json!({})).is_err());
    assert_eq!(s.math, before);
    run(&mut s, "format.bold", json!({}));
    assert_ne!(s.math, before, "without the panic Bold waits");
}

/// A macro has no snapshot, so its edits stay when the template can't be written at its end. The
/// caret and the equation being edited stay where its steps left them, not at places that are gone.
#[test]
fn a_macro_whose_template_write_fails_leaves_a_valid_caret() {
    let steps = json!([
        {"command": "document.setText", "params": {"text": "ab"}},
        {"command": "caret.docEnd", "params": {}},
        {"command": "format.setDefault", "params": {"props": {"font": "Georgia"}}},
    ]);
    let mut s = Session::new(Document::from_text("One\nTwo\nThree"));
    run(&mut s, "caret.docEnd", json!({}));
    run_macro_without_a_template(&mut s, steps.clone());
    assert_eq!(s.sel, Selection::caret(Pos::body(0, 2)));
    run(&mut s, "text.insert", json!({"text": "c"}));
    assert_eq!(super::text(&s), "abc");

    let mut s = Session::new(Document::from_text("One\nTwo\n"));
    run(&mut s, "caret.docEnd", json!({}));
    run(&mut s, "insert.equation", json!({"linear": "x+y"}));
    assert!(s.math.is_some());
    run_macro_without_a_template(&mut s, steps);
    assert!(s.math.is_none(), "the equation is gone, and its editing session with it");
    run(&mut s, "text.insert", json!({"text": "c"}));
    assert_eq!(super::text(&s), "abc");
}

/// The text of the one document open beside `home`.
fn other_text(s: &mut Session, home: u64) -> String {
    let others: Vec<u64> = s.documents().iter().map(|d| d.id).filter(|id| *id != home).collect();
    assert_eq!(others.len(), 1, "the document the macro opened is still open");
    s.activate(others[0]).unwrap();
    super::text(s)
}

/// A macro opens a document, types in it and goes back; its last step's template can't be
/// written. The text typed in the new document is nowhere else, so the document stays open,
/// whether the macro typed in it or not. So does a command that is no macro, which ends in the new
/// document and fails while settling there.
#[test]
fn a_failure_after_a_macro_keeps_the_text_typed_in_a_document_it_opened() {
    let macro_steps = |home: u64, typed: bool, last: &str| {
        let mut steps = vec![json!({"command": "file.new", "params": {}})];
        if typed {
            steps.push(json!({"command": "text.insert", "params": {"text": "Typed"}}));
        }
        steps.push(json!({"command": "view.switchWindows", "params": {"id": home}}));
        steps.push(json!({"command": last, "params": {"props": {"font": "Georgia"}}}));
        Value::Array(steps)
    };
    for (typed, last) in [(true, "format.setDefault"), (true, "layout.setDefault"), (false, "format.setDefault")] {
        let mut s = Session::new(Document::from_text("First"));
        let home = s.document_id();
        run_macro_without_a_template(&mut s, macro_steps(home, typed, last));
        assert_eq!(s.document_id(), home);
        assert_eq!(other_text(&mut s, home), if typed { "Typed" } else { "" }, "{last}");
    }

    let mut s = Session::new(Document::from_text("First"));
    let home = s.document_id();
    add_command(&mut s, "test.newAndType", |s, _| {
        s.run("file.new", &json!({}))?;
        s.run("text.insert", &json!({"text": "Typed"}))?;
        // Not for the steps above, which settle on their own.
        PANIC_SETTLING_ELSEWHERE.with(|f| f.set(true));
        Ok(json!({}))
    });
    assert!(s.run("test.newAndType", &json!({})).is_err());
    assert_eq!(s.document_id(), home);
    assert_eq!(other_text(&mut s, home), "Typed");
}

/// Undo, Redo and restoring a version change the document without a snapshot of it: when a hook
/// after one panics, the change stays and the caret is in the document it left.
#[test]
fn panic_after_undo_redo_or_a_restored_version_leaves_a_valid_caret() {
    let (short, long) = (json!({"text": "ab"}), json!({"text": "One\nTwo\nThree"}));
    for (id, params) in
        [("edit.undo", json!({})), ("edit.undoTo", json!({"count": 1})), ("edit.redo", json!({})), ("file.versions", json!({"restore": 0}))]
    {
        let mut s = Session::new(Document::new());
        if id == "edit.redo" {
            run(&mut s, "document.setText", long.clone());
            run(&mut s, "document.setText", short.clone());
            run(&mut s, "edit.undo", json!({}));
        } else {
            run(&mut s, "document.setText", short.clone());
            run(&mut s, "file.versions", json!({"save": "short"}));
            run(&mut s, "document.setText", long.clone());
        }
        run(&mut s, "caret.docEnd", json!({}));
        assert_eq!(s.sel, Selection::caret(Pos::body(2, 5)), "{id}");
        PANIC_AFTER_COMMAND.with(|f| f.set(true));
        assert!(s.run(id, &params).is_err(), "{id}");
        assert_eq!(super::text(&s), "ab", "{id}");
        assert!(s.doc.para_at(&s.sel.focus).is_some() && s.doc.para_at(&s.sel.anchor).is_some(), "{id}: {:?}", s.sel);
        run(&mut s, "caret.docEnd", json!({}));
        run(&mut s, "text.insert", json!({"text": "c"}));
        assert_eq!(super::text(&s), "abc", "{id}");
    }
}

/// A Set As Default that Restrict Editing refuses after it ran writes nothing, and leaves nothing
/// queued for the next command that is allowed.
#[test]
fn a_refused_set_as_default_leaves_nothing_queued() {
    let store = MemoryStore::new();
    let mut s = Session::new(Document::from_text("Locked intro.\nFill in here.\n"));
    s.normal_store = Some(store.clone());
    run(&mut s, "select.text", json!({"text": "Fill in here."}));
    run(&mut s, "review.restrict", json!({"exception": "add"}));
    run(&mut s, "review.restrict", json!({"mode": "readOnly"}));
    run(&mut s, "select.text", json!({"text": "here"}));
    let e = s.run("format.setDefault", &json!({"props": {"font": "Georgia"}})).unwrap_err().to_string();
    assert!(e.contains("only the editable regions"), "{e}");
    assert!(s.pending_template.is_empty());
    run(&mut s, "text.insert", json!({"text": "there"}));
    assert!(store.get().is_none());
}

/// An Undo that stays applied although a hook after it panicked leaves the formatting it put back
/// at the caret, not the Bold it took away.
#[test]
fn panic_after_undo_leaves_the_formatting_it_restored() {
    let mut s = Session::new(Document::new());
    run(&mut s, "format.bold", json!({}));
    assert_eq!(s.typing_props().bold, Some(true));
    PANIC_AFTER_COMMAND.with(|f| f.set(true));
    assert!(s.run("edit.undo", &json!({})).is_err());
    assert!(s.can_redo(), "the Undo stays");
    assert_ne!(s.typing_props().bold, Some(true));
    run(&mut s, "text.insert", json!({"text": "x"}));
    assert_ne!(s.doc.para_at(&Pos::body(0, 0)).unwrap().props_of_char(0).bold, Some(true));
}

/// The input method is told of an edit that stays although the command failed, here or back from
/// another document, and not of one that was rolled back.
#[test]
fn a_kept_edit_still_signals_the_input_method() {
    fn insert(s: &mut Session, v: &Value) -> CmdResult {
        s.run("text.insert", &json!({"text": "x"}))?;
        // Set here, so the insert above doesn't take it.
        if v["elsewhere"] == json!(true) {
            s.add_document(Document::from_text("Other"));
            PANIC_SETTLING_ELSEWHERE.with(|f| f.set(true));
        } else {
            PANIC_AFTER_COMMAND.with(|f| f.set(true));
        }
        Ok(json!({}))
    }
    for elsewhere in [false, true] {
        for kept in [true, false] {
            let mut s = Session::new(Document::new());
            let spec = CommandSpec::new("test.insert", "Insert", "Test", insert);
            let mut specs = s.registry.all().to_vec();
            specs.push(if kept { spec.pure() } else { spec });
            s.registry = Arc::new(Registry::new(specs));
            let home = s.document_id();
            s.take_pending_ime_application_change();
            assert!(s.run("test.insert", &json!({"elsewhere": elsewhere})).is_err());
            assert_eq!(s.document_id(), home);
            assert_eq!(super::text(&s), if kept { "x" } else { "" }, "elsewhere: {elsewhere}");
            assert_eq!(s.take_pending_ime_application_change(), kept, "elsewhere: {elsewhere}");
        }
    }
}

/// A command without its own check still spends the pending undo join when protection refuses it,
/// so a later, unrelated edit gets its own undo step.
#[test]
fn a_protected_refusal_of_an_ordinary_command_spends_the_pending_undo_join() {
    let mut s = Session::new(Document::from_text("A"));
    run(&mut s, "format.bold", json!({}));
    let depth = s.undo_depth();
    s.doc.settings.protection = Some("readOnly".into());
    s.join_next_undo();
    assert!(s.run("text.insert", &json!({"text": "B", "raw": true})).is_err());
    s.doc.settings.protection = None;
    run(&mut s, "text.insert", json!({"text": "C", "raw": true}));
    assert_eq!(s.undo_depth(), depth + 1, "the next edit must not join the step before the refusal");
    run(&mut s, "edit.undo", json!({}));
    assert_eq!(super::text(&s), "A");
    assert!(s.can_undo(), "the bold step is still there to undo");
}

/// A `CommandSpec::check` refusal runs before dispatch bookkeeping (`join_next`, macro recording,
/// `last_command`, `pending_move`, `typing_open`, `review_target`) is touched and never invokes the
/// command handler.
#[test]
fn pre_dispatch_check_refusal_keeps_dispatch_bookkeeping() {
    let mut s = Session::new(Document::from_text("Move this sentence. Tail: "));
    let mut specs = s.registry.all().to_vec();
    specs.push(
        CommandSpec::new("test.checked", "Checked", "Test", |_, _| panic!("handler must not run when check fails"))
            .check(|_, v| if v["allow"] == json!(true) { Ok(()) } else { Err(crate::CmdError::Failed("refused in check".into())) }),
    );
    s.registry = Arc::new(Registry::new(specs));

    // Typing grouping stays open across a refused pre-check.
    run(&mut s, "caret.docEnd", json!({}));
    let before = super::text(&s);
    run(&mut s, "text.insert", json!({"text": "ab", "raw": true}));
    assert!(s.typing_open());
    let typing_depth = s.undo_depth();
    assert!(s.run("test.checked", &json!({"allow": false})).is_err());
    assert!(s.typing_open());
    run(&mut s, "text.insert", json!({"text": "c", "raw": true}));
    assert_eq!(super::text(&s), format!("{before}abc"));
    assert_eq!(s.undo_depth(), typing_depth);
    run(&mut s, "edit.undo", json!({}));
    assert_eq!(super::text(&s), before);

    // Navigated review target stays intact across a refused pre-check.
    run(&mut s, "review.trackChanges", json!({"value": true}));
    run(&mut s, "styles.modify", json!({"style": "Normal", "chr": {"bold": true}}));
    run(&mut s, "review.nextChange", json!({}));
    assert!(s.review_target.is_some());
    let review_target = format!("{:?}", s.review_target);
    assert!(s.run("test.checked", &json!({"allow": false})).is_err());
    assert_eq!(format!("{:?}", s.review_target), review_target);

    // Pending undo join, macro recording, Repeat and tracked cut stay intact.
    run(&mut s, "select.text", json!({"text": "Move this sentence."}));
    run(&mut s, "edit.cut", json!({}));
    assert!(s.pending_move.is_some());
    run(&mut s, "tools.recordMacro", json!({"name": "PreCheck"}));
    let recording = s.recording.clone();
    let last_command = s.last_command.clone();
    let pending_move = format!("{:?}", s.pending_move);
    let join_depth = s.undo_depth();
    s.join_next_undo();
    assert!(s.run("test.checked", &json!({"allow": false})).is_err());
    assert_eq!(s.recording, recording);
    assert_eq!(s.last_command, last_command);
    assert_eq!(format!("{:?}", s.pending_move), pending_move);
    run(&mut s, "format.italic", json!({}));
    assert_eq!(s.undo_depth(), join_depth, "a refused pre-check must not consume join_next_undo");
}
