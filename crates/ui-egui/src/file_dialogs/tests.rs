use std::path::PathBuf;
use std::sync::Arc;

use craft::host::{PickKind, PickRequest, Picked, ScriptedFiles};

use super::*;
use crate::Services;
use wordcraft_engine::Session;

const UNSAVED: &str = "My unsaved novel chapter";

/// Original Word 97 compound file: one compressed text piece, built from MS-DOC's FIB/Clx.
fn legacy_word_bytes() -> Vec<u8> {
    use std::io::{Cursor, Write};
    let text = b"Legacy contract\r";
    let mut word = vec![0u8; 0x600];
    for (at, value) in [(0, 0xA5ECu16), (2, 0x00C1), (0x0A, 0x1000), (0x0C, 0x00BF), (0x20, 14), (0x3E, 22), (0x98, 0x005D)] {
        word[at..at + 2].copy_from_slice(&value.to_le_bytes());
    }
    word[0x40..0x44].copy_from_slice(&0x1000u32.to_le_bytes());
    word[0x4C..0x50].copy_from_slice(&(text.len() as u32).to_le_bytes());
    let mut clx = vec![2];
    clx.extend_from_slice(&16u32.to_le_bytes());
    clx.extend_from_slice(&0u32.to_le_bytes());
    clx.extend_from_slice(&(text.len() as u32).to_le_bytes());
    clx.extend_from_slice(&[0, 0]);
    clx.extend_from_slice(&(0x4000_0000u32 | (2 * 0x600)).to_le_bytes());
    clx.extend_from_slice(&[0, 0]);
    let pair = 0x9A + 33 * 8;
    word[pair..pair + 4].copy_from_slice(&0x40u32.to_le_bytes());
    word[pair + 4..pair + 8].copy_from_slice(&(clx.len() as u32).to_le_bytes());
    word.extend_from_slice(text);
    let mut table = vec![0; 0x40];
    table.extend_from_slice(&clx);
    let mut file = cfb::CompoundFile::create(Cursor::new(Vec::new())).unwrap();
    for (name, data) in [("/WordDocument", word), ("/0Table", table)] {
        file.create_stream(name).unwrap().write_all(&data).unwrap();
    }
    file.into_inner().into_inner()
}

/// An app over `files`.
fn app_over(files: &Arc<ScriptedFiles>, document: wordcraft_doc::Document) -> WordApp {
    // PLAN: assumed `WordApp::with_host(Arc<Host>) -> Self` (app.H1, S-L103)
    let host =
        craft::host::Host::builder(craft::host::AppInfo { id: "wordcraft-test", name: "WordCraft", version: "0" }).files(files.clone()).build();
    WordApp::new(Session::new(document), Services::default()).with_host(Arc::new(host))
}

/// An app whose file service holds every pick until the test answers it.
fn async_app() -> (WordApp, Arc<ScriptedFiles>) {
    let files = Arc::new(ScriptedFiles::held());
    (app_over(&files, wordcraft_doc::Document::new()), files)
}

/// The answer for `paths` (none: cancelled).
fn picked(paths: &[&str]) -> Picked {
    if paths.is_empty() { Picked::Cancelled } else { Picked::Paths(paths.iter().map(PathBuf::from).collect()) }
}

/// Answer the open dialog (none: cancelled).
fn answer(files: &ScriptedFiles, picked_path: Option<&str>) {
    answer_all(files, picked_path.as_slice());
}

/// Answer the open dialog with several picked paths (none: cancelled).
fn answer_all(files: &ScriptedFiles, paths: &[&str]) {
    files.answer(picked(paths));
}

/// The `n`th request asked so far.
fn request(files: &ScriptedFiles, n: usize) -> PickRequest {
    files.requests().get(n).cloned().unwrap()
}

/// The status line's text.
fn status_text(a: &WordApp) -> String {
    a.status.as_ref().map(|s| s.text.clone()).unwrap_or_default()
}

#[test]
fn insert_object_picks_a_file_and_inserts_its_contents() {
    let dir = scratch("insert-object");
    let path = dir.join("quote.txt");
    std::fs::write(&path, "Imported quotation").unwrap();
    let (mut a, files) = async_app();

    a.run("insert.object", json!({})).unwrap();
    assert_eq!(request(&files, 0).purpose, "object");
    answer(&files, None);
    a.poll_file_dialog().unwrap().unwrap();
    assert!(!a.session.dirty);

    a.run("insert.object", json!({})).unwrap();
    answer(&files, Some(&path.to_string_lossy()));
    a.poll_file_dialog().unwrap().unwrap();
    assert!(a.session.doc.plain_text(wordcraft_doc::StoryRef::Body).contains("Imported quotation"));
    assert!(a.session.dirty);
    std::fs::remove_dir_all(dir).ok();
}

#[test]
fn object_picker_result_does_not_insert_into_a_replacement_document() {
    let dir = scratch("object-replaced-document");
    let path = dir.join("object.txt");
    std::fs::write(&path, "Text from the picked file").unwrap();
    let (mut a, files) = async_app();
    let original = a.session.document_id();
    a.run("insert.object", json!({})).unwrap();
    a.execute("file.closeDocument", json!({"force": true})).unwrap();
    assert_ne!(a.session.document_id(), original);

    answer(&files, Some(&path.to_string_lossy()));
    let error = a.poll_file_dialog().unwrap().unwrap_err();
    assert_eq!(status_text(&a), error);
    assert!(a.session.doc.plain_text(wordcraft_doc::StoryRef::Body).is_empty());
    assert!(!a.session.dirty);
    std::fs::remove_dir_all(dir).ok();
}

#[test]
fn browse_in_wordcraft_keeps_the_pending_object_insertion() {
    let dir = scratch("object-fallback");
    let path = dir.join("object.txt");
    std::fs::write(&path, "Text from the picked file").unwrap();
    let (mut a, files) = async_app();
    let original = a.session.document_id();
    a.run("insert.object", json!({})).unwrap();
    a.run("ui.backstage", json!({"value": true, "page": "open"})).unwrap();
    assert!(a.ui.backstage);
    a.run("ui.fileBrowser", json!({"folder": dir})).unwrap();
    assert!(!a.ui.backstage);
    let fallback = request(&files, 1);
    assert!(fallback.fallback);
    assert_eq!(fallback.purpose, "object");

    answer(&files, Some(&path.to_string_lossy()));
    a.poll_file_dialog().unwrap().unwrap();
    assert_eq!(a.session.document_id(), original);
    assert!(a.session.doc.plain_text(wordcraft_doc::StoryRef::Body).contains("Text from the picked file"));
    std::fs::remove_dir_all(dir).ok();
}

/// #2445: Save on an imported binary Word file asks for DOCX, preserving the import on Cancel.
#[test]
fn imported_word_save_asks_for_docx_and_preserves_the_original() {
    for ext in ["doc", "DOT", "DOC", "dot"] {
        let dir = scratch(&format!("imported-{ext}"));
        let original = dir.join(format!("contract.{ext}"));
        let bytes = legacy_word_bytes();
        std::fs::write(&original, &bytes).unwrap();
        let (mut a, files) = async_app();
        a.run("file.open", json!({"path": original.to_string_lossy()})).unwrap();
        assert!(a.session.doc.plain_text(wordcraft_doc::StoryRef::Body).contains("Legacy contract"));
        a.run("text.insert", json!({"text": "Revised "})).unwrap();
        let draft = a.session.doc.clone();
        let revision = a.session.rev();
        let result = a.run("file.save", json!({})).unwrap();
        assert_eq!(result["pending"], "saveAs");
        let asked = request(&files, 0);
        assert_eq!(asked.kind, PickKind::Save);
        assert_eq!(asked.file_name.as_deref(), Some("contract.docx"));
        assert_eq!(asked.directory.as_deref(), Some(dir.as_path()));
        answer(&files, None);
        assert_eq!(a.poll_file_dialog().unwrap().unwrap()["saved"], false);
        assert_eq!(a.session.doc, draft);
        assert_eq!(a.session.rev(), revision);
        assert!(a.session.dirty);
        assert_eq!(a.session.path.as_deref(), Some(original.as_path()));
        assert_eq!(std::fs::read(&original).unwrap(), bytes);

        a.run("file.save", json!({})).unwrap();
        let saved = dir.join("revised.docx");
        answer(&files, Some(&saved.to_string_lossy()));
        assert_eq!(a.poll_file_dialog().unwrap().unwrap()["saved"], true);
        assert!(!a.session.dirty);
        assert_eq!(a.session.path.as_deref(), Some(saved.as_path()));
        assert!(saved_text(&saved).contains("Revised Legacy contract"));
        assert_eq!(std::fs::read(&original).unwrap(), bytes);
        // The new supported path saves directly, without another chooser.
        let asked = files.requests().len();
        a.run("text.insert", json!({"text": "Again "})).unwrap();
        assert_eq!(a.run("file.save", json!({})).unwrap()["saved"], true);
        assert_eq!(files.requests().len(), asked);
        assert!(saved_text(&saved).contains("Again "));
        let _ = std::fs::remove_dir_all(dir);
    }
}

#[test]
fn imported_word_close_waits_for_save_as_and_keeps_failed_or_cancelled_drafts() {
    let dir = scratch("imported-close");
    let original = dir.join("contract.doc");
    let bytes = legacy_word_bytes();
    std::fs::write(&original, &bytes).unwrap();
    let (mut a, files) = async_app();
    a.run("file.open", json!({"path": original.to_string_lossy()})).unwrap();
    a.run("text.insert", json!({"text": "Revised "})).unwrap();
    let draft = a.session.doc.clone();

    a.run("file.close", json!({})).unwrap();
    assert_eq!(a.run("ui.saveChanges", json!({"answer": "save"})).unwrap()["pending"], "saveAs");
    assert!(a.has_document() && !a.quit_requested);
    answer(&files, Some(&dir.join("missing").join("contract.docx").to_string_lossy()));
    let error = a.poll_file_dialog().unwrap().unwrap_err();
    assert!(error.contains("still open"), "{error}");
    // PLAN(shell-w8): sh.A7 `WordApp::closing: Option<Closing>`; the failed write reopens the prompt.
    assert!(a.closing.as_ref().is_some_and(|c| c.prompt.is_some()), "the Save Changes prompt is open again");
    assert!(a.has_document() && a.session.dirty && !a.quit_requested);
    assert_eq!(a.session.path.as_deref(), Some(original.as_path()));
    assert_eq!(std::fs::read(&original).unwrap(), bytes);
    assert_eq!(a.session.doc.plain_text(wordcraft_doc::StoryRef::Body), draft.plain_text(wordcraft_doc::StoryRef::Body));

    a.run("ui.saveChanges", json!({"answer": "save"})).unwrap();
    answer(&files, None);
    assert_eq!(a.poll_file_dialog().unwrap().unwrap()["done"], false);
    assert!(a.closing.is_none(), "a cancelled Save As ends the close");
    assert!(a.has_document() && a.session.dirty && !a.quit_requested);
    assert_eq!(a.session.path.as_deref(), Some(original.as_path()));

    a.run("file.close", json!({})).unwrap();
    a.run("ui.saveChanges", json!({"answer": "save"})).unwrap();
    let saved = dir.join("contract.docx");
    answer(&files, Some(&saved.to_string_lossy()));
    assert_eq!(a.poll_file_dialog().unwrap().unwrap()["done"], true);
    // File › Close keeps the window (#1712): the document closes once the DOCX save succeeds.
    assert!(!a.has_document() && !a.quit_requested, "Close runs only after the DOCX save succeeds");
    assert!(saved_text(&saved).contains("Revised Legacy contract"));
    assert_eq!(std::fs::read(&original).unwrap(), bytes);
    let _ = std::fs::remove_dir_all(dir);
}

/// Spec rules 5 and 6: cancelling the Save As a quit's Save opened cancels the quit.
#[test]
fn cancelling_save_as_cancels_the_quit() {
    let (mut a, files) = async_app();
    a.run("text.insert", json!({"text": "Draft"})).unwrap();
    assert!(!a.quit());
    assert_eq!(a.run("ui.saveChanges", json!({"answer": "save"})).unwrap()["pending"], "saveAs");
    answer(&files, None);
    assert_eq!(a.poll_file_dialog().unwrap().unwrap()["done"], false);
    assert!(a.closing.is_none() && !a.quit_requested && a.session.dirty, "nothing closes, nothing is lost");
    assert!(!a.quit(), "the next quit asks again");
}

/// A late Save As answer belongs to the imported document that opened the picker: once that
/// document is closed, it writes nothing.
#[test]
fn imported_word_stale_save_as_never_writes_the_replacement_document() {
    for close in [false, true] {
        let dir = scratch(if close { "imported-stale-close" } else { "imported-stale-save" });
        let original = dir.join("contract.doc");
        let bytes = legacy_word_bytes();
        std::fs::write(&original, &bytes).unwrap();
        let destination = dir.join("existing.docx");
        let sentinel = b"Existing destination must survive";
        std::fs::write(&destination, sentinel).unwrap();
        let (mut a, files) = async_app();
        a.run("file.open", json!({"path": original})).unwrap();
        typed(&mut a);
        if close {
            a.run("file.close", json!({})).unwrap();
            a.run("ui.saveChanges", json!({"answer": "save"})).unwrap();
        } else {
            a.run("file.save", json!({})).unwrap();
        }
        assert!(a.file_dialog_open());
        let previous = a.session.document_id();
        // Automation bypasses the user prompt and can close a document during a picker.
        a.execute("file.closeDocument", json!({"force": true})).unwrap();
        typed(&mut a);
        assert_ne!(previous, a.session.document_id());
        let draft = a.session.doc.clone();
        let revision = a.session.rev();
        answer(&files, Some(&destination.to_string_lossy()));
        let _ = a.poll_file_dialog().unwrap();
        assert!(std::fs::read(&destination).unwrap() == sentinel, "stale picker overwrote the destination");
        assert_eq!(std::fs::read(&original).unwrap(), bytes);
        assert_eq!(a.session.doc, draft);
        assert_eq!(a.session.rev(), revision);
        assert!(a.session.dirty && a.session.path.is_none() && !a.quit_requested);
    }
}

#[test]
fn imported_word_programmatic_and_explicit_saves_never_open_dialogs() {
    let dir = scratch("imported-explicit");
    let original = dir.join("contract.doc");
    let bytes = legacy_word_bytes();
    std::fs::write(&original, &bytes).unwrap();
    let (mut a, files) = async_app();
    a.run("file.open", json!({"path": original.to_string_lossy()})).unwrap();
    a.run("text.insert", json!({"text": "Revised "})).unwrap();
    let error = a.execute("file.save", json!({})).unwrap_err();
    assert!(error.contains("can't save as `.doc`"), "{error}");
    let error = a.run("file.save", json!({"path": original.to_string_lossy()})).unwrap_err();
    assert!(error.contains("can't save as `.doc`"), "{error}");
    assert!(files.requests().is_empty());
    assert!(a.session.dirty);
    assert_eq!(a.session.path.as_deref(), Some(original.as_path()));
    assert_eq!(std::fs::read(&original).unwrap(), bytes);
    let _ = std::fs::remove_dir_all(dir);
}

fn typed(a: &mut WordApp) {
    a.run("text.insert", json!({"text": UNSAVED})).unwrap();
    assert!(a.session.dirty);
}

fn body_text(a: &WordApp) -> String {
    a.session.doc.plain_text(wordcraft_doc::StoryRef::Body)
}

