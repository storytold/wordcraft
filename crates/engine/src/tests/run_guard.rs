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
        run(&mut s, "text.insert", json!({"text": "x"}));
        assert_eq!(store.get(), kept, "{id}: nothing was left queued");
        run(&mut s, "edit.undo", json!({}));
    }
    assert_eq!(s.doc.styles, styles);
    store.put(None);
    run(&mut s, "format.setDefault", json!({"props": {"font": "Georgia"}}));
    assert_eq!(saved(&store).0.as_deref(), Some("Georgia"));
}

/// The template is written after the hooks, so a failed write also takes back what they changed.
#[test]
fn a_failed_template_write_takes_back_the_hooks_changes() {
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
    s.registry = Arc::new(Registry::new(specs));
    for id in ["no.such.command", "test.disabled", "test.checkPanics", "test.panics"] {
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
