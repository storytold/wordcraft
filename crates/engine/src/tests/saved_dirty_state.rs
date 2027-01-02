//! Undo and Redo back to what the document's file holds leave nothing to save (#10653), and
//! nothing else they reach does.

use std::path::Path;

use serde_json::json;
use wordcraft_doc::Document;

use super::{run, scratch_dir, text};
use crate::Session;

const OPENED: &str = "The words that the file held when it was opened";

/// A file holding `words`, opened in a session of its own.
fn opened(path: &Path, words: &str) -> Session {
    run(&mut Session::new(Document::from_text(words)), "file.save", json!({"path": path.to_string_lossy()}));
    let mut s = Session::new(Document::new());
    run(&mut s, "file.open", json!({"path": path.to_string_lossy()}));
    assert!(!s.dirty);
    s
}

/// `bytes` (base64) opened as `name` and marked saved, as the app does it in the browser: there
/// they are the user's file, which can't be looked at again.
fn opened_in_browser(name: &str, bytes: &str) -> Session {
    let mut s = Session::new(Document::new());
    run(&mut s, "file.open", json!({"path": name, "data": bytes}));
    s.mark_saved(None);
    s
}

fn edit_and_undo(s: &mut Session) {
    run(s, "text.insert", json!({"text": "x"}));
    assert!(s.dirty);
    run(s, "edit.undo", json!({}));
}

#[test]
fn undo_and_redo_to_what_the_file_holds_leave_nothing_to_save() {
    let dir = scratch_dir("saved-undo");
    let mut s = opened(&dir.join("a.docx"), OPENED);
    edit_and_undo(&mut s);
    assert!(!s.dirty, "as it was opened");
    run(&mut s, "edit.redo", json!({}));
    assert!(s.dirty);
    // The file holds this once it is saved, and no longer what was opened.
    run(&mut s, "file.save", json!({}));
    run(&mut s, "para.align", json!({"value": "center"}));
    run(&mut s, "edit.undo", json!({}));
    assert!(!s.dirty, "as it was saved");
    run(&mut s, "edit.undo", json!({}));
    assert_eq!(text(&s), OPENED);
    assert!(s.dirty, "saved over since");
    run(&mut s, "edit.redo", json!({}));
    assert!(s.run("file.closeDocument", &json!({})).is_ok(), "closes without asking");
    let _ = std::fs::remove_dir_all(&dir);
}

/// The Normal template supplies formatting that the Markdown alone cannot reproduce.
#[test]
fn undo_to_markdown_opened_with_a_custom_normal_template_leaves_nothing_to_save() {
    let dir = scratch_dir("saved-markdown-template");
    let path = dir.join("notes.md");
    std::fs::write(&path, OPENED).unwrap();
    let mut s = Session::new(Document::new());
    s.normal_store = Some(crate::normal_template::MemoryStore::new());
    run(&mut s, "format.setDefault", json!({"props": {"font": "Georgia", "size": 14.0}}));
    for source in [false, true] {
        run(&mut s, "file.open", json!({"path": path}));
        if source {
            run(&mut s, "view.markdownSource", json!({"value": true}));
            run(&mut s, "view.markdownSourceText", json!({"text": "Changed"}));
            run(&mut s, "view.markdownSource", json!({"value": false}));
            assert_eq!(text(&s), "Changed");
            assert!(s.dirty);
            run(&mut s, "edit.undo", json!({}));
        } else {
            edit_and_undo(&mut s);
        }
        assert_eq!(text(&s), OPENED);
        let style = s.doc.styles.resolve_char(Some("Normal"), &Default::default());
        assert_eq!((style.font.as_str(), style.size), ("Georgia", 14.0));
        let dirty = s.dirty;
        let closed = s.run("file.closeDocument", &json!({}));
        assert!(!dirty && closed.is_ok(), "source={source}, dirty={dirty}, close={closed:?}");
    }
    run(&mut s, "file.open", json!({"path": path}));
    run(&mut s, "format.setDefault", json!({"scope": "document", "props": {"size": 18.0}}));
    edit_and_undo(&mut s);
    assert!(s.dirty, "the style was changed after opening");
    assert!(s.run("file.closeDocument", &json!({})).is_err());
    let _ = std::fs::remove_dir_all(&dir);
}

