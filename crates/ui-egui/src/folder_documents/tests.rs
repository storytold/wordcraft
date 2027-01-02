use std::sync::atomic::AtomicU32;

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
    assert!(matches!(root.folders.get(&gone).unwrap(), ListingState::Ready(Err(_))));
    assert!(matches!(root.folders.get(&second.0).unwrap(), ListingState::Ready(Ok(_))));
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
        assert!(read_folder(&root.0, &root.0, Some(&canonical), None).unwrap().entries.is_empty());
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

#[test]
fn supported_entries_have_a_separate_limit_from_scanned_entries() {
    let temp = Scratch::new();
    let child = temp.0.join("Chapters");
    let doc = temp.0.join("Chapter.TXT");
    fs::create_dir(&child).unwrap();
    fs::write(&doc, "Chapter").unwrap();
    for id in 0..=MAX_ENTRIES_PER_FOLDER {
        fs::write(temp.0.join(format!("Cover{id}.png")), []).unwrap();
    }
    let listing = read_folder(&temp.0, &temp.0, None, None).unwrap();
    assert_eq!(listing.entries.iter().map(|e| e.path.as_path()).collect::<Vec<_>>(), [child.as_path(), doc.as_path()]);
    assert!(listing.next.is_none());

    let classify = |id: usize| Ok(Some(Entry { path: doc.clone(), label: id.to_string(), folder: false }));
    let mut rows = (0..=MAX_ENTRIES_PER_FOLDER).map(Ok).peekable();
    assert_eq!(collect_entries(&mut rows, classify).unwrap().0.len(), MAX_ENTRIES_PER_FOLDER);
    let (next, _) = collect_entries(&mut rows, classify).unwrap();
    assert_eq!(next.len(), 1);
    assert_eq!(next[0].label, MAX_ENTRIES_PER_FOLDER.to_string());

    let mut scanned = (0..=MAX_SCANNED_PER_FOLDER).map(Ok).peekable();
    let after_unrelated = |id: usize| {
        if id == MAX_SCANNED_PER_FOLDER { classify(id) } else { Ok(None) }
    };
    let (entries, warning) = collect_entries(&mut scanned, after_unrelated).unwrap();
    assert!(entries.is_empty() && warning.is_none());
    let (next, _) = collect_entries(&mut scanned, after_unrelated).unwrap();
    assert_eq!(next.len(), 1);
    assert_eq!(next[0].label, MAX_SCANNED_PER_FOLDER.to_string());

    let mut denied = (0..=MAX_SCANNED_PER_FOLDER).map(Ok).peekable();
    let after_denied = |id: usize| {
        if id == MAX_SCANNED_PER_FOLDER { classify(id) } else { Err(io::ErrorKind::PermissionDenied.into()) }
    };
    let (entries, warning) = collect_entries(&mut denied, after_denied).unwrap();
    assert!(entries.is_empty());
    assert_eq!(warning.unwrap().kind(), io::ErrorKind::PermissionDenied);
    let (next, warning) = collect_entries(&mut denied, after_denied).unwrap();
    assert_eq!(next[0].label, MAX_SCANNED_PER_FOLDER.to_string());
    assert!(warning.is_none());
}