fn scratch(name: &str) -> std::path::PathBuf {
    let dir = std::path::absolute(std::env::temp_dir().join(format!("wordcraft-ui-dialogs-{name}-{}", std::process::id()))).expect("temp dir");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn saved_text(path: &std::path::Path) -> String {
    wordcraft_engine::io::open_path(path).unwrap().plain_text(wordcraft_doc::StoryRef::Body)
}

/// Save as Word Template (#2852) suggests a .dotx in the user templates folder, which is made
/// on first use; the picked path is saved as a template. A folder named in File › Options
/// replaces the app's own.
#[test]
fn save_as_template_starts_in_the_templates_folder() {
    let dir = scratch("save-template");
    let own = dir.join("Templates");
    let (mut a, files) = async_app();
    a.services.templates_dir = Some(own.clone());
    typed(&mut a);
    let r = a.run("ui.saveAsTemplate", json!({})).unwrap();
    assert!(own.is_dir(), "the app's templates folder is made on first use");
    assert_eq!(r["dir"], json!(own.to_string_lossy()));
    let asked = request(&files, 0);
    assert_eq!(asked.file_name.as_deref(), Some("Document1.dotx"));
    assert_eq!(asked.directory.as_deref(), Some(own.as_path()));
    let path = own.join("Memo.dotx");
    answer(&files, Some(&path.to_string_lossy()));
    let ctx = egui::Context::default();
    ctx.run_ui(egui::RawInput::default(), |ui| a.logic(ui.ctx())).drop_without_applying_deltas();
    assert!(path.is_file(), "saved as a template");
    assert_eq!(saved_text(&path), UNSAVED);
    let listed = wordcraft_engine::cmd::user_templates::list_templates(&own.to_string_lossy()).unwrap();
    assert_eq!(listed.templates.iter().map(|t| t.label.as_str()).collect::<Vec<_>>(), ["Memo"]);

    // A folder chosen in Options wins.
    let chosen = dir.join("Chosen");
    std::fs::create_dir_all(&chosen).unwrap();
    a.run("file.options", json!({"userTemplatesFolder": chosen.to_string_lossy()})).unwrap();
    assert_eq!(a.user_templates_dir(), Some(chosen.clone()));
    a.run("ui.saveAsTemplate", json!({})).unwrap();
    let asked = request(&files, 1);
    assert_eq!(asked.file_name.as_deref(), Some("Memo.dotx"));
    assert_eq!(asked.directory.as_deref(), Some(chosen.as_path()));
    answer(&files, None);
    let _ = std::fs::remove_dir_all(&dir);
}

/// #4143: Save As starts in the folder of the open file, not in the home folder; a document
/// that was never saved has no folder to offer.
#[test]
fn save_as_starts_in_the_folder_of_the_open_file() {
    let dir = scratch("save-as-folder");
    let opened = dir.join("one.docx");
    wordcraft_engine::Session::new(wordcraft_doc::Document::from_text("original"))
        .run("file.save", &json!({"path": opened.to_string_lossy()}))
        .unwrap();
    let (mut a, files) = async_app();
    a.services.templates_dir = Some(dir.join("Templates"));
    a.run("file.open", json!({"path": opened.to_string_lossy()})).unwrap();
    a.save_as_dialog();
    let asked = request(&files, 0);
    assert_eq!(asked.file_name.as_deref(), Some("one.docx"));
    assert_eq!(asked.directory.as_deref(), Some(dir.as_path()));
    answer(&files, None);

    let (mut fresh, files) = async_app();
    typed(&mut fresh);
    fresh.save_as_dialog();
    let asked = request(&files, 0);
    assert_eq!(asked.file_name, Some(format!("{UNSAVED}.docx")));
    assert_eq!(asked.directory, None);
    answer(&files, None);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A file opened by a relative path (`wordcraft one.docx`) has an empty parent: Save As starts
/// in the working folder, not with an empty folder the dialog would drop.
#[test]
fn save_as_starts_in_the_working_folder_for_a_relative_path() {
    let (mut a, files) = async_app();
    typed(&mut a);
    a.session.path = Some(std::path::PathBuf::from("one.docx"));
    a.save_as_dialog();
    let asked = request(&files, 0);
    assert_eq!(asked.file_name.as_deref(), Some("one.docx"));
    assert_eq!(asked.directory, Some(std::env::current_dir().unwrap()));
    answer(&files, None);
}

/// #689: Save As honours the filename typed in the dialog, not just the folder: a document
/// opened as `a/one.docx` and saved as `b/two.docx` is written there and takes that path.
#[test]
fn save_as_with_a_new_filename_saves_under_it() {
    let dir = scratch("rename");
    let opened = dir.join("one.docx");
    let picked_path = dir.join("sub").join("two.docx");
    std::fs::create_dir_all(dir.join("sub")).unwrap();
    wordcraft_engine::Session::new(wordcraft_doc::Document::from_text("original"))
        .run("file.save", &json!({"path": opened.to_string_lossy()}))
        .unwrap();
    let (mut a, files) = async_app();
    a.run("file.open", json!({"path": opened.to_string_lossy()})).unwrap();
    assert_eq!(a.session.path.as_deref(), Some(opened.as_path()));
    a.save_as_dialog();
    answer(&files, Some(&picked_path.to_string_lossy()));
    let r = a.poll_file_dialog().unwrap().unwrap();
    assert_eq!(r, json!({"saved": true}), "the save-as succeeded");
    assert_eq!(a.session.path.as_deref(), Some(picked_path.as_path()), "the picked filename is the document's path");
    assert!(picked_path.is_file(), "the file is written under the picked name");
    assert!(saved_text(&picked_path).contains("original"));
    // F12 (file.saveAs without a path) lands in the same dialog, suggesting the new name.
    let r = a.run("file.saveAs", json!({})).unwrap();
    assert_eq!(r, json!({"saved": false}));
    assert!(a.file_dialog_open(), "F12's saveAs request opens the dialog");
    let asked = request(&files, 1);
    assert_eq!(asked.file_name.as_deref(), Some("two.docx"));
    assert_eq!(asked.directory.as_deref(), Some(dir.join("sub").as_path()));
    let _ = std::fs::remove_dir_all(&dir);
}

/// Backstage File > Save > Save As page > Browse… picks a folder that can't be written to
/// (missing, no permission...): the failure reaches the status bar, and the document (and its
/// unsaved text) stays open regardless.
#[test]
fn a_failed_save_as_says_so_and_keeps_the_document() {
    let dir = scratch("write-fails");
    let bogus = dir.join("does-not-exist").join("out.docx");
    let (mut a, files) = async_app();
    typed(&mut a);
    a.run("ui.backstage", json!({"value": true, "page": "saveAs"})).unwrap();
    a.save_as_dialog();
    answer(&files, Some(&bogus.to_string_lossy()));
    let r = a.poll_file_dialog().unwrap().unwrap();
    assert_eq!(r["saved"], false, "the write failed");
    assert!(!bogus.exists());
    assert!(a.ui.backstage, "backstage stays open: nothing was actually saved");
    assert!(a.has_document() && body_text(&a).contains(UNSAVED), "the document and its text are kept");
    assert!(!status_text(&a).is_empty(), "the failure is no longer silent");
    let _ = std::fs::remove_dir_all(&dir);
}

/// The AutoSave switch's own Save As goes through the same `AfterPick::SaveAs` arm as
/// Backstage's, under `AfterSave::AutoSave`: a write failure there must reach the status bar
/// too, and AutoSave must stay off rather than claim coverage it doesn't have.
#[test]
fn a_failed_autosave_switch_save_as_says_so_and_leaves_autosave_off() {
    let dir = scratch("autosave-switch-write-fails");
    let bogus = dir.join("does-not-exist").join("out.docx");
    let (mut a, files) = async_app();
    typed(&mut a);
    assert!(matches!(a.autosave_block(), Some(crate::AutoSaveBlock::Unsaved)), "a new document blocks AutoSave until saved");
    assert!(!a.autosaves(), "blocked: AutoSave isn't covering the document yet");
    a.save_as(AfterSave::AutoSave);
    answer(&files, Some(&bogus.to_string_lossy()));
    let r = a.poll_file_dialog().unwrap().unwrap();
    assert_eq!(r["saved"], false, "the write failed");
    assert!(!a.autosaves(), "still blocked: the save that would have lifted it never happened");
    assert!(a.session.path.is_none(), "unsaved: the write never actually landed");
    assert!(a.has_document() && body_text(&a).contains(UNSAVED), "the document and its text are kept");
    assert!(!status_text(&a).is_empty(), "the failure is no longer silent");
    let _ = std::fs::remove_dir_all(&dir);
}

/// While a dialog is open, more Save As / Open / Export / Picture clicks don't open a second one.
#[test]
fn a_second_dialog_while_one_is_open_is_ignored() {
    let (mut a, files) = async_app();
    a.save_as_dialog();
    a.save_as_dialog();
    a.open_dialog();
    a.export_dialog("pdf");
    a.pick_picture();
    assert_eq!(files.requests().len(), 1, "only the first dialog was shown");
    answer(&files, None);
    a.poll_file_dialog();
    assert!(!a.file_dialog_open());
    a.open_dialog();
    assert_eq!(files.requests().len(), 2, "a new dialog once the first was answered");
    let last = request(&files, 1);
    assert_eq!((last.kind, last.purpose.as_str()), (PickKind::Open, "document"));
}

/// A failed web save must not stamp a save that never reached its destination.
#[test]
fn failed_web_saves_restore_the_save_stamps() {
    for id in ["file.save", "file.saveAs"] {
        for (name, dirty) in [("draft.unsupported", true), ("draft.docx", true), ("draft.docx", false), ("draft.pdf", true)] {
            // PLAN(shell-w6): the web save is a `Files::save` ticket answered `Picked::Failed`.
            let files = Arc::new(ScriptedFiles::answering([Picked::Failed("host refused".into())]).in_browser());
            let mut a = app_over(&files, wordcraft_doc::Document::from_text(UNSAVED));
            a.session.dirty = dirty;
            a.session.path = Some("original.docx".into());
            a.session.view.zoom = 1.37;
            a.session.doc.core.created.clear();
            a.session.doc.core.modified = "2020-01-02T03:04:05Z".into();
            a.session.doc.core.last_modified_by = "Previous author".into();
            a.session.doc.core.revision = 7;
            let path_before = a.session.path.clone();
            let core_before = a.session.doc.core.clone();
            let zoom_before = a.session.doc.settings.zoom;
            let undo_before = a.session.undo_depth();
            // A name no format writes fails at once; a download the host refuses fails on its ticket, which
            // the next frame's `settle_saves` reads.
            let started = a.run(id, json!({"path": name}));
            if name == "draft.unsupported" {
                assert!(started.is_err(), "{id}: {name}");
            } else {
                assert!(started.is_ok_and(|v| v["downloaded"] == name), "{id}: {name}");
                a.settle_saves();
                assert!(status_text(&a).contains("host refused"), "{id}: {name}: {}", status_text(&a));
            }
            assert!(a.export_error.is_empty(), "{id}: {name} is a save, even when the format leaves the document dirty");
            assert_eq!(a.session.doc.core, core_before, "{id}: {name}");
            assert_eq!(a.session.doc.settings.zoom, zoom_before, "{id}: {name}");
            assert_eq!(a.session.undo_depth(), undo_before, "{id}: {name}");
            assert_eq!(a.session.dirty, dirty, "{id}: {name}");
            assert_eq!(a.session.path, path_before, "{id}: {name}");
        }
        // The browser takes the download: the scripted host files its bytes under the name it answers with.
        let files = Arc::new(ScriptedFiles::answering([Picked::Saved { path: PathBuf::from("draft.docx"), file_type: None }]).in_browser());
        let mut a = app_over(&files, wordcraft_doc::Document::from_text(UNSAVED));
        a.session.dirty = true;
        let revision_before = a.session.doc.core.revision;
        assert_eq!(a.run(id, json!({"path": "draft.docx"})).unwrap()["downloaded"], "draft.docx");
        assert!(files.file(std::path::Path::new("draft.docx")).is_some_and(|b| b.starts_with(b"PK")));
        assert_eq!(a.session.doc.core.revision, revision_before.saturating_add(1));
        assert_eq!(a.session.doc.core.last_modified_by, a.session.author);
        assert!(!a.session.doc.core.created.is_empty() && !a.session.doc.core.modified.is_empty());
        assert!(!a.session.dirty);
    }
}

/// #7593: a web save to a format that can't be encrypted is refused while Encrypt with Password
/// is set, so no download hands the browser the document in the clear.
#[test]
fn a_web_save_that_cannot_keep_the_password_downloads_nothing() {
    let files = Arc::new(ScriptedFiles::new().in_browser());
    let mut a = app_over(&files, wordcraft_doc::Document::from_text(UNSAVED));
    a.session.run("file.encrypt", &json!({"password": "fixture-memo"})).unwrap();
    for id in ["file.save", "file.saveAs"] {
        for name in ["memo.rtf", "memo.txt"] {
            let result = a.run(id, json!({"path": name}));
            assert!(result.as_ref().is_err_and(|e| e.contains("password")), "{id}: {name}: {result:?}");
            assert!(status_text(&a).contains("password"), "{id}: {name}: the refusal is shown: {}", status_text(&a));
        }
    }
    assert!(files.requests().is_empty(), "nothing was handed to the browser");
    assert!(a.session.dirty && a.session.password.is_some());
}

/// An explicit web PDF export keeps an existing PDF suffix regardless of ASCII case.
#[test]
fn web_pdf_export_keeps_an_existing_suffix_in_any_case() {
    let files = Arc::new(ScriptedFiles::new().in_browser());
    let mut a = app_over(&files, wordcraft_doc::Document::new());
    for (name, expected) in [
        ("Report.pdf", "Report.pdf"),
        ("Report.PDF", "Report.PDF"),
        ("Résumé.PdF", "Résumé.PdF"),
        ("😀.PDF", "😀.PDF"),
        (".hidden.PDF", ".hidden.PDF"),
        ("Report..PDF", "Report..PDF"),
        ("é", "é.pdf"),
        ("😀", "😀.pdf"),
        ("Report.pdf.exe", "Report.pdf.exe.pdf"),
        ("Report.ＰＤＦ", "Report.ＰＤＦ.pdf"),
        ("Report.pdf.", "Report.pdf..pdf"),
        ("Report", "Report.pdf"),
    ] {
        // The browser takes the download: the scripted host files its bytes under the name it answers with.
        files.queue(Picked::Saved { path: PathBuf::from(expected), file_type: None });
        let result = a.execute("file.exportPdf", json!({"path": name})).unwrap();
        assert_eq!(result["downloaded"], expected, "{name}");
        assert!(files.file(std::path::Path::new(expected)).is_some_and(|b| b.starts_with(b"%PDF")), "{name}");
    }
}

/// Open, Save As and Export PNG from the command search (no path) ask for a file the same way.
#[test]
fn file_commands_without_a_path_ask_for_one() {
    let (mut a, files) = async_app();
    a.run("file.open", json!({})).unwrap();
    let r = request(&files, 0);
    assert_eq!((r.kind, r.purpose.as_str()), (PickKind::Open, "document"));
    // A second dialog can't open while one is up, so cancel before the next command.
    answer(&files, None);
    a.poll_file_dialog();
    a.run("file.saveAs", json!({})).unwrap();
    assert_eq!(request(&files, 1).kind, PickKind::Save);
    answer(&files, None);
    a.poll_file_dialog();
    a.run("file.exportPng", json!({})).unwrap();
    let r = request(&files, 2);
    assert_eq!(r.kind, PickKind::Save);
    assert!(r.file_name.as_deref().is_some_and(|n| n.ends_with(".png")));
}

/// One row per entry point: what it asks for, with which file types and name.
#[test]
fn each_purpose_asks_with_its_filters_and_name() {
    struct Row {
        what: &'static str,
        ask: fn(&mut WordApp),
        kind: PickKind,
        purpose: &'static str,
        /// The extension the name ends with and a filter offers; `None` for an Open.
        ext: Option<&'static str>,
        directory: bool,
    }
    let rows = [
        Row { what: "open", ask: |a| a.open_dialog(), kind: PickKind::Open, purpose: "document", ext: None, directory: false },
        Row { what: "picture", ask: |a| a.pick_picture(), kind: PickKind::Open, purpose: "picture", ext: None, directory: false },
        Row { what: "font", ask: |a| a.pick_font(), kind: PickKind::OpenMany, purpose: "font", ext: None, directory: false },
        Row {
            what: "recipients",
            ask: |a| {
                let _ = a.run("ui.openRecipientList", json!({}));
            },
            kind: PickKind::Open,
            purpose: "recipients",
            ext: None,
            directory: false,
        },
        Row { what: "save as", ask: |a| a.save_as_dialog(), kind: PickKind::Save, purpose: "document", ext: Some("docx"), directory: false },
        Row { what: "export", ask: |a| a.export_dialog("pdf"), kind: PickKind::Save, purpose: "export", ext: Some("pdf"), directory: false },
        Row { what: "print pdf", ask: |a| a.print_pdf_dialog(), kind: PickKind::Save, purpose: "export", ext: Some("pdf"), directory: false },
        Row {
            what: "template",
            ask: |a| {
                a.services.templates_dir = Some(scratch("purpose-template").join("Templates"));
                a.save_as_template_dialog();
            },
            kind: PickKind::Save,
            purpose: "template",
            ext: Some("dotx"),
            directory: true,
        },
    ];
    for row in rows {
        let (mut a, files) = async_app();
        (row.ask)(&mut a);
        let r = request(&files, 0);
        assert_eq!(r.kind, row.kind, "{}", row.what);
        assert_eq!(r.purpose, row.purpose, "{}", row.what);
        assert!(!r.filters.is_empty(), "{} offers file types", row.what);
        assert_eq!(r.directory.is_some(), row.directory, "{}", row.what);
        match row.ext {
            Some(ext) => {
                let name = r.file_name.as_deref().unwrap_or_default();
                assert!(name.ends_with(&format!(".{ext}")), "{}: {name}", row.what);
                assert!(r.filters.iter().any(|f| f.extensions.iter().any(|e| e == ext)), "{} offers .{ext}", row.what);
            }
            None => assert!(r.file_name.is_none(), "{} suggests no name", row.what),
        }
        assert!(!r.fallback, "{} does not force the chooser", row.what);
    }
    // Answered: the export writes a PDF at the picked path.
    let (mut a, files) = async_app();
    a.export_dialog("pdf");
    let dir = scratch("export-pdf");
    let path = dir.join("out.pdf");
    answer(&files, Some(&path.to_string_lossy()));
    let r = a.poll_file_dialog().unwrap().unwrap();
    assert_eq!(r["path"], json!(path.to_string_lossy().to_string()));
    assert!(std::fs::read(&path).unwrap().starts_with(b"%PDF"), "a PDF is written to the picked path");
    let _ = std::fs::remove_dir_all(&dir);
}

/// `with_fallback_chooser(true)` and `ui.fileBrowser` set the request's `fallback`; nothing else does.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_forced_pick_sets_the_fallback_request_field() {
    let (mut a, files) = async_app();
    a.open_dialog();
    assert!(!request(&files, 0).fallback);
    answer(&files, None);
    a.poll_file_dialog();
    // PLAN(shell-w6): ui.fileBrowser
    a.run("ui.fileBrowser", json!({"purpose": "document"})).unwrap();
    assert!(request(&files, 1).fallback, "ui.fileBrowser forces the chooser");

    let files = Arc::new(ScriptedFiles::held());
    let mut b = app_over(&files, wordcraft_doc::Document::new()).with_fallback_chooser(true);
    b.open_dialog();
    assert!(request(&files, 0).fallback, "the forced chooser reaches every request");
}

/// An export waiting on a system dialog that never showed up keeps its format when Browse
/// in WordCraft… takes over, instead of starting over on PDF.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn browse_in_wordcraft_keeps_a_pending_exports_format() {
    let (mut a, files) = async_app();
    a.export_dialog("rtf");
    assert!(a.file_dialog_open(), "waiting on the system dialog");
    assert!(!request(&files, 0).fallback);
    a.run("ui.fileBrowser", json!({"purpose": "export"})).unwrap();
    assert_eq!(files.requests().len(), 2, "the pending dialog is given up and asked again");
    let again = request(&files, 1);
    assert!(again.fallback);
    assert!(again.file_name.as_deref().is_some_and(|n| n.ends_with(".rtf")), "{:?}", again.file_name);
    assert!(again.filters.iter().any(|f| f.extensions.iter().any(|e| e == "rtf")));
}

