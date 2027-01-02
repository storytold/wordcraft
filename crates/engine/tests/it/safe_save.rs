//! Original synthetic save cases. Every test owns its directory and document copies.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::json;
use wordcraft_doc::{Document, StoryRef};
use wordcraft_engine::{Session, io};

struct Scratch(PathBuf);
impl Scratch {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!("wordcraft-safe-save-test-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
        std::fs::create_dir(&path).unwrap();
        Self(path)
    }
    fn path(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
    fn names(&self) -> Vec<String> {
        let mut names: Vec<_> = std::fs::read_dir(&self.0).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        names.sort();
        names
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
fn original(path: &Path) -> Vec<u8> {
    let bytes = io::save_bytes("original.docx", &Document::from_text("Original synthetic contract.")).unwrap();
    std::fs::write(path, &bytes).unwrap();
    bytes
}
fn edited() -> Document {
    Document::from_text("Original synthetic contract. Edited sentinel.")
}
fn saved(path: &Path) {
    assert_eq!(io::open_path(path).unwrap().plain_text(StoryRef::Body), edited().plain_text(StoryRef::Body));
}

fn mail_merge_with_a_missing_source() -> Vec<u8> {
    let mut zip = craft_zip::Writer::new();
    for (path, xml) in [
        (
            "_rels/.rels",
            r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="main" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/></Relationships>"#,
        ),
        (
            "word/document.xml",
            r#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body><w:p><w:r><w:t>Original letter.</w:t></w:r></w:p></w:body></w:document>"#,
        ),
        (
            "word/_rels/document.xml.rels",
            r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="settings" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/settings" Target="settings.xml"/></Relationships>"#,
        ),
        (
            "word/settings.xml",
            r#"<w:settings xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><w:attachedTemplate r:id="template"/><w:mailMerge><w:mainDocumentType w:val="formLetters"/><w:dataType w:val="spreadsheet"/><w:dataSource r:id="source"/><w:odso><w:src r:id="missing"/></w:odso></w:mailMerge></w:settings>"#,
        ),
        (
            "word/_rels/settings.xml.rels",
            r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="template" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/attachedTemplate" Target="file:///synthetic/letter.dotx" TargetMode="External"/><Relationship Id="source" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/mailMergeSource" Target="file:///synthetic/list.xlsx" TargetMode="External"/></Relationships>"#,
        ),
    ] {
        zip.add(path, xml.as_bytes(), craft_zip::Compression::Deflated).unwrap();
    }
    zip.finish().unwrap()
}

#[test]
fn unusable_mail_merge_can_only_be_omitted_from_an_explicit_word_copy() {
    let dir = Scratch::new();
    let original = dir.path("original.docx");
    let copy = dir.path("copy.docx");
    let original_bytes = mail_merge_with_a_missing_source();
    std::fs::write(&original, &original_bytes).unwrap();
    let mut s = Session::new(Document::new());
    s.run("file.open", &json!({"path": original})).unwrap();
    s.run("text.insert", &json!({"text": "Edited. "})).unwrap();
    let before = s.doc.clone();

    let error = s.run("file.save", &json!({})).unwrap_err().to_string();
    assert!(io::needs_mail_merge_consent(&error), "{error}");
    assert!(s.run("file.saveAs", &json!({"path": copy})).is_err());
    assert!(!copy.exists());
    let command = "file.saveWordCopyWithoutUnusableMailMerge";
    assert!(s.run(command, &json!({"path": original})).is_err());
    assert_eq!(s.run(command, &json!({"path": copy})).unwrap()["copy"], true);

    assert_eq!(s.path.as_deref(), Some(original.as_path()));
    assert_eq!(s.doc, before);
    assert!(s.dirty);
    assert_eq!(std::fs::read(original).unwrap(), original_bytes);
    assert_eq!(io::open_path(&copy).unwrap().plain_text(StoryRef::Body), "Edited. Original letter.");
    let bytes = std::fs::read(copy).unwrap();
    let mut zip = craft_zip::Archive::open(&bytes, craft_zip::Limits { max_entries: 100, max_total_bytes: 1 << 20 }).unwrap();
    let settings = zip.read("word/settings.xml", 1 << 16).unwrap().unwrap();
    assert!(!String::from_utf8(settings).unwrap().contains("w:mailMerge"));
    let rels = String::from_utf8(zip.read("word/_rels/settings.xml.rels", 1 << 16).unwrap().unwrap()).unwrap();
    assert!(rels.contains("attachedTemplate"));
    assert!(!rels.contains("mailMergeSource"));
}

#[test]
fn an_existing_temporary_file_is_not_overwritten_or_removed() {
    let d = Scratch::new();
    let path = d.path("contract.docx");
    original(&path);
    let neighbour = d.path("contract.docx.tmp");
    std::fs::write(&neighbour, b"Keep this existing sibling.").unwrap();
    io::save_path(&path, &edited()).unwrap();
    saved(&path);
    assert_eq!(std::fs::read(&neighbour).unwrap(), b"Keep this existing sibling.");
    assert_eq!(d.names(), ["contract.docx", "contract.docx.tmp"]);
}

#[test]
fn an_existing_temporary_directory_does_not_block_a_save() {
    let d = Scratch::new();
    let path = d.path("contract.docx");
    original(&path);
    let neighbour = d.path("contract.docx.tmp");
    std::fs::create_dir(&neighbour).unwrap();
    std::fs::write(neighbour.join("keep"), b"Keep this directory.").unwrap();
    io::save_path(&path, &edited()).unwrap();
    saved(&path);
    assert_eq!(std::fs::read(neighbour.join("keep")).unwrap(), b"Keep this directory.");
}

#[cfg(unix)]
#[test]
fn temporary_links_cannot_redirect_a_save_into_the_original_or_a_neighbour() {
    for link_to_original in [false, true] {
        let d = Scratch::new();
        let path = d.path("contract.docx");
        original(&path);
        let other = d.path("neighbour.txt");
        std::fs::write(&other, b"Keep this neighbour.").unwrap();
        let link = d.path("contract.docx.tmp");
        let target = if link_to_original { &path } else { &other };
        std::os::unix::fs::symlink(target, &link).unwrap();
        io::save_path(&path, &edited()).unwrap();
        assert!(!path.is_symlink());
        saved(&path);
        assert_eq!(std::fs::read_link(&link).unwrap(), *target);
        assert_eq!(std::fs::read(&other).unwrap(), b"Keep this neighbour.");
    }
}

#[test]
fn failed_save_as_keeps_original_dirty_session_and_destination() {
    let d = Scratch::new();
    let path = d.path("original.docx");
    let bytes = original(&path);
    let blocked = d.path("blocked.docx");
    std::fs::create_dir(&blocked).unwrap();
    std::fs::write(blocked.join("keep"), b"Keep this destination.").unwrap();
    let mut s = Session::new(edited());
    s.path = Some(path.clone());
    s.dirty = true;
    let before = s.doc.plain_text(StoryRef::Body);
    assert!(s.run("file.saveAs", &json!({"path": blocked})).is_err());
    assert!(s.dirty);
    assert_eq!(s.path.as_ref(), Some(&path));
    assert_eq!(s.doc.plain_text(StoryRef::Body), before);
    assert_eq!(std::fs::read(&path).unwrap(), bytes);
    assert_eq!(std::fs::read(blocked.join("keep")).unwrap(), b"Keep this destination.");
    assert_eq!(d.names(), ["blocked.docx", "original.docx"]);
}

#[test]
fn successful_save_as_keeps_original_and_updates_session_only_after_saving() {
    let d = Scratch::new();
    let path = d.path("original.docx");
    let bytes = original(&path);
    let copy = d.path("copy.docx");
    let mut s = Session::new(edited());
    s.path = Some(path.clone());
    s.dirty = true;
    s.run("file.saveAs", &json!({"path": copy})).unwrap();
    assert!(!s.dirty);
    assert_eq!(s.path.as_ref(), Some(&copy));
    assert_eq!(std::fs::read(path).unwrap(), bytes);
    saved(&copy);
    assert_eq!(d.names(), ["copy.docx", "original.docx"]);
}

#[test]
fn missing_parent_keeps_original_and_session_unchanged() {
    let d = Scratch::new();
    let path = d.path("original.docx");
    let bytes = original(&path);
    let mut s = Session::new(edited());
    s.path = Some(path.clone());
    s.dirty = true;
    assert!(s.run("file.saveAs", &json!({"path": d.path("missing/copy.docx")})).is_err());
    assert!(s.dirty);
    assert_eq!(s.path, Some(path.clone()));
    assert_eq!(std::fs::read(path).unwrap(), bytes);
    assert_eq!(d.names(), ["original.docx"]);
}

#[test]
fn encrypted_save_reopens_only_with_password_and_leaves_neighbours_alone() {
    let d = Scratch::new();
    let path = d.path("contract.docx");
    original(&path);
    let neighbour = d.path("contract.docx.tmp");
    std::fs::write(&neighbour, b"Keep this sibling.").unwrap();
    io::save_path_with(&path, &edited(), Some("synthetic-test-password"), &io::ExportOptions::default()).unwrap();
    assert!(io::needs_password(&io::open_path(&path).unwrap_err()));
    let (doc, encrypted) = io::open_path_with(&path, Some("synthetic-test-password")).unwrap();
    assert!(encrypted);
    assert_eq!(doc.plain_text(StoryRef::Body), edited().plain_text(StoryRef::Body));
    assert_eq!(std::fs::read(&neighbour).unwrap(), b"Keep this sibling.");
    assert_eq!(d.names(), ["contract.docx", "contract.docx.tmp"]);
}

#[cfg(unix)]
#[test]
fn replacement_keeps_existing_unix_permissions() {
    use std::os::unix::fs::PermissionsExt;
    let d = Scratch::new();
    let path = d.path("contract.docx");
    original(&path);
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
    io::save_path(&path, &edited()).unwrap();
    saved(&path);
    assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
}