#[test]
fn documents_pane_can_show_the_next_page_and_return_to_the_start() {
    let temp = Scratch::new();
    for id in 0..=MAX_ENTRIES_PER_FOLDER {
        fs::write(temp.0.join(format!("Chapter{id}.txt")), []).unwrap();
    }
    let files = Arc::new(ScriptedFiles::held());
    let jobs = Arc::new(ManualJobs::new());
    let mut a = app(&files, &jobs);
    a.set_documents_folder(temp.0.clone()).unwrap();
    let mut h = crate::test_harness::builder().with_size(egui::vec2(1240.0, 800.0)).build_ui_state(
        |ui, app: &mut WordApp| {
            let ctx = ui.ctx().clone();
            crate::test_harness::logic(&ctx, app);
            app.ui(ui);
        },
        a,
    );
    let settle = |h: &mut crate::table_resize::tests::H| {
        jobs.run_all();
        crate::test_harness::frames(h, 2);
    };
    let labels = |a: &WordApp| {
        let root = a.folder_documents.root.as_ref().unwrap();
        let Some(ListingState::Ready(Ok(listing))) = root.folders.get(&root.path) else {
            panic!("expected a folder page");
        };
        listing.entries.iter().map(|e| e.label.clone()).collect::<Vec<_>>()
    };
    settle(&mut h);
    let first = labels(h.state());
    assert_eq!(first.len(), MAX_ENTRIES_PER_FOLDER);
    h.get_by_role_and_label(Role::Button, "Show next folder entries").click();
    crate::test_harness::frames(&mut h, 1);
    settle(&mut h);
    let last = labels(h.state());
    assert_eq!(last.len(), 1);
    assert!(!first.contains(&last[0]));
    assert!(h.query_by_role_and_label(Role::Button, "Show next folder entries").is_none());

    h.get_by_role_and_label(Role::Button, "Back to first entries").click();
    crate::test_harness::frames(&mut h, 1);
    settle(&mut h);
    assert_eq!(labels(h.state()).len(), MAX_ENTRIES_PER_FOLDER);
    assert!(h.query_by_role_and_label(Role::Button, "Back to first entries").is_none());

    let replacement = Scratch::new();
    fs::write(replacement.0.join("Replacement.txt"), []).unwrap();
    h.get_by_role_and_label(Role::Button, "Show next folder entries").click();
    crate::test_harness::frames(&mut h, 1);
    assert!(
        matches!(h.state().folder_documents.root.as_ref().unwrap().folders.get(&temp.0), Some(ListingState::Pending(_))),
        "the old root has an unfinished continuation"
    );
    h.state_mut().set_documents_folder(replacement.0.clone()).unwrap();
    settle(&mut h);
    assert_eq!(labels(h.state()), ["Replacement.txt"]);
}

#[test]
fn collapsing_evicts_descendants_and_reopening_ignores_an_old_scan() {
    let temp = Scratch::new();
    let branch = temp.0.join("Branch");
    let child = branch.join("Child");
    fs::create_dir_all(&child).unwrap();
    let files = Arc::new(ScriptedFiles::held());
    let jobs = Arc::new(ManualJobs::new());
    let mut a = app(&files, &jobs);
    let poll = |a: &mut WordApp| a.folder_documents.root.as_mut().unwrap().poll();
    a.set_documents_folder(temp.0.clone()).unwrap();
    assert!(jobs.run_next());
    poll(&mut a);
    a.toggle_documents_folder(branch.clone());
    assert!(jobs.run_next());
    poll(&mut a);
    a.toggle_documents_folder(child.clone());
    assert_eq!(jobs.waiting(), 1);

    a.toggle_documents_folder(branch.clone());
    assert_eq!(a.folder_documents.root.as_ref().unwrap().folders.len(), 1);
    a.toggle_documents_folder(branch.clone());
    assert!(jobs.run_next(), "the discarded child scan delivers first");
    poll(&mut a);
    let folders = &a.folder_documents.root.as_ref().unwrap().folders;
    assert!(!folders.contains_key(&child));
    assert!(matches!(folders.get(&branch), Some(ListingState::Pending(_))));
    assert!(jobs.run_next(), "the branch is listed again on reopen");
    poll(&mut a);
    let fresh = child.join("Fresh.txt");
    fs::write(&fresh, "Added after the discarded scan").unwrap();
    a.toggle_documents_folder(child.clone());
    jobs.run_all();
    poll(&mut a);
    let folders = &a.folder_documents.root.as_ref().unwrap().folders;
    let Some(ListingState::Ready(Ok(listing))) = folders.get(&child) else {
        panic!("expected the reopened child listing");
    };
    assert_eq!(listing.entries[0].path, fresh);
}

#[test]
fn evicted_scans_still_count_until_the_worker_finishes() {
    let temp = Scratch::new();
    let branch = temp.0.join("Branch");
    fs::create_dir(&branch).unwrap();
    let files = Arc::new(ScriptedFiles::held());
    let jobs = Arc::new(ManualJobs::new());
    let mut a = app(&files, &jobs);
    a.set_documents_folder(temp.0.clone()).unwrap();
    assert!(jobs.run_next());
    a.folder_documents.root.as_mut().unwrap().poll();

    for _ in 0..MAX_OPEN_FOLDERS {
        a.toggle_documents_folder(branch.clone());
        a.toggle_documents_folder(branch.clone());
    }
    a.toggle_documents_folder(branch.clone());
    assert_eq!(jobs.waiting(), MAX_OPEN_FOLDERS);
    assert_eq!(a.folder_documents.root.as_ref().unwrap().folders.len(), 1);
    assert!(a.set_documents_folder(temp.0.clone()).is_err());

    assert!(jobs.run_next());
    a.toggle_documents_folder(branch.clone());
    assert_eq!(jobs.waiting(), MAX_OPEN_FOLDERS);
    assert!(a.folder_documents.root.as_ref().unwrap().folders.contains_key(&branch));
}