/// The save picker chooses a destination. A separate affirmative answer authorizes radio loss.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn word_radio_export_requires_confirmation_for_the_picked_document() {
    use wordcraft_doc::{StoryRef, control::RadioState};

    let dir = scratch("radio-export-dialog");
    let output = dir.join("copy.docx");
    let mut a = WordApp::new(Session::new(wordcraft_doc::Document::new()), Services::default());
    a.run("developer.checkBox", json!({"title": "Direction"})).unwrap();
    let start = a.session.doc.control_ranges(StoryRef::Body)[0].start.clone();
    a.session.doc.control_mut(&start).unwrap().radio = Some(RadioState { form: 1, group: "Direction".into(), default_selected: false });

    let ask = |app: &mut WordApp| {
        let result = app.finish_pick(AfterPick::Export { ext: "docx".into() }, Some(output.to_string_lossy().into_owned())).unwrap();
        assert_eq!(result["pending"], "exportRadioChoices");
        assert!(!output.exists());
        app.dialog_host.open_dialogs().into_iter().find(|d| d.key.as_deref() == Some("exportRadioChoices")).unwrap().id
    };
    let ctx = egui::Context::default();
    let cancelled = ask(&mut a);
    assert!(a.dialog_host.cancel_by_id(&ctx, cancelled));
    crate::dialogs::host::settle(&mut a, &ctx);
    assert!(!output.exists());

    let stale = ask(&mut a);
    let revision = a.session.rev();
    a.run("text.insert", json!({"text": "Changed after the question opened"})).unwrap();
    assert_ne!(a.session.rev(), revision);
    assert!(a.dialog_host.confirm_by_id(&ctx, stale));
    crate::dialogs::host::settle(&mut a, &ctx);
    assert!(!output.exists(), "approval for an earlier document revision writes nothing");

    let approved = ask(&mut a);
    assert!(a.dialog_host.confirm_by_id(&ctx, approved));
    crate::dialogs::host::settle(&mut a, &ctx);
    assert!(output.is_file());
    assert!(a.session.path.is_none(), "the lossy copy must not become the current document");
    assert!(a.session.doc.has_radio_controls());
    std::fs::remove_dir_all(dir).unwrap();
}

