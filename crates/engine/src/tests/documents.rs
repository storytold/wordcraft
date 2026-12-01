//! Several open documents in one session: File › New and Open open beside the others, each
//! document keeps its own text, selection, undo and find state, and work addressed to a document
//! by id lands in that document whichever one is active.

use serde_json::{Value, json};
use wordcraft_doc::StoryRef;

use crate::Session;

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

/// #5623: a file another program changed while it was open is read again by `file.reload`. The
/// document keeps its id, is not dirty, and its selection stays where the new text still has
/// it; the content as it was is an undo step.
#[test]
fn reload_reads_the_file_again_under_the_same_id() {
    let dir = temp_dir("reload");
    let path = dir.join("notes.txt");
    std::fs::write(&path, "alpha beta").unwrap();
    let mut s = s();
    run(&mut s, "file.open", json!({"path": path.to_string_lossy()}));
    let id = s.document_id();
    assert!(!s.changed_on_disk(), "just opened: the file is as it was read");
    run(&mut s, "select.text", json!({"text": "beta"}));
    std::fs::write(&path, "alpha beta gamma").unwrap();
    assert!(s.changed_on_disk(), "another program wrote the file");
    assert_eq!(run(&mut s, "file.info", json!({}))["changedOnDisk"], true);
    let r = run(&mut s, "file.reload", json!({}));
    assert_eq!((r["reloaded"].as_bool(), r["id"].as_u64()), (Some(true), Some(id)));
    assert_eq!(text(&s), "alpha beta gamma");
    assert_eq!(s.document_id(), id, "the same document, for windows and agents");
    assert!(!s.dirty && !s.changed_on_disk(), "the file as it is now is what the next change is measured against");
    assert_eq!(s.undo_label(), Some("Reload from Disk"), "the old content is one Undo away");
    assert_eq!(s.selected_text(), "beta", "the selection stays where the new text still has it");
    // A caret past the end of the shorter new text is pulled back inside it.
    run(&mut s, "select.text", json!({"text": "gamma"}));
    std::fs::write(&path, "al").unwrap();
    run(&mut s, "file.reload", json!({}));
    assert_eq!(text(&s), "al");
    assert!(s.sel.focus.off <= 2 && s.sel.anchor.off <= 2, "clamped: {:?}", s.sel);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Unsaved changes are never thrown away silently: `file.reload` refuses them unless forced.
#[test]
fn reload_refuses_unsaved_changes_unless_forced() {
    let dir = temp_dir("reload-dirty");
    let path = dir.join("notes.txt");
    std::fs::write(&path, "alpha").unwrap();
    let mut s = s();
    run(&mut s, "file.open", json!({"path": path.to_string_lossy()}));
    run(&mut s, "text.insert", json!({"text": "X"}));
    std::fs::write(&path, "alpha beta").unwrap();
    let e = s.run("file.reload", &json!({})).unwrap_err().to_string();
    assert!(e.contains("unsaved changes"), "{e}");
    assert_eq!(text(&s), "Xalpha", "nothing was lost");
    assert!(s.dirty);
    run(&mut s, "file.reload", json!({"force": true}));
    assert_eq!(text(&s), "alpha beta");
    assert!(!s.dirty);
    let _ = std::fs::remove_dir_all(&dir);
}

/// The document's own save is not a change on disk, and a document without a file has nothing
/// to reload (or to watch).
#[test]
fn own_save_is_not_a_change_on_disk_and_a_new_document_has_no_file() {
    let mut s = s();
    assert!(!s.changed_on_disk());
    let e = s.run("file.reload", &json!({})).unwrap_err().to_string();
    assert!(e.contains("no file"), "{e}");
    let dir = temp_dir("reload-save");
    let path = dir.join("notes.txt");
    std::fs::write(&path, "alpha").unwrap();
    run(&mut s, "file.open", json!({"path": path.to_string_lossy()}));
    run(&mut s, "text.insert", json!({"text": "X"}));
    run(&mut s, "file.save", json!({}));
    assert!(!s.changed_on_disk(), "our own write is the file we know");
    assert_eq!(run(&mut s, "file.info", json!({}))["changedOnDisk"], false);
    let _ = std::fs::remove_dir_all(&dir);
}

/// `file.reload {"id"}` reads a document that isn't the active one, and leaves the active one
/// active.
#[test]
fn reload_by_id_reads_a_parked_document() {
    let dir = temp_dir("reload-parked");
    let path = dir.join("notes.txt");
    std::fs::write(&path, "alpha").unwrap();
    let mut s = s();
    run(&mut s, "file.open", json!({"path": path.to_string_lossy()}));
    let a = s.document_id();
    run(&mut s, "file.new", json!({}));
    let b = s.document_id();
    std::fs::write(&path, "alpha beta").unwrap();
    let r = run(&mut s, "file.reload", json!({"id": a}));
    assert_eq!(r["id"].as_u64(), Some(a));
    assert_eq!(s.document_id(), b, "the active document stays active");
    s.activate(a).unwrap();
    assert_eq!(text(&s), "alpha beta");
    assert!(s.run("file.reload", &json!({"id": 999_999})).is_err());
    let _ = std::fs::remove_dir_all(&dir);
}

/// The stamp a reload (or an open) measures the next change against is the file as it was
/// before it was read: a write that lands during the read is still a change afterwards.
#[test]
fn reload_measures_the_next_change_against_the_file_as_it_was_before_reading() {
    let dir = temp_dir("reload-stamp");
    let path = dir.join("notes.txt");
    std::fs::write(&path, "alpha").unwrap();
    let mut s = s();
    run(&mut s, "file.open", json!({"path": path.to_string_lossy()}));
    let before = crate::io::disk_stamp(&path);
    std::fs::write(&path, "alpha beta").unwrap();
    let mut doc = crate::io::open_path(&path).unwrap();
    doc.ensure_nonempty();
    // What `file.reload` does, with the file changing between the stamp and the swap.
    std::fs::write(&path, "alpha beta gamma").unwrap();
    s.reload_document(doc, before);
    assert_eq!(text(&s), "alpha beta");
    assert!(s.changed_on_disk(), "the write after the stamp is still a change");
    run(&mut s, "file.reload", json!({}));
    assert_eq!(text(&s), "alpha beta gamma");
    assert!(!s.changed_on_disk());
    let _ = std::fs::remove_dir_all(&dir);
}

/// A password set but never saved (`file.encrypt`) does not survive a forced reload of a file
/// that isn't encrypted: the next save would otherwise encrypt it by surprise.
#[test]
fn reload_of_an_unencrypted_file_drops_an_unsaved_password() {
    let dir = temp_dir("reload-password");
    let path = dir.join("notes.txt");
    std::fs::write(&path, "alpha").unwrap();
    let mut s = s();
    run(&mut s, "file.open", json!({"path": path.to_string_lossy()}));
    run(&mut s, "file.encrypt", json!({"password": "secret-1"}));
    assert!(s.password.is_some() && s.dirty);
    let r = run(&mut s, "file.reload", json!({"force": true}));
    assert_eq!(r["encrypted"], false);
    assert!(s.password.is_none(), "the file isn't encrypted, so the document isn't either");
    assert_eq!(run(&mut s, "file.info", json!({}))["encrypted"], false);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A reload keeps the document's undo history and versions, and adds the content as it was as
/// a step: Undo brings it back (the document then differs from its file, so it is unsaved), and
/// Redo takes the file's content again. Nothing a person typed is lost by a reload, even a
/// forced one.
#[test]
fn reload_keeps_the_undo_history_and_undo_brings_the_old_content_back() {
    let dir = temp_dir("reload-undo");
    let path = dir.join("notes.txt");
    std::fs::write(&path, "alpha").unwrap();
    let mut s = s();
    run(&mut s, "file.open", json!({"path": path.to_string_lossy()}));
    run(&mut s, "text.insert", json!({"text": "X"}));
    run(&mut s, "file.save", json!({}));
    s.versions.push(("mine".into(), "2026-11-10".into(), s.doc.clone()));
    std::fs::write(&path, "alpha beta").unwrap();
    run(&mut s, "file.reload", json!({}));
    assert_eq!(text(&s), "alpha beta");
    assert_eq!(s.undo_depth(), 2, "the typing and the reload");
    assert_eq!(s.versions.len(), 1, "the versions are this document's still");
    run(&mut s, "edit.undo", json!({}));
    assert_eq!(text(&s), "Xalpha", "Undo brings the content back as it was before the reload");
    assert!(s.dirty, "the document differs from its file again");
    run(&mut s, "edit.redo", json!({}));
    assert_eq!(text(&s), "alpha beta");
    run(&mut s, "edit.undo", json!({}));
    run(&mut s, "edit.undo", json!({}));
    assert_eq!(text(&s), "alpha", "and the typing is undone in turn");
    // Forced over unsaved changes: they are one Undo away too.
    run(&mut s, "text.insert", json!({"text": "Y"}));
    std::fs::write(&path, "alpha beta gamma").unwrap();
    run(&mut s, "file.reload", json!({"force": true}));
    assert_eq!(text(&s), "alpha beta gamma");
    run(&mut s, "edit.undo", json!({}));
    assert_eq!(text(&s), "Yalpha");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Save never writes over a file another program changed since it was read (#5623): the save
/// is an error and the file keeps the other program's content, until the document is reloaded
/// or the save says `overwrite`. A save to another path is a copy and writes as ever.
#[test]
fn save_refuses_to_write_over_a_file_changed_on_disk_unless_told_to() {
    let dir = temp_dir("save-changed");
    let path = dir.join("notes.txt");
    std::fs::write(&path, "alpha").unwrap();
    let mut s = s();
    run(&mut s, "file.open", json!({"path": path.to_string_lossy()}));
    run(&mut s, "text.insert", json!({"text": "X"}));
    std::fs::write(&path, "theirs").unwrap();
    let e = s.run("file.save", &json!({})).unwrap_err().to_string();
    assert!(e.contains("changed on disk"), "{e}");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "theirs", "nothing was written over");
    assert!(s.dirty && s.changed_on_disk());
    let e = s.run("file.save", &json!({"path": path.to_string_lossy()})).unwrap_err().to_string();
    assert!(e.contains("changed on disk"), "the own file named: {e}");
    let copy = dir.join("copy.txt");
    run(&mut s, "file.save", json!({"path": copy.to_string_lossy()}));
    assert_eq!(std::fs::read_to_string(&copy).unwrap().trim_end(), "Xalpha", "a copy elsewhere writes");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "theirs");
    run(&mut s, "file.save", json!({"overwrite": true}));
    assert_eq!(std::fs::read_to_string(&path).unwrap().trim_end(), "Xalpha", "told to, it writes over");
    assert!(!s.dirty && !s.changed_on_disk(), "and the file written is the one we know");
    // Reloaded instead, the next save writes as ever.
    std::fs::write(&path, "theirs again").unwrap();
    run(&mut s, "file.reload", json!({}));
    run(&mut s, "text.insert", json!({"text": "Z"}));
    run(&mut s, "file.save", json!({}));
    assert_eq!(std::fs::read_to_string(&path).unwrap().trim_end(), text(&s), "written, the caret where the reload left it: {}", text(&s));
    assert!(text(&s).contains('Z') && !s.dirty && !s.changed_on_disk());
    let _ = std::fs::remove_dir_all(&dir);
}

/// Every open document's file is watched, not only the active one's (#5623):
/// `changed_on_disk_ids` names the documents whose file changed, parked ones included.
#[test]
fn every_open_document_is_asked_about_its_file() {
    let dir = temp_dir("changed-ids");
    let a_path = dir.join("a.txt");
    let b_path = dir.join("b.txt");
    std::fs::write(&a_path, "a").unwrap();
    std::fs::write(&b_path, "b").unwrap();
    let mut s = s();
    run(&mut s, "file.open", json!({"path": a_path.to_string_lossy()}));
    let a = s.document_id();
    run(&mut s, "file.open", json!({"path": b_path.to_string_lossy()}));
    let b = s.document_id();
    run(&mut s, "file.new", json!({}));
    assert!(s.changed_on_disk_ids().is_empty());
    std::fs::write(&a_path, "a changed").unwrap();
    assert_eq!(s.changed_on_disk_ids(), vec![a], "the parked document's file changed");
    assert!(s.document_changed_on_disk(a) && !s.document_changed_on_disk(b));
    assert!(!s.document_changed_on_disk(999_999), "not open: nothing to say");
    std::fs::write(&b_path, "b changed").unwrap();
    assert_eq!(s.changed_on_disk_ids(), vec![a, b], "in the order they were opened");
    run(&mut s, "file.reload", json!({"id": a}));
    assert_eq!(s.changed_on_disk_ids(), vec![b]);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A Markdown file's own text is read again with the document (#5623): the next Save writes
/// what the other program wrote, front matter and comment included, not the document written
/// out again or the text kept from before. An Undo of the reload finds the old text again.
#[test]
fn reload_of_a_markdown_file_reads_its_own_text_again() {
    let dir = temp_dir("reload-md");
    let path = dir.join("notes.md");
    let one = "---\ntitle: One\n---\n\n<!-- keep me -->\n\n# One\n\nFirst.\n";
    let two = "---\ntitle: Two\n---\n\n<!-- keep me too -->\n\n# Two\n\nSecond, and longer.\n";
    std::fs::write(&path, one).unwrap();
    let mut s = s();
    run(&mut s, "file.open", json!({"path": path.to_string_lossy()}));
    std::fs::write(&path, two).unwrap();
    run(&mut s, "file.reload", json!({}));
    let r = run(&mut s, "file.save", json!({}));
    assert_eq!(r["rewritten"], false, "the file's own text still stands for the document");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), two, "saved as the other program wrote it");
    // Rewritten once more and reloaded, then Undo: back to the content as it was, whose own
    // text is the one written.
    std::fs::write(&path, one).unwrap();
    run(&mut s, "file.reload", json!({}));
    run(&mut s, "edit.undo", json!({}));
    let r = run(&mut s, "file.save", json!({}));
    assert_eq!(r["rewritten"], false);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), two, "the content as it was, with its own text");
    let _ = std::fs::remove_dir_all(&dir);
}

