//! The template for new documents (#3813): File › New › Blank document and start-up make an
//! untitled document from the user's own template; the template is never written, and one that
//! can't be read gives the plain blank document and says so.

use std::path::{Path, PathBuf};

use serde_json::json;
use wordcraft_doc::{Document, StoryRef};

use super::scratch_dir;
use crate::Session;

/// A template at `dir/name` whose body says `text`.
fn template(dir: &Path, name: &str, text: &str) -> PathBuf {
    let path = dir.join(name);
    let mut doc = Document::from_text(text);
    doc.core.created = "2019-05-05T12:00:00Z".into();
    crate::io::save_path(&path, &doc).unwrap();
    path
}

fn choose(s: &mut Session, path: &Path) {
    s.run("file.options", &json!({"newDocumentTemplate": path.to_string_lossy()})).unwrap();
}

fn body(s: &Session) -> String {
    s.doc.plain_text(StoryRef::Body).trim().to_string()
}

#[test]
fn new_documents_are_untitled_copies_of_the_chosen_template() {
    let dir = scratch_dir("new-document-template");
    let path = template(&dir, "Letterhead.dotx", "Our letterhead");
    let bytes = std::fs::read(&path).unwrap();
    let mut s = Session::new(Document::new());
    choose(&mut s, &path);
    s.run("file.new", &json!({})).unwrap();
    assert_eq!(body(&s), "Our letterhead");
    assert_eq!((s.path.clone(), s.dirty), (None, false), "untitled, and closing it asks nothing");
    assert_eq!(s.doc.settings.attached_template.as_deref(), Some(path.to_string_lossy().as_ref()));
    assert_eq!(s.doc.core.created, "", "created now, not when the template was");
    s.run("text.insert", &json!({"text": "Dear"})).unwrap();
    assert_eq!(s.run("file.save", &json!({})).unwrap()["saved"], json!(false), "Save asks where");
    assert_eq!(std::fs::read(&path).unwrap(), bytes, "the template is never written");
    // The built-in templates stay themselves, and `auto` gives the plain document back.
    s.run("file.new", &json!({"template": "letter"})).unwrap();
    assert!(!body(&s).contains("Our letterhead"));
    s.run("file.options", &json!({"newDocumentTemplate": "auto"})).unwrap();
    s.run("file.new", &json!({})).unwrap();
    assert_eq!(body(&s), "");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Text the template put there doesn't make the document used: a file opens in its place, as over
/// a plain blank one, until it is edited. Parking it behind another document changes neither.
#[test]
fn a_file_replaces_an_unedited_document_made_from_the_template() {
    let dir = scratch_dir("new-document-untouched");
    let path = template(&dir, "Letterhead.dotx", "Our letterhead");
    let note = dir.join("note.txt");
    std::fs::write(&note, "A note").unwrap();
    let open = json!({"path": note.to_string_lossy()});
    let mut s = Session::new(Document::new());
    choose(&mut s, &path);
    s.open_new_document(true);
    let made = s.document_id();
    let other = s.add_document(Document::new());
    s.switch_document(made).unwrap();
    s.close_document(other).unwrap();
    s.run("file.open", &open).unwrap();
    assert_eq!((s.documents().len(), body(&s).as_str()), (1, "A note"));

    let mut s = Session::new(Document::new());
    choose(&mut s, &path);
    s.open_new_document(true);
    s.run("text.insert", &json!({"text": "Dear"})).unwrap();
    s.run("file.open", &open).unwrap();
    assert_eq!(s.documents().len(), 2, "an edited one is kept");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_template_that_cannot_be_read_gives_a_plain_document_and_says_so() {
    let dir = scratch_dir("new-document-unreadable");
    let path = template(&dir, "Letterhead.dotx", "Our letterhead");
    let mut s = Session::new(Document::new());
    choose(&mut s, &path);
    let setting = s.prefs.new_document_template.clone();
    for damage in [Some(&b"not a Word file"[..]), None] {
        match damage {
            Some(bytes) => std::fs::write(&path, bytes).unwrap(),
            None => std::fs::remove_file(&path).unwrap(),
        }
        s.status.clear();
        s.run("file.new", &json!({})).unwrap();
        assert_eq!(body(&s), "");
        assert_eq!(s.doc.settings.attached_template, None);
        assert!(s.status.contains("couldn't be opened"), "{:?}", s.status);
    }
    assert_eq!(s.prefs.new_document_template, setting, "kept, for when the file comes back");
    let _ = std::fs::remove_dir_all(&dir);
}

/// The setting takes only a local template that opens, also when the settings file was edited by
/// hand, and a refused value changes nothing.
#[test]
fn only_a_local_template_that_opens_can_be_chosen() {
    let dir = scratch_dir("new-document-refused");
    let path = template(&dir, "Letterhead.dotx", "Our letterhead");
    let damaged = dir.join("Damaged.dotx");
    std::fs::write(&damaged, "not a Word file").unwrap();
    let document = template(&dir, "Document.docx", "A document");
    let locked = dir.join("Locked.dotx");
    let mut t = Session::new(Document::from_text("Locked"));
    t.run("file.save", &json!({"path": locked.to_string_lossy(), "password": "sesame"})).unwrap();
    let mut s = Session::new(Document::new());
    choose(&mut s, &path);
    let chosen = s.prefs.new_document_template.clone();
    assert!(chosen.is_some());
    let unc = r"\\server\share\Letterhead.dotx";
    for bad in [
        json!("Letterhead.dotx"),
        json!(dir.join("Missing.dotx").to_string_lossy()),
        json!(damaged.to_string_lossy()),
        json!(document.to_string_lossy()),
        json!(locked.to_string_lossy()),
        json!(unc),
        json!(5),
    ] {
        assert!(s.run("file.options", &json!({"newDocumentTemplate": bad})).is_err(), "{bad}");
        assert_eq!(s.prefs.new_document_template, chosen, "{bad}");
    }
    s.prefs.new_document_template = Some(unc.into());
    s.run("file.new", &json!({})).unwrap();
    assert!(s.status.contains("couldn't be opened"), "a network path in the settings file isn't followed: {:?}", s.status);
    let _ = std::fs::remove_dir_all(&dir);
}
