use serde_json::json;

use super::Origin;
use crate::WordApp;
use crate::services::Services;

fn app_off() -> WordApp {
    WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), Services::default())
}

/// An app with Google Drive turned on (File › Options › Accounts).
fn app() -> WordApp {
    let mut a = app_off();
    a.run("ui.drive.enable", json!({"value": true})).unwrap();
    a
}

#[test]
fn without_the_desktop_hook_nothing_starts() {
    let mut a = app();
    for (id, params) in [
        ("ui.drive.start", json!({})),
        ("ui.drive.signIn", json!({})),
        ("ui.drive.list", json!({"search": "x"})),
        ("ui.drive.open", json!({"id": "abc"})),
        ("ui.drive.save", json!({})),
        ("ui.drive.reload", json!({})),
    ] {
        let r = a.run(id, params);
        assert!(r.is_err(), "{id} should be unavailable without a profile: {r:?}");
    }
    #[cfg(not(target_arch = "wasm32"))]
    assert!(a.drive.worker.is_none(), "no worker thread, so no network or keychain in tests");
    let s = a.run("ui.drive.status", json!({})).unwrap();
    assert_eq!(s["available"], json!(false));
}

#[test]
fn hostile_params_never_panic() {
    let mut a = app();
    let junk = [json!(null), json!(5), json!("x"), json!([1, 2]), json!({"id": 7, "search": {"a": 1}, "name": [1], "copy": "yes", "more": 3})];
    for name in ["status", "start", "reload", "signIn", "cancel", "signOut", "list", "open", "save", "nope", ""] {
        for p in &junk {
            let _ = a.run(&format!("ui.drive.{name}"), p.clone());
        }
    }
}

#[test]
fn file_save_goes_to_drive_only_for_drive_documents() {
    let mut a = app();
    // An ordinary document: not intercepted, so the usual save (and its Save As prompt) runs.
    assert!(super::intercept_save(&mut a, "file.save", &json!({})).is_none());
    let doc = a.session.document_id();
    a.drive.origins.insert(doc, Origin { id: "f1".into(), name: "Essay.docx".into(), version: "3".into(), google_doc: false, parent: None });
    // A Drive document: Save is Drive's (refused here only because tests have no Drive).
    let r = super::intercept_save(&mut a, "file.save", &json!({}));
    assert!(matches!(r, Some(Err(_))), "{r:?}");
    // An explicit path is a local save, and Save As is never intercepted.
    assert!(super::intercept_save(&mut a, "file.save", &json!({"path": "/tmp/x.docx"})).is_none());
    assert!(super::intercept_save(&mut a, "file.saveAs", &json!({})).is_none());
    // Nothing marked the document saved.
    assert!(a.session.path.is_none());
}

#[test]
fn save_names() {
    let mut a = app();
    let doc = a.session.document_id();
    assert!(super::save_name(&a, Some("Report")).ends_with("Report.docx"));
    assert_eq!(super::save_name(&a, Some("Report.odt")), "Report.odt");
    assert_eq!(super::save_name(&a, Some("Report.docx")), "Report.docx");
    a.drive.origins.insert(doc, Origin { id: "f1".into(), name: "Essay.docx".into(), version: "3".into(), google_doc: false, parent: None });
    assert_eq!(super::save_name(&a, None), "Essay.docx");
    // A Google Doc's copy is named after the document, as .docx, never the Doc itself.
    a.drive.origins.insert(doc, Origin { id: "g1".into(), name: "Notes".into(), version: "3".into(), google_doc: true, parent: None });
    a.session.file_name = Some("Notes.docx".into());
    assert_eq!(super::save_name(&a, None), "Notes.docx");
}

#[test]
fn drive_page_draws_without_a_profile() {
    let mut a = app();
    let ctx = egui::Context::default();
    let mut out = ctx.run_ui(egui::RawInput::default(), |ui| super::page(&mut a, ui));
    // The font textures aren't uploaded anywhere here.
    out.textures_delta.clear();
    assert!(!out.shapes.is_empty());
}