/// The file can be written by something other than the document's own save. Undo back to the words
/// it held then must not let Close drop them.
#[test]
fn undo_stays_unsaved_once_something_else_wrote_the_file() {
    let dir = scratch_dir("saved-overwritten");
    let cases: [(&str, fn(&mut Session, &str)); 6] = [
        ("a copy of the document", |s, path| {
            run(s, "file.saveAs", json!({"path": path, "copy": true}));
        }),
        ("the document as a template", |s, path| {
            run(s, "file.saveTemplate", json!({"path": path}));
        }),
        ("a mail merge", |s, path| {
            run(s, "mailings.recipients", json!({"rows": [{"Name": "Ada"}]}));
            run(s, "mailings.finish", json!({"path": path}));
        }),
        ("another open document", |s, path| {
            let first = s.document_id();
            run(s, "file.new", json!({}));
            run(s, "text.insert", json!({"text": "Other"}));
            run(s, "file.saveAs", json!({"path": path}));
            s.activate(first).unwrap();
        }),
        ("another program", |_, path| std::fs::write(path, "Theirs").unwrap()),
        ("a move to another folder", |_, path| std::fs::rename(path, format!("{path}.moved")).unwrap()),
    ];
    for (i, (what, write)) in cases.into_iter().enumerate() {
        let path = dir.join(format!("{i}.dotx"));
        let mut s = opened(&path, OPENED);
        run(&mut s, "document.setText", json!({"text": "Short"}));
        write(&mut s, &path.to_string_lossy());
        run(&mut s, "edit.undo", json!({}));
        assert_eq!(text(&s), OPENED, "{what}");
        assert!(s.dirty, "{what}");
        assert!(s.run("file.closeDocument", &json!({})).is_err(), "{what}: Close asks");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn writing_elsewhere_or_failing_to_write_keeps_what_the_file_holds() {
    let dir = scratch_dir("saved-elsewhere");
    let at = |name: &str| dir.join(name).to_string_lossy().to_string();
    let mut s = opened(&dir.join("a.docx"), OPENED);
    run(&mut s, "text.insert", json!({"text": "New "}));
    let unsaved = text(&s);
    run(&mut s, "file.saveAs", json!({"path": at("copy.docx"), "copy": true}));
    run(&mut s, "file.saveAs", json!({"path": at("copy.txt")}));
    assert!(s.run("file.save", &json!({"path": at("no such folder/a.docx")})).is_err());
    run(&mut s, "text.newParagraph", json!({}));
    run(&mut s, "text.insert", json!({"text": "Later "}));
    run(&mut s, "edit.undoTo", json!({"count": 2}));
    assert_eq!(text(&s), unsaved);
    assert!(s.dirty, "the words that no save wrote to the file");
    run(&mut s, "edit.undo", json!({}));
    assert!(!s.dirty, "the words that it still holds");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn undo_does_not_hide_a_change_made_outside_the_history() {
    let dir = scratch_dir("saved-outside");
    let mut s = opened(&dir.join("title.docx"), OPENED);
    s.doc.core.title = "Set directly".into();
    edit_and_undo(&mut s);
    assert!(s.dirty, "the title is not in the file");

    let mut s = opened(&dir.join("password.docx"), OPENED);
    run(&mut s, "file.encrypt", json!({"password": "fixture"}));
    edit_and_undo(&mut s);
    assert!(s.dirty, "the file has no password");
    run(&mut s, "file.save", json!({}));
    edit_and_undo(&mut s);
    assert!(!s.dirty, "now it has");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A code block's language is only in a Markdown file's own text. Undo brings the document back, not
/// that text, which a save would write.
#[test]
fn markdown_text_that_undo_leaves_changed_is_unsaved() {
    let dir = scratch_dir("saved-markdown");
    let path = dir.join("a.md");
    std::fs::write(&path, "```rust\nsample\n```\n").unwrap();
    let open = || {
        let mut s = Session::new(Document::new());
        run(&mut s, "file.open", json!({"path": path.to_string_lossy()}));
        s
    };
    for (typed, undone) in [("```rust\nother\n```\n", true), ("```text\nsample\n```\n", false)] {
        let mut s = open();
        run(&mut s, "view.markdownSource", json!({"value": true}));
        run(&mut s, "view.markdownSourceText", json!({"text": typed}));
        run(&mut s, "view.markdownSource", json!({"value": false}));
        run(&mut s, "edit.undo", json!({}));
        assert_eq!(s.dirty, !undone, "{typed:?}");
        assert_eq!(s.run("file.closeDocument", &json!({})).is_ok(), undone, "{typed:?}");
    }
    // Text still waiting in the view is not in the document yet.
    let mut s = open();
    run(&mut s, "text.insert", json!({"text": "x"}));
    run(&mut s, "view.markdownSource", json!({"value": true}));
    run(&mut s, "view.markdownSourceText", json!({"text": "waiting"}));
    s.undo();
    assert!(s.dirty);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A header made and left empty is not written (#960), so the file does not hold it.
#[test]
fn a_part_that_a_save_left_out_is_unsaved() {
    let dir = scratch_dir("saved-header");
    let mut s = opened(&dir.join("a.docx"), OPENED);
    run(&mut s, "insert.createHeader", json!({}));
    run(&mut s, "file.save", json!({}));
    run(&mut s, "insert.closeHeader", json!({}));
    run(&mut s, "insert.header", json!({"text": ""}));
    edit_and_undo(&mut s);
    assert!(s.dirty);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn undo_in_a_document_that_was_never_saved_stays_unsaved() {
    let dir = scratch_dir("saved-never");
    let path = dir.join("a.dotx");
    let mut s = opened(&path, OPENED);
    run(&mut s, "file.newFromTemplate", json!({"path": path.to_string_lossy()}));
    edit_and_undo(&mut s);
    assert!(s.dirty, "a new document with a saved one's words");

    // One that a script passes in as bytes: `path` only names them.
    let bytes = crate::cmd::insert::base64_encode(&std::fs::read(&path).unwrap());
    let mut s = Session::new(Document::new());
    run(&mut s, "file.open", json!({"path": "a script's name.dotx", "data": bytes}));
    edit_and_undo(&mut s);
    assert!(s.run("file.closeDocument", &json!({})).is_err(), "no file holds it, so Close asks");

    // One put in the place of a document from the browser, with no file to look at.
    let mut s = opened_in_browser("a.dotx", &bytes);
    edit_and_undo(&mut s);
    assert!(!s.dirty);
    s.set_document(s.doc.clone());
    s.dirty = true;
    edit_and_undo(&mut s);
    assert!(s.dirty);

    // Compare's new document takes the place of the one compared, and has no file either.
    let mut s = opened_in_browser("a.dotx", &bytes);
    run(&mut s, "review.compare", json!({"text": "Revised", "showIn": "new"}));
    run(&mut s, "edit.undo", json!({}));
    assert_eq!(text(&s), OPENED);
    assert!(s.dirty, "untitled");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Rename moves the document's own file. In the browser there is none to move: what was opened keeps
/// the old name.
#[test]
fn undo_after_rename_is_saved_only_where_the_file_was_renamed_too() {
    let dir = scratch_dir("saved-renamed");
    let mut s = opened(&dir.join("a.docx"), OPENED);
    run(&mut s, "file.rename", json!({"name": "b"}));
    edit_and_undo(&mut s);
    assert!(!s.dirty, "the file has the new name too");

    let path = dir.join("b.docx");
    let bytes = crate::cmd::insert::base64_encode(&std::fs::read(&path).unwrap());
    let mut s = opened_in_browser(&path.to_string_lossy(), &bytes);
    run(&mut s, "file.rename", json!({"name": "c"}));
    // Outside the browser Rename needs a file to move: take it away before Undo looks for it.
    std::fs::remove_file(dir.join("c.docx")).unwrap();
    edit_and_undo(&mut s);
    assert!(s.dirty, "no file has the new name");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn each_open_document_knows_what_its_own_file_holds() {
    let dir = scratch_dir("saved-each");
    let second = dir.join("b.docx");
    opened(&second, "The words of the second file");
    let mut s = opened(&dir.join("a.docx"), OPENED);
    let first = s.document_id();
    run(&mut s, "text.insert", json!({"text": "x"}));
    run(&mut s, "file.open", json!({"path": second.to_string_lossy()}));
    run(&mut s, "text.insert", json!({"text": "x"}));
    let second = s.document_id();
    s.activate(first).unwrap();
    run(&mut s, "edit.undo", json!({}));
    assert!(!s.dirty && s.document_dirty(second));
    s.activate(second).unwrap();
    run(&mut s, "edit.undo", json!({}));
    assert!(!s.dirty);
    let _ = std::fs::remove_dir_all(&dir);
}