/// An open Markdown Source view shows the file's new text after a reload (#5623): left with
/// the old text, an edit there would put the old content back over the other program's.
#[test]
fn reload_shows_the_new_text_in_an_open_markdown_source_view() {
    let dir = temp_dir("reload-md-view");
    let path = dir.join("notes.md");
    std::fs::write(&path, "# One\n\nFirst.\n").unwrap();
    let mut s = s();
    run(&mut s, "file.open", json!({"path": path.to_string_lossy()}));
    run(&mut s, "view.markdownSource", json!({"value": true}));
    let two = "# Two\n\nSecond, and longer.\n";
    std::fs::write(&path, two).unwrap();
    run(&mut s, "file.reload", json!({}));
    assert_eq!(run(&mut s, "view.markdownSourceText", json!({}))["text"], two, "the view is on the new text");
    // An edit in the view and leaving it keep the other program's change.
    run(&mut s, "view.markdownSourceText", json!({"text": format!("{two}\nMine.\n")}));
    run(&mut s, "view.markdownSource", json!({"value": false}));
    assert!(text(&s).contains("Second, and longer.") && text(&s).contains("Mine."), "{}", text(&s));
    let _ = std::fs::remove_dir_all(&dir);
}

/// A rename is not a look at the file (#5623): a file another program changed is still a
/// changed file under its new name, and Save still refuses to write over it.
#[test]
fn rename_keeps_a_change_on_disk_to_ask_about() {
    let dir = temp_dir("rename-changed");
    let path = dir.join("notes.txt");
    std::fs::write(&path, "alpha").unwrap();
    let mut s = s();
    run(&mut s, "file.open", json!({"path": path.to_string_lossy()}));
    run(&mut s, "file.rename", json!({"name": "quiet"}));
    assert!(!s.changed_on_disk(), "renamed only: the file is as it was read");
    run(&mut s, "text.insert", json!({"text": "X"}));
    std::fs::write(dir.join("quiet.txt"), "theirs, longer").unwrap();
    run(&mut s, "file.rename", json!({"name": "renamed"}));
    assert!(s.changed_on_disk(), "the rename didn't take the other program's content as read");
    assert!(s.run("file.save", &json!({})).is_err(), "Save still asks");
    assert_eq!(std::fs::read_to_string(dir.join("renamed.txt")).unwrap(), "theirs, longer");
    let _ = std::fs::remove_dir_all(&dir);
}