#[test]
fn title_says_saved_to_drive_only_for_drive_files() {
    let mut a = app();
    let doc = a.session.document_id();
    assert!(!super::saved_in_drive(&a));
    a.drive.origins.insert(doc, Origin { id: "g1".into(), name: "Notes".into(), version: "1".into(), google_doc: true, parent: None });
    assert!(!super::saved_in_drive(&a), "a Google Doc's Word copy isn't saved anywhere yet");
    a.drive.origins.insert(doc, Origin { id: "f1".into(), name: "Essay.docx".into(), version: "1".into(), google_doc: false, parent: None });
    assert!(super::saved_in_drive(&a));
}

#[test]
fn drive_pages_commands_work_with_no_document_but_save_needs_one() {
    for id in [
        "ui.drive.status",
        "ui.drive.start",
        "ui.drive.reload",
        "ui.drive.signIn",
        "ui.drive.cancel",
        "ui.drive.signOut",
        "ui.drive.list",
        "ui.drive.open",
        "ui.drive.enable",
        "ui.drive.client",
    ] {
        assert!(crate::works_without_document(id), "{id} works with no document");
    }
    assert!(!crate::works_without_document("ui.drive.save"), "saving needs a document");
    assert!(!crate::works_without_document("ui.drive.export"), "exporting needs a document");
}

/// A Google Doc's Word copy, and Save a Copy, go into the Drive file's folder; a new name goes to
/// My Drive; a plain Save goes over the file it came from.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn copies_go_beside_the_drive_file() {
    use wordcraft_gdrive::SaveTarget;
    let o = |google_doc| Origin { id: "f1".into(), name: "Notes".into(), version: "3".into(), google_doc, parent: Some("folder_1".into()) };
    let new = |parent: Option<&str>| SaveTarget::New { name: "Notes.docx".into(), parent: parent.map(Into::into) };
    let target = super::native::save_target;
    assert_eq!(target(Some(o(true)), false, false, "Notes.docx"), new(Some("folder_1")), "a Google Doc's Word copy");
    assert_eq!(target(Some(o(false)), true, false, "Notes.docx"), new(Some("folder_1")), "Save a Copy");
    assert_eq!(target(Some(o(true)), false, true, "Notes.docx"), new(None), "a new name");
    assert_eq!(target(None, false, false, "Notes.docx"), new(None), "not from Drive");
    assert_eq!(
        target(Some(o(false)), false, false, "Notes.docx"),
        SaveTarget::Existing { id: "f1".into(), name: "Notes".into(), version: "3".into() },
        "Save"
    );
}

/// A password-protected file from Drive (one WordCraft saved with a password, say) asks for its
/// password, and the right one opens it as a Drive document: no local path, Save goes to Drive.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_protected_drive_file_asks_for_its_password() {
    let mut src = wordcraft_engine::Session::new(wordcraft_doc::Document::new());
    src.run("text.insert", &json!({"text": "secret words"})).unwrap();
    let opts = wordcraft_engine::cmd::file::export_options(&src, &json!({}));
    let bytes = wordcraft_engine::io::save_bytes_with("Essay.docx", &src.doc, Some("pa55word"), &opts).unwrap();

    let mut a = app();
    super::native::apply(&mut a, super::native::Event::Opened { file: drive_file(), bytes });
    let asked = a.dialog_host.open_dialogs().into_iter().next_back().map(|d| (d.key.unwrap_or_default(), d.fields.unwrap_or_default()));
    assert!(
        asked.as_ref().is_some_and(|(key, fields)| key == "password" && fields["then"] == "ui.drive.openProtected" && fields["name"] == "Essay.docx"),
        "asks for the password: {asked:?}"
    );

    let wrong = a.execute("ui.drive.openProtected", json!({"password": "nope"}));
    assert!(wrong.is_err_and(|e| wordcraft_engine::io::wrong_password(&e)), "a wrong password can be tried again");
    a.execute("ui.drive.openProtected", json!({"password": "pa55word"})).unwrap();
    assert!(a.session.path.is_none(), "no local path");
    assert_eq!(a.session.file_name.as_deref(), Some("Essay.docx"));
    assert!(super::saves_to_drive(&a), "Save goes back to Drive");
    assert!(a.execute("ui.drive.openProtected", json!({"password": "pa55word"})).is_err(), "nothing left waiting");
}

