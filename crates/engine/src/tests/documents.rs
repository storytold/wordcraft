//! Several open documents in one session: File › New and Open open beside the others, each
//! document keeps its own text, selection, undo and find state, and work addressed to a document
//! by id lands in that document whichever one is active.

use serde_json::{Value, json};
use wordcraft_doc::{Document, Pos, StoryRef};

use crate::cmd::canvas::selected_member;
use crate::{Selection, Session};

fn s() -> Session {
    Session::new(wordcraft_doc::Document::new())
}

fn run(s: &mut Session, id: &str, v: Value) -> Value {
    s.run(id, &v).unwrap_or_else(|e| panic!("{id}: {e}"))
}

fn text(s: &Session) -> String {
    s.doc.plain_text(StoryRef::Body)
}

fn ids(s: &Session) -> Vec<u64> {
    s.documents().iter().map(|d| d.id).collect()
}

fn temp_dir(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("wordcraft-engine-docs-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn new_opens_another_document_and_each_keeps_its_own_text_and_undo() {
    let mut s = s();
    let a = s.document_id();
    run(&mut s, "text.insert", json!({"text": "Alpha"}));
    run(&mut s, "file.new", json!({}));
    let b = s.document_id();
    assert_ne!(a, b);
    assert_eq!(ids(&s), vec![a, b], "opening order");
    let docs = s.documents();
    assert_eq!(docs.iter().map(|d| (d.title.as_str(), d.active)).collect::<Vec<_>>(), vec![("Document1", false), ("Document2", true)]);
    assert!(docs[0].dirty && !docs[1].dirty);
    assert_eq!(text(&s), "", "the new document is active");
    run(&mut s, "text.insert", json!({"text": "Beta"}));

    s.activate(a).unwrap();
    assert_eq!(text(&s), "Alpha");
    assert_eq!(s.document_id(), a, "ids stay with their documents");
    s.activate(a).unwrap();
    s.activate(b).unwrap();
    assert_eq!(text(&s), "Beta");
    run(&mut s, "file.new", json!({}));
    assert_eq!(s.documents()[2].title, "Document3");
}

/// Undo goes with its document: edit A, edit B, back to A, Undo takes A's edit back and leaves
/// B alone; Redo puts it back. Find state stays with its document too.
#[test]
fn undo_and_find_stay_with_their_document_across_switches() {
    let mut s = s();
    let a = s.document_id();
    run(&mut s, "text.insert", json!({"text": "Alpha"}));
    s.find.query = "Alpha".into();
    let b = s.add_document(wordcraft_doc::Document::new());
    assert_eq!(s.find.query, "", "a new document has its own find state");
    run(&mut s, "text.insert", json!({"text": "Beta"}));
    s.find.query = "Beta".into();

    s.activate(a).unwrap();
    assert_eq!(s.find.query, "Alpha");
    run(&mut s, "edit.undo", json!({}));
    assert_eq!(text(&s), "");
    assert_eq!(s.with_document(b, |s| (text(s), s.undo_depth(), s.find.query.clone())).unwrap(), ("Beta".to_string(), 1, "Beta".to_string()));
    run(&mut s, "edit.redo", json!({}));
    assert_eq!(text(&s), "Alpha");
    s.activate(b).unwrap();
    run(&mut s, "edit.undo", json!({}));
    assert_eq!(text(&s), "");
    assert_eq!(s.with_document(a, |s| text(s)).unwrap(), "Alpha");
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn open_replaces_an_untouched_blank_document_and_otherwise_opens_beside() {
    let dir = temp_dir("open");
    let one = dir.join("one.txt");
    let two = dir.join("two.txt");
    std::fs::write(&one, "One").unwrap();
    std::fs::write(&two, "Two").unwrap();

    let mut s = s();
    assert!(s.is_untouched_blank());
    let r = run(&mut s, "file.open", json!({"path": one.to_string_lossy()}));
    assert_eq!(r["alreadyOpen"], false);
    assert_eq!(s.documents().len(), 1, "the untouched blank document was replaced");
    let first = s.document_id();
    assert_eq!(s.documents()[0].title, "one");

    run(&mut s, "file.open", json!({"path": two.to_string_lossy()}));
    assert_eq!(s.documents().len(), 2, "a document with a file stays open");
    let second = s.document_id();
    assert_eq!(text(&s), "Two");

    // The same file again, by another spelling: it becomes the active document.
    let again = dir.join(".").join("one.txt");
    let r = run(&mut s, "file.open", json!({"path": again.to_string_lossy()}));
    assert_eq!((r["alreadyOpen"].as_bool(), r["id"].as_u64()), (Some(true), Some(first)));
    assert_eq!((s.document_id(), s.documents().len()), (first, 2));
    assert_eq!(s.find_open(&two), Some(second));

    // A failed open changes nothing.
    assert!(s.run("file.open", &json!({"path": dir.join("missing.docx").to_string_lossy()})).is_err());
    assert_eq!((ids(&s), s.document_id()), (vec![first, second], first));

    // An edited blank document isn't replaced.
    let mut s = self::s();
    run(&mut s, "text.insert", json!({"text": "x"}));
    run(&mut s, "text.backspace", json!({}));
    assert!(!s.is_untouched_blank());
    run(&mut s, "file.open", json!({"path": one.to_string_lossy()}));
    assert_eq!(s.documents().len(), 2);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn close_activates_the_previous_document_and_the_last_leaves_a_blank_one() {
    let mut s = s();
    let a = s.document_id();
    let b = s.add_document(wordcraft_doc::Document::from_text("B"));
    let c = s.add_document(wordcraft_doc::Document::from_text("C"));
    s.activate(b).unwrap();
    s.close_document(b).unwrap();
    assert_eq!((ids(&s), s.document_id()), (vec![a, c], a), "the one opened before it");
    s.close_document(c).unwrap();
    s.close_document(a).unwrap();
    assert_eq!(s.documents().len(), 1);
    assert!(![a, b, c].contains(&s.document_id()));
    assert!(s.is_untouched_blank());
    assert!(s.close_document(a).is_err(), "closed documents are gone");

    // Closing the first makes the next one active.
    let d = s.document_id();
    let e = s.add_document(wordcraft_doc::Document::new());
    s.activate(d).unwrap();
    s.close_document(d).unwrap();
    assert_eq!(s.document_id(), e);
}

#[test]
fn close_document_refuses_unsaved_changes_unless_forced() {
    let mut s = s();
    let a = s.document_id();
    run(&mut s, "text.insert", json!({"text": "Draft"}));
    let b = s.add_document(wordcraft_doc::Document::new());
    assert!(s.run("file.closeDocument", &json!({"id": a})).is_err());
    assert_eq!(ids(&s), vec![a, b], "still open");
    let r = run(&mut s, "file.closeDocument", json!({}));
    assert_eq!((r["closed"].as_u64(), r["active"].as_u64()), (Some(b), Some(a)));
    let r = run(&mut s, "file.closeDocument", json!({"id": a, "force": true}));
    assert_eq!(r["documents"].as_array().map(Vec::len), Some(1));
    assert!(s.is_untouched_blank());
    for bad in [json!({"id": -1}), json!({"id": "x"}), json!({"id": u64::MAX}), json!({"id": 1.5}), json!({"id": []})] {
        assert!(s.run("file.closeDocument", &bad).is_err(), "{bad}");
    }
    assert_eq!(s.documents().len(), 1);
}

/// Work addressed to a document by id lands in it, whichever document is active, and the active
/// one is left as it was.
#[test]
fn with_document_works_on_the_given_document_and_keeps_the_active_one() {
    let mut s = s();
    let a = s.document_id();
    run(&mut s, "text.insert", json!({"text": "Alpha"}));
    let b = s.add_document(wordcraft_doc::Document::new());
    run(&mut s, "text.insert", json!({"text": "Beta"}));
    let (b_rev, b_undo) = (s.rev(), s.undo_depth());

    let r = s.with_document(a, |s| {
        s.run("text.insert", &json!({"text": " more"})).unwrap();
        s.run("edit.advancedFind", &json!({})).ok();
        s.document_id()
    });
    assert_eq!(r.unwrap(), a);
    assert_eq!(s.document_id(), b);
    assert_eq!((text(&s), s.rev(), s.undo_depth()), ("Beta".to_string(), b_rev, b_undo), "B untouched");
    assert_eq!(s.with_document(a, |s| text(s)).unwrap(), "Alpha more");
    assert!(s.ui_requests.iter().all(|q| q.get("open").is_none() || q["document"] == a), "requests name their document: {:?}", s.ui_requests);
    assert!(s.with_document(u64::MAX, |_| ()).is_err());

    // Closing the active document inside leaves the one it ran on active.
    s.with_document(a, |s| s.close_document(b)).unwrap().unwrap();
    assert_eq!(ids(&s), vec![a]);
    assert_eq!(s.document_id(), a);
}

/// Insert a drawing canvas with two shapes in it; the canvas is selected.
fn insert_canvas(s: &mut Session) {
    run(s, "insert.canvas", json!({}));
    for kind in ["rectangle", "ellipse"] {
        run(s, "insert.shape", json!({"kind": kind}));
    }
}

/// The index of the shape picked in the selected drawing canvas.
fn picked(s: &Session) -> Option<usize> {
    selected_member(s).map(|(_, i, _)| i)
}

/// A shape picked in a drawing canvas belongs to its document, as the rest of the selection does
/// (#11742): it is still picked after another document was shown, which doesn't get the pick
/// though its own canvas is selected at the same place.
#[test]
fn a_shape_picked_in_a_canvas_stays_with_its_document() {
    let mut s = s();
    let a = s.document_id();
    insert_canvas(&mut s);
    run(&mut s, "select.member", json!({"index": 1}));
    run(&mut s, "file.new", json!({}));
    insert_canvas(&mut s);
    assert_eq!(picked(&s), None, "nothing is picked in the other document");
    s.activate(a).unwrap();
    assert_eq!(picked(&s), Some(1));
}

/// A Read Aloud reading names its document: switching documents stops it, and turning citation
/// skipping on in another document doesn't restart it at the first document's positions there.
#[test]
fn read_aloud_belongs_to_its_document() {
    let mut s = s();
    let a = s.document_id();
    run(&mut s, "text.insert", json!({"text": "One sentence. Another one."}));
    run(&mut s, "caret.docStart", json!({}));
    run(&mut s, "review.readAloud", json!({}));
    assert_eq!(s.read_aloud.document, Some(a));
    let b = s.add_document(wordcraft_doc::Document::from_text("Other text."));
    assert_eq!(s.read_aloud.state(), crate::speech::State::Stopped, "the reading of A stopped");
    run(&mut s, "readAloud.skipCitations", json!({"value": false}));
    assert_eq!(s.read_aloud.document, Some(a), "nothing restarted in B");
    run(&mut s, "review.readAloud", json!({}));
    assert_eq!(s.read_aloud.document, Some(b));
}

/// Tests that `view.switchWindows` lists open documents, activates by document ID, and requests switching by window ID.
#[test]
fn switch_windows_lists_and_activates() {
    let mut s = s();
    let a = s.document_id();
    let b = s.add_document(wordcraft_doc::Document::new());
    let r = run(&mut s, "view.switchWindows", json!({}));
    let list = r["documents"].as_array().unwrap();
    assert_eq!(
        list.iter().map(|d| (d["id"].as_u64(), d["title"].as_str(), d["active"].as_bool())).collect::<Vec<_>>(),
        vec![(Some(a), Some("Document1"), Some(false)), (Some(b), Some("Document2"), Some(true))]
    );
    assert!(list[0].get("path").is_some() && list[0].get("dirty").is_some());
    run(&mut s, "view.switchWindows", json!({"id": a}));
    assert_eq!(s.document_id(), a);
    s.ui_requests.clear();
    run(&mut s, "view.switchWindows", json!({"window": 1}));
    assert_eq!(s.ui_requests, vec![json!({"windows": "switchWindow", "window": 1})]);
    s.windows.available = true;
    s.windows.current = Some(1);
    s.windows.others = vec![crate::cmd::view::OtherWindow { id: 2, title: "Second".into() }];
    s.ui_requests.clear();
    run(&mut s, "view.switchWindows", json!({"window": 2}));
    assert_eq!(s.ui_requests, vec![json!({"windows": "switchWindow", "window": 2})]);
    assert!(s.run("view.switchWindows", &json!({"window": 3})).is_err(), "unknown window key fails when windows are available");
    for bad in [json!({"id": 0}), json!({"id": u64::MAX}), json!({"id": -5}), json!({"id": "1"}), json!({"id": 1e300}), json!({"id": {}})] {
        assert!(s.run("view.switchWindows", &bad).is_err(), "{bad}");
        assert_eq!(s.document_id(), a);
    }
    for bad in [json!({"window": "1"}), json!({"window": -1}), json!({"window": {}})] {
        assert!(s.run("view.switchWindows", &bad).is_err(), "{bad}");
    }
    let junk = [json!(null), json!([]), json!({"id": null}), json!({"text": 5})];
    for id in ["view.switchWindows", "file.closeDocument", "file.new"] {
        for j in &junk {
            let _ = s.run(id, j);
            s.clamp_selection();
            let _ = s.layout();
        }
    }
    assert!(!s.documents().is_empty());
}

#[test]
fn document_ids_are_unique_across_sessions_and_replacements() {
    let mut one = s();
    let two = s();
    assert_ne!(one.document_id(), two.document_id());
    let before = one.document_id();
    one.set_document(wordcraft_doc::Document::new());
    assert_ne!(one.document_id(), before);
    assert_eq!(ids(&one), vec![one.document_id()], "the replacement takes its place in the list");
}

/// A Start screen's stand-in document gives back its name: the first document a person makes is
/// `Document1`, the next `Document2`, and after closing the last one, New makes `Document2`
/// again only if no other document has taken it.
#[test]
fn a_stand_in_document_gives_back_its_untitled_name() {
    let mut s = s();
    let placeholder = s.document_id();
    s.release_untitled_name();
    run(&mut s, "file.new", json!({}));
    s.close_document(placeholder).unwrap();
    assert_eq!(s.documents()[0].title, "Document1");
    run(&mut s, "file.new", json!({}));
    assert_eq!(s.documents()[1].title, "Document2");
    // A document with work keeps its name.
    run(&mut s, "text.insert", json!({"text": "Work"}));
    s.release_untitled_name();
    run(&mut s, "file.new", json!({}));
    assert_eq!(s.documents()[2].title, "Document3");
}

/// Two windows on one document: each keeps its own caret and zoom; a caret inside text another
/// window deleted is clamped, so typing there lands at the end of what is left; Undo in either
/// window undoes the document's last edit, and typing in one window never joins the other's
/// undo step.
#[test]
fn two_views_of_one_document_keep_their_own_caret_and_share_undo() {
    let mut s = s();
    run(&mut s, "text.insert", json!({"text": "Hello world"}));
    let mut b = s.copy_view();
    let a_caret = s.sel.focus.clone();

    // Window B: zoom in; its caret is after "world".
    let mut a = s.take_view();
    s.put_view(b);
    run(&mut s, "view.zoom", json!({"value": 150}));
    b = s.take_view();
    s.put_view(a);
    assert_eq!(s.view.zoom, 1.0, "window A keeps its zoom");

    // Window A deletes " world", where B's caret is.
    run(&mut s, "select.text", json!({"text": " world"}));
    run(&mut s, "text.delete", json!({}));
    assert_eq!(text(&s).trim(), "Hello");
    a = s.take_view();
    s.put_view(b);
    assert!((s.view.zoom - 1.5).abs() < 1e-6, "window B keeps its zoom");
    assert_eq!(s.sel.focus.off, 5, "B's caret is clamped into what is left");
    run(&mut s, "text.insert", json!({"text": "!"}));
    assert_eq!(text(&s).trim(), "Hello!");

    // Undo in A undoes B's typing; Undo in B then undoes A's delete.
    b = s.take_view();
    s.put_view(a);
    run(&mut s, "edit.undo", json!({}));
    assert_eq!(text(&s).trim(), "Hello");
    a = s.take_view();
    s.put_view(b);
    run(&mut s, "edit.undo", json!({}));
    assert_eq!(text(&s).trim(), "Hello world");

    // Typing in A, then B, then A again: three undo steps.
    b = s.take_view();
    s.put_view(a);
    s.sel = crate::Selection::caret(a_caret);
    run(&mut s, "text.insert", json!({"text": "x"}));
    a = s.take_view();
    s.put_view(b);
    run(&mut s, "text.insert", json!({"text": "y"}));
    b = s.take_view();
    s.put_view(a);
    run(&mut s, "text.insert", json!({"text": "z"}));
    run(&mut s, "edit.undo", json!({}));
    assert!(!text(&s).contains('z') && text(&s).contains('x') && text(&s).contains('y'), "{}", text(&s));
    drop(b);
}

#[test]
fn switching_back_after_a_header_or_footer_is_pruned_restores_the_body_caret() {
    for open in ["insert.editHeader", "insert.editFooter"] {
        for remove in ["insert.closeHeader", "edit.undo"] {
            let mut s = Session::new(Document::from_text("Earlier\nReturnHere"));
            let body_caret = Selection::caret(Pos::body(1, 4));
            s.sel = body_caret.clone();
            run(&mut s, open, json!({"page": 0}));
            assert!(s.in_header_footer());
            assert_eq!(s.hf_section, Some(0));
            let story = s.sel.focus.story;

            let second = s.copy_view();
            let first = s.take_view();
            s.put_view(second);
            run(&mut s, remove, json!({}));
            assert!(s.doc.story(story).is_none(), "{open}, {remove} must remove the story");
            let _second = s.take_view();
            s.put_view(first);

            assert_eq!(s.sel, body_caret, "{open}, {remove}");
            assert!(s.hf_return.is_none());
            assert!(s.hf_section.is_none());
            assert_eq!(text(&s), "Earlier\nReturnHere");
        }
    }
}

#[test]
fn switching_back_to_a_surviving_header_keeps_its_selection_and_body_return() {
    let mut s = Session::new(Document::from_text("Earlier\nReturnHere"));
    let body_caret = Selection::caret(Pos::body(1, 4));
    s.sel = body_caret.clone();
    run(&mut s, "insert.editHeader", json!({"page": 0}));
    run(&mut s, "text.insert", json!({"text": "Keep this header"}));
    let header_selection = s.sel.clone();

    let second = s.copy_view();
    let first = s.take_view();
    let saved_rev = s.rev();
    s.put_view(second);
    run(&mut s, "insert.closeHeader", json!({}));
    s.sel = Selection::caret(Pos::body(0, 0));
    run(&mut s, "text.insert", json!({"text": "Changed "}));
    assert_ne!(s.rev(), saved_rev, "exercise a stale view");
    let _second = s.take_view();
    s.put_view(first);

    assert!(s.in_header_footer());
    assert_eq!(s.sel, header_selection);
    assert_eq!(s.hf_section, Some(0));
    run(&mut s, "insert.closeHeader", json!({}));
    assert_eq!(s.sel, body_caret);
}

/// An input method's promise that the next insertion joins its replacement belongs to the
/// window that made it: another window on the document typing at the same place gets an undo
/// step of its own.
#[test]
fn input_method_joins_stay_with_their_window() {
    let mut s = s();
    run(&mut s, "text.insert", json!({"text": "Hello"}));
    s.join_next_ime_text_replacement();
    let b = s.copy_view();
    let a = s.take_view();
    s.put_view(b);
    run(&mut s, "text.insert", json!({"text": "y"}));
    run(&mut s, "edit.undo", json!({}));
    assert_eq!(text(&s).trim(), "Hello", "B's typing is its own undo step");
    drop(a);
}

/// Each window on a document has its own shape picked in a drawing canvas; a new window starts with
/// the same one. An edit made in another window ends the pick: its index can be another shape's
/// now, and Delete would take that one.
#[test]
fn a_shape_picked_in_a_canvas_stays_with_its_window_until_another_window_edits() {
    let mut s = s();
    insert_canvas(&mut s);
    run(&mut s, "select.member", json!({"index": 0}));
    let second = s.copy_view();
    let first = s.take_view();
    s.put_view(second);
    assert_eq!(picked(&s), Some(0), "the new window has the same selection");
    run(&mut s, "select.member", json!({"index": 1}));
    let second = s.take_view();
    s.put_view(first);
    assert_eq!(picked(&s), Some(0), "the first window keeps its own pick");
    let first = s.take_view();
    s.put_view(second);
    assert_eq!(picked(&s), Some(1), "and the second its own");

    run(&mut s, "canvas.member", json!({"index": 0, "delete": true}));
    let _second = s.take_view();
    s.put_view(first);
    assert_eq!(picked(&s), None, "the second window took that shape out");
}

/// A password set in one window is no edit to the text: another window on the document comes
/// back with its extra selections, which an edit would drop (#8349 review).
#[test]
fn a_password_change_keeps_another_windows_selection() {
    for edit in [false, true] {
        let mut s = s();
        run(&mut s, "text.insert", json!({"text": "Hello world"}));
        s.also_selected = vec![s.doc.start_of(StoryRef::Body)];
        let b = s.take_view();
        if edit {
            run(&mut s, "text.insert", json!({"text": "!"}));
        } else {
            run(&mut s, "file.encrypt", json!({"password": "correct horse"}));
            assert!(s.dirty, "the password isn't saved yet");
        }
        let a = s.take_view();
        s.put_view(b);
        assert_eq!(s.also_selected.is_empty(), edit, "edit: {edit}");
        drop(a);
    }
}

/// Check spelling as you type is one setting for the app, not one per open document (#5740):
/// turned off (File › Options › Proofing, or Review's command) with one document active, it is off
/// in the others too, and switching to another document doesn't turn it back on, so what is saved
/// for the next run is what was chosen, whichever document is active then.
#[test]
fn check_spelling_is_one_setting_for_every_open_document() {
    let mut s = s();
    let a = s.document_id();
    run(&mut s, "file.new", json!({}));
    let b = s.document_id();
    run(&mut s, "file.new", json!({}));
    let c = s.document_id();
    assert!(s.view.proofing);
    s.activate(a).unwrap();
    run(&mut s, "file.options", json!({"checkSpelling": false}));
    for id in [b, c, a] {
        s.activate(id).unwrap();
        assert!(!s.view.proofing, "off in document {id}");
        assert!(!s.prefs.check_spelling);
    }
    run(&mut s, "review.proofing", json!({"value": true}));
    for id in [b, c] {
        s.activate(id).unwrap();
        assert!(s.view.proofing, "back on in document {id}");
    }
    // A document opened now starts with the setting as it is.
    run(&mut s, "review.proofing", json!({"value": false}));
    run(&mut s, "file.new", json!({}));
    assert!(!s.view.proofing);
}

/// A window's view put back after Check spelling as you type changed in another window takes the
/// setting as it is now, not as it was when the window's view was taken (#5740): every view made
/// active follows the saved preference.
#[test]
fn a_window_view_put_back_follows_the_spelling_setting() {
    let mut s = s();
    assert!(s.view.proofing);
    let held = s.take_view();
    run(&mut s, "file.options", json!({"checkSpelling": false}));
    s.put_view(held);
    assert!(!s.view.proofing, "the view taken with spelling on comes back with it off");
    let held = s.take_view();
    run(&mut s, "review.proofing", json!({"value": true}));
    s.put_view(held);
    assert!(s.view.proofing);
}

fn save_and_reopen_header_fixture(session: &mut Session, name: &str) -> wordcraft_doc::Document {
    let dir = temp_dir(name);
    let path = dir.join("document.docx");
    assert_eq!(run(session, "file.save", json!({"path": path.to_string_lossy()}))["saved"], true);
    let reopened = wordcraft_docx::read(&std::fs::read(&path).unwrap()).unwrap();
    std::fs::remove_dir_all(dir).unwrap();
    reopened
}

#[test]
fn explicit_blank_headers_and_footers_survive_save_after_part_id_reuse() {
    for (create, insert, footer) in [("insert.createHeader", "insert.header", false), ("insert.createFooter", "insert.footer", true)] {
        for release in ["close", "undo"] {
            let mut session = s();
            let temporary = if release == "close" {
                let created = run(&mut session, create, json!({"page": 0}));
                run(&mut session, "insert.closeHeader", json!({}));
                created
            } else {
                let created = run(&mut session, create, json!({}));
                assert!(session.undo());
                created
            };
            let id = u32::try_from(temporary["story"].as_u64().unwrap()).unwrap();
            assert!(!session.doc.parts.contains_key(&id));
            assert_eq!(run(&mut session, insert, json!({"text": ""}))["story"], id);

            let reopened = save_and_reopen_header_fixture(&mut session, &format!("explicit-blank-{footer}-{release}"));
            let mut reopened_session = Session::new(reopened);
            run(&mut reopened_session, "insert.closeHeader", json!({}));
            let last = &reopened_session.doc.last_section;
            let part = if footer { last.footers.default } else { last.headers.default }.expect("the explicit blank story is saved");
            assert!(reopened_session.doc.parts.contains_key(&part));
            assert_eq!(reopened_session.doc.plain_text(StoryRef::Part(part)), "");
            run(&mut session, "insert.closeHeader", json!({}));
            assert!(session.doc.parts.contains_key(&id));
        }
    }
}

#[test]
fn original_temporary_header_restored_by_undo_is_still_cleaned_up() {
    let mut session = s();
    let id = u32::try_from(run(&mut session, "insert.createHeader", json!({}))["story"].as_u64().unwrap()).unwrap();
    run(&mut session, "insert.closeHeader", json!({}));
    assert!(!session.doc.parts.contains_key(&id));
    assert!(session.undo());
    assert_eq!(session.doc.last_section.headers.default, Some(id));
    assert!(session.redo());
    assert!(!session.doc.parts.contains_key(&id));
    assert!(session.undo());

    let reopened = save_and_reopen_header_fixture(&mut session, "undo-temporary-header");
    assert!(reopened.last_section.headers.default.is_none());
    assert!(!reopened.parts.values().any(|part| part.kind == wordcraft_doc::PartKind::Header));
    assert!(session.doc.parts.contains_key(&id), "Save filters a copy");
    run(&mut session, "insert.closeHeader", json!({}));
    assert!(!session.doc.parts.contains_key(&id), "Close also removes the restored temporary part");

    run(&mut session, "insert.createHeader", json!({}));
    run(&mut session, "text.insert", json!({"text": "Keep this header"}));
    run(&mut session, "insert.closeHeader", json!({}));
    let reopened = save_and_reopen_header_fixture(&mut session, "nonempty-temporary-header");
    let part = reopened.last_section.headers.default.expect("a written header is saved");
    assert_eq!(reopened.plain_text(StoryRef::Part(part)), "Keep this header");
}

#[test]
fn explicit_blank_first_page_override_does_not_inherit_the_earlier_header_after_save() {
    use wordcraft_doc::{Paragraph, PartKind, SectionProps, para_block};

    let mut doc = wordcraft_doc::Document::new();
    let inherited = doc.add_part(PartKind::Header, vec![para_block(Paragraph::with_text("Earlier header", Default::default()))]);
    let own = doc.add_part(PartKind::Header, vec![para_block(Paragraph::with_text("Own header", Default::default()))]);
    let mut earlier = SectionProps { title_page: true, ..Default::default() };
    earlier.headers.first = Some(inherited);
    let mut first_body = Paragraph::with_text("First section", Default::default());
    first_body.section = Some(Box::new(earlier));
    doc.body = vec![para_block(first_body), para_block(Paragraph::with_text("Second section", Default::default()))];
    doc.last_section.title_page = true;
    doc.last_section.headers.first = Some(own);

    let mut session = Session::new(doc);
    let second = session.layout().pages.iter().position(|page| page.section == 1).expect("the second section starts on a new page");
    let temporary = run(&mut session, "insert.createFooter", json!({"page": second}));
    let reused = u32::try_from(temporary["story"].as_u64().unwrap()).unwrap();
    run(&mut session, "insert.closeHeader", json!({}));
    assert!(!session.doc.parts.contains_key(&reused));
    assert_eq!(run(&mut session, "insert.editHeader", json!({"page": second}))["story"], own);
    run(&mut session, "insert.removeHeader", json!({}));
    assert_eq!(session.doc.last_section.headers.first, Some(reused));

    let reopened = save_and_reopen_header_fixture(&mut session, "explicit-blank-first-page-override");
    let earlier = reopened.sections()[0].1.headers.first.expect("the earlier header is untouched");
    assert_eq!(reopened.plain_text(StoryRef::Part(earlier)), "Earlier header");
    let blank = reopened.last_section.headers.first.expect("the blank override still suppresses inheritance");
    assert_ne!(blank, earlier);
    assert_eq!(reopened.plain_text(StoryRef::Part(blank)), "");
}
