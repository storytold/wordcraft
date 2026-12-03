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
        for (name, dirty) in [("draft.unsupported", true), ("draft.docx", true), ("draft.docx", false)] {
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
    a.load_recipients(json!({"path": book.to_string_lossy(), "headers": true, "sheet": 2})).unwrap();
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

/// #6131, browser: exporting a DOCX, ODT or RTF copy downloads it and leaves the document's
/// unsaved changes and save stamps alone.
#[test]
fn web_export_downloads_a_copy_and_keeps_unsaved_changes() {
    let files = Arc::new(ScriptedFiles::new().in_browser().saving_suggested());
    let mut a = app_over(&files, wordcraft_doc::Document::new());
    typed(&mut a);
    for ext in ["docx", "odt", "rtf"] {
        let revision = a.session.doc.core.revision;
        let name = format!("copy.{ext}");
        let result = a.finish_pick(AfterPick::Export { ext: ext.into() }, Some(name.clone())).unwrap();
        assert_eq!(result["downloaded"], name, "{ext}");
        let request = files.requests().pop().unwrap();
        assert_eq!(request.file_name.as_deref(), Some(name.as_str()), "{ext}");
        assert!(!request.save_as, "{ext}: a copy is never Save As");
        let bytes = files.file(std::path::Path::new(&name)).unwrap();
        let back = wordcraft_engine::io::open_bytes(&name, &bytes).unwrap();
        assert_eq!(back.plain_text(wordcraft_doc::StoryRef::Body), UNSAVED, "{ext}: the copy has the text");
        a.settle_saves();
        assert!(a.session.dirty, "{ext}: the document keeps its unsaved changes");
        assert!(a.session.path.is_none(), "{ext}: the document keeps no file of its own");
        assert_eq!(a.session.doc.core.revision, revision, "{ext}: the document's save stamps are untouched");
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn two_windowless_drafts() -> (WordApp, Arc<ScriptedFiles>, u64, u64, u64, u64) {
    let (mut app, files) = async_app();
    app.enable_windowless_trial(true);
    app.run("text.insert", json!({"text": "First unsaved draft"})).unwrap();
    let (first, first_doc) = (app.windows.shown(), app.session.document_id());
    app.run("file.new", json!({})).unwrap();
    app.run("text.insert", json!({"text": "Peer unsaved draft"})).unwrap();
    let (peer, peer_doc) = (app.windows.shown(), app.session.document_id());
    assert_ne!(first, peer);
    assert_ne!(first_doc, peer_doc);
    assert!(app.session.path.is_none() && app.session.document_dirty(first_doc) && app.session.document_dirty(peer_doc));
    (app, files, first, first_doc, peer, peer_doc)
}

#[cfg(not(target_arch = "wasm32"))]
fn begin_trial_save(app: &mut WordApp, first: u64, peer: u64) {
    app.close_window(first);
    assert_eq!(app.run("ui.saveChanges", json!({"answer": "save"})).unwrap()["pending"], "saveAs");
    app.show_window(peer);
    assert_eq!(app.windows.shown(), peer, "the peer takes focus before the next panel pump");
}

#[cfg(not(target_arch = "wasm32"))]
fn pump_trial_save(app: &mut WordApp, ctx: &egui::Context) {
    app.pump_windowless_save_as(ctx, |panels, host| panels.pump_with::<eframe::Frame>(host, None));
}

#[cfg(not(target_arch = "wasm32"))]
fn choose_trial_save_path(app: &mut WordApp, ctx: &egui::Context, window: u64, path: &std::path::Path) {
    let host = app.window_dialog_host_mut(window).unwrap();
    let chooser = host.get::<FileChooser>().unwrap().id();
    host.set_json_field(ctx, chooser, "folder", json!(path.parent().unwrap())).unwrap();
    host.set_json_field(ctx, chooser, "name", json!(path.file_name().unwrap().to_string_lossy())).unwrap();
    // The real chooser waits for its background folder listing before accepting a new path.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        if host.confirm_by_id(ctx, chooser) {
            break;
        }
        assert!(std::time::Instant::now() < deadline, "the temporary folder should become available to the chooser");
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn windowless_untitled_close_save_as_stays_with_its_document_after_peer_focus() {
    let (mut app, files, first, first_doc, peer, peer_doc) = two_windowless_drafts();
    let dir = scratch("windowless-save-as");
    let destination = dir.join("draft.docx");
    let ctx = egui::Context::default();

    begin_trial_save(&mut app, first, peer);
    pump_trial_save(&mut app, &ctx);
    assert_eq!(app.session.document_id(), peer_doc);
    assert!(!app.dialog_host_mut().is_open::<FileChooser>(), "the chooser is not on the focused peer's host");
    assert!(app.window_dialog_host_mut(first).unwrap().cancel::<FileChooser>(&ctx), "the initiating window owns the in-app chooser");
    pump_trial_save(&mut app, &ctx);
    assert_eq!(app.poll_file_dialog().unwrap().unwrap()["done"], false);
    assert!(!destination.exists() && !app.quit_requested);
    assert_eq!(app.window_count(), 2);
    assert!(app.session.document_dirty(first_doc) && app.session.document_dirty(peer_doc));
    assert!(app.enter_window(first));
    assert!(app.session.path.is_none());
    assert_eq!(body_text(&app).trim(), "First unsaved draft");
    assert!(app.enter_window(peer));
    assert!(app.session.path.is_none());
    assert_eq!(body_text(&app).trim(), "Peer unsaved draft");

    let sentinel = b"Existing file stays until Replace is answered";
    std::fs::write(&destination, sentinel).unwrap();
    begin_trial_save(&mut app, first, peer);
    pump_trial_save(&mut app, &ctx);
    // The chooser answers the bare name; adding .docx produces a collision the panels must ask about.
    choose_trial_save_path(&mut app, &ctx, first, &destination.with_extension(""));
    pump_trial_save(&mut app, &ctx);
    assert!(app.poll_file_dialog().is_none());
    assert_eq!(std::fs::read(&destination).unwrap(), sentinel);
    assert!(!app.dialog_host_mut().is_open::<StandardPrompt>());
    assert!(app.window_dialog_host_mut(first).unwrap().confirm::<StandardPrompt>(&ctx), "the initiating window also owns Replace");
    pump_trial_save(&mut app, &ctx);
    assert_eq!(app.poll_file_dialog().unwrap().unwrap()["done"], true);
    let saved = saved_text(&destination);
    assert!(saved.contains("First unsaved draft"));
    assert!(!saved.contains("Peer unsaved draft"));
    assert!(!app.session.is_open(first_doc) && !app.quit_requested);
    assert_eq!(app.window_count(), 1);
    assert_eq!(app.session.document_id(), peer_doc);
    assert!(app.session.dirty && app.session.path.is_none());
    assert_eq!(body_text(&app).trim(), "Peer unsaved draft");
    assert!(files.requests().is_empty(), "the shared native file service never received the request");
    let _ = std::fs::remove_dir_all(dir);
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn windowless_save_as_discards_its_late_answer_when_the_owner_closes() {
    let (mut app, files, first, first_doc, peer, peer_doc) = two_windowless_drafts();
    let dir = scratch("windowless-stale-save-as");
    let destination = dir.join("stale.docx");
    let ctx = egui::Context::default();
    begin_trial_save(&mut app, first, peer);
    pump_trial_save(&mut app, &ctx);
    choose_trial_save_path(&mut app, &ctx, first, &destination);
    pump_trial_save(&mut app, &ctx);
    // Put the answer in the service, then invalidate the owner before WordApp sees it.
    app.session.close_document(first_doc).unwrap();
    app.prune_windows();
    assert!(app.poll_file_dialog().is_none());
    app.pump_windowless_save_as(&ctx, |_, _| panic!("a stale job must not be pumped on the survivor"));
    assert!(!destination.exists() && !app.quit_requested);
    assert_eq!(app.session.document_id(), peer_doc);
    assert!(app.session.dirty && app.session.path.is_none());
    assert_eq!(body_text(&app).trim(), "Peer unsaved draft");
    app.close_window(peer);
    assert_eq!(app.run("ui.saveChanges", json!({"answer": "save"})).unwrap()["pending"], "saveAs");
    pump_trial_save(&mut app, &ctx);
    assert!(app.dialog_host_mut().is_open::<FileChooser>(), "a fresh ticket can open on the survivor's own host");
    assert!(files.requests().is_empty(), "no routed ticket leaked into the shared file service");
    let _ = std::fs::remove_dir_all(dir);
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn windowless_save_as_does_not_cancel_a_later_replace_prompt_with_the_same_id() {
    let (mut app, _, first, first_doc, peer, peer_doc) = two_windowless_drafts();
    let dir = scratch("windowless-reused-replace");
    let destination = dir.join("existing.docx");
    let sentinel = b"Existing file";
    std::fs::write(&destination, sentinel).unwrap();
    let ctx = egui::Context::default();

    begin_trial_save(&mut app, first, peer);
    pump_trial_save(&mut app, &ctx);
    choose_trial_save_path(&mut app, &ctx, first, &destination.with_extension(""));
    pump_trial_save(&mut app, &ctx);
    let ticket = app.owned_picks.jobs[0].ticket.as_ref().unwrap().id.0;
    let host = app.window_dialog_host_mut(first).unwrap();
    let first_prompt = host.get::<StandardPrompt>().unwrap().id();
    let first_serial = host.open_serial(first_prompt).unwrap();
    // Another panel service can produce the same instance key from its own local ticket count.
    let unrelated = host.open(StandardPrompt::replace_file("other.docx", None).instance(("craft-dialogs.replace", ticket)));
    assert_eq!(unrelated, first_prompt, "the fixture must reuse the framework's Replace ID");
    let unrelated_serial = host.open_serial(unrelated).unwrap();
    assert_ne!(unrelated_serial, first_serial);

    app.pump_windowless_save_as(&ctx, |_, _| panic!("a displaced job must not collect the later prompt's answer"));
    assert!(!app.file_dialog_open() && app.closing.is_none());
    assert_eq!(app.window_dialog_host_mut(first).unwrap().open_serial(unrelated), Some(unrelated_serial));
    assert_eq!(std::fs::read(&destination).unwrap(), sentinel);
    assert!(app.session.document_dirty(first_doc) && app.session.document_dirty(peer_doc));
    let _ = std::fs::remove_dir_all(dir);
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn windowless_save_as_cancels_when_its_own_surface_is_rejected() {
    let (mut app, files, first, first_doc, peer, peer_doc) = two_windowless_drafts();
    let ctx = egui::Context::default();
    begin_trial_save(&mut app, first, peer);
    pump_trial_save(&mut app, &ctx);
    app.cancel_windowless_save_as_for_mount_failure(&ctx, peer);
    assert_eq!(app.owned_picks.jobs.len(), 1, "a rejected peer is not the picker's owner");
    assert!(app.window_dialog_host_mut(first).unwrap().is_open::<FileChooser>());

    app.cancel_windowless_save_as_for_mount_failure(&ctx, first);
    assert!(app.owned_picks.jobs.is_empty() && app.closing.is_none());
    assert!(!app.window_dialog_host_mut(first).unwrap().is_open::<FileChooser>());
    assert!(app.session.document_dirty(first_doc) && app.session.document_dirty(peer_doc));
    assert_eq!(app.session.document_id(), peer_doc);
    assert!(files.requests().is_empty());
    assert!(!app.quit_requested);
}

/// The desktop's native windows, for routing tests: viewport to the incarnation of its live
/// native window, changed by the test to model attach, detach and recreation.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Default)]
struct TestWindows(std::sync::Mutex<std::collections::HashMap<egui::ViewportId, std::num::NonZeroU64>>);

#[cfg(not(target_arch = "wasm32"))]
impl TestWindows {
    fn set(&self, viewport: egui::ViewportId, incarnation: Option<u64>) {
        let mut map = self.0.lock().unwrap();
        match incarnation {
            Some(n) => map.insert(viewport, nz(n)),
            None => map.remove(&viewport),
        };
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl NativeWindowLookup for TestWindows {
    fn incarnation(&self, viewport: egui::ViewportId) -> Option<std::num::NonZeroU64> {
        self.0.lock().unwrap().get(&viewport).copied()
    }
}

/// The desktop's panel pumps, for routing tests. Its panels are scripted (`SCRIPTED_PANELS`),
/// so a test never shows a system dialog: this checks routing, ownership and lease bookkeeping,
/// not that a native panel looks or parents right, nor native window lifetime.
///
/// `pending` models a system dialog whose backend has not answered yet. The pinned SDK has no
/// public panel that stays open after its queue drains (its scripted panels answer at once), so
/// while pending the double pumps nothing at all, neither the launch nor later pumps; the first
/// pump after release drains, shows and answers in one go. The launch itself is still exact: it
/// happens only through `pump_parented` on the pinned window, and returns its lease.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Default)]
struct Desk {
    lookup: Arc<TestWindows>,
    parented: Vec<(egui::ViewportId, std::num::NonZeroU64)>,
    unparented: usize,
    /// Each viewport's stand-in for its window; a lease holds a clone.
    windows: std::collections::HashMap<egui::ViewportId, Arc<()>>,
    pending: bool,
}

#[cfg(not(target_arch = "wasm32"))]
impl Desk {
    fn leases(&self, viewport: egui::ViewportId) -> usize {
        self.windows.get(&viewport).map_or(0, |w| Arc::strong_count(w) - 1)
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl OwnerPanels for Desk {
    fn pump_parented(
        &mut self,
        viewport: egui::ViewportId,
        incarnation: std::num::NonZeroU64,
        panels: &mut FilePanels,
        host: &mut DialogHost,
    ) -> Option<ParentLease> {
        if self.lookup.incarnation(viewport) != Some(incarnation) {
            return None;
        }
        assert!(SCRIPTED_PANELS.with(|s| s.borrow().is_some()), "a routing test never shows a real system dialog");
        self.parented.push((viewport, incarnation));
        if !self.pending {
            panels.pump_with::<eframe::Frame>(host, None);
        }
        Some(ParentLease::new(self.windows.entry(viewport).or_default().clone()))
    }
    fn pump_unparented(&mut self, panels: &mut FilePanels, host: &mut DialogHost) {
        self.unparented += 1;
        if !self.pending {
            panels.pump_with::<eframe::Frame>(host, None);
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn nz(n: u64) -> std::num::NonZeroU64 {
    std::num::NonZeroU64::new(n).unwrap()
}

#[cfg(not(target_arch = "wasm32"))]
fn script_panels(answers: Vec<craft::dialogs::Answer>) {
    script_each_panel(vec![answers]);
}

#[cfg(not(target_arch = "wasm32"))]
fn script_each_panel(lists: Vec<Vec<craft::dialogs::Answer>>) {
    SCRIPTED_PANELS.with(|s| *s.borrow_mut() = Some(lists.into()));
}

/// A desk whose lookup the app reads, and a context the app knows (the gesture reads surfaces).
#[cfg(not(target_arch = "wasm32"))]
fn connect_desk(app: &mut WordApp) -> (Desk, egui::Context) {
    let desk = Desk::default();
    app.set_native_window_lookup(Some(desk.lookup.clone()));
    let ctx = egui::Context::default();
    app.ctx = Some(ctx.clone());
    (desk, ctx)
}

/// Two drafts whose windows are attached at their own viewports, both with live native windows.
#[cfg(not(target_arch = "wasm32"))]
fn attached_drafts() -> (WordApp, Arc<ScriptedFiles>, u64, u64, u64, u64, Desk, egui::Context) {
    let (mut app, files, first, first_doc, peer, peer_doc) = two_windowless_drafts();
    let (desk, ctx) = connect_desk(&mut app);
    app.attach_window_for_test(first, va());
    app.attach_window_for_test(peer, vb());
    desk.lookup.set(va(), Some(1));
    desk.lookup.set(vb(), Some(2));
    (app, files, first, first_doc, peer, peer_doc, desk, ctx)
}

#[cfg(not(target_arch = "wasm32"))]
fn va() -> egui::ViewportId {
    egui::ViewportId::from_hash_of("first")
}

#[cfg(not(target_arch = "wasm32"))]
fn vb() -> egui::ViewportId {
    egui::ViewportId::from_hash_of("peer")
}

#[cfg(not(target_arch = "wasm32"))]
fn next_pass(ctx: &egui::Context) {
    ctx.run_ui(Default::default(), |_| {}).drop_without_applying_deltas();
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn windowless_save_as_opens_the_system_dialog_on_its_own_window_after_peer_focus() {
    let (mut app, files, first, first_doc, peer, peer_doc, mut desk, ctx) = attached_drafts();
    let dir = scratch("windowless-native-save-as");
    let destination = dir.join("draft.docx");
    script_panels(vec![craft::dialogs::Answer::Saved { path: destination.clone(), filter: None }]);

    begin_trial_save(&mut app, first, peer);
    app.pump_owned_picks(&ctx, &mut desk);
    assert_eq!(desk.parented, vec![(va(), nz(1))], "only the initiating window's live native window parents the dialog");
    assert_eq!(desk.unparented, 0);
    assert!(!app.dialog_host_mut().is_open::<FileChooser>() && !app.window_dialog_host_mut(first).unwrap().is_open::<FileChooser>());
    assert_eq!(desk.leases(va()), 0, "an answered panel no longer holds its window");
    assert_eq!(app.poll_file_dialog().unwrap().unwrap()["done"], true);
    let saved = saved_text(&destination);
    assert!(saved.contains("First unsaved draft") && !saved.contains("Peer unsaved draft"));
    assert!(!app.session.is_open(first_doc) && !app.quit_requested);
    assert_eq!(app.session.document_id(), peer_doc);
    assert!(app.session.dirty && app.session.path.is_none());
    assert!(files.requests().is_empty(), "the shared file service never received the request");
    let _ = std::fs::remove_dir_all(dir);
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn windowless_save_as_pinned_at_the_gesture_ends_if_its_window_is_recreated_before_launch() {
    let (mut app, _, first, first_doc, peer, peer_doc, mut desk, ctx) = attached_drafts();
    script_panels(vec![craft::dialogs::Answer::Cancelled]);
    begin_trial_save(&mut app, first, peer);
    // Recreated between the gesture and the first pump: the pick must not move to the new window.
    desk.lookup.set(va(), Some(3));
    app.pump_owned_picks(&ctx, &mut desk);
    assert!(desk.parented.is_empty() && app.owned_picks.jobs.is_empty());
    assert!(app.closing.is_none() && !app.quit_requested);
    assert!(app.session.document_dirty(first_doc) && app.session.document_dirty(peer_doc));
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn windowless_save_as_does_not_settle_an_answer_after_its_window_is_recreated() {
    let (mut app, _, first, first_doc, peer, peer_doc, mut desk, ctx) = attached_drafts();
    let dir = scratch("windowless-native-replaced");
    let destination = dir.join("stale.docx");
    script_panels(vec![craft::dialogs::Answer::Saved { path: destination.clone(), filter: None }]);
    begin_trial_save(&mut app, first, peer);
    app.pump_owned_picks(&ctx, &mut desk);
    assert!(app.owned_picks.jobs[0].answer.is_some(), "the answer is in");
    // Recreated after the answer and before its consumption, with no pump in between.
    desk.lookup.set(va(), Some(3));
    assert!(app.poll_file_dialog().is_none(), "the last use checks the exact window itself");
    assert!(!destination.exists());
    app.pump_owned_picks(&ctx, &mut desk);
    assert!(app.owned_picks.jobs.is_empty() && app.closing.is_none() && !app.quit_requested);
    assert!(app.owned_picks.retired.is_empty(), "an answered panel needs no cleanup");
    assert_eq!(desk.leases(va()), 0);
    assert!(app.session.document_dirty(first_doc) && app.session.document_dirty(peer_doc));

    begin_trial_save(&mut app, first, peer);
    app.pump_owned_picks(&ctx, &mut desk);
    assert_eq!(desk.parented.last(), Some(&(va(), nz(3))), "a new gesture pins the new window");
    let _ = std::fs::remove_dir_all(dir);
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn windowless_save_as_does_not_settle_an_answer_after_its_surface_remounts() {
    let (mut app, _, first, first_doc, peer, peer_doc, mut desk, ctx) = attached_drafts();
    let dir = scratch("windowless-native-remount");
    let destination = dir.join("stale.docx");
    script_panels(vec![craft::dialogs::Answer::Saved { path: destination.clone(), filter: None }]);
    begin_trial_save(&mut app, first, peer);
    app.pump_owned_picks(&ctx, &mut desk);
    app.remount_window_for_test(first);
    assert!(app.poll_file_dialog().is_none(), "an answer for the earlier surface is not settled");
    app.pump_owned_picks(&ctx, &mut desk);
    assert!(app.owned_picks.jobs.is_empty() && !destination.exists());
    assert!(app.session.document_dirty(first_doc) && app.session.document_dirty(peer_doc));
    let _ = std::fs::remove_dir_all(dir);
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn windowless_save_as_binds_a_mounting_owner_on_its_first_attachment() {
    let (mut app, _, first, _, peer, _) = two_windowless_drafts();
    let (mut desk, ctx) = connect_desk(&mut app);
    app.attach_window_for_test(peer, vb());
    desk.lookup.set(vb(), Some(2));
    script_panels(vec![craft::dialogs::Answer::Cancelled]);

    begin_trial_save(&mut app, first, peer);
    for _ in 0..2 * super::MISSING_PASSES {
        app.pump_owned_picks(&ctx, &mut desk);
        next_pass(&ctx);
    }
    assert!(desk.parented.is_empty() && desk.unparented == 0, "nothing shows before the owner's surface exists");
    assert!(!app.window_dialog_host_mut(first).unwrap().is_open::<FileChooser>(), "mounting is not a failure");
    assert_eq!(app.owned_picks.jobs.len(), 1);

    app.attach_window_for_test(first, va());
    desk.lookup.set(va(), Some(1));
    app.pump_owned_picks(&ctx, &mut desk);
    assert_eq!(desk.parented, vec![(va(), nz(1))], "its own first window, never the peer's");
    assert_eq!(app.poll_file_dialog().unwrap().unwrap()["done"], false);
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn windowless_save_as_uses_the_owner_chooser_after_its_native_window_stays_missing() {
    let (mut app, files, first, first_doc, peer, peer_doc, mut desk, ctx) = attached_drafts();
    desk.lookup.set(va(), None);
    begin_trial_save(&mut app, first, peer);
    for _ in 1..super::MISSING_PASSES {
        // Two pumps a frame, as the desktop runs them: only scheduled passes count.
        app.pump_owned_picks(&ctx, &mut desk);
        app.pump_owned_picks(&ctx, &mut desk);
        next_pass(&ctx);
    }
    assert!(!app.window_dialog_host_mut(first).unwrap().is_open::<FileChooser>(), "a missing window is retried before falling back");
    // Attached-but-missing at the gesture never binds later: the window that appears is not pinned.
    desk.lookup.set(va(), Some(4));
    app.pump_owned_picks(&ctx, &mut desk);
    assert!(desk.parented.is_empty(), "no other or later window stands in for the missing one");
    assert!(desk.unparented > 0);
    assert!(app.window_dialog_host_mut(first).unwrap().cancel::<FileChooser>(&ctx), "the chooser opens on the initiating window");
    assert!(!app.dialog_host_mut().is_open::<FileChooser>());
    app.pump_owned_picks(&ctx, &mut desk);
    assert_eq!(app.poll_file_dialog().unwrap().unwrap()["done"], false);
    assert!(app.session.document_dirty(first_doc) && app.session.document_dirty(peer_doc));
    assert!(files.requests().is_empty());
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn windowless_save_as_keeps_the_built_in_chooser_preference() {
    let (mut app, _, first, _, peer, _, mut desk, ctx) = attached_drafts();
    app.fallback_chooser = true;
    begin_trial_save(&mut app, first, peer);
    app.pump_owned_picks(&ctx, &mut desk);
    assert!(desk.parented.is_empty(), "the preference bypasses the system dialog");
    assert!(app.window_dialog_host_mut(first).unwrap().is_open::<FileChooser>());
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn windowless_save_as_falls_back_on_its_own_window_when_the_system_dialog_cannot_show() {
    let (mut app, _, first, first_doc, peer, peer_doc, mut desk, ctx) = attached_drafts();
    script_panels(vec![craft::dialogs::Answer::Unavailable("no file chooser portal".into())]);
    begin_trial_save(&mut app, first, peer);
    app.pump_owned_picks(&ctx, &mut desk);
    assert_eq!(desk.parented, vec![(va(), nz(1))]);
    assert!(!app.dialog_host_mut().is_open::<FileChooser>());
    assert!(app.window_dialog_host_mut(first).unwrap().cancel::<FileChooser>(&ctx), "the shared fallback opens on the owner");
    app.pump_owned_picks(&ctx, &mut desk);
    assert_eq!(app.poll_file_dialog().unwrap().unwrap()["done"], false);
    assert!(app.closing.is_none() && app.session.document_dirty(first_doc) && app.session.document_dirty(peer_doc));
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn windowless_picks_belong_to_their_windows_and_end_only_with_them() {
    let (mut app, files, first, first_doc, peer, _) = two_windowless_drafts();
    let (mut desk, ctx) = connect_desk(&mut app);
    begin_trial_save(&mut app, first, peer);
    app.pick_picture();
    assert_eq!(app.owned_picks.jobs.len(), 2, "the peer window has its own pick");
    app.open_dialog();
    assert_eq!(app.owned_picks.jobs.len(), 2, "one pick per window");
    app.pump_owned_picks(&ctx, &mut desk);
    assert!(desk.parented.is_empty(), "mounting owners wait");

    app.session.close_document(first_doc).unwrap();
    app.prune_windows();
    app.pump_owned_picks(&ctx, &mut desk);
    assert_eq!(app.owned_picks.jobs.len(), 1);
    assert_eq!(app.owned_picks.jobs[0].window, peer, "closing one window cancels only its pick");
    assert!(app.file_dialog_open());
    assert!(files.requests().is_empty());
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_cancelled_picture_pick_clears_only_its_own_windows_change_picture_target() {
    let (mut app, _, first, _, peer, _, mut desk, ctx) = attached_drafts();
    assert!(app.enter_window(first));
    app.change_picture_target = Some("first-picture".into());
    app.pick_picture();
    app.show_window(peer);
    app.change_picture_target = Some("peer-picture".into());
    // The owner's window is recreated before launch: its pick ends.
    desk.lookup.set(va(), Some(3));
    app.pump_owned_picks(&ctx, &mut desk);
    assert!(app.owned_picks.jobs.is_empty());
    assert_eq!(app.change_picture_target.as_deref(), Some("peer-picture"), "the drawn peer's target is not touched");
    assert!(app.enter_window(first));
    assert_eq!(app.change_picture_target, None, "the owner's pending Change Picture is cleared");
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_home_window_open_ends_when_its_start_screen_placeholder_is_replaced() {
    let (mut app, files) = async_app();
    app.enable_windowless_trial(true);
    let (mut desk, ctx) = connect_desk(&mut app);
    app.run("file.close", json!({})).unwrap();
    assert!(!app.has_document(), "the Start screen's window shows no document");
    let (home, placeholder) = (app.windows.shown(), app.shown_document);
    app.open_dialog();
    assert_eq!((app.owned_picks.jobs[0].window, app.owned_picks.jobs[0].document), (home, placeholder), "Home's Open is owned by Home");
    app.run("file.new", json!({})).unwrap();
    assert!(!app.window_shows_document(home, placeholder), "the placeholder was replaced");
    app.pump_owned_picks(&ctx, &mut desk);
    assert!(app.owned_picks.jobs.is_empty(), "a replaced Home placeholder ends its Open");
    assert!(desk.parented.is_empty() && files.requests().is_empty());
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn windowless_export_opens_the_system_dialog_on_its_own_window() {
    let (mut app, files, first, first_doc, peer, peer_doc, mut desk, ctx) = attached_drafts();
    let dir = scratch("windowless-native-export");
    let destination = dir.join("first.html");
    script_panels(vec![craft::dialogs::Answer::Saved { path: destination.clone(), filter: None }]);
    assert!(app.enter_window(first));
    app.export_dialog("html");
    app.show_window(peer);
    app.pump_owned_picks(&ctx, &mut desk);
    assert_eq!(desk.parented, vec![(va(), nz(1))]);
    app.poll_file_dialog().unwrap().unwrap();
    let exported = std::fs::read_to_string(&destination).unwrap();
    assert!(exported.contains("First unsaved draft") && !exported.contains("Peer unsaved draft"));
    assert_eq!(app.session.document_id(), peer_doc);
    assert!(app.session.document_dirty(first_doc), "an export is a copy");
    assert!(files.requests().is_empty());
    let _ = std::fs::remove_dir_all(dir);
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_document_closed_under_its_pending_system_dialog_keeps_that_window_leased_until_the_dialog_settles() {
    let (mut app, _, first, first_doc, peer, peer_doc, mut desk, ctx) = attached_drafts();
    let dir = scratch("windowless-native-close-while-open");
    let destination = dir.join("late.docx");
    // The first window's dialog answers late; the peer's Open is cancelled.
    script_each_panel(vec![vec![craft::dialogs::Answer::Saved { path: destination.clone(), filter: None }], vec![craft::dialogs::Answer::Cancelled]]);
    desk.pending = true;
    begin_trial_save(&mut app, first, peer);
    app.open_dialog();
    app.pump_owned_picks(&ctx, &mut desk);
    assert_eq!(desk.parented, vec![(va(), nz(1)), (vb(), nz(2))], "each window's pick launched on its own window");
    assert_eq!((desk.leases(va()), desk.leases(vb())), (1, 1));

    // An agent closes the document under its open dialog (no app Close entry point is involved).
    app.session.close_document(first_doc).unwrap();
    app.prune_windows();
    app.pump_owned_picks(&ctx, &mut desk);
    assert_eq!(app.owned_picks.jobs.len(), 1);
    assert_eq!(app.owned_picks.jobs[0].window, peer, "only the closed window's pick ends");
    assert_eq!(app.owned_picks.retired.len(), 1, "its pending dialog is left to finish, not cancelled");
    assert_eq!(desk.leases(va()), 1, "so its parent stays leased");
    assert_eq!(desk.leases(vb()), 1, "the peer's lease is untouched");
    assert!(app.native_file_panels_open());

    // The dialog finishes: its late answer is dropped, then the parent is released.
    desk.pending = false;
    app.pump_owned_picks(&ctx, &mut desk);
    assert!(app.owned_picks.retired.is_empty());
    assert_eq!(desk.leases(va()), 0);
    assert_eq!(app.poll_file_dialog().unwrap().unwrap(), json!({"cancelled": true}), "the peer's own pick settles in its window");
    assert_eq!(desk.leases(vb()), 0);
    assert!(!destination.exists(), "the closed document's late answer saves nothing");
    assert!(app.session.is_open(peer_doc) && !app.quit_requested);
    let _ = std::fs::remove_dir_all(dir);
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn native_dialogs_are_admitted_within_a_bound_that_counts_settling_ones() {
    let (mut app, _, first, first_doc, peer, _, mut desk, ctx) = attached_drafts();
    script_panels(vec![craft::dialogs::Answer::Cancelled]);
    desk.pending = true;
    begin_trial_save(&mut app, first, peer);
    app.open_dialog();
    app.pump_owned_picks(&ctx, &mut desk);
    assert_eq!(desk.parented.len(), super::MAX_NATIVE_OPERATIONS);
    app.session.close_document(first_doc).unwrap();
    app.prune_windows();
    app.pump_owned_picks(&ctx, &mut desk);
    assert_eq!(app.owned_picks.retired.len(), 1);

    // A third window asks while one dialog settles and one is live: it waits, holding nothing.
    app.run("file.new", json!({})).unwrap();
    let third = app.windows.shown();
    let vc = egui::ViewportId::from_hash_of("third");
    app.attach_window_for_test(third, vc);
    desk.lookup.set(vc, Some(5));
    app.open_dialog();
    app.pump_owned_picks(&ctx, &mut desk);
    assert_eq!(desk.parented.len(), super::MAX_NATIVE_OPERATIONS, "no third system dialog while two may use their windows");
    assert_eq!(desk.leases(vc), 0);

    desk.pending = false;
    app.pump_owned_picks(&ctx, &mut desk);
    app.pump_owned_picks(&ctx, &mut desk);
    assert_eq!(desk.parented.last(), Some(&(vc, nz(5))), "it launches once the earlier ones have ended");
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn quit_waits_for_a_pending_system_dialog_then_goes_on_through_the_unsaved_prompt() {
    let (mut app, _, _, first_doc, _, peer_doc, mut desk, ctx) = attached_drafts();
    script_panels(vec![craft::dialogs::Answer::Cancelled]);
    desk.pending = true;
    app.save_as_dialog();
    app.pump_owned_picks(&ctx, &mut desk);
    assert_eq!(desk.leases(vb()), 1);

    // The entry point the app menu, the OS Quit intake and the last window's close all use.
    assert!(!app.quit());
    assert_eq!(app.close_decision(), craft::ui::shell::embed::CloseDecision::Hold, "the platform's close is held too");
    assert!(!app.quit_requested && app.closing.is_none(), "no unsaved-changes prompt was started or answered");
    assert!(app.session.document_dirty(first_doc) && app.session.document_dirty(peer_doc));

    desk.pending = false;
    app.pump_owned_picks(&ctx, &mut desk);
    assert_eq!(desk.leases(vb()), 0, "the lease ends with the dialog's answer");
    assert_eq!(app.poll_file_dialog().unwrap().unwrap()["saved"], false);
    app.pump_owned_picks(&ctx, &mut desk);
    assert!(app.closing.is_some(), "the quit goes on by itself and asks about the drafts as usual");
    assert!(!app.quit_requested);
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn closing_a_window_waits_for_its_own_pending_system_dialog_but_not_for_others() {
    let (mut app, _, first, first_doc, peer, peer_doc, mut desk, ctx) = attached_drafts();
    script_panels(vec![craft::dialogs::Answer::Cancelled]);
    desk.pending = true;
    app.save_as_dialog();
    app.pump_owned_picks(&ctx, &mut desk);
    assert_eq!(desk.leases(vb()), 1);

    app.close_window(peer);
    assert!(app.closing.is_none() && app.window_shows_document(peer, peer_doc), "the peer's close waits for its dialog");
    assert_eq!(app.run("file.close", json!({})).unwrap()["deferred"], true, "File › Close in it waits too");
    app.close_window(first);
    assert!(app.closing.as_ref().is_some_and(|c| c.window == first), "an unrelated window closes as usual");
    app.cancel_closing();

    desk.pending = false;
    app.pump_owned_picks(&ctx, &mut desk);
    assert_eq!(app.poll_file_dialog().unwrap().unwrap()["saved"], false);
    app.pump_owned_picks(&ctx, &mut desk);
    assert!(app.closing.as_ref().is_some_and(|c| c.window == peer), "the deferred close goes on through its unsaved prompt");
    assert!(app.session.document_dirty(first_doc) && app.session.document_dirty(peer_doc));
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn no_more_than_two_system_dialogs_launch_in_one_pass() {
    let (mut app, _, first, _, peer, _, mut desk, ctx) = attached_drafts();
    script_panels(vec![craft::dialogs::Answer::Cancelled]);
    desk.pending = true;
    begin_trial_save(&mut app, first, peer);
    app.open_dialog();
    app.run("file.new", json!({})).unwrap();
    let third = app.windows.shown();
    let vc = egui::ViewportId::from_hash_of("third");
    app.attach_window_for_test(third, vc);
    desk.lookup.set(vc, Some(5));
    app.open_dialog();
    assert_eq!(app.owned_picks.jobs.len(), 3);
    app.pump_owned_picks(&ctx, &mut desk);
    assert_eq!(desk.parented.len(), super::MAX_NATIVE_OPERATIONS, "three picks in one pass launch two dialogs");
    assert_eq!(desk.leases(vc), 0, "the third waits, holding nothing");
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_given_up_system_dialog_still_holds_its_windows_close() {
    let (mut app, _, _, _, peer, peer_doc, mut desk, ctx) = attached_drafts();
    script_panels(vec![craft::dialogs::Answer::Cancelled]);
    desk.pending = true;
    app.save_as_dialog();
    app.pump_owned_picks(&ctx, &mut desk);
    // `ui.fileBrowser` gives the system dialog up: it is not cancelled, and its window stays leased.
    let _ = app.give_up_file_dialog();
    assert!(app.owned_picks.jobs.is_empty());
    assert_eq!(app.owned_picks.retired.len(), 1);
    assert_eq!(desk.leases(vb()), 1);
    app.close_window(peer);
    assert!(app.closing.is_none() && app.window_shows_document(peer, peer_doc), "its window's close waits for it");

    desk.pending = false;
    app.pump_owned_picks(&ctx, &mut desk);
    assert!(app.owned_picks.retired.is_empty());
    assert_eq!(desk.leases(vb()), 0);
    assert!(app.closing.as_ref().is_some_and(|c| c.window == peer), "the close goes on once the dialog has finished");
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn quiescing_admits_and_launches_nothing_and_drains_launched_dialogs() {
    let (mut app, _, first, _, peer, _, mut desk, ctx) = attached_drafts();
    script_panels(vec![craft::dialogs::Answer::Cancelled]);
    desk.pending = true;
    desk.lookup.set(va(), None);
    assert!(app.enter_window(first));
    app.open_dialog();
    app.show_window(peer);
    app.save_as_dialog();
    app.pump_owned_picks(&ctx, &mut desk);
    assert_eq!(desk.parented, vec![(vb(), nz(2))]);

    app.quiesce_native_file_panels();
    assert!(app.owned_picks.jobs.is_empty(), "the waiting pick is dropped unpumped");
    assert!(app.native_file_panels_open(), "the launched dialog still uses its window");
    app.open_dialog();
    assert!(app.owned_picks.jobs.is_empty(), "nothing is admitted while exiting");
    desk.lookup.set(va(), Some(1));
    app.pump_owned_picks(&ctx, &mut desk);
    assert_eq!(desk.parented.len(), 1, "a final pass launches nothing");
    assert!(!app.window_dialog_host_mut(first).unwrap().is_open::<FileChooser>());

    desk.pending = false;
    app.pump_owned_picks(&ctx, &mut desk);
    assert!(!app.native_file_panels_open(), "the drain ends once the dialog has finished");
    assert_eq!(desk.leases(vb()), 0);
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn the_updaters_quit_waits_for_a_pending_system_dialog_without_prompting() {
    let (mut app, _, _, _, _, _, mut desk, ctx) = attached_drafts();
    script_panels(vec![craft::dialogs::Answer::Cancelled]);
    desk.pending = true;
    app.save_as_dialog();
    app.pump_owned_picks(&ctx, &mut desk);
    assert_eq!(app.ask_before_quit(), json!({"quit": false, "deferred": true}));
    assert!(app.closing.is_none() && !app.quit_requested);
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn quiescing_leaves_no_chooser_showing_for_a_system_dialogs_fallback() {
    let (mut app, _, _, _, peer, _, mut desk, ctx) = attached_drafts();
    script_panels(vec![craft::dialogs::Answer::Unavailable("no file chooser portal".into())]);
    app.save_as_dialog();
    app.pump_owned_picks(&ctx, &mut desk);
    assert!(app.window_dialog_host_mut(peer).unwrap().is_open::<FileChooser>(), "the fallback shows on the owner");
    app.quiesce_native_file_panels();
    assert!(!app.window_dialog_host_mut(peer).unwrap().is_open::<FileChooser>(), "no chooser is left with nothing to answer it");
    app.pump_owned_picks(&ctx, &mut desk);
    assert!(!app.native_file_panels_open(), "its retired pick settles on the cleanup host");
    assert_eq!(desk.leases(vb()), 0);
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_waiting_quit_launches_no_queued_dialog_but_its_own_save_as() {
    let (mut app, _, first, _, peer, _, mut desk, ctx) = attached_drafts();
    script_panels(vec![craft::dialogs::Answer::Cancelled]);
    desk.pending = true;
    assert!(app.enter_window(first));
    app.save_as_dialog();
    app.show_window(peer);
    app.open_dialog();
    app.run("file.new", json!({})).unwrap();
    let third = app.windows.shown();
    let vc = egui::ViewportId::from_hash_of("third");
    app.attach_window_for_test(third, vc);
    desk.lookup.set(vc, Some(5));
    app.open_dialog();
    app.pump_owned_picks(&ctx, &mut desk);
    assert_eq!(desk.parented.len(), 2, "two open, the third queued");

    assert!(!app.quit(), "quit waits for the two open dialogs");
    desk.pending = false;
    app.pump_owned_picks(&ctx, &mut desk);
    assert!(!app.native_file_panels_open(), "both dialogs have answered");
    assert_eq!(desk.parented.len(), 2, "the queued third does not launch while the quit waits");
    while app.poll_file_dialog().is_some() {}
    app.pump_owned_picks(&ctx, &mut desk);
    assert!(app.closing.is_some(), "the quit goes on, asking about the drafts");
    assert_eq!(desk.parented.len(), 2, "still nothing new while the quit asks");
    assert_eq!(desk.leases(vc), 0);

    // Save in the quit's prompt asks where: that Save As opens, on the prompt's own window.
    let prompt_window = app.closing.as_ref().unwrap().window;
    assert_eq!(app.run("ui.saveChanges", json!({"answer": "save"})).unwrap()["pending"], "saveAs");
    app.pump_owned_picks(&ctx, &mut desk);
    assert_eq!(desk.parented.len(), 3);
    let expected = if prompt_window == first { va() } else { vb() };
    assert_eq!(desk.parented.last().map(|p| p.0), Some(expected));
    assert_eq!(desk.leases(vc), 0, "the queued third is still not launched");
}

/// Three windows with their own clean documents and live native attachments; the third is drawn.
/// If `third_untitled` is set, the third is still a new blank document awaiting its first edit.
#[cfg(not(target_arch = "wasm32"))]
fn three_attached_windows(third_untitled: bool) -> (WordApp, [u64; 3], [egui::ViewportId; 3], Desk, egui::Context) {
    let (mut app, _) = async_app();
    app.enable_windowless_trial(true);
    let dir = scratch("windowless-three-windows");
    let mut windows = Vec::new();
    for n in 0..3 {
        if n > 0 {
            app.run("file.new", json!({})).unwrap();
        }
        if n != 2 || !third_untitled {
            app.run("text.insert", json!({"text": format!("Saved document {n}")})).unwrap();
            app.run("file.save", json!({"path": dir.join(format!("saved-{n}.docx"))})).unwrap();
        }
        assert!(!app.session.document_dirty(app.session.document_id()));
        windows.push(app.windows.shown());
    }
    let [one, two, three] = [windows[0], windows[1], windows[2]];
    assert!(one != two && two != three && one != three);
    let (desk, ctx) = connect_desk(&mut app);
    let viewports = [va(), vb(), egui::ViewportId::from_hash_of("third")];
    for (n, (window, viewport)) in [one, two, three].into_iter().zip(viewports).enumerate() {
        app.attach_window_for_test(window, viewport);
        desk.lookup.set(viewport, Some(n as u64 + 1));
    }
    (app, [one, two, three], viewports, desk, ctx)
}

/// Each window asks to open a file; two dialogs launch and the third queues; quit waits; both answer.
#[cfg(not(target_arch = "wasm32"))]
fn quit_after_two_dialogs_with_a_third_queued(app: &mut WordApp, windows: [u64; 3], desk: &mut Desk, ctx: &egui::Context) {
    script_panels(vec![craft::dialogs::Answer::Cancelled]);
    desk.pending = true;
    for window in windows {
        assert!(app.enter_window(window));
        app.open_dialog();
    }
    app.pump_owned_picks(ctx, desk);
    assert_eq!(desk.parented.len(), 2);
    assert!(!app.quit());
    desk.pending = false;
    app.pump_owned_picks(ctx, desk);
    while app.poll_file_dialog().is_some() {}
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_clean_quit_replayed_in_a_pump_launches_nothing_after_it() {
    let (mut app, windows, viewports, mut desk, ctx) = three_attached_windows(false);
    quit_after_two_dialogs_with_a_third_queued(&mut app, windows, &mut desk, &ctx);
    app.pump_owned_picks(&ctx, &mut desk);
    assert!(app.quit_requested, "nothing unsaved: the replayed quit is decided in this pump");
    assert_eq!(desk.parented.len(), 2, "the queued third does not launch after it");
    assert_eq!(desk.leases(viewports[2]), 0);
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn the_quit_prompts_save_as_takes_the_place_of_its_windows_queued_pick() {
    let (mut app, windows, viewports, mut desk, ctx) = three_attached_windows(true);
    assert!(app.enter_window(windows[2]));
    assert!(app.session.path.is_none(), "the quit guard's Save must use Save As");
    app.run("text.insert", json!({"text": "Third unsaved draft"})).unwrap();
    let third_doc = app.session.document_id();
    quit_after_two_dialogs_with_a_third_queued(&mut app, windows, &mut desk, &ctx);
    app.pump_owned_picks(&ctx, &mut desk);
    assert!(app.closing.as_ref().is_some_and(|c| c.window == windows[2] && c.document == third_doc), "the third window owns the quit's prompt");
    assert_eq!(desk.parented.len(), 2);

    assert_eq!(app.run("ui.saveChanges", json!({"answer": "save"})).unwrap()["pending"], "saveAs");
    assert_eq!(app.owned_picks.jobs.len(), 1, "the queued Open gave way to the prompt's Save As");
    assert!(matches!(app.owned_picks.jobs[0].after, AfterPick::SaveAs { after: AfterSave::Closing, .. }));
    app.pump_owned_picks(&ctx, &mut desk);
    assert_eq!(desk.parented.last(), Some(&(viewports[2], nz(3))), "the Save As opens on the prompt's window");
    assert!(app.closing.is_some(), "the guard still waits for that Save As");
}