/// A Drive save that can't start changes nothing: not the password, not the save stamps. Options
/// a Drive save can't honour are refused, never dropped.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_refused_drive_save_changes_nothing() {
    let dir = Scratch::new("refused");
    let mut a = app();
    a.services.drive_profile = Some(dir.to_path_buf());
    let doc = a.session.document_id();
    a.drive.origins.insert(doc, Origin { id: "f1".into(), name: "Essay.docx".into(), version: "3".into(), google_doc: false, parent: None });
    let stamps = |a: &WordApp| (a.session.doc.core.revision, a.session.doc.core.modified.clone());
    let before = stamps(&a);
    a.drive.busy = Some("list");
    let r = a.execute("file.save", json!({"password": "pa55word"}));
    assert!(r.is_err_and(|e| e.contains("busy")), "refused while busy");
    assert!(a.session.password.is_none(), "not encrypted");
    assert_eq!(stamps(&a), before, "save stamps unchanged");
    a.drive.busy = None;
    for p in [json!({"format": "flatOpc"}), json!({"strict": true})] {
        assert!(a.execute("file.save", p.clone()).is_err(), "{p} refused");
    }
    assert_eq!(stamps(&a), before);
}

/// A Drive save that finishes after another document came to the front still marks the saved
/// one as saved, and leaves the front one alone.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_save_finishing_behind_another_document_still_counts() {
    let mut a = app();
    a.session.dirty = true;
    let doc = a.session.document_id();
    a.drive.origins.insert(doc, Origin { id: "f1".into(), name: "Essay.docx".into(), version: "3".into(), google_doc: false, parent: None });
    let rev = a.session.rev();
    a.run("file.new", json!({})).unwrap();
    let front = a.session.document_id();
    assert_ne!(front, doc);
    super::native::apply(&mut a, super::native::Event::Saved { doc, rev, local: 0, file: drive_file(), marked_saved: true });
    assert_eq!(a.session.document_id(), front, "the front document stays in front");
    assert!(!a.session.document_dirty(doc), "the saved document is marked saved");
}

/// A new registration isn't written while Drive is busy (signing in, say): the worker would keep
/// using the old client while the file held the new one.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_busy_drive_keeps_the_old_registration() {
    let dir = Scratch::new("busy");
    let mut a = app();
    a.services.drive_profile = Some(dir.to_path_buf());
    a.drive.busy = Some("signIn");
    let r = a.run("ui.drive.client", json!({"clientId": "123-abc.apps.googleusercontent.com"}));
    assert!(r.is_err_and(|e| e.contains("busy")), "refused while busy");
    assert!(!dir.join("google-drive.json").exists(), "nothing written");
    let r = a.run("ui.drive.importClient", json!({"path": dir.join("client_secret_x.json").to_string_lossy()}));
    assert!(r.is_err_and(|e| e.contains("busy")), "import refused while busy");
}

/// Save follows the last destination: a local Save As makes Save local; saving to Drive again
/// makes Save go back to Drive.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn save_follows_the_last_destination() {
    let mut a = app();
    let doc = a.session.document_id();
    a.drive.origins.insert(doc, Origin { id: "f1".into(), name: "Essay.docx".into(), version: "3".into(), google_doc: false, parent: None });
    assert!(super::intercept_save(&mut a, "file.save", &json!({})).is_some(), "opened from Drive: Save goes to Drive");
    assert!(super::saved_in_drive(&a));
    // Save As to a local file: the document now has a path, so Save writes it.
    a.session.path = Some(std::env::temp_dir().join("Essay.docx"));
    assert!(super::intercept_save(&mut a, "file.save", &json!({})).is_none(), "after a local Save As, Save is local");
    assert!(!super::saved_in_drive(&a));
    assert!(a.run("ui.drive.status", json!({})).unwrap()["document"].is_null());
    // Saving that local document to Drive makes Drive its home again.
    let file = wordcraft_gdrive::DriveFile {
        id: "f2".into(),
        name: "Essay.docx".into(),
        mime_type: wordcraft_gdrive::drive::MIME_DOCX.into(),
        modified_time: String::new(),
        version: "1".into(),
        size: Some(10),
        parents: Vec::new(),
        head_revision_id: String::new(),
    };
    let rev = a.session.rev();
    let local = a.drive.local_saves.get(&doc).copied().unwrap_or(0);
    super::native::apply(&mut a, super::native::Event::Saved { doc, rev, local, file: file.clone(), marked_saved: true });
    assert!(a.session.path.is_none());
    assert_eq!(a.drive.origin(doc).map(|o| o.id.as_str()), Some("f2"));
    assert!(super::intercept_save(&mut a, "file.save", &json!({})).is_some(), "saved to Drive: Save goes to Drive");
}