/// Word XML chosen as the export type wins over a Word 2003 XML file already at that path,
/// whose format a save by path alone would keep.
#[test]
fn exporting_word_xml_over_a_word_2003_file_writes_word_xml() {
    let dir = scratch("export_xml");
    let path = dir.join("letter.xml").to_string_lossy().into_owned();
    let mut a = WordApp::new(Session::new(wordcraft_doc::Document::new()), Services::default());
    a.run("text.insert", json!({"text": "Dear reader"})).unwrap();
    a.finish_pick(AfterPick::Export { ext: crate::print_page::EXPORT_WORD_2003.into() }, Some(path.clone())).unwrap();
    assert!(std::fs::read_to_string(&path).unwrap().contains("w:wordDocument"));
    a.finish_pick(AfterPick::Export { ext: "xml".into() }, Some(path.clone())).unwrap();
    let xml = std::fs::read_to_string(&path).unwrap();
    assert!(xml.contains("pkg:package") && !xml.contains("w:wordDocument"), "Word XML, not Word 2003 XML");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A system Save dialog lets the user type a name without `.xml`; Word XML export still
/// writes `<name>.xml` and won't silently replace an existing one.
#[test]
fn exporting_word_xml_to_a_name_without_xml_appends_the_extension() {
    let dir = scratch("export_xml_ext");
    let mut a = WordApp::new(Session::new(wordcraft_doc::Document::new()), Services::default());
    a.run("text.insert", json!({"text": "Dear reader"})).unwrap();
    let bare = dir.join("letter").to_string_lossy().into_owned();
    a.finish_pick(AfterPick::Export { ext: "xml".into() }, Some(bare)).unwrap();
    let xml = std::fs::read_to_string(dir.join("letter.xml")).unwrap();
    assert!(xml.contains("pkg:package"), "Word XML written at letter.xml");
    // A known document extension gives way to .xml; an unknown one stays.
    let docx = dir.join("notes.docx").to_string_lossy().into_owned();
    a.finish_pick(AfterPick::Export { ext: "xml".into() }, Some(docx)).unwrap();
    assert!(dir.join("notes.xml").is_file());
    let v2 = dir.join("notes.v2").to_string_lossy().into_owned();
    a.finish_pick(AfterPick::Export { ext: "xml".into() }, Some(v2)).unwrap();
    assert!(dir.join("notes.v2.xml").is_file());
    // The resulting name already exists: the system dialog never confirmed it, so refuse.
    let bare = dir.join("letter").to_string_lossy().into_owned();
    assert!(a.finish_pick(AfterPick::Export { ext: "xml".into() }, Some(bare)).is_err());
    let _ = std::fs::remove_dir_all(&dir);
}

/// A name that is only a known extension (`.docx`) is a stem for `Path::extension`, which the
/// engine's explicit-format guard reads too: exporting Word XML to it must name a real
/// `.xml` file and write it (a bare `.xml` would be refused, writing nothing).
#[test]
fn exporting_word_xml_to_a_dotfile_name_writes_the_file() {
    let dir = scratch("export_xml_dotfile");
    let mut a = WordApp::new(Session::new(wordcraft_doc::Document::new()), Services::default());
    a.run("text.insert", json!({"text": "Dear reader"})).unwrap();
    for format in ["xml", crate::print_page::EXPORT_WORD_2003] {
        let typed = dir.join(".docx").to_string_lossy().into_owned();
        a.finish_pick(AfterPick::Export { ext: format.into() }, Some(typed)).unwrap();
        let written = dir.join(".docx.xml");
        assert!(std::fs::read_to_string(&written).unwrap().contains(if format == "xml" { "pkg:package" } else { "w:wordDocument" }));
        let _ = std::fs::remove_file(&written);
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// #1445: "Save changes?" → Save on a new document while another file dialog is still open:
/// nothing can be asked, so nothing happens, and the status bar says why.
#[test]
fn save_changes_while_a_file_dialog_is_open_says_so() {
    let (mut a, files) = async_app();
    typed(&mut a);
    a.open_dialog();
    assert_eq!(files.requests().len(), 1);
    a.run("file.close", json!({})).unwrap();
    let r = a.run("ui.saveChanges", json!({"answer": "save"})).unwrap();
    assert_eq!(r["done"], false);
    assert!(!a.quit_requested);
    assert!(a.session.dirty && body_text(&a).contains(UNSAVED));
    assert_eq!(files.requests().len(), 1, "nothing more was asked");
    let msg = status_text(&a);
    assert!(msg.contains("file dialog is already open"), "the status bar says why: {msg:?}");
}

/// "Save changes?" → Save on a new document: the held-back Close runs only once the later
/// Save As has actually saved; a cancelled Save As cancels it.
#[test]
fn save_changes_waits_for_the_save_as_answer() {
    let dir = scratch("prompt");
    let path = dir.join("novel.docx");
    let (mut a, files) = async_app();
    typed(&mut a);
    a.run("file.close", json!({})).unwrap();
    a.run("ui.saveChanges", json!({"answer": "save"})).unwrap();
    answer(&files, None);
    a.poll_file_dialog();
    assert!(body_text(&a).contains(UNSAVED), "cancelled Save As keeps the document");
    assert!(a.session.dirty);

    a.run("file.close", json!({})).unwrap();
    let r = a.run("ui.saveChanges", json!({"answer": "save"})).unwrap();
    assert_eq!(r["pending"], "saveAs");
    a.poll_file_dialog();
    assert!(a.has_document(), "nothing closes before the save");
    answer(&files, Some(&path.to_string_lossy()));
    a.poll_file_dialog();
    assert!(!a.has_document(), "closed once saved");
    assert!(saved_text(&path).contains(UNSAVED));
    let _ = std::fs::remove_dir_all(&dir);
}

/// Desktop (#240 on #94): Use an Existing List… asks the file service for a recipient list and,
/// once the answer arrives, loads it as the mail-merge recipients, not as a document.
#[test]
fn a_recipient_list_picked_later_loads_recipients() {
    let dir = scratch("recipients");
    let csv = dir.join("people.csv");
    std::fs::write(&csv, "First Name,City\nAda,London\nAlan,Wilmslow\n").unwrap();
    let (mut a, files) = async_app();
    typed(&mut a);
    a.run("ui.openRecipientList", json!({})).unwrap();
    assert_eq!(request(&files, 0).purpose, "recipients");
    assert!(a.file_dialog_open());
    answer(&files, Some(&csv.to_string_lossy()));
    a.poll_file_dialog().unwrap().unwrap();
    assert_eq!(a.session.merge.headers, vec!["First Name", "City"]);
    assert_eq!(a.session.merge.rows.len(), 2);
    assert!(body_text(&a).contains(UNSAVED), "the document stays open");
    // Cancelling loads nothing.
    a.run("ui.openRecipientList", json!({})).unwrap();
    answer(&files, None);
    assert_eq!(a.poll_file_dialog().unwrap().unwrap(), json!({"cancelled": true}));
    assert_eq!(a.session.merge.rows.len(), 2);
    let _ = std::fs::remove_dir_all(&dir);
}

/// #2640 (desktop): Manage Sources › Import… hands the picked Word bibliography file
/// (`Sources.xml`, `b:Sources`) to `references.sources`, and the status says how many
/// sources joined the document. Cancelling imports nothing, and importing the same file
/// twice adds nothing the second time.
#[test]
fn an_imported_sources_file_adds_its_sources() {
    let dir = scratch("sources");
    let xml = dir.join("Sources.xml");
    std::fs::write(
        &xml,
        r#"<b:Sources xmlns:b="http://schemas.openxmlformats.org/officeDocument/2006/bibliography">
  <b:Source><b:Tag>Riv21</b:Tag><b:SourceType>Book</b:SourceType><b:Title>Shared Spaces</b:Title><b:Year>2021</b:Year></b:Source>
</b:Sources>"#,
    )
    .unwrap();
    let (mut a, _) = async_app();
    a.finish_pick(AfterPick::Sources, Some(xml.to_string_lossy().to_string())).unwrap();
    assert_eq!(a.session.doc.sources.len(), 1);
    assert_eq!(a.session.doc.sources[0].tag, "Riv21");
    assert!(status_text(&a).contains("Imported 1 source"), "{}", status_text(&a));
    assert_eq!(a.finish_pick(AfterPick::Sources, None).unwrap(), json!({"cancelled": true}));
    a.finish_pick(AfterPick::Sources, Some(xml.to_string_lossy().to_string())).unwrap();
    assert_eq!(a.session.doc.sources.len(), 1, "the tag is already here");
    assert_eq!(status_text(&a), "No new sources in that file");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A workbook with several sheets (#334) shows Select Table; its answer loads that sheet.
#[test]
fn a_workbook_with_several_sheets_asks_which_one() {
    use egui_kittest::kittest::Queryable;

    let dir = scratch("workbook");
    let book = dir.join("people.ods");
    let table = |name: &str, cells: &[&str]| {
        let cells: String = cells
            .iter()
            .map(|c| {
                format!(r#"<table:table-row><table:table-cell office:value-type="string"><text:p>{c}</text:p></table:table-cell></table:table-row>"#)
            })
            .collect();
        format!(r#"<table:table table:name="{name}">{cells}</table:table>"#)
    };
    let content = format!(
        r#"<office:document-content xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:table="urn:oasis:names:tc:opendocument:xmlns:table:1.0" xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0"><office:body><office:spreadsheet>{}{}</office:spreadsheet></office:body></office:document-content>"#,
        table("Notes", &["n"]),
        table("Guests", &["Name", "Ada", "Alan"])
    );
    let mut z = craft_zip::Writer::new();
    z.add("mimetype", b"application/vnd.oasis.opendocument.spreadsheet", craft_zip::Compression::Stored).unwrap();
    z.add("content.xml", content.as_bytes(), craft_zip::Compression::Deflated).unwrap();
    std::fs::write(&book, z.finish().unwrap()).unwrap();
    let (mut a, files) = async_app();
    a.run("ui.openRecipientList", json!({})).unwrap();
    answer(&files, Some(&book.to_string_lossy()));
    a.poll_file_dialog().unwrap().unwrap();
    let open = a.dialog_host.open_dialogs();
    let select = open.iter().find(|d| d.key.as_deref() == Some("selectTable")).expect("Select Table expected");
    let fields = select.fields.as_ref().expect("Select Table lists its values");
    assert_eq!(fields["sheets"], json!(["Notes", "Guests"]));
    assert_eq!(fields["headers"], json!(true));
    assert!(a.session.merge.headers.is_empty(), "nothing loads before a sheet is chosen");
    let mut h = crate::test_harness::builder().with_size(egui::vec2(1000.0, 750.0)).build_eframe(|_| a);
    h.run_steps(4);
    h.get_by_label("Guests").click();
    h.run_steps(4);
    h.get_by_label("OK").click();
    h.run_steps(4);
    let a = h.state();
    assert!(a.dialog_host.open_dialogs().is_empty(), "choosing a worksheet closes Select Table");
    assert_eq!(a.session.merge.headers, vec!["Name"]);
    assert_eq!(a.session.merge.rows.len(), 2);
    let _ = std::fs::remove_dir_all(&dir);
}

/// The bundled face `file` of family `original` renamed `family` (as long as `original`), so it
/// is a font the database doesn't have.
fn renamed_font(file: &str, original: &str, family: &str) -> Vec<u8> {
    assert_eq!(family.len(), original.len());
    let mut data = std::fs::read(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/fonts").join(file)).unwrap();
    let utf16 = |s: &str| s.encode_utf16().flat_map(u16::to_be_bytes).collect::<Vec<u8>>();
    for (from, to) in [(utf16(original), utf16(family)), (original.as_bytes().to_vec(), family.as_bytes().to_vec())] {
        let mut i = 0;
        while let Some(at) = data.get(i..).and_then(|d| d.windows(from.len()).position(|w| w == from)) {
            data[i + at..i + at + to.len()].copy_from_slice(&to);
            i += at + to.len();
        }
    }
    data
}

fn font_families(a: &mut WordApp) -> Vec<String> {
    let list = a.run("font.list", json!({"all": true})).unwrap();
    list["families"].as_array().unwrap().iter().filter_map(|f| f.as_str().map(str::to_string)).collect()
}

/// #1789: Add Font asks for several files, and every one picked is added; an unreadable file
/// is reported and the rest still go in.
#[test]
fn add_font_imports_every_selected_file() {
    const ALPHA: &str = "Mfpick Alpha 1";
    const BRAVO: &str = "Mfpick Bravo 2";
    let dir = scratch("fonts");
    let alpha = dir.join("MfpickAlpha1-Regular.ttf");
    let junk = dir.join("Junk.ttf");
    let bravo = dir.join("MfpickBravo2-Regular.ttf");
    std::fs::write(&alpha, renamed_font("JetBrainsMono-Regular.ttf", "JetBrains Mono", ALPHA)).unwrap();
    std::fs::write(&junk, b"this is not a font").unwrap();
    std::fs::write(&bravo, renamed_font("JetBrainsMono-Regular.ttf", "JetBrains Mono", BRAVO)).unwrap();

    let (mut a, files) = async_app();
    let refreshes = std::rc::Rc::new(std::cell::Cell::new(0));
    let seen = refreshes.clone();
    a.services.refresh_user_fonts = Some(Box::new(move || seen.set(seen.get() + 1)));
    a.pick_font();
    assert_eq!(request(&files, 0).kind, PickKind::OpenMany, "Add Font is multi-select");
    let paths: Vec<String> = [&alpha, &junk, &bravo].iter().map(|p| p.to_string_lossy().into_owned()).collect();
    answer_all(&files, &paths.iter().map(String::as_str).collect::<Vec<_>>());
    let r = a.poll_file_dialog().unwrap().unwrap();
    assert_eq!(r["added"], 2);
    assert_eq!(r["failed"].as_array().map(Vec::len), Some(1));
    let families = font_families(&mut a);
    assert!(families.iter().any(|f| f == ALPHA) && families.iter().any(|f| f == BRAVO), "both valid fonts were added");
    assert_eq!(status_text(&a), "Added 2 fonts; 1 couldn't be read: Junk.ttf");
    for f in [ALPHA, BRAVO] {
        a.run("font.remove", json!({"family": f})).unwrap();
    }
    assert_eq!(refreshes.get(), 0, "memory-only imports and removals never refresh a persistent catalog");
    let _ = std::fs::remove_dir_all(&dir);
}

/// The browser's picker answers with bytes, not paths: Open reads them as the document and Add
/// Font hands each font's data on.
#[test]
fn picked_contents_open_and_add_without_a_path() {
    let (mut a, files) = async_app();
    a.open_dialog();
    files.answer(Picked::Contents(vec![("web.txt".into(), b"Web hello".to_vec())]));
    a.poll_file_dialog().unwrap().unwrap();
    assert!(body_text(&a).contains("Web hello"), "the document came from the bytes");
    a.pick_font();
    files.answer(Picked::Contents(vec![("Junk.ttf".into(), b"not a font".to_vec())]));
    assert!(a.poll_file_dialog().unwrap().is_err(), "the font's data was read, and refused");
}

/// Only Add Font is multi-select; a cancelled pick adds nothing.
#[test]
fn only_add_font_asks_for_several_files() {
    let (mut a, files) = async_app();
    a.open_dialog();
    assert_eq!(request(&files, 0).kind, PickKind::Open);
    answer(&files, None);
    a.poll_file_dialog();
    a.pick_picture();
    assert_eq!(request(&files, 1).kind, PickKind::Open);
    answer(&files, None);
    a.poll_file_dialog();
    a.pick_font();
    let r = request(&files, 2);
    assert_eq!((r.kind, r.purpose.as_str()), (PickKind::OpenMany, "font"));
    answer_all(&files, &[]);
    assert_eq!(a.poll_file_dialog().unwrap().unwrap(), json!({"cancelled": true}));
    assert!(!a.file_dialog_open());
}

/// A hostile selection is bounded: only the first MAX_FONTS_PER_PICK are tried.
#[test]
fn a_huge_font_selection_is_capped() {
    let (mut a, _) = async_app();
    let fonts: Vec<(String, Value)> =
        (0..MAX_FONTS_PER_PICK + 50).map(|i| format!("/nonexistent/f{i}.ttf")).map(|p| (p.clone(), json!({"path": p}))).collect();
    let r = a.add_fonts(fonts).unwrap();
    assert_eq!(r["added"], 0);
    assert_eq!(r["failed"].as_array().map(Vec::len), Some(MAX_FONTS_PER_PICK));
    assert_eq!(r["skipped"], 50);
    assert_eq!(status_text(&a), "Added 0 fonts; 2000 couldn't be read: f0.ttf, f1.ttf, f2.ttf and 1997 more; 50 skipped (limit 2000)");
}

/// Past three failures the status line names three and counts the rest.
#[test]
fn many_failed_fonts_end_with_a_count() {
    let (mut a, _) = async_app();
    let fonts: Vec<(String, Value)> = (0..5).map(|i| format!("/nonexistent/f{i}.ttf")).map(|p| (p.clone(), json!({"path": p}))).collect();
    a.add_fonts(fonts).unwrap();
    assert_eq!(status_text(&a), "Added 0 fonts; 5 couldn't be read: f0.ttf, f1.ttf, f2.ttf and 2 more");
}

/// #6721: the default local file location is the fallback for document Open and for saving or
/// exporting an unsaved document. A remembered folder can take priority. Pictures, saved
/// documents' Save As requests, and unusable default locations keep their existing behavior.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn open_and_save_as_start_in_the_default_local_file_location() {
    let dir = scratch("default-location");
    let own = dir.join("Letters");
    std::fs::create_dir_all(&own).unwrap();
    let want = Some(own.as_path());
    let (mut a, files) = async_app();
    let asked = || files.requests().last().cloned().unwrap();
    let finish = |a: &mut WordApp| {
        answer(&files, None);
        a.poll_file_dialog();
    };

    a.open_dialog();
    assert_eq!(asked().default_directory, None, "no folder set: the system's choice");
    finish(&mut a);

    a.run("file.options", json!({"defaultFileLocation": own.to_string_lossy()})).unwrap();
    a.open_dialog();
    assert_eq!(asked().directory, None, "a remembered folder can still take priority");
    assert_eq!(asked().default_directory.as_deref(), want);
    finish(&mut a);

    typed(&mut a);
    a.save_as_dialog();
    assert_eq!(asked().default_directory.as_deref(), want, "a new document saves there");
    finish(&mut a);
    a.export_dialog("pdf");
    assert_eq!(asked().default_directory.as_deref(), want, "so does Export");
    finish(&mut a);

    a.print_pdf_dialog();
    assert_eq!(asked().default_directory.as_deref(), want, "so does Save these pages as PDF");
    finish(&mut a);

    a.fallback_chooser = true;
    a.open_dialog();
    assert!(asked().fallback);
    assert_eq!(asked().default_directory.as_deref(), want, "the fallback chooser starts there too");
    finish(&mut a);

    a.pick_picture();
    assert_eq!(asked().default_directory, None, "pictures are not documents");
    finish(&mut a);

    a.session.path = Some(dir.join("saved.docx"));
    a.save_as_dialog();
    assert_eq!(asked().directory.as_deref(), Some(dir.as_path()), "a saved document starts in its own folder");
    assert_eq!(asked().default_directory, None);
    finish(&mut a);
    a.session.path = None;

    a.session.prefs.default_file_location = Some(r"\\host\share\docs".into());
    a.open_dialog();
    assert_eq!(asked().default_directory, None, "a network folder is never offered");
    finish(&mut a);

    a.session.prefs.default_file_location = Some(own.to_string_lossy().into_owned());
    std::fs::remove_dir_all(&own).unwrap();
    a.open_dialog();
    assert_eq!(asked().default_directory, None, "a folder that is gone is skipped");
    finish(&mut a);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn pdf_export_choosers_start_beside_the_open_document() {
    let dir = scratch("pdf-export-location");
    let project = dir.join("Project");
    std::fs::create_dir_all(&project).unwrap();
    let (mut app, files) = async_app();
    app.session.path = Some(project.join("Report.docx"));

    app.export_dialog("pdf");
    let native = request(&files, 0);
    assert_eq!(native.directory.as_deref(), Some(project.as_path()));
    assert_eq!(native.file_name.as_deref(), Some("Report.pdf"));

    app.run("ui.fileBrowser", json!({"purpose": "export"})).unwrap();
    let built_in = request(&files, 1);
    assert!(built_in.fallback);
    assert_eq!(built_in.directory, native.directory);
    assert_eq!(built_in.file_name, native.file_name);

    let _ = std::fs::remove_dir_all(dir);
}

/// The choice of the starting folder, on its own: what a request becomes with a default folder.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn the_default_folder_fills_only_what_names_no_folder() {
    let dir = scratch("default-request");
    let f = dir.to_str();
    let open = PickRequest::open("document");
    assert_eq!(with_default_folder(open.clone(), f, true), open.clone().default_directory(&dir), "Open ignores the open file");
    let preset = open.clone().default_directory("starter");
    assert_eq!(with_default_folder(preset.clone(), f, false), preset);
    let explicit = open.directory("elsewhere");
    assert_eq!(with_default_folder(explicit.clone(), f, false), explicit);
    for unrelated in [PickRequest::open("recipients"), PickRequest::open_many("font"), PickRequest::save("template")] {
        assert_eq!(with_default_folder(unrelated.clone(), f, false), unrelated);
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// The saved folder is checked again at use: only a full local path to a folder that exists.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_saved_default_folder_is_used_only_while_it_is_usable() {
    let dir = scratch("usable-default");
    let own = dir.to_string_lossy().into_owned();
    assert_eq!(usable_default_location(Some(&own)), Some(dir.clone()));
    assert_eq!(usable_default_location(Some(&format!("  {own}  "))), Some(dir.clone()), "trimmed");
    let junk = [
        None,
        Some(""),
        Some("   "),
        Some("relative/folder"),
        Some(r"\\host\share"),
        Some("//host/share"),
        Some("/no/such/folder/6721"),
        Some("bad\u{0}path"),
    ];
    for saved in junk {
        assert_eq!(usable_default_location(saved), None, "{saved:?}");
    }
    let file = dir.join("note.txt");
    std::fs::write(&file, "x").unwrap();
    assert_eq!(usable_default_location(Some(&file.to_string_lossy())), None, "a file is not a folder");
    assert_eq!(usable_default_location(Some(&"x".repeat(10_000))), None);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Drawn entries have names and selection state, and choosing one still picks its path (#576, #6790).
#[test]
fn entries_expose_names_selection_and_picking() {
    use craft::browse::places::{FakeDirectories, FolderCache};
    use craft::dialogs::Answer;
    use craft::dialogs::ui::FileChooser;
    use craft::host::{ManualJobs, Wake};
    use craft::ui::dialog::DialogResult;
    use egui::accesskit::Role;
    use egui::vec2;
    use egui_kittest::kittest::{NodeT, Queryable};

    let fake = Arc::new(FakeDirectories::new().folder("/d/Drafts").file("/d/chapter.docx"));
    let jobs = Arc::new(ManualJobs::new());
    let folders = FolderCache::new(fake, jobs.clone(), Wake::none());

    let a = WordApp::new(Session::new(wordcraft_doc::Document::new()), Services::default());
    let mut h = crate::test_harness::builder().with_size(vec2(760.0, 520.0)).build_eframe(|_| a);

    let req = PickRequest::open("document").directory("/d").fallback(true);
    h.state_mut().dialog_host.open(FileChooser::new(req, None, folders));

    let step = |h: &mut egui_kittest::Harness<'_, WordApp>, count: usize| {
        for _ in 0..count {
            jobs.run_all();
            h.step();
        }
    };
    let chooser_fields = |h: &egui_kittest::Harness<'_, WordApp>| {
        h.state()
            .dialog_host
            .open_dialogs()
            .into_iter()
            .find_map(|d| d.fields.filter(|f| f.get("listed").is_some()))
            .expect("FileChooser fields are exposed")
    };

    step(&mut h, 6);
    assert_eq!(chooser_fields(&h)["listed"], json!(true), "folder finished listing");

    // Both entries are exposed with ListItem role and start unselected.
    for name in ["Drafts", "chapter.docx"] {
        assert_eq!(h.get_by_role_and_label(Role::ListItem, name).accesskit_node().is_selected(), Some(false), "{name} starts unselected");
    }

    // Selecting the folder marks Drafts selected, leaves chapter.docx unselected, and leaves the name box empty.
    h.get_by_role_and_label(Role::ListItem, "Drafts").click();
    step(&mut h, 3);
    assert_eq!(h.get_by_role_and_label(Role::ListItem, "Drafts").accesskit_node().is_selected(), Some(true));
    assert_eq!(h.get_by_role_and_label(Role::ListItem, "chapter.docx").accesskit_node().is_selected(), Some(false));
    assert_eq!(chooser_fields(&h)["selection"], json!(["Drafts"]));
    assert_eq!(chooser_fields(&h)["name"], json!(""));

    // Selecting chapter.docx moves selection from Drafts to chapter.docx and fills the File name box.
    h.get_by_role_and_label(Role::ListItem, "chapter.docx").click();
    step(&mut h, 3);
    assert_eq!(h.get_by_role_and_label(Role::ListItem, "Drafts").accesskit_node().is_selected(), Some(false));
    assert_eq!(h.get_by_role_and_label(Role::ListItem, "chapter.docx").accesskit_node().is_selected(), Some(true));
    assert_eq!(chooser_fields(&h)["selection"], json!(["chapter.docx"]));
    assert_eq!(chooser_fields(&h)["name"], json!("chapter.docx"));
    assert_eq!(h.get_by_role_and_label(Role::TextInput, "File name").accesskit_node().value().as_deref(), Some("chapter.docx"));

    // Open button confirms the pick.
    h.get_by_role_and_label(Role::Button, "Open").click();
    step(&mut h, 3);

    let answer = h.state_mut().dialog_host.take::<FileChooser>();
    assert_eq!(answer, Some(DialogResult::Ok(Answer::Paths(vec![PathBuf::from("/d/chapter.docx")]))));
}

/// A Save As opened inside an agent's folders (its request, or a frame playing its input) keeps
/// them for its answer, which arrives on a later frame with nothing in force: a path outside them
/// is refused, one inside is saved.
#[test]
fn a_dialog_an_agent_opened_keeps_its_folders_for_the_answer() {
    use wordcraft_engine::file_access::{AutomationRoots, confine};
    let dir = scratch("agent-dialog");
    let inside = dir.join("agents");
    std::fs::create_dir_all(&inside).unwrap();
    let roots = AutomationRoots::new(Some(&inside), Some(&inside)).unwrap();
    let (mut a, files) = async_app();
    a.run("text.insert", json!({"text": UNSAVED})).unwrap();
    let outside = dir.join("outside.docx");
    confine(roots.as_ref(), || a.save_as_dialog());
    assert!(a.file_dialog_open(), "Save As asks for a file");
    answer(&files, Some(&outside.to_string_lossy()));
    let refused = a.poll_file_dialog().unwrap();
    assert_eq!(refused.unwrap()["saved"], false, "refused outside the agent's folder");
    assert!(!outside.exists());

    let kept = inside.join("kept.docx");
    confine(roots.as_ref(), || a.save_as_dialog());
    answer(&files, Some(&kept.to_string_lossy()));
    assert!(a.poll_file_dialog().unwrap().is_ok());
    assert!(kept.is_file(), "saved inside it");
}

/// #6131: File › Export to DOCX, ODT or RTF writes a copy. It ran a plain Save As, which made
/// the copy the document's file and cleared its unsaved changes, so the next Save updated the
/// copy and the original kept its old text.
#[test]
fn export_writes_a_copy_and_keeps_the_documents_file() {
    let dir = scratch("export-copy");
    for ext in ["docx", "odt", "rtf"] {
        let original = dir.join(format!("a-{ext}.docx"));
        let (mut a, _) = async_app();
        a.run("text.insert", json!({"text": "first"})).unwrap();
        a.run("file.save", json!({"path": original.to_string_lossy()})).unwrap();
        a.run("text.insert", json!({"text": " edited"})).unwrap();
        let copy = dir.join(format!("copy.{ext}"));
        a.finish_pick(AfterPick::Export { ext: ext.into() }, Some(copy.to_string_lossy().into_owned())).unwrap();
        assert_eq!(saved_text(&copy), "first edited", "{ext}: the copy has the edits");
        assert_eq!(a.session.path.as_deref(), Some(original.as_path()), "{ext}: the document keeps its file");
        assert!(a.session.dirty, "{ext}: the document keeps its unsaved changes");
        a.run("file.save", json!({})).unwrap();
        assert_eq!(saved_text(&original), "first edited", "{ext}: Save still writes the original");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// #10291: the format buttons deliver copies through the browser's save service, even when
/// the export has the same format as the open document.
#[test]
fn web_export_buttons_save_copies_and_keep_unsaved_changes() {
    let files = Arc::new(ScriptedFiles::new().in_browser().hosted().saving_suggested().with_file("draft.docx", b"original".to_vec()));
    let mut a = app_over(&files, wordcraft_doc::Document::new());
    typed(&mut a);
    a.session.path = Some("draft.docx".into());
    let core = a.session.doc.core.clone();
    for ext in ["docx", "odt", "rtf", "xml", crate::print_page::EXPORT_WORD_2003, "pdf", "png"] {
        a.export_dialog(ext);
        let request = files.requests().pop().expect("the browser received an export");
        let name = request.file_name.as_deref().unwrap();
        assert!(name.ends_with(&format!(".{}", crate::print_page::export_file_ext(ext))), "{name}");
        assert_ne!(name, "draft.docx");
        assert!(!request.save_as, "{ext}: a copy is never Save As");
        let bytes = files.file(std::path::Path::new(name)).expect("the save service received the bytes");
        match ext {
            "pdf" => assert!(bytes.starts_with(b"%PDF-")),
            "png" => assert!(bytes.starts_with(b"\x89PNG\r\n\x1a\n")),
            _ => {
                let back = wordcraft_engine::io::open_bytes(name, &bytes).unwrap();
                assert_eq!(back.plain_text(wordcraft_doc::StoryRef::Body), UNSAVED, "{ext}: the copy has the text");
            }
        }
        a.settle_saves();
        assert!(a.session.dirty, "{ext}: the document keeps its unsaved changes");
        assert_eq!(a.session.path.as_deref(), Some(std::path::Path::new("draft.docx")), "{ext}: the original path is kept");
        assert_eq!(a.session.doc.core, core, "{ext}: the document's save stamps are untouched");
    }
    assert_eq!(files.file(std::path::Path::new("draft.docx")).as_deref(), Some(b"original".as_slice()));
}

/// An embedded object holding the workbook stored at `part` (#8823).
fn embedded_workbook(part: &str) -> wordcraft_doc::InlineObject {
    use wordcraft_doc::graphic::{Embedded, EmbeddedRef};
    let ole = Embedded {
        xml: "<w:object/>".into(),
        refs: vec![EmbeddedRef {
            id: "rId2".into(),
            kind: "http://schemas.openxmlformats.org/officeDocument/2006/relationships/package".into(),
            target: part.into(),
            external: false,
        }],
    };
    wordcraft_doc::InlineObject::Image {
        media: String::new(),
        w: 72.0,
        h: 36.0,
        alt: String::new(),
        float: Default::default(),
        crop: [0.0; 4],
        fx: Default::default(),
        ole: Some(Arc::new(ole)),
    }
}

/// A document whose first paragraph holds one embedded workbook per `(part, bytes)`, in order.
fn with_embedded_workbooks(workbooks: &[(&str, &[u8])]) -> wordcraft_doc::Document {
    let mut d = wordcraft_doc::Document::new();
    for (i, (part, bytes)) in workbooks.iter().enumerate() {
        d.passthrough.insert((*part).into(), Arc::new(bytes.to_vec()));
        let at = wordcraft_doc::Pos { off: i * wordcraft_doc::para::OBJ.len_utf8(), ..wordcraft_doc::Pos::body(0, 0) };
        d.insert_object(&at, embedded_workbook(part), &Default::default()).unwrap();
    }
    d
}

/// Select the `n`th object of the first paragraph.
fn select_object(a: &mut WordApp, n: usize) {
    let len = wordcraft_doc::para::OBJ.len_utf8();
    let anchor = wordcraft_doc::Pos { off: n * len, ..wordcraft_doc::Pos::body(0, 0) };
    let focus = wordcraft_doc::Pos { off: (n + 1) * len, ..anchor.clone() };
    a.session.set_selection(wordcraft_engine::Selection { anchor, focus });
}

/// #8823: Save Embedded File As offers the file's own name and writes the bytes the document
/// holds to the path picked; the document itself is untouched.
#[test]
fn save_embedded_file_offers_its_name_and_writes_its_bytes() {
    let workbook = b"PK\x03\x04 stand-in workbook";
    let files = Arc::new(ScriptedFiles::held());
    let mut a = app_over(&files, with_embedded_workbooks(&[("word/embeddings/oleObject1.xlsx", workbook)]));
    select_object(&mut a, 0);

    a.run("object.saveEmbedded", json!({})).unwrap();
    let asked = request(&files, 0);
    assert_eq!(asked.kind, PickKind::Save);
    assert_eq!(asked.file_name.as_deref(), Some("oleObject1.xlsx"));
    let dir = scratch("save-embedded");
    let path = dir.join("Budget.xlsx");
    answer(&files, Some(&path.to_string_lossy()));
    a.poll_file_dialog().unwrap().unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), workbook);
    assert!(!a.session.dirty);
    std::fs::remove_dir_all(dir).ok();
}

/// #8823 review: Save Embedded File As never writes over the open document's own file, even when
/// the dialog's answer spells its path another way; another file still saves.
#[test]
fn an_embedded_file_is_never_saved_over_the_open_document() {
    let files = Arc::new(ScriptedFiles::held());
    let mut a = app_over(&files, with_embedded_workbooks(&[("word/embeddings/oleObject1.xlsx", b"workbook")]));
    let dir = scratch("embedded-over-document");
    let document = dir.join("Report.docx");
    std::fs::write(&document, b"the document").unwrap();
    a.session.path = Some(document.clone());
    select_object(&mut a, 0);

    a.run("object.saveEmbedded", json!({})).unwrap();
    // `sub/..`, not `.`: path comparison ignores `.`, so only a spelling like this one reaches the
    // check by file identity, on every system CI runs.
    std::fs::create_dir(dir.join("sub")).unwrap();
    answer(&files, Some(&dir.join("sub").join("..").join("Report.docx").to_string_lossy()));
    assert!(a.poll_file_dialog().unwrap().is_err(), "the open document is refused");
    assert_eq!(std::fs::read(&document).unwrap(), b"the document");

    a.run("object.saveEmbedded", json!({})).unwrap();
    let other = dir.join("Budget.xlsx");
    answer(&files, Some(&other.to_string_lossy()));
    a.poll_file_dialog().unwrap().unwrap();
    assert_eq!(std::fs::read(&other).unwrap(), b"workbook");
    std::fs::remove_dir_all(dir).ok();
}

/// #8823: the file saved is the one the dialog was opened for, even if another embedded object is
/// selected while the dialog is open.
#[test]
fn save_embedded_file_saves_the_object_the_dialog_was_opened_for() {
    let (first, second) = (b"first workbook".as_slice(), b"second workbook".as_slice());
    let files = Arc::new(ScriptedFiles::held());
    let doc = with_embedded_workbooks(&[("word/embeddings/oleObject1.xlsx", first), ("word/embeddings/oleObject2.xlsx", second)]);
    let mut a = app_over(&files, doc);
    select_object(&mut a, 0);
    a.run("object.saveEmbedded", json!({})).unwrap();
    select_object(&mut a, 1);

    let dir = scratch("save-embedded-moved");
    let path = dir.join("First.xlsx");
    answer(&files, Some(&path.to_string_lossy()));
    a.poll_file_dialog().unwrap().unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), first);
    std::fs::remove_dir_all(dir).ok();
}

/// #8823: Save As from the double-click question saves the object the question was asked about,
/// even if another embedded object is selected while it is open.
#[test]
fn the_embedded_file_question_saves_the_object_it_asked_about() {
    let (first, second) = (b"first workbook".as_slice(), b"second workbook".as_slice());
    let files = Arc::new(ScriptedFiles::held());
    let doc = with_embedded_workbooks(&[("word/embeddings/oleObject1.xlsx", first), ("word/embeddings/oleObject2.xlsx", second)]);
    let mut a = app_over(&files, doc);
    let ctx = crate::test_harness::context();
    a.ctx = Some(ctx.clone());
    select_object(&mut a, 0);
    let asked = a.run("ui.embeddedFile", json!({})).unwrap();
    assert_eq!(asked["name"], "oleObject1.xlsx");
    select_object(&mut a, 1);

    a.run("ui.embeddedFile", json!({"answer": "saveAs"})).unwrap();
    crate::dialogs::host::settle(&mut a, &ctx);
    assert_eq!(request(&files, 0).file_name.as_deref(), Some("oleObject1.xlsx"));
    let dir = scratch("embedded-question");
    let path = dir.join("First.xlsx");
    answer(&files, Some(&path.to_string_lossy()));
    a.poll_file_dialog().unwrap().unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), first);
    std::fs::remove_dir_all(dir).ok();
}

/// #8823: a program (or any file that isn't a document) an object holds is never handed to an app
/// chooser: the question offers only Save As, and Open With is refused.
#[test]
fn an_embedded_program_is_only_saved() {
    let files = Arc::new(ScriptedFiles::held());
    let mut a = app_over(&files, with_embedded_workbooks(&[("word/embeddings/setup.exe", b"MZ")]));
    let ctx = crate::test_harness::context();
    a.ctx = Some(ctx.clone());
    select_object(&mut a, 0);
    assert!(a.run("ui.openEmbeddedWith", json!({})).is_err());
    let asked = a.run("ui.embeddedFile", json!({})).unwrap();
    assert_eq!(asked["openWith"], false);
    assert!(a.run("ui.embeddedFile", json!({"answer": "openWith"})).is_err());
    assert!(a.open_with.is_empty(), "no chooser was started");
    a.run("ui.embeddedFile", json!({"answer": "cancel"})).unwrap();
}

/// #8823 review: Open With writes a copy, so an agent confined to its folders can't use it to write
/// to the temp folder outside them. (Elsewhere Open With is refused for every file.)
#[cfg(any(target_os = "linux", windows))]
#[test]
fn an_agent_can_open_an_embedded_file_only_inside_its_folders() {
    use wordcraft_engine::file_access::{AutomationRoots, confine};
    let dir = scratch("agent-open-with");
    let roots = AutomationRoots::new(Some(&dir), Some(&dir)).unwrap();
    let files = Arc::new(ScriptedFiles::held());
    let mut a = app_over(&files, with_embedded_workbooks(&[("word/embeddings/oleObject1.xlsx", &crate::open_with::tests::package("xlsx", &[]))]));
    select_object(&mut a, 0);
    let refused = confine(roots.as_ref(), || a.run("ui.openEmbeddedWith", json!({})));
    let why = refused.expect_err("the temp folder is outside the agent's folders").to_string();
    assert!(why.contains("write root"), "refused by the agent's folders: {why}");
    assert!(a.open_with.is_empty(), "no copy was handed to a chooser");
    std::fs::remove_dir_all(dir).ok();
}

/// #8823 review: an agent answering the embedded-file question with Open With learns in that
/// request's result that its folders don't allow it, and no copy is made later either; the
/// question says Open With isn't offered to it and stays open for another answer.
#[cfg(any(target_os = "linux", windows))]
#[test]
fn an_agent_answering_open_with_is_refused_in_the_result() {
    use wordcraft_engine::file_access::{AutomationRoots, confine};
    let dir = scratch("agent-answer-open-with");
    let roots = AutomationRoots::new(Some(&dir), Some(&dir)).unwrap();
    let files = Arc::new(ScriptedFiles::held());
    let mut a = app_over(&files, with_embedded_workbooks(&[("word/embeddings/oleObject1.xlsx", &crate::open_with::tests::package("xlsx", &[]))]));
    select_object(&mut a, 0);
    let ctx = crate::test_harness::context();
    a.ctx = Some(ctx.clone());
    let asked = confine(roots.as_ref(), || a.run("ui.embeddedFile", json!({}))).unwrap();
    assert_eq!(asked["openWith"], false, "Open With isn't offered to this agent");
    let answered = confine(roots.as_ref(), || a.run("ui.embeddedFile", json!({"answer": "openWith"})));
    let why = answered.expect_err("refused in the result").to_string();
    assert!(why.contains("write root"), "{why}");
    crate::dialogs::host::settle(&mut a, &ctx);
    assert!(a.open_with.is_empty(), "no copy was handed to a chooser");
    assert!(crate::dialogs::prompts::pending_embedded_file(&a).is_some(), "the question is still open");
    std::fs::remove_dir_all(dir).ok();
}

/// #8823 review: each chooser reports to the window that started it, even while another
/// window is shown or another chooser is still open.
#[test]
fn each_chooser_reports_to_the_window_that_started_it() {
    let files = Arc::new(ScriptedFiles::held());
    let mut a = app_over(&files, with_embedded_workbooks(&[("word/embeddings/oleObject1.xlsx", b"workbook")]));
    let (first_tx, first) = std::sync::mpsc::channel();
    let (second_tx, second) = std::sync::mpsc::channel::<Result<(), String>>();
    a.open_with.push(first);
    a.open_with.push(second);
    // Window B is drawn when the first chooser fails: B says nothing about it.
    let mut b = crate::window_ui::WindowUi::new(a.session.document_id());
    a.swap_window(&mut b);
    first_tx.send(Err("no portal".into())).unwrap();
    a.poll_open_with();
    assert!(a.status.as_ref().is_none_or(|s| !s.text.contains("no portal")), "B doesn't report A's chooser");
    // Back in window A: it reports the failure and keeps waiting on the second chooser.
    a.swap_window(&mut b);
    a.poll_open_with();
    assert!(a.status.as_ref().is_some_and(|s| s.text.contains("no portal")), "A reports its chooser's failure");
    assert_eq!(a.open_with.len(), 1, "the second chooser is still open");
    drop(second_tx);
    a.poll_open_with();
    assert!(a.open_with.is_empty(), "a finished chooser is forgotten");
}

/// #8823 review: choosers that fail before the window next looks are all reported, not only the last.
#[test]
fn choosers_that_fail_together_are_all_reported() {
    let files = Arc::new(ScriptedFiles::held());
    let mut a = app_over(&files, with_embedded_workbooks(&[("word/embeddings/oleObject1.xlsx", b"workbook")]));
    for error in ["first failure", "second failure"] {
        let (tx, rx) = std::sync::mpsc::channel();
        tx.send(Err(error.to_string())).unwrap();
        a.open_with.push(rx);
    }
    a.poll_open_with();
    let shown = a.status.as_ref().map(|s| s.text.clone()).unwrap_or_default();
    assert!(shown.contains("first failure") && shown.contains("second failure"), "{shown}");
}

/// #8823 review: a save request handled later (by a window that draws after the request was made)
/// saves the object it was made for, or nothing: never an object selected since.
#[test]
fn a_late_save_request_never_offers_another_objects_file() {
    let files = Arc::new(ScriptedFiles::held());
    let doc = with_embedded_workbooks(&[("word/embeddings/oleObject1.xlsx", b"first"), ("word/embeddings/oleObject2.xlsx", b"second")]);
    let mut a = app_over(&files, doc);
    select_object(&mut a, 0);
    let first = wordcraft_engine::cmd::objects::embedded_file(&a.session).unwrap().part;
    let late = json!({"open": "saveEmbedded", "part": first});
    select_object(&mut a, 1);
    a.handle_request(&late);
    assert!(!a.file_dialog_open(), "no dialog for the object selected since");
    assert!(a.status.as_ref().is_some_and(|s| s.text.contains("selection changed")));
    select_object(&mut a, 0);
    a.handle_request(&late);
    assert_eq!(request(&files, 0).file_name.as_deref(), Some("oleObject1.xlsx"));
}

/// #8823 review: in the browser, Save As downloads the embedded file under its own name, and the
/// document keeps its file and saved state.
#[test]
fn in_the_browser_an_embedded_file_is_downloaded() {
    // The scripted host keeps a save's bytes when it is answered `Saved`, under that name.
    let files = Arc::new(ScriptedFiles::answering([Picked::Saved { path: PathBuf::from("oleObject1.xlsx"), file_type: None }]).in_browser());
    let mut a = app_over(&files, with_embedded_workbooks(&[("word/embeddings/oleObject1.xlsx", b"workbook")]));
    a.session.path = Some("report.docx".into());
    select_object(&mut a, 0);
    let dirty = a.session.dirty;
    a.run("ui.embeddedFile", json!({})).unwrap();
    let ctx = crate::test_harness::context();
    a.ctx = Some(ctx.clone());
    a.run("ui.embeddedFile", json!({"answer": "saveAs"})).unwrap();
    crate::dialogs::host::settle(&mut a, &ctx);
    assert_eq!(files.file(std::path::Path::new("oleObject1.xlsx")).as_deref(), Some(b"workbook".as_slice()));
    let req = request(&files, 0);
    assert!(!req.save_as, "a download, not the document's new file");
    a.settle_saves();
    assert_eq!(a.session.path.as_deref(), Some(std::path::Path::new("report.docx")), "the document keeps its file");
    assert_eq!(a.session.dirty, dirty);
}

/// #8823 review: a host page takes a copy sent under the document's own name as a Save of the
/// document, so an embedded file named like the document goes out under another name.
#[test]
fn in_the_browser_an_embedded_file_never_goes_out_under_the_documents_name() {
    let files = Arc::new(ScriptedFiles::answering([Picked::Downloaded("ignored".into())]).in_browser());
    let mut a = app_over(&files, with_embedded_workbooks(&[("word/embeddings/Report.docx", b"inner")]));
    a.session.path = Some("report.DOCX".into());
    select_object(&mut a, 0);
    a.run("ui.embeddedFile", json!({})).unwrap();
    let ctx = crate::test_harness::context();
    a.ctx = Some(ctx.clone());
    a.run("ui.embeddedFile", json!({"answer": "saveAs"})).unwrap();
    crate::dialogs::host::settle(&mut a, &ctx);
    let sent = request(&files, 0).file_name.unwrap_or_default();
    assert!(!sent.eq_ignore_ascii_case("report.docx"), "sent as {sent}");
    assert!(sent.ends_with(".docx"), "keeps its type: {sent}");
}

/// #8823 review: in the browser, an embedded file's download that finishes while Close waits on
/// the document's own save neither asks Save Changes again nor holds up the Close.
#[test]
fn in_the_browser_an_embedded_download_never_holds_up_closing_the_document() {
    let files = Arc::new(ScriptedFiles::held().in_browser());
    let mut a = app_over(&files, with_embedded_workbooks(&[("word/embeddings/oleObject1.xlsx", b"workbook")]));
    let after_object = wordcraft_doc::Pos::body(0, wordcraft_doc::para::OBJ.len_utf8());
    a.session.set_selection(wordcraft_engine::Selection { anchor: after_object.clone(), focus: after_object });
    a.run("text.insert", json!({"text": "Unsaved words."})).unwrap();
    select_object(&mut a, 0);
    a.run("ui.embeddedFile", json!({})).unwrap();
    let ctx = crate::test_harness::context();
    a.ctx = Some(ctx.clone());
    a.run("ui.embeddedFile", json!({"answer": "saveAs"})).unwrap();
    crate::dialogs::host::settle(&mut a, &ctx);
    let download = craft::host::PickId(files.requests().len() as u64);

    a.run("file.close", json!({})).unwrap();
    a.run("ui.saveChanges", json!({"answer": "save"})).unwrap();
    let save = craft::host::PickId(files.requests().len() as u64);
    assert_ne!(download, save);
    assert!(files.answer_to(download, Picked::Downloaded("oleObject1.xlsx".into())));
    a.settle_saves();
    assert!(a.closing.as_ref().is_some_and(|c| c.prompt.is_none()), "Save Changes isn't asked again");
    assert!(a.session.doc.plain_text(wordcraft_doc::StoryRef::Body).contains("Unsaved words."), "the Close still waits on the save");

    assert!(files.answer_to(save, Picked::Saved { path: PathBuf::from("report.docx"), file_type: None }));
    a.settle_saves();
    assert!(a.closing.is_none(), "the Close ran once the document's save finished");
    assert!(!a.session.doc.plain_text(wordcraft_doc::StoryRef::Body).contains("Unsaved words."));
}

/// #6121: a toolbar command has no path. Only the interactive request should ask for one.
#[test]
fn print_to_pdf_asks_for_a_path_and_keeps_the_print_settings() {
    let (mut a, files) = async_app();
    typed(&mut a);
    assert!(a.execute("file.printPdf", json!({})).is_err());
    assert!(files.requests().is_empty());

    a.run("file.printPdf", json!({})).unwrap();
    assert_eq!(request(&files, 0).kind, PickKind::Save);
    answer(&files, None);
    assert_eq!(a.poll_file_dialog().unwrap().unwrap()["cancelled"], true);

    let dir = scratch("toolbar-print-pdf");
    let path = dir.join("sheets.pdf");
    a.print.settings.copies = 2;
    a.run("file.printPdf", json!({})).unwrap();
    a.print.settings.copies = 1;
    answer(&files, Some(path.to_str().unwrap()));
    let result = a.poll_file_dialog().unwrap().unwrap();
    assert_eq!(result["copies"], 2);
    assert!(std::fs::read(&path).unwrap().starts_with(b"%PDF-"));
    assert!(a.session.dirty && a.session.path.is_none());
    let _ = std::fs::remove_dir_all(dir);
}

/// The Print Markup choice at the time the dialog opened is the one the PDF is written with.
#[test]
fn print_to_pdf_keeps_the_print_markup_choice_it_asked_with() {
    let (mut a, files) = async_app();
    a.session.doc.core.created = "2026-01-01T00:00:00Z".into();
    a.run("review.trackChanges", json!({"value": true})).unwrap();
    typed(&mut a);
    let settings = a.print.settings.params();
    let printed = |a: &WordApp, markup: bool| {
        let mut with = settings.clone();
        with["markup"] = json!(markup);
        a.session.print_pdf(&with).unwrap().0
    };
    let (clean, marked) = (printed(&a, false), printed(&a, true));
    assert_ne!(clean, marked, "the tracked change shows only with Print Markup");

    let dir = scratch("toolbar-print-markup");
    for (before, after, expected) in [(false, true, &clean), (true, false, &marked)] {
        let path = dir.join(format!("markup-{before}.pdf"));
        a.run("file.printMarkup", json!({"value": before})).unwrap();
        a.run("file.printPdf", json!({})).unwrap();
        a.run("file.printMarkup", json!({"value": after})).unwrap();
        answer(&files, Some(path.to_str().unwrap()));
        a.poll_file_dialog().unwrap().unwrap();
        assert_eq!(&std::fs::read(&path).unwrap(), expected, "Print Markup {before} when asked, {after} when answered");
    }
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn print_to_pdf_never_prints_a_different_document_after_a_switch() {
    let (mut a, files) = async_app();
    typed(&mut a);
    a.run("file.printPdf", json!({})).unwrap();
    a.session.add_document(wordcraft_doc::Document::from_text("Other document"));
    let dir = scratch("toolbar-print-switched");
    let path = dir.join("existing.pdf");
    std::fs::write(&path, b"keep").unwrap();
    answer(&files, Some(path.to_str().unwrap()));
    assert!(a.poll_file_dialog().unwrap().is_err());
    assert_eq!(std::fs::read(&path).unwrap(), b"keep");
    let _ = std::fs::remove_dir_all(dir);
}

/// Insert › Text from File offers a Word document first, then any file.
#[test]
fn text_from_file_filter_offers_a_word_document_first() {
    let filters = open_filters("textFromFile");
    assert_eq!(filters[0], ("Word document", &["docx"][..]));
    assert_eq!(filters[1], ("All files", &["*"][..]));
}

/// Insert › Text from File asks for a document, and the pick inserts at the
/// selection captured when the picker opened — not where the caret moved to
/// while it was open.
#[test]
fn text_from_file_pick_inserts_at_the_captured_selection() {
    let dir = scratch("text-from-file-pick");
    let src = dir.join("inserted.docx");
    std::fs::write(&src, wordcraft_engine::io::save_bytes("inserted.docx", &wordcraft_doc::Document::from_text("INSERTED")).unwrap()).unwrap();
    let (mut a, shown) = async_app();
    a.run("text.insert", json!({"text": "Hello world"})).unwrap();
    let captured = wordcraft_engine::Selection::caret(wordcraft_doc::Pos::body(0, 5));
    a.session.sel = captured.clone();
    a.pick_text_from_file();
    let asked = request(&shown, 0);
    assert_eq!((asked.kind, asked.purpose.as_str()), (PickKind::Open, "textFromFile"));
    // The caret moves while the picker is open; the insertion must not follow it.
    a.session.sel = wordcraft_engine::Selection::caret(wordcraft_doc::Pos::body(0, 11));
    answer(&shown, Some(&src.to_string_lossy()));
    let r = a.poll_file_dialog().unwrap().unwrap();
    assert_eq!(body_text(&a), "HelloINSERTED world", "inserted at the captured caret, not the moved one");
    assert!(r.get("cancelled").is_none(), "a pick is not a cancel: {r}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Cancelling Insert › Text from File leaves the document and the selection
/// exactly as they were when the picker opened.
#[test]
fn text_from_file_cancel_restores_the_captured_selection() {
    let (mut a, shown) = async_app();
    a.run("text.insert", json!({ "text": "Hello world" })).unwrap();
    let captured = wordcraft_engine::Selection::caret(wordcraft_doc::Pos::body(0, 5));
    a.session.sel = captured.clone();
    a.pick_text_from_file();
    a.session.sel = wordcraft_engine::Selection::caret(wordcraft_doc::Pos::body(0, 11));
    answer(&shown, None);
    assert_eq!(a.poll_file_dialog().unwrap().unwrap(), json!({"cancelled": true}));
    assert_eq!(a.session.sel, captured, "cancel restores the selection");
    assert_eq!(body_text(&a), "Hello world", "cancel changes nothing");
}

/// `finish_pick` for Text from File restores the captured selection on cancel
/// and before inserting on a pick, and drops the pick if the document that
/// asked for it has since been replaced (#4769).
#[test]
fn text_from_file_finish_pick_restores_the_captured_selection() {
    let dir = scratch("text-from-file-finish-pick");
    let src = dir.join("inserted.docx");
    std::fs::write(&src, wordcraft_engine::io::save_bytes("inserted.docx", &wordcraft_doc::Document::from_text("INSERTED")).unwrap()).unwrap();
    let mut a = WordApp::new(Session::new(wordcraft_doc::Document::from_text("Hello world")), Services::default());
    let document = a.session.document_id();
    let captured = wordcraft_engine::Selection::caret(wordcraft_doc::Pos::body(0, 5));
    a.session.sel = wordcraft_engine::Selection::caret(wordcraft_doc::Pos::body(0, 11));
    let r = a
        .finish_pick(AfterPick::TextFromFile { document, sel: captured.clone(), column: None, column_mode: false, member: None, math: None }, None)
        .unwrap();
    assert_eq!(r, json!({"cancelled": true}));
    assert_eq!(a.session.sel, captured, "cancel restores the selection");
    a.session.sel = wordcraft_engine::Selection::caret(wordcraft_doc::Pos::body(0, 11));
    a.finish_pick(
        AfterPick::TextFromFile { document, sel: captured.clone(), column: None, column_mode: false, member: None, math: None },
        Some(src.to_string_lossy().into_owned()),
    )
    .unwrap();
    assert_eq!(body_text(&a), "HelloINSERTED world");
    // A pick for a document that has since been replaced inserts nothing.
    a.run("file.new", json!({})).unwrap();
    let r = a
        .finish_pick(
            AfterPick::TextFromFile { document, sel: captured, column: None, column_mode: false, member: None, math: None },
            Some(src.to_string_lossy().into_owned()),
        )
        .unwrap();
    assert_eq!(r, json!({"cancelled": true}));
    assert_eq!(body_text(&a), "", "a stale pick inserts nothing into the new document");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A script calling `insert.textFromFile` with no path keeps the engine's
/// missing-path error and never opens a picker: only the user's menu launch
/// (through `run`) asks for a file (#8843).
#[test]
fn text_from_file_without_a_path_errors_for_a_script() {
    let (mut a, files) = async_app();
    let error = a.execute("insert.textFromFile", json!({})).unwrap_err();
    assert!(error.contains("`path` (string) is required"), "a script gets the missing-path error: {error}");
    assert!(files.requests().is_empty(), "a script never opens the picker");
    assert!(!a.file_dialog_open(), "no dialog is left open behind a script");
}

/// Finishing a Text from File pick asks for the page's keyboard focus at the
/// next pass, as the Object pick does, so typing after the picker closes
/// reaches the document instead of the Object menu button (#8843 review).
#[test]
fn text_from_file_pick_returns_focus_to_the_page() {
    let dir = scratch("text-from-file-focus");
    let src = dir.join("inserted.docx");
    std::fs::write(&src, wordcraft_engine::io::save_bytes("inserted.docx", &wordcraft_doc::Document::from_text("INSERTED")).unwrap()).unwrap();
    let mut a = WordApp::new(Session::new(wordcraft_doc::Document::from_text("Hello world")), Services::default());
    // The page starts with a pending focus request; settle it, so the pick is the
    // only thing that can ask for focus again.
    a.canvas.focus_pending = false;
    let document = a.session.document_id();
    let captured = wordcraft_engine::Selection::caret(wordcraft_doc::Pos::body(0, 5));
    a.finish_pick(
        AfterPick::TextFromFile { document, sel: captured.clone(), column: None, column_mode: false, member: None, math: None },
        Some(src.to_string_lossy().into_owned()),
    )
    .unwrap();
    // The next pass takes the request: with no canvas shown yet it stays pending,
    // which is the request being kept until a real run takes it.
    a.canvas.take_focus_after_pass(&egui::Context::default());
    assert!(a.canvas.focus_pending, "the pick asks for the page's focus");
    // Cancelling asks for it too, as the Object pick does.
    a.canvas.focus_pending = false;
    a.finish_pick(AfterPick::TextFromFile { document, sel: captured, column: None, column_mode: false, member: None, math: None }, None).unwrap();
    a.canvas.take_focus_after_pass(&egui::Context::default());
    assert!(a.canvas.focus_pending, "a cancelled pick asks for the page's focus too");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A column (block) selection the picker opened with survives a caret move
/// while it is open: the insert lands at the block's top-left corner instead
/// of deleting the stream range between its corners (#8843 review).
#[test]
fn text_from_file_pick_keeps_a_column_selection() {
    let dir = scratch("text-from-file-column");
    let src = dir.join("inserted.docx");
    std::fs::write(&src, wordcraft_engine::io::save_bytes("inserted.docx", &wordcraft_doc::Document::from_text("INSERTED")).unwrap()).unwrap();
    let (mut a, shown) = async_app();
    a.run("document.setText", json!({"text": "abcd\nefgh"})).unwrap();
    let captured = wordcraft_engine::Selection { anchor: wordcraft_doc::Pos::body(0, 1), focus: wordcraft_doc::Pos::body(1, 3) };
    a.session.sel = captured.clone();
    a.session.column = Some(wordcraft_engine::ColumnBlock {
        sel: captured.clone(),
        anchor_x: 0.0,
        focus_x: 10.0,
        segments: vec![
            (wordcraft_doc::Pos::body(0, 1), wordcraft_doc::Pos::body(0, 3)),
            (wordcraft_doc::Pos::body(1, 1), wordcraft_doc::Pos::body(1, 3)),
        ],
        cells: None,
    });
    a.pick_text_from_file();
    // The caret moves while the picker is open; `caret.set` drops the column block.
    a.run("caret.set", json!({"pos": {"block": 1, "off": 4}})).unwrap();
    assert!(a.session.column.is_none(), "caret.set drops the column block");
    answer(&shown, Some(&src.to_string_lossy()));
    a.poll_file_dialog().unwrap().unwrap();
    assert_eq!(body_text(&a), "aINSERTEDbcd\nefgh", "the insert lands at the block's top-left corner and the block's text stays");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A column (block) selection made while the picker was open does not survive
/// it: the pick captured a stream selection, so restoring it clears the block
/// instead of treating the stream range as a block (#8843 review, eliets2).
#[test]
fn text_from_file_pick_drops_a_column_selection_made_while_it_was_open() {
    let dir = scratch("text-from-file-column-stale");
    let src = dir.join("inserted.docx");
    std::fs::write(&src, wordcraft_engine::io::save_bytes("inserted.docx", &wordcraft_doc::Document::from_text("INSERTED")).unwrap()).unwrap();
    let (mut a, shown) = async_app();
    a.run("document.setText", json!({"text": "abcd\nefgh"})).unwrap();
    let captured = wordcraft_engine::Selection { anchor: wordcraft_doc::Pos::body(0, 1), focus: wordcraft_doc::Pos::body(1, 3) };
    a.session.sel = captured.clone();
    assert!(a.session.column.is_none(), "the pick captures a stream selection, no block");
    a.pick_text_from_file();
    // A block with the captured corners is made while the picker is open.
    a.session.column = Some(wordcraft_engine::ColumnBlock {
        sel: captured.clone(),
        anchor_x: 0.0,
        focus_x: 10.0,
        segments: vec![
            (wordcraft_doc::Pos::body(0, 1), wordcraft_doc::Pos::body(0, 3)),
            (wordcraft_doc::Pos::body(1, 1), wordcraft_doc::Pos::body(1, 3)),
        ],
        cells: None,
    });
    answer(&shown, Some(&src.to_string_lossy()));
    a.poll_file_dialog().unwrap().unwrap();
    assert!(a.session.column_segments().is_none(), "the interim block does not survive the restore");
    assert_eq!(body_text(&a), "aINSERTEDh", "the stream selection inserts as a stream range, not a block");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Column selection mode switched on while the picker was open does not
/// survive cancelling it: the pick captured a stream selection, so the next
/// caret move collapses that selection instead of extending it (#8843 review).
#[test]
fn text_from_file_cancel_drops_column_mode_switched_on_while_it_was_open() {
    let (mut a, shown) = async_app();
    a.run("document.setText", json!({"text": "abcd\nefgh"})).unwrap();
    let captured = wordcraft_engine::Selection { anchor: wordcraft_doc::Pos::body(0, 1), focus: wordcraft_doc::Pos::body(1, 3) };
    a.session.sel = captured.clone();
    assert!(!a.session.column_mode, "the pick captures a stream selection, not column mode");
    a.pick_text_from_file();
    a.run("select.column", json!({"on": true})).unwrap();
    assert!(a.session.column_mode, "column mode is switched on while the picker is open");
    answer(&shown, None);
    assert_eq!(a.poll_file_dialog().unwrap().unwrap(), json!({"cancelled": true}));
    assert_eq!(a.session.sel, captured, "cancel restores the selection");
    assert!(a.session.column.is_none(), "cancel restores no column block");
    a.run("caret.right", json!({})).unwrap();
    assert_eq!(
        a.session.sel,
        wordcraft_engine::Selection::caret(wordcraft_doc::Pos::body(1, 3)),
        "Right collapses the restored selection instead of extending it"
    );
    assert!(!a.session.column_mode, "cancel restores column mode off");
}

/// An equation editing session started while the picker was open does not
/// survive it: the pick captured a body caret, so cancelling (or inserting)
/// restores that caret and typing goes there, not into the equation
/// (#8843 review).
#[test]
fn text_from_file_drops_an_equation_session_started_while_it_was_open() {
    let dir = scratch("text-from-file-math-stale");
    let src = dir.join("inserted.docx");
    std::fs::write(&src, wordcraft_engine::io::save_bytes("inserted.docx", &wordcraft_doc::Document::from_text("INSERTED")).unwrap()).unwrap();
    for pick in [false, true] {
        let (mut a, shown) = async_app();
        a.run("document.setText", json!({"text": "Hello world"})).unwrap();
        let captured = wordcraft_engine::Selection::caret(wordcraft_doc::Pos::body(0, 5));
        a.session.sel = captured.clone();
        assert!(a.session.math.is_none(), "the pick captures a body caret, no equation session");
        a.pick_text_from_file();
        // An equation is inserted and opened for editing while the picker waits.
        a.run("caret.set", json!({"pos": {"block": 0, "off": 11}})).unwrap();
        a.run("insert.equation", json!({"linear": "x"})).unwrap();
        assert!(a.session.math.is_some(), "the equation is being edited while the picker waits");
        answer(&shown, pick.then_some(src.to_string_lossy()).as_deref());
        a.poll_file_dialog().unwrap().unwrap();
        assert!(a.session.math.is_none(), "the interim equation session does not survive the restore (pick: {pick})");
        if pick {
            assert!(body_text(&a).starts_with("HelloINSERTED world"), "inserted at the captured caret: {}", body_text(&a));
        } else {
            assert_eq!(a.session.sel, captured, "cancel restores the selection");
        }
        a.run("text.insert", json!({"text": "X"})).unwrap();
        let want = if pick { "HelloINSERTEDX world" } else { "HelloX world" };
        assert!(body_text(&a).starts_with(want), "typing goes to the restored caret, not the equation: {}", body_text(&a));
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// An equation inserted at the very caret the picker captured, while it
/// waits, is still an interim session the pick never captured: its position
/// matching the restored caret does not make it the pick's session, so
/// cancelling (or inserting) drops it and typing goes to the body (#8843
/// review).
#[test]
fn text_from_file_drops_an_equation_session_started_at_the_captured_caret() {
    let dir = scratch("text-from-file-math-same-caret");
    let src = dir.join("inserted.docx");
    std::fs::write(&src, wordcraft_engine::io::save_bytes("inserted.docx", &wordcraft_doc::Document::from_text("INSERTED")).unwrap()).unwrap();
    for pick in [false, true] {
        let (mut a, shown) = async_app();
        a.run("document.setText", json!({"text": "Hello world"})).unwrap();
        let captured = wordcraft_engine::Selection::caret(wordcraft_doc::Pos::body(0, 5));
        a.session.sel = captured.clone();
        assert!(a.session.math.is_none(), "the pick captures a body caret, no equation session");
        a.pick_text_from_file();
        // An equation is inserted at the captured caret itself and opened for
        // editing while the picker waits, so its position is the caret's.
        a.run("insert.equation", json!({"linear": "x"})).unwrap();
        assert_eq!(
            a.session.math.as_ref().map(|m| m.at.clone()),
            Some(wordcraft_doc::Pos::body(0, 5)),
            "the interim equation sits at the captured caret"
        );
        answer(&shown, pick.then_some(src.to_string_lossy()).as_deref());
        a.poll_file_dialog().unwrap().unwrap();
        assert!(a.session.math.is_none(), "the interim equation session does not survive the restore (pick: {pick})");
        if pick {
            assert!(body_text(&a).starts_with("HelloINSERTED"), "inserted at the captured caret: {}", body_text(&a));
        } else {
            assert_eq!(a.session.sel, captured, "cancel restores the selection");
        }
        a.run("text.insert", json!({"text": "X"})).unwrap();
        let want = if pick { "HelloINSERTEDX" } else { "HelloX" };
        assert!(body_text(&a).starts_with(want), "typing goes to the restored caret, not the equation: {}", body_text(&a));
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// A picker opened while an equation is being edited keeps that session when
/// cancelled — the restored caret is the equation's — but a successful insert
/// at that caret ends it, since the insertion moves the equation (#8843 review).
#[test]
fn text_from_file_keeps_the_equation_session_it_opened_with() {
    let dir = scratch("text-from-file-math-kept");
    let src = dir.join("inserted.docx");
    std::fs::write(&src, wordcraft_engine::io::save_bytes("inserted.docx", &wordcraft_doc::Document::from_text("INSERTED")).unwrap()).unwrap();
    let (mut a, shown) = async_app();
    a.run("document.setText", json!({"text": "Hello world"})).unwrap();
    a.run("caret.set", json!({"pos": {"block": 0, "off": 11}})).unwrap();
    a.run("insert.equation", json!({"linear": "x"})).unwrap();
    assert!(a.session.math.is_some(), "the equation is being edited when the picker opens");
    let captured = a.session.sel.clone();
    a.pick_text_from_file();
    answer(&shown, None);
    assert_eq!(a.poll_file_dialog().unwrap().unwrap(), json!({"cancelled": true}));
    assert_eq!(a.session.sel, captured, "cancel restores the equation caret");
    assert!(a.session.math.is_some(), "cancel keeps the equation session it opened with");
    a.pick_text_from_file();
    answer(&shown, Some(&src.to_string_lossy()));
    a.poll_file_dialog().unwrap().unwrap();
    assert!(body_text(&a).starts_with("Hello worldINSERTED"), "inserted at the equation caret: {}", body_text(&a));
    assert!(a.session.math.is_none(), "the insert ends the equation session it moved");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A column (block) selection whose corners no longer fit the document when
/// the picker closes is not turned into a stream selection: clamping one
/// corner would make the insert delete text outside the rectangle, so the
/// restore falls back to a caret at the block's top-left corner (#8843 review).
#[test]
fn text_from_file_clamped_column_selection_does_not_delete_outside_the_block() {
    let dir = scratch("text-from-file-column-clamped");
    let src = dir.join("inserted.docx");
    std::fs::write(&src, wordcraft_engine::io::save_bytes("inserted.docx", &wordcraft_doc::Document::from_text("INSERTED")).unwrap()).unwrap();
    for pick in [false, true] {
        let (mut a, shown) = async_app();
        a.run("document.setText", json!({"text": "abcd\nefgh"})).unwrap();
        let document = a.session.document_id();
        let captured = wordcraft_engine::Selection { anchor: wordcraft_doc::Pos::body(0, 1), focus: wordcraft_doc::Pos::body(1, 3) };
        a.session.sel = captured.clone();
        a.session.column = Some(wordcraft_engine::ColumnBlock {
            sel: captured,
            anchor_x: 0.0,
            focus_x: 10.0,
            segments: vec![
                (wordcraft_doc::Pos::body(0, 1), wordcraft_doc::Pos::body(0, 3)),
                (wordcraft_doc::Pos::body(1, 1), wordcraft_doc::Pos::body(1, 3)),
            ],
            cells: None,
        });
        a.pick_text_from_file();
        // The body shrinks under the same document while the picker waits, so
        // the block's focus corner (1,3) clamps to (1,1).
        a.run("document.setText", json!({"text": "abcd\ne"})).unwrap();
        assert_eq!(a.session.document_id(), document, "setText keeps the document");
        answer(&shown, pick.then_some(src.to_string_lossy()).as_deref());
        a.poll_file_dialog().unwrap().unwrap();
        if pick {
            assert_eq!(body_text(&a), "aINSERTEDbcd\ne", "the insert lands at the block's top-left corner and deletes nothing");
        } else {
            assert_eq!(
                a.session.sel,
                wordcraft_engine::Selection::caret(wordcraft_doc::Pos::body(0, 1)),
                "cancel falls back to a caret at the block's top-left corner"
            );
            assert_eq!(body_text(&a), "abcd\ne", "cancel changes nothing");
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// A canvas member picked while the picker was open does not survive it: the
/// pick captured the whole Drawing Canvas, so inserting replaces the canvas
/// instead of failing on the interim member, and cancelling leaves Delete
/// aimed at the canvas, not at one member (#8843 review).
#[test]
fn text_from_file_drops_a_canvas_member_picked_while_it_was_open() {
    let dir = scratch("text-from-file-member-stale");
    let src = dir.join("inserted.docx");
    std::fs::write(&src, wordcraft_engine::io::save_bytes("inserted.docx", &wordcraft_doc::Document::from_text("INSERTED")).unwrap()).unwrap();
    for pick in [false, true] {
        let (mut a, shown) = async_app();
        a.run("insert.canvas", json!({"width": 400, "height": 300})).unwrap();
        a.run("insert.shape", json!({"kind": "rectangle", "width": 100, "height": 40})).unwrap();
        a.run("insert.shape", json!({"kind": "ellipse", "width": 50, "height": 50})).unwrap();
        let captured = a.session.sel.clone();
        assert!(a.session.member.is_none(), "the pick captures the whole canvas, no member");
        a.pick_text_from_file();
        // A member is picked on its own while the picker waits; sel does not move.
        a.run("select.member", json!({"index": 1})).unwrap();
        assert!(a.session.member.is_some(), "the member is picked while the picker waits");
        assert_eq!(a.session.sel, captured, "picking a member leaves the canvas the selection");
        answer(&shown, pick.then_some(src.to_string_lossy()).as_deref());
        a.poll_file_dialog().unwrap().unwrap();
        assert!(a.session.member.is_none(), "the interim member does not survive the restore (pick: {pick})");
        if pick {
            assert_eq!(body_text(&a), "INSERTED", "the insert replaces the captured canvas");
        } else {
            assert_eq!(a.session.sel, captured, "cancel restores the canvas selection");
            a.run("text.delete", json!({})).unwrap();
            assert!(a.run("canvas.member", json!({})).is_err(), "Delete took the whole canvas, not one member");
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// A picker opened with a canvas member picked keeps that member when
/// cancelled, even if another member is picked while it waits (#8843 review).
#[test]
fn text_from_file_keeps_the_canvas_member_it_opened_with() {
    let (mut a, shown) = async_app();
    a.run("insert.canvas", json!({"width": 400, "height": 300})).unwrap();
    a.run("insert.shape", json!({"kind": "rectangle", "width": 100, "height": 40})).unwrap();
    a.run("insert.shape", json!({"kind": "ellipse", "width": 50, "height": 50})).unwrap();
    a.run("select.member", json!({"index": 1})).unwrap();
    let captured = a.session.sel.clone();
    a.pick_text_from_file();
    a.run("select.member", json!({"index": 0})).unwrap();
    assert_eq!(a.session.member.as_ref().map(|m| m.index), Some(0), "another member is picked while the picker waits");
    answer(&shown, None);
    assert_eq!(a.poll_file_dialog().unwrap().unwrap(), json!({"cancelled": true}));
    assert_eq!(a.session.sel, captured, "cancel restores the canvas selection");
    assert_eq!(a.session.member.as_ref().map(|m| m.index), Some(1), "cancel restores the member it opened with");
}

/// Removing an earlier canvas member while the picker waits shifts the
/// captured member's index onto another member, so the captured pick is
/// dropped rather than restored onto the wrong shape (#8843 review).
#[test]
fn text_from_file_drops_a_canvas_member_whose_index_shifted_while_it_was_open() {
    let dir = scratch("text-from-file-member-shifted");
    let src = dir.join("inserted.docx");
    std::fs::write(&src, wordcraft_engine::io::save_bytes("inserted.docx", &wordcraft_doc::Document::from_text("INSERTED")).unwrap()).unwrap();
    for pick in [false, true] {
        let (mut a, shown) = async_app();
        a.run("insert.canvas", json!({"width": 400, "height": 300})).unwrap();
        a.run("insert.shape", json!({"kind": "rectangle", "width": 100, "height": 40})).unwrap();
        a.run("insert.shape", json!({"kind": "ellipse", "width": 50, "height": 50})).unwrap();
        a.run("insert.shape", json!({"kind": "rectangle", "width": 30, "height": 30})).unwrap();
        a.run("select.member", json!({"index": 1})).unwrap();
        a.pick_text_from_file();
        // The first member goes while the picker waits: the ellipse the pick
        // opened with is now index 0, and index 1 names the small rectangle.
        a.run("canvas.member", json!({"index": 0, "delete": true})).unwrap();
        assert!(a.session.member.is_none(), "removing a member clears the live pick");
        answer(&shown, pick.then_some(src.to_string_lossy()).as_deref());
        a.poll_file_dialog().unwrap().unwrap();
        assert!(a.session.member.is_none(), "the shifted captured index is not restored (pick: {pick})");
        if pick {
            assert_eq!(body_text(&a), "INSERTED", "the insert replaces the captured canvas");
        } else {
            a.run("text.delete", json!({})).unwrap();
            assert!(a.run("canvas.member", json!({})).is_err(), "Delete took the whole canvas, not the member the index slid onto");
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// Removing a later canvas member while the picker waits leaves the captured
/// member where it was, so cancelling still restores it (#8843 review).
#[test]
fn text_from_file_keeps_a_canvas_member_when_a_later_member_is_removed() {
    let (mut a, shown) = async_app();
    a.run("insert.canvas", json!({"width": 400, "height": 300})).unwrap();
    a.run("insert.shape", json!({"kind": "rectangle", "width": 100, "height": 40})).unwrap();
    a.run("insert.shape", json!({"kind": "ellipse", "width": 50, "height": 50})).unwrap();
    a.run("insert.shape", json!({"kind": "rectangle", "width": 30, "height": 30})).unwrap();
    a.run("select.member", json!({"index": 1})).unwrap();
    a.pick_text_from_file();
    a.run("canvas.member", json!({"index": 2, "delete": true})).unwrap();
    answer(&shown, None);
    assert_eq!(a.poll_file_dialog().unwrap().unwrap(), json!({"cancelled": true}));
    assert_eq!(a.session.member.as_ref().map(|m| m.index), Some(1), "cancel restores the member it opened with");
}

/// Resizing the captured canvas member while the picker waits is a
/// property-only edit: its index and membership never changed, so cancelling
/// still restores it and Delete targets that member, not the whole canvas
/// (#8843 review).
#[test]
fn text_from_file_keeps_a_canvas_member_resized_while_it_was_open() {
    let (mut a, shown) = async_app();
    a.run("insert.canvas", json!({"width": 400, "height": 300})).unwrap();
    a.run("insert.shape", json!({"kind": "rectangle", "width": 100, "height": 40})).unwrap();
    a.run("insert.shape", json!({"kind": "ellipse", "width": 50, "height": 50})).unwrap();
    a.run("insert.shape", json!({"kind": "rectangle", "width": 30, "height": 30})).unwrap();
    a.run("select.member", json!({"index": 1})).unwrap();
    a.pick_text_from_file();
    a.run("canvas.member", json!({"index": 1, "width": 80})).unwrap();
    answer(&shown, None);
    assert_eq!(a.poll_file_dialog().unwrap().unwrap(), json!({"cancelled": true}));
    assert_eq!(a.session.member.as_ref().map(|m| m.index), Some(1), "cancel restores the resized member it opened with");
    a.run("text.delete", json!({})).unwrap();
    let members = a.run("canvas.member", json!({})).unwrap();
    assert_eq!(members["members"].as_array().map(|m| m.len()), Some(2), "Delete took the resized member, not the whole canvas");
}

/// Removing an earlier member of the same kind while the picker waits shifts
/// the captured index onto a same-kind member with different properties, so
/// the captured pick is dropped rather than restored onto that member
/// (#8843 review).
#[test]
fn text_from_file_drops_a_same_kind_canvas_member_whose_index_shifted_while_it_was_open() {
    let (mut a, shown) = async_app();
    a.run("insert.canvas", json!({"width": 400, "height": 300})).unwrap();
    a.run("insert.shape", json!({"kind": "rectangle", "width": 100, "height": 40})).unwrap();
    a.run("insert.shape", json!({"kind": "rectangle", "width": 50, "height": 40})).unwrap();
    a.run("insert.shape", json!({"kind": "rectangle", "width": 30, "height": 40})).unwrap();
    a.run("select.member", json!({"index": 1})).unwrap();
    a.pick_text_from_file();
    // The first rectangle goes while the picker waits: the captured rectangle
    // is now index 0, and index 1 names the narrower rectangle.
    a.run("canvas.member", json!({"index": 0, "delete": true})).unwrap();
    answer(&shown, None);
    assert_eq!(a.poll_file_dialog().unwrap().unwrap(), json!({"cancelled": true}));
    assert!(a.session.member.is_none(), "the shifted captured index is not restored onto the same-kind member");
    a.run("text.delete", json!({})).unwrap();
    assert!(a.run("canvas.member", json!({})).is_err(), "Delete took the whole canvas, not the member the index slid onto");
}

/// Removing the captured canvas member itself while the picker waits leaves
/// a same-kind member at its index, so the captured pick is dropped rather
/// than restored onto that member (#8843 review).
#[test]
fn text_from_file_drops_a_canvas_member_removed_while_it_was_open() {
    let (mut a, shown) = async_app();
    a.run("insert.canvas", json!({"width": 400, "height": 300})).unwrap();
    a.run("insert.shape", json!({"kind": "rectangle", "width": 100, "height": 40})).unwrap();
    a.run("insert.shape", json!({"kind": "rectangle", "width": 50, "height": 40})).unwrap();
    a.run("insert.shape", json!({"kind": "rectangle", "width": 30, "height": 40})).unwrap();
    a.run("select.member", json!({"index": 1})).unwrap();
    a.pick_text_from_file();
    a.run("canvas.member", json!({"index": 1, "delete": true})).unwrap();
    answer(&shown, None);
    assert_eq!(a.poll_file_dialog().unwrap().unwrap(), json!({"cancelled": true}));
    assert!(a.session.member.is_none(), "the removed captured member is not restored onto the member that took its index");
    a.run("text.delete", json!({})).unwrap();
    assert!(a.run("canvas.member", json!({})).is_err(), "Delete took the whole canvas, not the member that took the index");
}

/// Changes to other canvas members while the picker waits — an earlier
/// member resized, a member added after the captured one — leave the
/// captured member where it was, so cancelling still restores it
/// (#8843 review).
#[test]
fn text_from_file_keeps_a_canvas_member_when_other_members_change() {
    for change in ["resize-earlier", "add-later"] {
        let (mut a, shown) = async_app();
        a.run("insert.canvas", json!({"width": 400, "height": 300})).unwrap();
        a.run("insert.shape", json!({"kind": "rectangle", "width": 100, "height": 40})).unwrap();
        a.run("insert.shape", json!({"kind": "rectangle", "width": 50, "height": 40})).unwrap();
        a.run("insert.shape", json!({"kind": "rectangle", "width": 30, "height": 40})).unwrap();
        a.run("select.member", json!({"index": 1})).unwrap();
        a.pick_text_from_file();
        match change {
            "resize-earlier" => a.run("canvas.member", json!({"index": 0, "width": 80})).unwrap(),
            _ => a.run("insert.shape", json!({"kind": "ellipse", "width": 20, "height": 20})).unwrap(),
        };
        answer(&shown, None);
        assert_eq!(a.poll_file_dialog().unwrap().unwrap(), json!({"cancelled": true}));
        assert_eq!(a.session.member.as_ref().map(|m| m.index), Some(1), "cancel restores the member it opened with ({change})");
    }
}

/// Browse in WordCraft… continues a pending Text from File insertion in the
/// built-in chooser, keeping its captured selection and Word-document filter,
/// as it does for Insert Object (#8843 review).
#[test]
fn browse_in_wordcraft_keeps_the_pending_text_from_file_insertion() {
    let dir = scratch("text-from-file-fallback");
    let src = dir.join("inserted.docx");
    std::fs::write(&src, wordcraft_engine::io::save_bytes("inserted.docx", &wordcraft_doc::Document::from_text("INSERTED")).unwrap()).unwrap();
    let (mut a, files) = async_app();
    a.run("document.setText", json!({"text": "Hello world"})).unwrap();
    a.session.sel = wordcraft_engine::Selection::caret(wordcraft_doc::Pos::body(0, 5));
    a.run("insert.textFromFile", json!({})).unwrap();
    assert_eq!(request(&files, 0).purpose, "textFromFile");
    a.run("ui.backstage", json!({"value": true, "page": "open"})).unwrap();
    assert!(a.ui.backstage);
    a.run("ui.fileBrowser", json!({"folder": dir})).unwrap();
    assert!(!a.ui.backstage);
    let fallback = request(&files, 1);
    assert!(fallback.fallback, "recovery asks for the built-in chooser");
    assert_eq!(fallback.purpose, "textFromFile", "recovery keeps the Text from File request");
    assert_eq!(fallback.filters[0].extensions, ["docx"], "recovery keeps the Word-document filter first");
    // The caret moves while the built-in chooser is open; the captured one wins.
    a.session.sel = wordcraft_engine::Selection::caret(wordcraft_doc::Pos::body(0, 11));
    answer(&files, Some(&src.to_string_lossy()));
    a.poll_file_dialog().unwrap().unwrap();
    assert_eq!(body_text(&a), "HelloINSERTED world", "the recovered pick inserts at the captured caret");

    // The object purpose continues the pending insertion too, rather than
    // reporting that nothing is open.
    let (mut a, files) = async_app();
    a.run("document.setText", json!({"text": "Hello world"})).unwrap();
    a.session.sel = wordcraft_engine::Selection::caret(wordcraft_doc::Pos::body(0, 5));
    a.run("insert.textFromFile", json!({})).unwrap();
    let r = a.run("ui.fileBrowser", json!({"purpose": "object"})).unwrap();
    assert_eq!(r, json!({"open": true}), "the object purpose recovers the pending Text from File pick");
    assert_eq!(request(&files, 1).purpose, "textFromFile");
    answer(&files, None);
    assert_eq!(a.poll_file_dialog().unwrap().unwrap(), json!({"cancelled": true}));
    assert_eq!(
        a.session.sel,
        wordcraft_engine::Selection::caret(wordcraft_doc::Pos::body(0, 5)),
        "cancelling the recovered pick restores the selection"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
