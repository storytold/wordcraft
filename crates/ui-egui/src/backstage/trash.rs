//! Move a closed recent file to the system Trash only after confirming its full path.

use std::path::Path;
use std::time::SystemTime;

use craft::ui::dialog::{DialogId, DialogResult, PromptChoice, StandardPrompt};
use serde_json::{Value, json};
use wordcraft_engine::{file_access, io};

use crate::WordApp;
use crate::dialogs::host::{DialogHooks, Keyed, Settle, open_with};

#[derive(PartialEq)]
struct Target {
    entry: String,
    path: String,
    identity: (u64, u64),
    modified: SystemTime,
}

fn target(app: &WordApp, entry: &str) -> Result<Target, String> {
    if file_access::current().is_some() {
        return Err(tl!("Moving files to the Trash is unavailable to confined automation.").into());
    }
    if !app.ui.recent.iter().any(|r| r == entry) {
        return Err(tl!("The document is no longer on the recent list.").into());
    }
    let path = crate::prefs::expand_recent_path(entry);
    let file = Path::new(&path);
    if path.contains(char::is_control) || file.components().any(|c| c == std::path::Component::ParentDir) {
        return Err(tl!("Check the document path before moving it to the Trash.").into());
    }
    let super::recent::FileDetail::Modified(modified) = super::recent::stamp(file) else {
        return Err(tl!("Only available local files can be moved to the Trash here.").into());
    };
    if io::is_an_open_file(file, &app.session.open_paths())? {
        return Err(tl!("Close the document before moving it to the Trash.").into());
    }
    let identity = file_access::file_identity(file).map_err(|e| e.to_string())?;
    Ok(Target { entry: entry.to_owned(), path, identity, modified })
}

pub(crate) fn ask(app: &mut WordApp, path: Option<&str>) -> Result<Value, String> {
    let file = target(app, path.ok_or("`path` must name a document on the recent list")?)?;
    let prompt = StandardPrompt::custom(tl!("Move this file to the Trash?"))
        .title(tl!("Move to Trash"))
        .paragraph(file.path.clone())
        .button(PromptChoice::Proceed, tl!("Move to Trash"))
        .button(PromptChoice::Cancel, tl!("Cancel"))
        .default_choice(PromptChoice::Cancel)
        .instance(file.path.clone())
        .tag(file);
    open_with(app, None, Keyed::new("recentTrash", prompt), DialogHooks { prepare: None, settle });
    Ok(json!({"pending": "recentTrash"}))
}

fn settle(app: &mut WordApp, _ctx: &egui::Context, id: DialogId) -> Settle {
    let Some(result) = app.dialog_host.take_by_id::<Keyed<StandardPrompt>>(id) else {
        return Settle::Keep;
    };
    if let DialogResult::Ok(mut answer) = result
        && matches!(answer.choice, PromptChoice::Proceed)
        && let Some(file) = answer.take_tag::<Target>()
        && let Err(error) = finish(app, &file, craft::platform::trash::move_to_trash)
    {
        app.status(error.clone());
        app.backstage_state.open_error = Some(error);
    }
    Settle::Done
}

fn finish(app: &mut WordApp, file: &Target, trash: impl FnOnce(&Path) -> Result<(), String>) -> Result<(), String> {
    // The row, the document in the window or the file on disk may have changed while the question was open.
    if target(app, &file.entry)? != *file {
        return Err(tl!("The file changed. Check it before moving it to the Trash.").into());
    }
    trash(Path::new(&file.path)).map_err(|e| crate::i18n::fmt(tl!("Could not move the file to the Trash. {error}"), &[("error", &e)]))?;
    let result = app.execute("ui.recentRemove", json!({"path": file.entry}))?;
    if result["saved"] != false {
        app.status(tl!("Moved the file to the Trash."));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recent_trash_only_removes_the_confirmed_entry_after_a_successful_move() {
        let dir = craft_testkit::TempDir::new("trash").unwrap();
        let path = dir.file("report.docx").unwrap();
        std::fs::write(&path, "original").unwrap();
        let entry = path.display().to_string();
        let mut app = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), crate::Services::default());
        let list = vec![entry.clone(), dir.file("other.docx").unwrap().display().to_string()];
        app.ui.recent.clone_from(&list);
        let file = target(&app, &entry).unwrap();
        assert!(finish(&mut app, &file, |_| Err("unavailable".into())).is_err());
        assert_eq!(app.ui.recent, list);

        app.ui.recent.reverse();
        let moved = dir.file("moved.docx").unwrap();
        finish(&mut app, &file, |p| std::fs::rename(p, &moved).map_err(|e| e.to_string())).unwrap();
        assert_eq!(app.ui.recent, list[1..]);
        assert_eq!(std::fs::read_to_string(moved).unwrap(), "original");
    }

    #[test]
    fn recent_trash_rechecks_the_file_and_permission_when_answered() {
        let dir = craft_testkit::TempDir::new("trash-guard").unwrap();
        let path = dir.file("report.docx").unwrap();
        std::fs::write(&path, "original").unwrap();
        let entry = path.display().to_string();
        let mut app = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), crate::Services::default());
        assert!(app.run("ui.recentTrash", json!({"path": entry})).is_err());
        app.ui.recent.push(entry.clone());
        let file = target(&app, &entry).unwrap();
        let refused = |app: &mut WordApp| assert!(finish(app, &file, |_| panic!("unexpected move")).is_err());
        file_access::confine(Some(&file_access::AutomationRoots::none()), || refused(&mut app));
        app.session.path = Some(path.clone());
        refused(&mut app);
        app.session.path = None;
        std::fs::rename(&path, dir.file("old.docx").unwrap()).unwrap();
        std::fs::write(&path, "replaced").unwrap();
        refused(&mut app);
        assert_eq!(app.ui.recent, [entry]);
    }
}