#[cfg(unix)]
#[test]
fn a_picked_link_reports_the_link_without_listing_its_target() {
    let temp = Scratch::new();
    let outside = Scratch::new();
    let link = temp.0.join("Link");
    std::os::unix::fs::symlink(&outside.0, &link).unwrap();
    assert!(matches!(read_folder(&link, &link, None, None), Err(ReadError::LinkedRoot)));
}

#[cfg(unix)]
#[test]
fn a_replaced_directory_rejects_its_stale_cursor_and_can_restart() {
    let temp = Scratch::new();
    let root_path = temp.0.join("Workspace");
    fs::create_dir(&root_path).unwrap();
    for id in 0..=MAX_ENTRIES_PER_FOLDER {
        fs::write(root_path.join(format!("Chapter{id}.txt")), []).unwrap();
    }
    let files = Arc::new(ScriptedFiles::held());
    let jobs = Arc::new(ManualJobs::new());
    let mut a = app(&files, &jobs);
    a.set_documents_folder(root_path.clone()).unwrap();
    jobs.run_all();
    a.folder_documents.root.as_mut().unwrap().poll();
    fs::rename(&root_path, temp.0.join("Old workspace")).unwrap();
    fs::create_dir(&root_path).unwrap();
    fs::write(root_path.join("Current.txt"), []).unwrap();

    a.show_documents_page(root_path.clone(), true);
    jobs.run_all();
    let root = a.folder_documents.root.as_mut().unwrap();
    root.poll();
    assert!(matches!(root.folders.get(&root_path), Some(ListingState::Ready(Err(ReadError::Changed)))));
    assert!(root.canonical.is_some(), "the retry still verifies the original picked path");

    a.show_documents_page(root_path.clone(), false);
    jobs.run_all();
    let root = a.folder_documents.root.as_mut().unwrap();
    root.poll();
    let Some(ListingState::Ready(Ok(page))) = root.folders.get(&root_path) else {
        panic!("expected a new listing");
    };
    assert_eq!(page.entries.iter().map(|entry| entry.label.as_str()).collect::<Vec<_>>(), ["Current.txt"]);
    assert!(page.next.is_none());
}