#[cfg(not(target_arch = "wasm32"))]
fn drive_file() -> wordcraft_gdrive::DriveFile {
    wordcraft_gdrive::DriveFile {
        id: "f2".into(),
        name: "Essay.docx".into(),
        mime_type: wordcraft_gdrive::drive::MIME_DOCX.into(),
        modified_time: String::new(),
        version: "1".into(),
        size: Some(10),
        parents: Vec::new(),
        head_revision_id: String::new(),
    }
}

/// Runs `during` between a Drive upload starting and ending, then ends the upload.
#[cfg(not(target_arch = "wasm32"))]
fn upload_around(a: &mut WordApp, during: impl FnOnce(&mut WordApp)) {
    let doc = a.session.document_id();
    let local = a.drive.local_saves.get(&doc).copied().unwrap_or(0);
    a.session.stamp_save();
    during(a);
    let rev = a.session.rev();
    super::native::apply(a, super::native::Event::Saved { doc, rev, local, file: drive_file(), marked_saved: true });
}

/// A local save that set the document's home while a Drive upload was going is newer: the upload
/// ending doesn't take the destination back to Drive. A plain-text copy elsewhere isn't such a
/// save, and a revision stamp already at its maximum doesn't hide one.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_newer_local_save_keeps_its_destination() {
    let dir = Scratch::new("save");
    std::fs::create_dir_all(&dir).unwrap();
    let docx = dir.join("Essay.docx");
    let path = |p: &std::path::Path| json!({"path": p.to_string_lossy()});

    // A Drive document saved locally (Save As) during the upload.
    let mut a = app();
    upload_around(&mut a, |a| {
        a.run("file.saveAs", path(&docx)).unwrap();
    });
    assert_eq!(a.session.path.as_deref(), Some(docx.as_path()), "Save As during the upload keeps its path");
    assert!(super::intercept_save(&mut a, "file.save", &json!({})).is_none(), "Save stays local");

    // Saved again to the same local file, with the revision stamp already at its maximum.
    a.session.doc.core.revision = u32::MAX;
    upload_around(&mut a, |a| {
        a.run("file.save", path(&docx)).unwrap();
    });
    assert_eq!(a.session.path.as_deref(), Some(docx.as_path()), "a save to the same file is newer too");

    // A plain-text copy to another file doesn't make that file the document's home: Drive wins.
    upload_around(&mut a, |a| {
        a.run("file.saveAs", path(&dir.join("Essay.txt"))).unwrap();
        assert_eq!(a.session.path.as_deref(), Some(docx.as_path()), "the .txt is a copy");
    });
    assert!(a.session.path.is_none(), "the upload makes Drive the home");
    assert!(super::intercept_save(&mut a, "file.save", &json!({})).is_some(), "Save goes to Drive");
}

/// Off until turned on in File › Options › Accounts: the commands say so, Save is an ordinary
/// save, and turning it off leaves File › Google Drive.
#[test]
fn google_drive_is_off_until_turned_on() {
    let mut a = app_off();
    assert_eq!(a.run("ui.drive.status", json!({})).unwrap()["enabled"], json!(false));
    assert_eq!(a.run("ui.drive.enable", json!({})).unwrap(), json!({"enabled": false}), "no value reads it");
    let r = a.run("ui.drive.list", json!({})).unwrap_err();
    assert!(r.contains("Options › Accounts"), "{r}");
    let doc = a.session.document_id();
    a.drive.origins.insert(doc, Origin { id: "f1".into(), name: "Essay.docx".into(), version: "3".into(), google_doc: false, parent: None });
    assert!(super::intercept_save(&mut a, "file.save", &json!({})).is_none(), "off: Save isn't Drive's");
    assert!(a.run("ui.drive.enable", json!({"value": "yes"})).is_err());

    a.run("ui.drive.enable", json!({"value": true})).unwrap();
    assert!(a.ui.google_drive);
    assert!(super::intercept_save(&mut a, "file.save", &json!({})).is_some(), "on: Save goes to Drive");
    a.ui.backstage_page = "drive".into();
    a.run("ui.drive.enable", json!({"value": false})).unwrap();
    assert_eq!(a.ui.backstage_page, "home", "turning it off leaves the page");
    // The setting is kept between runs in ui.json.
    let saved = serde_json::to_value(&a.ui).unwrap();
    assert_eq!(saved["googleDrive"], json!(false));
}

