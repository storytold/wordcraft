use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use craft::host::{ManualJobs, PickKind, Picked, ScriptedFiles};
use egui::accesskit::Role;
use egui_kittest::kittest::{NodeT, Queryable};

use super::*;

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("wordcraft-folders-{}-{id}", std::process::id()));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn app(files: &Arc<ScriptedFiles>, jobs: &Arc<ManualJobs>) -> WordApp {
    let host = craft::host::Host::builder(craft::host::AppInfo { id: "wordcraft-test", name: "WordCraft", version: "0" })
        .files(files.clone())
        .jobs(jobs.clone())
        .build();
    WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), crate::Services::default()).with_host(Arc::new(host))
}

#[test]
fn picked_folder_loads_children_on_expansion_and_opens_through_the_window_model() {
    let temp = Scratch::new();
    let child = temp.0.join("Chapters");
    let doc = child.join("First.TXT");
    fs::create_dir(&child).unwrap();
    fs::write(&doc, "First chapter.").unwrap();
    fs::write(temp.0.join("Cover.png"), "not a document").unwrap();
    let files = Arc::new(ScriptedFiles::held());
    let jobs = Arc::new(ManualJobs::new());
    let mut app = app(&files, &jobs);
    app.run("text.insert", json!({"text": "Unsaved text"})).unwrap();
    let original = app.session.document_id();
    app.pick_documents_folder();
    assert_eq!(files.requests()[0].kind, PickKind::Folder);
    files.answer(Picked::Paths(vec![temp.0.clone()]));

    let mut h = crate::test_harness::builder().with_size(egui::vec2(1240.0, 800.0)).build_ui_state(
        |ui, app: &mut WordApp| {
            let ctx = ui.ctx().clone();
            crate::test_harness::logic(&ctx, app);
            app.ui(ui);
        },
        app,
    );
    let settle = |h: &mut crate::table_resize::tests::H| {
        for _ in 0..4 {
            jobs.run_all();
            crate::test_harness::frames(h, 1);
        }
    };
    settle(&mut h);
    assert_eq!(h.state().folder_documents.root.as_ref().unwrap().folders.len(), 1);
    assert!(h.query_by_role_and_label(Role::Button, "Cover.png").is_none());
    assert!(h.query_by_role_and_label(Role::Button, "First.TXT").is_none());
    let folder = h.get_by_role_and_label(Role::Button, "Chapters");
    assert_eq!(folder.accesskit_node().data().is_expanded(), Some(false));
    folder.click();
    settle(&mut h);
    let folder = h.get_by_role_and_label(Role::Button, "Chapters");
    assert_eq!(folder.accesskit_node().data().is_expanded(), Some(true));
    assert_eq!(h.state().session.document_id(), original, "listing and expanding do not open the file");
    folder.click();
    settle(&mut h);
    let folder = h.get_by_role_and_label(Role::Button, "Chapters");
    assert_eq!(folder.accesskit_node().data().is_expanded(), Some(false));
    assert!(h.query_by_role_and_label(Role::Button, "First.TXT").is_none());
    folder.click();
    settle(&mut h);
    h.get_by_role_and_label(Role::Button, "First.TXT").click();
    settle(&mut h);
    let opened = h.state().session.document_id();
    assert_ne!(opened, original);
    assert_eq!(h.state().session.path.as_deref(), Some(doc.as_path()));
    h.state_mut().show_document(original).unwrap();
    assert!(h.state().session.dirty);
    assert_eq!(h.state().session.doc.plain_text(wordcraft_doc::StoryRef::Body), "Unsaved text");
    settle(&mut h);
    h.get_by_role_and_label(Role::Button, "First.TXT").click();
    settle(&mut h);
    assert_eq!(h.state().session.document_id(), opened, "the existing document is activated");
}

#[test]
fn cancellation_stale_scans_and_failed_children_stay_local() {
    let first = Scratch::new();
    let second = Scratch::new();
    let gone = second.0.join("Gone");
    fs::create_dir(&gone).unwrap();
    let files = Arc::new(ScriptedFiles::held());
    let jobs = Arc::new(ManualJobs::new());
    let mut a = app(&files, &jobs);

    for path in [&first.0, &second.0] {
        a.pick_documents_folder();
        files.answer(Picked::Paths(vec![(*path).clone()]));
        a.poll_file_dialog().unwrap().unwrap();
    }
    jobs.run_all();
    a.folder_documents.root.as_mut().unwrap().poll();
    assert_eq!(a.folder_documents.root.as_ref().unwrap().path, second.0);

    a.pick_documents_folder();
    files.answer(Picked::Cancelled);
    a.poll_file_dialog().unwrap().unwrap();
    assert_eq!(a.folder_documents.root.as_ref().unwrap().path, second.0);

    a.toggle_documents_folder(gone.clone());
    fs::remove_dir(&gone).unwrap();
    jobs.run_all();
    let root = a.folder_documents.root.as_mut().unwrap();
    root.poll();
    assert!(matches!(&root.folders.get(&gone).unwrap().listing, ListingState::Ready(Err(_))));
    assert!(matches!(&root.folders.get(&second.0).unwrap().listing, ListingState::Ready(Ok(_))));
}

#[test]
fn workspace_lookup_never_leaves_the_picked_root() {
    let root = Scratch::new();
    let outside = Scratch::new();
    let doc = outside.0.join("Outside.txt");
    fs::write(&doc, "Not in the workspace.").unwrap();
    let canonical = root.0.canonicalize().unwrap();
    assert!(checked_entry(&root.0, &canonical, &doc).is_err());
    #[cfg(unix)]
    {
        let link = root.0.join("Link");
        std::os::unix::fs::symlink(&outside.0, &link).unwrap();
        assert!(checked_entry(&root.0, &canonical, &link.join("Outside.txt")).is_err());
        assert!(read_folder(&root.0, &root.0, Some(&canonical)).unwrap().entries.is_empty());
    }
}

#[test]
fn confined_input_cannot_choose_or_use_the_documents_folder() {
    use wordcraft_engine::file_access::{AutomationRoots, confine};

    let allowed = Scratch::new();
    let picked = Scratch::new();
    let doc = picked.0.join("Chapter.txt");
    fs::write(&doc, "A local document.").unwrap();
    let files = Arc::new(ScriptedFiles::held());
    let jobs = Arc::new(ManualJobs::new());
    let mut app = app(&files, &jobs);
    app.set_documents_folder(picked.0.clone()).unwrap();
    jobs.run_all();
    app.folder_documents.root.as_mut().unwrap().poll();
    let roots = AutomationRoots::new(Some(&allowed.0), None).unwrap().unwrap();

    confine(Some(&roots), || {
        app.pick_documents_folder();
        assert!(files.requests().is_empty());
        assert!(app.set_documents_folder(allowed.0.clone()).is_err());
        assert!(app.open_workspace_document(&doc).is_err());
    });

    assert_eq!(app.folder_documents.root.as_ref().unwrap().path, picked.0);
    assert_eq!(app.session.path, None);
}