#[test]
fn metadata_permission_failure_offers_a_retry_without_hiding_a_valid_document() {
    let temp = Scratch::new();
    let doc = temp.0.join("Chapter.txt");
    let ignored = temp.0.join("Cover.png");
    let missing = temp.0.join("Removed.txt");
    fs::write(&doc, "A local document").unwrap();
    fs::write(&ignored, []).unwrap();
    let classify = |(path, label, metadata)| entry_from_metadata(path, label, metadata);
    let entries = {
        let mut ordinary = [missing.as_path(), ignored.as_path(), doc.as_path()]
            .into_iter()
            .map(|path| Ok((path.to_path_buf(), path.file_name().unwrap().to_os_string(), fs::symlink_metadata(path))))
            .peekable();
        let (entries, warning) = collect_entries(&mut ordinary, classify).unwrap();
        assert!(warning.is_none(), "vanished and unsupported entries do not generate a warning");
        entries
    };
    assert_eq!(entries.iter().map(|entry| entry.path.as_path()).collect::<Vec<_>>(), [doc.as_path()]);

    // Inject the metadata error after enumeration to avoid OS privileges or global overrides.
    let denied = Err(io::ErrorKind::PermissionDenied.into());
    let mut inaccessible = std::iter::once(Ok((doc, "Chapter.txt".into(), denied))).peekable();
    let Err(error) = collect_entries(&mut inaccessible, classify) else { panic!("metadata denial reported a successful listing") };
    assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);

    let mut enumeration_failed = std::iter::once(Err(io::ErrorKind::Interrupted.into())).peekable();
    let Err(iteration_error) = collect_entries(&mut enumeration_failed, classify) else { panic!("enumeration error reported a successful listing") };
    assert_eq!(iteration_error.kind(), io::ErrorKind::Interrupted);

    let files = Arc::new(ScriptedFiles::held());
    let jobs = Arc::new(ManualJobs::new());
    let mut a = app(&files, &jobs);
    a.set_documents_folder(temp.0.clone()).unwrap();
    jobs.run_all();
    let (reply, receiver) = mpsc::channel();
    a.folder_documents.root.as_mut().unwrap().folders.insert(temp.0.clone(), ListingState::Pending(receiver));
    assert!(reply.send(Err(error.into())).is_ok());

    let mut h = crate::test_harness::builder().with_size(egui::vec2(1240.0, 800.0)).build_ui_state(
        |ui, app: &mut WordApp| {
            let ctx = ui.ctx().clone();
            crate::test_harness::logic(&ctx, app);
            app.ui(ui);
        },
        a,
    );
    crate::test_harness::frames(&mut h, 2);
    assert!(h.query_by_role_and_label(Role::Button, "Chapter.txt").is_none());
    h.get_by_role_and_label(Role::Button, "Start folder scan again").click();
    crate::test_harness::frames(&mut h, 1);
    jobs.run_all();
    crate::test_harness::frames(&mut h, 2);
    assert!(h.query_by_role_and_label(Role::Button, "Chapter.txt").is_some());
    assert!(h.query_by_role_and_label(Role::Button, "Cover.png").is_none());
    assert!(h.query_by_role_and_label(Role::Button, "Start folder scan again").is_none());
}

#[test]
fn partial_folder_scan_keeps_readable_siblings_openable() {
    let temp = Scratch::new();
    let first = temp.0.join("Before.txt");
    let last = temp.0.join("Later.txt");
    fs::write(&first, "A readable document").unwrap();
    fs::write(&last, "A second readable document").unwrap();
    // Inject a single unreadable entry between our two generated readable files.
    let mut mixed = [
        Ok((first.clone(), "Before.txt".into(), fs::symlink_metadata(&first))),
        Ok((temp.0.join("Denied.txt"), "Denied.txt".into(), Err(io::ErrorKind::PermissionDenied.into()))),
        Ok((last.clone(), "Later.txt".into(), fs::symlink_metadata(&last))),
    ]
    .into_iter()
    .peekable();
    let (entries, warning) = collect_entries(&mut mixed, |(path, label, metadata)| entry_from_metadata(path, label, metadata)).unwrap();
    assert_eq!(entries.iter().map(|entry| entry.path.as_path()).collect::<Vec<_>>(), [first.as_path(), last.as_path()]);
    assert_eq!(warning.as_ref().unwrap().kind(), io::ErrorKind::PermissionDenied);

    let files = Arc::new(ScriptedFiles::held());
    let jobs = Arc::new(ManualJobs::new());
    let mut a = app(&files, &jobs);
    a.set_documents_folder(temp.0.clone()).unwrap();
    jobs.run_all();
    let root = a.folder_documents.root.as_mut().unwrap();
    root.poll();
    let canonical_root = root.canonical.clone().unwrap();
    let listing = Listing { canonical_root, entries, warning, next: None, later_page: false };
    root.folders.insert(temp.0.clone(), ListingState::Ready(Ok(listing)));

    let mut h = crate::test_harness::builder().with_size(egui::vec2(1240.0, 800.0)).build_ui_state(
        |ui, app: &mut WordApp| {
            let ctx = ui.ctx().clone();
            crate::test_harness::logic(&ctx, app);
            app.ui(ui);
        },
        a,
    );
    crate::test_harness::frames(&mut h, 2);
    assert!(h.query_by_role_and_label(Role::Button, "Start folder scan again").is_some());
    assert!(h.query_by_role_and_label(Role::Button, "Before.txt").is_some());
    assert!(h.query_by_role_and_label(Role::Button, "Denied.txt").is_none());
    h.get_by_role_and_label(Role::Button, "Later.txt").click();
    for _ in 0..4 {
        jobs.run_all();
        crate::test_harness::frames(&mut h, 1);
    }
    assert_eq!(h.state().session.path.as_deref(), Some(last.as_path()));
}