/// File › Options › Accounts saves the Google client: refused without the desktop hook, and a
/// non-string ID never panics.
#[test]
fn the_accounts_client_needs_the_desktop_app() {
    let mut a = app();
    assert!(a.run("ui.drive.client", json!({"clientId": "123-abc.apps.googleusercontent.com"})).is_err());
    assert!(a.run("ui.drive.client", json!({"clientId": 5})).is_err());
    assert!(a.run("ui.drive.importClient", json!({})).unwrap_err().contains("desktop app"));
    assert!(a.run("ui.drive.importClient", json!({"path": 3})).is_err());
    assert!(crate::works_without_document("ui.drive.importClient"));
    for (_, _, url) in super::SETUP_STEPS {
        assert!(url.starts_with("https://console.cloud.google.com/"), "{url}");
    }
    assert!(a.run("file.options", json!({"pane": "accounts"})).is_ok(), "the Accounts pane exists");
}

/// Every format File › Export offers for Google Drive is written from bytes, so the copy can be
/// uploaded; the command refuses others and needs the desktop app.
#[test]
fn drive_export_formats_all_serialize() {
    let mut a = app();
    a.session = wordcraft_engine::Session::new(wordcraft_doc::Document::from_text("Synthetic export text"));
    let opts = wordcraft_engine::cmd::file::export_options(&a.session, &json!({}));
    for ext in super::EXPORT_FORMATS {
        let bytes = wordcraft_engine::io::save_bytes_with(&format!("Copy.{ext}"), &a.session.doc, None, &opts);
        assert!(bytes.is_ok_and(|b| !b.is_empty()), "{ext}");
    }
    assert!(a.run("ui.drive.export", json!({"format": "png"})).unwrap_err().contains("one of"));
    assert!(a.run("ui.drive.export", json!({"format": "gdoc"})).unwrap_err().contains("desktop app"), "gdoc is a format");
    assert!(a.run("ui.drive.export", json!({"format": 3})).is_err());
    assert!(a.run("ui.drive.export", json!({"format": "pdf"})).unwrap_err().contains("desktop app"));
    assert!(!super::exports_to_drive(&a), "not signed in: Export asks for a folder");
}

/// A Drive export is a copy: the document keeps its home and its unsaved changes.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_drive_export_changes_nothing_about_the_document() {
    let mut a = app();
    let local = std::env::temp_dir().join("Essay.docx");
    a.session.path = Some(local.clone());
    a.session.dirty = true;
    let mut file = drive_file();
    file.name = "Essay.pdf".into();
    super::native::apply(&mut a, super::native::Event::Exported(file));
    assert_eq!(a.session.path.as_deref(), Some(local.as_path()));
    assert!(a.session.dirty);
    assert!(a.drive.origin(a.session.document_id()).is_none());
}

#[test]
fn drive_exports_drop_the_documents_extension() {
    let mut a = app();
    a.session.file_name = Some("Essay.docx".into());
    assert_eq!(super::export_stem(&a), "Essay");
    a.session.file_name = Some("v1.2 notes".into());
    assert_eq!(super::export_stem(&a), "v1.2 notes", "only a document extension is dropped");
}

/// A temporary folder of its own for one test, removed when the test ends (even by a panic).
pub(crate) struct Scratch(std::path::PathBuf);