/// The document's own file under another spelling is still its own file (#5623): a save there
/// is refused like one without a path while another program's change is unread.
#[test]
fn save_knows_the_documents_own_file_under_another_spelling() {
    let dir = temp_dir("save-spelling");
    let path = dir.join("notes.txt");
    std::fs::write(&path, "alpha").unwrap();
    let mut s = s();
    run(&mut s, "file.open", json!({"path": path.to_string_lossy()}));
    run(&mut s, "text.insert", json!({"text": "X"}));
    std::fs::write(&path, "theirs").unwrap();
    std::fs::create_dir(dir.join("sub")).unwrap();
    let other = dir.join("sub").join("..").join("notes.txt");
    assert_ne!(other, path, "another spelling");
    let e = s.run("file.save", &json!({"path": other.to_string_lossy()})).unwrap_err().to_string();
    assert!(e.contains("changed on disk"), "{e}");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "theirs", "nothing was written over");
    let _ = std::fs::remove_dir_all(&dir);
}

/// `watched_files` lists every open document that has a file, with the stamp its next change
/// is measured against, and asks nothing of the file system.
#[test]
fn watched_files_lists_every_open_document_with_a_file() {
    let dir = temp_dir("watched");
    let a_path = dir.join("a.txt");
    let b_path = dir.join("b.txt");
    std::fs::write(&a_path, "a").unwrap();
    std::fs::write(&b_path, "b").unwrap();
    let mut s = s();
    run(&mut s, "file.open", json!({"path": a_path.to_string_lossy()}));
    let a = s.document_id();
    run(&mut s, "file.open", json!({"path": b_path.to_string_lossy()}));
    let b = s.document_id();
    run(&mut s, "file.new", json!({}));
    let watched = s.watched_files();
    assert_eq!(watched.iter().map(|(id, path, _)| (*id, path.clone())).collect::<Vec<_>>(), vec![(a, a_path.clone()), (b, b_path)]);
    std::fs::write(&a_path, "a changed").unwrap();
    assert_eq!(s.watched_files(), watched, "the stamps are the ones taken at the read, whatever the files are now");
    assert_ne!(crate::io::disk_stamp(&a_path), Some(watched[0].2));
    let _ = std::fs::remove_dir_all(&dir);
}
