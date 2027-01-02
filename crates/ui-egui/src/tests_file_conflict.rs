//! Save-conflict behavior at the UI dispatch boundary, with original synthetic files only.
#![allow(clippy::unwrap_used)]
use super::*;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use wordcraft_doc::Document;
use wordcraft_engine::io;

struct Scratch(PathBuf);
impl Scratch {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let p = std::env::temp_dir().join(format!("wordcraft-ui-conflict-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
        std::fs::create_dir(&p).unwrap();
        Self(p)
    }
    fn file(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
fn app(d: &Scratch) -> WordApp {
    app_with_picker(d).0
}
fn app_with_picker(d: &Scratch) -> (WordApp, Arc<ScriptedFiles>) {
    let files = Arc::new(ScriptedFiles::held());
    let p = d.file("original.docx");
    io::save_path(&p, &Document::from_text("Original")).unwrap();
    let mut a = app_with_files(files.clone());
    a.execute("file.open", json!({"path": p})).unwrap();
    a.execute("document.setText", json!({"text": "Local edit"})).unwrap();
    (a, files)
}
fn external(d: &Scratch) -> Vec<u8> {
    let b = io::save_bytes("external.docx", &Document::from_text("External version")).unwrap();
    std::fs::write(d.file("original.docx"), &b).unwrap();
    b
}
fn assert_local(a: &WordApp, d: &Scratch, b: &[u8]) {
    assert!(a.session.dirty);
    assert_eq!(a.session.doc.plain_text(wordcraft_doc::StoryRef::Body), "Local edit");
    assert_eq!(std::fs::read(d.file("original.docx")).unwrap(), b);
}
#[test]
fn scripts_get_error_user_gets_dialog_and_keep_editing_retains_both_versions() {
    let d = Scratch::new();
    let mut a = app(&d);
    let b = external(&d);
    assert!(a.execute("file.save", json!({})).is_err());
    assert!(a.dialog_host.is_empty());
    assert!(a.run("file.save", json!({})).is_err());
    assert_eq!(prompt(&a), Some("saveConflict"));
    assert_local(&a, &d, &b);
    assert!(a.run("ui.saveConflict", json!({"answer": "overwrite"})).is_err());
    assert_eq!(prompt(&a), Some("saveConflict"));
    a.run("ui.saveConflict", json!({"answer": "cancel"})).unwrap();
    assert!(a.dialog_host.is_empty());
    assert_local(&a, &d, &b);
}
#[test]
fn save_copy_picker_success_cancel_and_changed_document_are_bound_to_the_conflict() {
    for mode in ["copy", "cancel", "new-document", "same-path"] {
        let d = Scratch::new();
        let (mut a, files) = app_with_picker(&d);
        let b = external(&d);
        assert!(a.run("file.save", json!({})).is_err());
        a.run("ui.saveConflict", json!({"answer": "copy"})).unwrap();
        assert!(a.file_dialog_open());
        assert_eq!(files.requests()[0].file_name.as_deref(), Some("original copy.docx"));
        let copy = d.file("copy.docx");
        if mode == "new-document" {
            a.execute("file.new", json!({})).unwrap();
        }
        files.answer(match mode {
            "cancel" => Picked::Cancelled,
            "same-path" => Picked::Paths(vec![d.file("original.docx")]),
            _ => Picked::Paths(vec![copy.clone()]),
        });
        if mode == "new-document" {
            assert!(a.poll_file_dialog().is_none_or(|result| result.is_err()));
            assert!(!copy.exists());
            assert_eq!(std::fs::read(d.file("original.docx")).unwrap(), b);
            continue;
        }
        let result = a.poll_file_dialog().unwrap();
        if mode == "copy" {
            result.unwrap();
            assert!(!a.session.dirty);
            assert_eq!(a.session.path.as_ref(), Some(&copy));
            assert_eq!(io::open_path(&copy).unwrap().plain_text(wordcraft_doc::StoryRef::Body), "Local edit");
        } else {
            assert!(!copy.exists());
            if mode == "cancel" {
                result.unwrap();
                assert_local(&a, &d, &b);
            } else {
                assert!(result.is_err());
            }
            if mode == "same-path" {
                assert_local(&a, &d, &b);
                assert_eq!(prompt(&a), Some("saveConflict"));
            }
        }
        assert_eq!(std::fs::read(d.file("original.docx")).unwrap(), b);
    }
}

#[cfg(unix)]
#[test]
fn a_conflict_copy_never_overwrites_the_lossy_spelling_of_the_picked_path() {
    use std::os::unix::ffi::OsStringExt;

    let d = Scratch::new();
    let (mut a, files) = app_with_picker(&d);
    let b = external(&d);
    let picked = d.0.join(std::ffi::OsString::from_vec(b"copy-\xff.docx".to_vec()));
    let other = d.file("copy-\u{fffd}.docx");
    std::fs::write(&other, b"Another document").unwrap();
    for answer in [Picked::Saved { path: picked.clone(), file_type: None }, Picked::Paths(vec![picked.clone()])] {
        a.run("file.save", json!({})).unwrap_err();
        a.run("ui.saveConflict", json!({"answer": "copy"})).unwrap();
        files.answer(answer);
        let error = a.poll_file_dialog().unwrap().unwrap_err();
        assert!(error.contains("Unicode"), "{error}");
        assert!(!picked.exists());
        assert_eq!(std::fs::read(&other).unwrap(), b"Another document");
        assert_local(&a, &d, &b);
    }
}

#[test]
fn single_window_save_copy_remains_bound_to_the_originating_document() {
    for mode in ["save", "cancel", "closed"] {
        let d = Scratch::new();
        let (mut a, files) = app_with_picker(&d);
        a.windows.single();
        let original = a.session.document_id();
        let external = external(&d);
        a.run("file.save", json!({})).unwrap_err();
        assert_eq!(a.run("ui.saveConflict", json!({"answer": "copy"})).unwrap()["pending"], "saveCopy");

        a.execute("file.new", json!({})).unwrap();
        a.execute("document.setText", json!({"text": "Other document"})).unwrap();
        let other = a.session.document_id();
        assert_ne!(other, original);
        if mode == "closed" {
            a.execute("file.closeDocument", json!({"id": original, "force": true})).unwrap();
            assert!(!a.session.is_open(original));
        }

        let copy = d.file("copy.docx");
        files.answer(if mode == "cancel" { Picked::Cancelled } else { Picked::Paths(vec![copy.clone()]) });
        let result = a.poll_file_dialog().unwrap();
        if mode == "save" {
            assert_eq!(result.unwrap()["saved"], true);
            assert_eq!(a.session.document_id(), original);
            assert_eq!(a.session.path.as_ref(), Some(&copy));
            assert!(!a.session.dirty);
            assert_eq!(io::open_path(&copy).unwrap().plain_text(wordcraft_doc::StoryRef::Body), "Local edit");
            a.show_document(other).unwrap();
        } else if mode == "closed" {
            let error = result.unwrap_err();
            assert!(error.contains("closed"), "{error}");
            assert_eq!(status_text(&a), Some(error.as_str()));
        } else {
            assert_eq!(result.unwrap()["saved"], false);
        }
        assert_eq!(a.session.document_id(), other);
        assert_eq!(a.session.doc.plain_text(wordcraft_doc::StoryRef::Body), "Other document");
        assert!(a.session.dirty);
        assert_eq!(copy.exists(), mode == "save");
        assert_eq!(std::fs::read(d.file("original.docx")).unwrap(), external);
    }
}

#[test]
fn autosave_pauses_after_conflict_and_pending_close_does_not_discard_edits() {
    let d = Scratch::new();
    let mut a = app(&d);
    a.execute("document.setText", json!({"text": "Saved intermediate version"})).unwrap();
    a.execute("file.save", json!({})).unwrap();
    a.execute("document.setText", json!({"text": "Local edit"})).unwrap();
    assert!(a.session.dirty, "the conflict must follow a real unsaved edit");
    let b = external(&d);
    a.autosave_tick(monotonic_ms() + 10_000.0);
    assert!(!a.autosaves());
    assert_eq!(prompt(&a), Some("saveConflict"));
    assert_local(&a, &d, &b);
    a.run("ui.saveConflict", json!({"answer": "cancel"})).unwrap();
    a.autosave_tick(monotonic_ms() + 20_000.0);
    assert!(a.dialog_host.is_empty());
    assert_eq!(a.run("file.close", json!({})).unwrap()["pending"], "saveChanges");
    let error = a.run("ui.saveChanges", json!({"answer": "save"})).unwrap_err();
    assert!(error.contains("file changed or is unavailable"));
    assert_eq!(prompt(&a), Some("saveChanges"));
    assert!(a.closing.as_ref().is_some_and(|c| c.then == "file.close"));
    assert!(prompt_message(&a).is_some_and(|message| message.contains("file changed or is unavailable")));
    assert!(!a.dialog_host.open_dialogs().iter().any(|d| d.key.as_deref() == Some("saveConflict")));
    assert!(!a.quit_requested);
    assert_local(&a, &d, &b);
}

#[test]
fn dialog_buttons_keep_edits_and_render_selected_direction() {
    use egui_kittest::kittest::Queryable;
    let d = Scratch::new();
    let (mut a, files) = app_with_picker(&d);
    let b = external(&d);
    a.run("file.save", json!({})).unwrap_err();
    let mut h = crate::test_harness::builder().with_size(egui::vec2(1280.0, 800.0)).build_eframe(|_| a);
    h.run_steps(4);
    h.get_by_label("Keep editing").click();
    h.run_steps(4);
    assert!(h.state().dialog_host.is_empty());
    assert_local(h.state(), &d, &b);
    h.state_mut().run("file.save", json!({})).unwrap_err();
    h.run_steps(4);
    h.get_by_label("Save copy…").click();
    h.run_steps(4);
    assert!(h.state().file_dialog_open());
    files.answer(Picked::Cancelled);
    h.run_steps(4);
    assert!(h.state().dialog_host.is_empty());
    assert_local(h.state(), &d, &b);
}

#[test]
fn busy_copy_picker_retains_conflict_and_can_be_retried() {
    let d = Scratch::new();
    let (mut a, files) = app_with_picker(&d);
    let b = external(&d);
    assert!(matches!(
        a.ask_file(PickRequest::save("document").file_name("Unrelated.docx"), file_dialogs::AfterPick::Export { ext: "docx".into() }),
        file_dialogs::Asked::Pending
    ));
    a.run("file.save", json!({})).unwrap_err();
    let result = a.run("ui.saveConflict", json!({"answer":"copy"}));
    assert!(result.is_err(), "Busy must not acknowledge a picker that never opened: {result:?}");
    assert_eq!(prompt(&a), Some("saveConflict"));
    assert_local(&a, &d, &b);
    files.answer(Picked::Cancelled);
    a.poll_file_dialog().unwrap().unwrap();
    assert_eq!(a.run("ui.saveConflict", json!({"answer":"copy"})).unwrap()["pending"], "saveCopy");
    let copy = d.file("retry.docx");
    files.answer(Picked::Paths(vec![copy.clone()]));
    a.poll_file_dialog().unwrap().unwrap();
    assert_eq!(io::open_path(&copy).unwrap().plain_text(wordcraft_doc::StoryRef::Body), "Local edit");
    assert!(!a.session.dirty);
    assert_eq!(std::fs::read(d.file("original.docx")).unwrap(), b);
}

#[test]
fn autosave_conflict_retains_open_save_changes_and_its_close_command() {
    let d = Scratch::new();
    let mut a = app(&d);
    a.execute("document.setText", json!({"text": "Saved intermediate version"})).unwrap();
    a.execute("file.save", json!({})).unwrap();
    a.execute("document.setText", json!({"text":"Local edit"})).unwrap();
    assert!(a.session.dirty, "the conflict must follow a real unsaved edit");
    a.execute("file.autosave", json!({"value":true})).unwrap();
    let b = external(&d);
    assert_eq!(a.run("file.close", json!({})).unwrap()["pending"], "saveChanges");
    a.autosave_tick(monotonic_ms() + 10_000.0);
    assert!(!a.autosaves());
    assert_eq!(prompt(&a), Some("saveChanges"));
    assert!(a.closing.as_ref().is_some_and(|c| c.then == "file.close"));
    assert!(!a.quit_requested);
    assert_local(&a, &d, &b);
    assert!(a.run("ui.saveChanges", json!({"answer":"save"})).is_err());
    assert_eq!(prompt(&a), Some("saveChanges"));
    assert!(a.closing.as_ref().is_some_and(|c| c.then == "file.close"));
    assert!(prompt_message(&a).is_some_and(|message| message.contains("file changed or is unavailable")));
    a.run("ui.saveChanges", json!({"answer":"cancel"})).unwrap();
    assert!(a.dialog_host.is_empty());
    assert!(!a.quit_requested);
    a.window_work(&egui::Context::default());
    assert_eq!(prompt(&a), Some("saveConflict"));
    assert_local(&a, &d, &b);
}

// APFS rejects file names that aren't valid UTF-8.
#[cfg(all(unix, not(target_os = "macos")))]
#[test]
fn manual_retry_clears_the_deferred_conflict_and_resumes_autosave_on_the_native_path() {
    use std::os::unix::ffi::OsStringExt;

    let d = Scratch::new();
    let path = d.0.join(std::ffi::OsString::from_vec(b"draft-\xff.docx".to_vec()));
    let other = d.file("draft-\u{fffd}.docx");
    let original = io::save_bytes("draft.docx", &Document::from_text("Original")).unwrap();
    std::fs::write(&path, &original).unwrap();
    std::fs::write(&other, b"Another document").unwrap();
    let mut a = WordApp::new(Session::new(Document::new()), Services::default());
    a.open_native_path(&path).unwrap();
    a.execute("file.autosave", json!({"value": true})).unwrap();
    a.execute("document.setText", json!({"text": "Local edit"})).unwrap();
    std::fs::write(&path, b"External version").unwrap();
    assert_eq!(a.run("file.close", json!({})).unwrap()["pending"], "saveChanges");
    a.autosave_tick(monotonic_ms() + 10_000.0);
    assert_eq!(prompt(&a), Some("saveChanges"));
    assert!(!a.autosaves());
    assert!(a.pending_autosave_conflict.is_some());
    assert_eq!(std::fs::read(&path).unwrap(), b"External version");

    a.run("ui.saveChanges", json!({"answer": "cancel"})).unwrap();
    std::fs::write(&path, original).unwrap();
    a.run("file.save", json!({})).unwrap();
    assert_eq!(io::open_path(&path).unwrap().plain_text(wordcraft_doc::StoryRef::Body), "Local edit");
    assert!(a.autosaves());
    a.execute("document.setText", json!({"text": "Next edit"})).unwrap();
    a.autosave_tick(monotonic_ms() + 20_000.0);
    assert!(a.dialog_host.is_empty(), "the resolved conflict must not be shown again");
    assert_eq!(io::open_path(&path).unwrap().plain_text(wordcraft_doc::StoryRef::Body), "Next edit");
    assert_eq!(std::fs::read(other).unwrap(), b"Another document");
}

#[test]
fn deferred_autosave_conflict_follows_its_document() {
    let d = Scratch::new();
    let mut a = app(&d);
    let original = a.session.document_id();
    a.execute("file.save", json!({})).unwrap();
    a.execute("document.setText", json!({"text": "Pending edit"})).unwrap();
    let external = external(&d);

    a.run("file.close", json!({})).unwrap();
    a.autosave_tick(monotonic_ms() + 10_000.0);
    assert_eq!(prompt(&a), Some("saveChanges"));
    a.execute("file.new", json!({})).unwrap();
    let other = a.session.document_id();
    assert_ne!(other, original);
    a.window_work(&egui::Context::default());
    assert!(a.dialog_host.is_empty(), "another document must not inherit the conflict");

    a.show_document(original).unwrap();
    assert_eq!(prompt(&a), Some("saveChanges"));
    a.run("ui.saveChanges", json!({"answer": "cancel"})).unwrap();
    a.window_work(&egui::Context::default());
    assert_eq!(prompt(&a), Some("saveConflict"));
    assert!(!a.autosaves());
    assert!(a.session.dirty);
    assert_eq!(a.session.doc.plain_text(wordcraft_doc::StoryRef::Body), "Pending edit");
    assert_eq!(std::fs::read(d.file("original.docx")).unwrap(), external);
    a.run("ui.saveConflict", json!({"answer": "cancel"})).unwrap();
    a.window_work(&egui::Context::default());
    assert!(a.dialog_host.is_empty(), "Keep editing acknowledges the queued conflict");
}

#[test]
fn native_byte_open_keeps_its_baseline_while_a_password_is_pending() {
    let dir = Scratch::new();
    let path = dir.file("original.docx");
    let password = "synthetic-password";
    let first = io::save_bytes_with("original.docx", &Document::from_text("Original A"), Some(password), &io::ExportOptions::default()).unwrap();
    let external = io::save_bytes("external.docx", &Document::from_text("External B")).unwrap();
    std::fs::write(&path, first).unwrap();
    let mut app = WordApp::new(Session::new(Document::new()), Services::default());
    app.run("text.insert", json!({"text":"Previous unsaved draft"})).unwrap();
    let prior = app.session.document_id();
    assert_eq!(app.open_native_path(&path).unwrap()["pending"], "password");
    assert!(app.open_native_path(&dir.file("missing.docx")).is_err());
    std::fs::write(&path, &external).unwrap();
    assert_eq!(prompt(&app), Some("password"));
    let (_, fields) = open_dialog(&app).unwrap();
    let mut params = fields["params"].clone();
    params["password"] = json!(password);
    app.execute_user("file.open", params).unwrap();
    assert_ne!(app.session.document_id(), prior);
    assert!(app.session.document_dirty(prior));
    assert_eq!(app.session.path.as_deref(), Some(path.as_path()));
    app.run("text.insert", json!({"text":"Local edits"})).unwrap();
    assert!(app.run("file.save", json!({})).is_err());
    assert_eq!(std::fs::read(&path).unwrap(), external);
    assert!(app.session.dirty);
}

#[cfg(target_os = "linux")]
#[test]
fn abandoned_native_opens_release_handles_but_pending_dialogs_keep_them() {
    let d = Scratch::new();
    let handles = || {
        std::fs::read_dir("/proc/self/fd")
            .unwrap()
            .filter_map(Result::ok)
            .filter_map(|entry| std::fs::read_link(entry.path()).ok())
            .filter(|path| path.starts_with(&d.0))
            .count()
    };
    let mut a = WordApp::new(Session::new(Document::new()), Services::default());
    for i in 0..100 {
        let path = d.file(&format!("malformed-{i}.docx"));
        std::fs::write(&path, b"Not a document package").unwrap();
        assert!(a.open_native_path(&path).is_err());
    }
    assert_eq!(handles(), 0, "definitive failed opens release their read handles");
    let path = d.file("protected.docx");
    let bytes =
        io::save_bytes_with("protected.docx", &Document::from_text("Protected original"), Some("synthetic-password"), &io::ExportOptions::default())
            .unwrap();
    std::fs::write(&path, &bytes).unwrap();
    a.run("text.insert", json!({"text":"Unsaved draft"})).unwrap();
    assert_eq!(a.open_native_path(&path).unwrap()["pending"], "password");
    let mut h = crate::test_harness::builder().build_eframe(|_| a);
    h.run_steps(4);
    assert_eq!(handles(), 1);
    h.state_mut().run("ui.closeDialog", json!({})).unwrap();
    h.run_steps(4);
    assert_eq!(handles(), 0);
    assert!(h.state().session.dirty);
    assert_eq!(h.state().session.doc.plain_text(wordcraft_doc::StoryRef::Body), "Unsaved draft");
    h.state_mut().execute("file.new", json!({})).unwrap();
    assert_eq!(h.state_mut().open_native_path(&path).unwrap()["pending"], "password");
    h.run_steps(4);
    assert_eq!(handles(), 1);
    h.state_mut().run("ui.closeDialog", json!({})).unwrap();
    h.run_steps(4);
    assert_eq!(handles(), 0);
    assert_eq!(std::fs::read(&path).unwrap(), bytes);
}

#[test]
fn native_open_baseline_survives_saving_another_open_document() {
    let d = Scratch::new();
    let path = d.file("next.docx");
    io::save_path(&path, &Document::from_text("Next original")).unwrap();
    let mut app = WordApp::new(Session::new(Document::new()), Services::default());
    app.run("text.insert", json!({"text":"Prior draft"})).unwrap();
    let prior_doc = app.session.document_id();
    app.open_native_path(&path).unwrap();
    let next_doc = app.session.document_id();
    assert_ne!(prior_doc, next_doc);
    let external = io::save_bytes("external.docx", &Document::from_text("External next")).unwrap();
    std::fs::write(&path, &external).unwrap();

    app.show_document(prior_doc).unwrap();
    let prior = d.file("prior.docx");
    app.run("file.saveAs", json!({"path":prior})).unwrap();
    assert_eq!(io::open_path(&prior).unwrap().plain_text(wordcraft_doc::StoryRef::Body), "Prior draft");

    app.show_document(next_doc).unwrap();
    assert_eq!(app.session.path.as_ref(), Some(&path));
    app.run("text.insert", json!({"text":"Local next"})).unwrap();
    assert!(app.run("file.save", json!({})).is_err());
    assert_eq!(std::fs::read(path).unwrap(), external);
    assert!(app.session.dirty);
}

/// Native Windows CI runs this through the existing app/UI test gate.
#[cfg(windows)]
#[test]
fn native_file_versions_leave_windows_destinations_closed_between_commands() {
    use std::fs::OpenOptions;
    use std::os::windows::fs::OpenOptionsExt;
    let d = Scratch::new();
    let mut a = app(&d);
    let path = d.file("original.docx");
    for text in ["First safe save", "Second safe save"] {
        // A non-sharing open independently detects any retained destination handle.
        let file = OpenOptions::new().read(true).share_mode(0).open(&path).unwrap();
        drop(file);
        a.execute("document.setText", json!({"text": text})).unwrap();
        a.execute("file.save", json!({})).unwrap();
        assert_eq!(io::open_path(&path).unwrap().plain_text(wordcraft_doc::StoryRef::Body), text);
    }
    let file = OpenOptions::new().read(true).share_mode(0).open(&path).unwrap();
    drop(file);
    a.execute("document.setText", json!({"text": "Local edit"})).unwrap();
    let external = external(&d);
    assert!(a.execute("file.save", json!({})).is_err());
    assert_local(&a, &d, &external);
}

#[test]
fn byte_only_import_asks_for_save_as_prefilled_and_never_overwrites_same_named_file() {
    let d = Scratch::new();
    let existing = d.file("report.docx");
    io::save_path(&existing, &Document::from_text("Existing disk file")).unwrap();
    let on_disk = std::fs::read(&existing).unwrap();

    let imported = io::save_bytes("report.docx", &Document::from_text("Imported bytes")).unwrap();
    let data = wordcraft_engine::cmd::insert::base64_encode(&imported);

    let files = Arc::new(ScriptedFiles::held());
    let mut a = app_with_files(files.clone());
    a.run("file.open", json!({"path": existing.to_string_lossy(), "data": data})).unwrap();

    assert!(a.session.path.is_none());
    assert_eq!(a.title_stem(), "report");
    assert_eq!(a.default_save_name(), "report.docx");
    assert!(a.ui.recent.is_empty(), "byte-only display name must not enter Recent");
    assert!(!a.autosaves());
    assert_eq!(a.autosave_block(), Some(AutoSaveBlock::Unsaved));
    assert!(a.run("file.autosave", json!({"value": true})).is_err());

    a.run("text.insert", json!({"text": "Edited "})).unwrap();
    a.autosave_tick(monotonic_ms() + 10_000.0);
    assert_eq!(std::fs::read(&existing).unwrap(), on_disk, "AutoSave must never write to the display name");

    // Ordinary Save asks for Save As prefilled with the display name, without touching disk.
    assert_eq!(a.run("file.save", json!({})).unwrap()["saved"], false);
    assert!(a.file_dialog_open(), "ordinary Save must open Save As");
    assert_eq!(files.requests().len(), 1);
    assert_eq!(files.requests()[0].file_name.as_deref(), Some("report.docx"));
    assert_eq!(files.requests()[0].directory, None, "display name must not steer the Save As folder");
    assert_eq!(std::fs::read(&existing).unwrap(), on_disk);

    // Completing Save As writes to the chosen destination and enables subsequent ordinary Save.
    let saved = d.file("chosen.docx");
    files.answer(Picked::Paths(vec![saved.clone()]));
    assert_eq!(a.poll_file_dialog().unwrap().unwrap()["saved"], true);
    assert_eq!(a.session.path.as_deref(), Some(saved.as_path()));
    assert!(!a.session.dirty);
    assert!(a.autosaves());
    assert_eq!(a.ui.recent, vec![saved.to_string_lossy().to_string()]);
    assert_eq!(io::open_path(&saved).unwrap().plain_text(wordcraft_doc::StoryRef::Body), "Edited Imported bytes");
    assert_eq!(std::fs::read(&existing).unwrap(), on_disk);

    let asked = files.requests().len();
    a.run("text.insert", json!({"text": "Again "})).unwrap();
    assert_eq!(a.run("file.save", json!({})).unwrap()["saved"], true);
    assert_eq!(files.requests().len(), asked, "subsequent ordinary Save writes directly");
    assert_eq!(io::open_path(&saved).unwrap().plain_text(wordcraft_doc::StoryRef::Body), "Edited Again Imported bytes");
    assert_eq!(std::fs::read(&existing).unwrap(), on_disk);

    // Real disk open keeps ordinary Save writing directly to that file.
    a.run("file.open", json!({"path": existing.to_string_lossy()})).unwrap();
    assert_eq!(a.session.path.as_deref(), Some(existing.as_path()));
    a.run("text.insert", json!({"text": "Disk "})).unwrap();
    let asked = files.requests().len();
    assert_eq!(a.run("file.save", json!({})).unwrap()["saved"], true);
    assert_eq!(files.requests().len(), asked);
    assert_eq!(io::open_path(&existing).unwrap().plain_text(wordcraft_doc::StoryRef::Body), "Disk Existing disk file");
}

#[test]
fn successful_autosave_retry_clears_deferred_conflict() {
    let d = Scratch::new();
    let mut a = app(&d);
    let path = d.file("original.docx");
    let aside = d.file("aside.docx");
    a.execute("file.autosave", json!({"value": true})).unwrap();
    assert!(a.autosaves() && a.session.dirty);

    // Defer conflict presentation behind an open Save Changes prompt.
    assert_eq!(a.run("file.close", json!({})).unwrap()["pending"], "saveChanges");
    std::fs::rename(&path, &aside).unwrap();
    a.autosave_tick(monotonic_ms() + 10_000.0);
    assert!(!a.autosaves());
    assert_eq!(prompt(&a), Some("saveChanges"));
    assert!(a.pending_autosave_conflict.is_some());

    // Restore the exact original file and explicitly re-enable AutoSave; automatic retry succeeds.
    std::fs::rename(&aside, &path).unwrap();
    a.execute("file.autosave", json!({"value": true})).unwrap();
    assert!(a.autosaves());
    a.autosave_tick(monotonic_ms() + 20_000.0);
    assert!(!a.session.dirty);
    assert_eq!(io::open_path(&path).unwrap().plain_text(wordcraft_doc::StoryRef::Body), "Local edit");
    assert!(a.pending_autosave_conflict.is_none(), "successful AutoSave retry must clear queued conflict");

    // Cancelling Save Changes must not open an obsolete Save conflict dialog.
    a.run("ui.saveChanges", json!({"answer": "cancel"})).unwrap();
    a.window_work(&egui::Context::default());
    assert!(a.dialog_host.is_empty(), "obsolete Save conflict dialog must not appear after successful retry");
}

#[test]
fn save_conflict_dialog_shows_retained_file_detail_and_keeps_save_copy() {
    use egui_kittest::kittest::Queryable;

    let d = Scratch::new();
    let (mut a, files) = app_with_picker(&d);
    let path = d.file("original.docx");
    let detail = "restoring the previous file from /tmp/backup.orig also failed; the new copy is at /tmp/.wordcraft-save-new.tmp";
    let conflict = io::FileConflict::new(&path).with_detail(detail);
    assert!(conflict.to_string().contains(detail));

    crate::dialogs::prompts::open_save_conflict(&mut a, conflict);
    assert_eq!(prompt(&a), Some("saveConflict"));

    let mut h = crate::test_harness::builder().with_size(egui::vec2(1280.0, 800.0)).build_eframe(|_| a);
    h.run_steps(4);
    assert!(h.query_by_label_contains(detail).is_some(), "retained-file detail must be visible in Save conflict dialog");
    h.get_by_label("Save copy…").click();
    h.run_steps(4);
    assert!(h.state().file_dialog_open(), "Save copy action must remain available");
    files.answer(Picked::Cancelled);
    h.run_steps(4);
    assert!(h.state().dialog_host.is_empty());
}