impl Scratch {
    pub(crate) fn new(tag: &str) -> Self {
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.subsec_nanos());
        let dir = std::env::temp_dir().join(format!("wordcraft-gdrive-{tag}-{}-{n}-{nanos}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        Self(dir)
    }
}

impl std::ops::Deref for Scratch {
    type Target = std::path::Path;
    fn deref(&self) -> &std::path::Path {
        &self.0
    }
}

impl AsRef<std::path::Path> for Scratch {
    fn as_ref(&self) -> &std::path::Path {
        &self.0
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Backstage hides the status bar, so a Drive export's refusal or failure is said on the Export
/// page too, and a later export that works clears it.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_failed_drive_export_is_said_on_the_export_page() {
    let mut a = app();
    let e = a.run("ui.drive.export", json!({"format": "exe"})).unwrap_err();
    super::export_failed(&mut a, e.clone());
    assert_eq!(a.export_error, e);
    super::native::apply(&mut a, super::native::Event::Exported(drive_file()));
    assert!(a.export_error.is_empty());
    let error = wordcraft_gdrive::Error::NotSignedIn;
    super::native::apply(&mut a, super::native::Event::Failed { what: "export", error, doc: None });
    assert_eq!(a.export_error, "Sign in to Google Drive first.");
    // Other Drive jobs keep to the status bar and the Drive page.
    a.export_error.clear();
    let error = wordcraft_gdrive::Error::NotSignedIn;
    super::native::apply(&mut a, super::native::Event::Failed { what: "list", error, doc: None });
    assert!(a.export_error.is_empty());
}

/// Preferences saved before Google Drive existed load as they were, with Drive off.
#[test]
fn old_preferences_load_with_drive_off() {
    let old = json!({"tab": "Insert", "backstagePage": "export"});
    let p: crate::prefs::Prefs = serde_json::from_value(old).unwrap();
    assert!(!p.google_drive);
    assert_eq!((p.tab.as_str(), p.backstage_page.as_str()), ("Insert", "export"), "the other settings are kept");
}

/// Import says the downloaded file is gone only when it is: it holds the client's secret.
#[test]
fn import_names_a_secret_file_it_couldnt_delete() {
    let kept = super::imported_message(&json!({"imported": "client_secret_1.json", "removed": false}));
    assert!(kept.contains("client_secret_1.json") && kept.contains("couldn't delete"), "{kept}");
    assert!(super::imported_message(&json!({"imported": "client_secret_1.json", "removed": true})).contains("removed"));
}

/// Show More continues the search the list answered, not text typed in the box since.
#[test]
fn more_continues_the_listed_search() {
    let req = super::list_request;
    let s = |t: &str| Some(t.to_owned());
    assert_eq!(req(s("draft"), true, false, Some("t1"), Some("old")), Ok((s("draft"), None)), "a new list starts over");
    assert_eq!(req(None, false, true, Some("t1"), Some("old")), Ok((s("old"), s("t1"))), "more of the last search");
    assert_eq!(req(s("old"), true, true, Some("t1"), Some("old")), Ok((s("old"), s("t1"))));
    assert!(req(s("edited"), true, true, Some("t1"), Some("old")).is_err(), "never the old token with a new search");
    assert!(req(None, false, true, None, None).is_err(), "nothing more");
}

/// A blank name saves back to the Drive file, not to a new one.
#[test]
fn a_blank_name_is_no_name() {
    assert!(!super::named(None));
    assert!(!super::named(Some("")));
    assert!(!super::named(Some("   ")));
    assert!(super::named(Some("Report.docx")));
}

/// Cancelling the Password dialog lets the downloaded file go.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn cancelling_the_password_drops_the_download() {
    let mut src = wordcraft_engine::Session::new(wordcraft_doc::Document::new());
    src.run("text.insert", &json!({"text": "secret words"})).unwrap();
    let opts = wordcraft_engine::cmd::file::export_options(&src, &json!({}));
    let bytes = wordcraft_engine::io::save_bytes_with("Essay.docx", &src.doc, Some("pa55word"), &opts).unwrap();
    let mut a = app();
    super::native::apply(&mut a, super::native::Event::Opened { file: drive_file(), bytes });
    super::poll(&mut a);
    assert!(a.drive.pending_open.is_some(), "kept while the dialog asks");
    let id = a.dialog_host.open_dialogs().into_iter().next_back().unwrap().id;
    a.dialog_host.cancel_by_id(&egui::Context::default(), id);
    super::poll(&mut a);
    assert!(a.drive.pending_open.is_none());
    assert!(a.execute("ui.drive.openProtected", json!({"password": "pa55word"})).is_err(), "nothing left to open");
}
