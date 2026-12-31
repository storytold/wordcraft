use super::*;
use crate::Session;
use serde_json::json;
use wordcraft_doc::StoryRef;

struct Temp(PathBuf);
impl Temp {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!("wordcraft-recovery-test-{}", new_id().unwrap()));
        private_dir(&path).unwrap();
        Self(path)
    }
}
impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
/// A store reopened on `root` whose scan reports an unreadable record. The record's lock can be
/// briefly held by a process another test is starting (a forked child holds the descriptor
/// until it execs), and a record that can't be locked is skipped, not reported: so try again
/// for up to a second rather than read a skipped record as a clean scan.
fn reopen_reporting_unreadable(root: &std::path::Path) -> Store {
    for _ in 0..50 {
        let mut store = Store::new(root.to_path_buf()).unwrap();
        if store.scan().is_err() {
            return store;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    panic!("the scan never reported the unreadable record");
}
/// `store.load(id)`, tried again for up to a second while the record can't be locked: a process
/// another test is starting holds the lock for a moment (see [`reopen_reporting_unreadable`]).
fn load_retrying(store: &mut Store, id: &str) -> Snapshot {
    let mut last = String::new();
    for _ in 0..50 {
        match store.load(id) {
            Ok(snapshot) => return snapshot,
            Err(e) => last = e,
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    panic!("the record never loaded: {last}");
}
fn snapshot(id: &str, text: &str) -> Snapshot {
    Snapshot {
        version: 1,
        info: RecoveryInfo { id: id.into(), name: "Synthetic draft".into(), saved_at: crate::cmd::now_iso() },
        generation: 0,
        document: Document::from_text(text),
    }
}

#[test]
fn deepest_editable_equations_keep_a_readable_recovery_snapshot() {
    for (structure, count) in [("frac.stacked", 31), ("mat.2x2", 15)] {
        let profile = Temp::new();
        let mut s = session(&profile.0);
        s.run("document.setText", &json!({"text": ""})).unwrap();
        for _ in 0..count {
            s.run("equation.insertStructure", &json!({"id": structure})).unwrap();
        }
        s.run("equation.insertSymbol", &json!({"char": "Recovered marker"})).unwrap();
        let expected = s.doc.clone();
        assert!(s.run("equation.insertStructure", &json!({"id": structure})).is_err());
        save_now(&mut s);
        assert_eq!(s.recovery_error(), None, "{structure}");
        let id = s.recovery_slot.id.clone().unwrap();
        let files = Store::files(&profile.0.join(id)).unwrap();
        assert_eq!(files.len(), 1, "{structure}");
        assert_eq!(read_snapshot(&files[0]).unwrap().document, expected, "{structure}");
    }
}

/// #10377: a Word file with 24 nested tables serializes past serde_json's default 128-level
/// limit, so its recovery snapshot must be read back with the same bounded reader as `.json`
/// files, and snapshots past `NATIVE_MAX_DEPTH + 1` must still be rejected.
#[test]
fn deep_tables_from_word_keep_a_readable_recovery_snapshot_and_bound_stays_enforced() {
    use wordcraft_doc::{Block, CharProps, Paragraph, table::Table};
    let mut blk = Block::Para(Paragraph::with_text("innermost", CharProps::default()));
    for _ in 0..24 {
        let mut t = Table::new(1, 1, 200.0);
        t.rows[0].cells[0].blocks = vec![Arc::new(blk), Arc::new(Block::Para(Paragraph::new()))];
        blk = Block::Table(t);
    }
    let mut src = Document::new();
    src.body = vec![Arc::new(blk), Arc::new(Block::Para(Paragraph::new()))];
    let opened = crate::io::open_bytes("deep.docx", &crate::io::save_bytes("deep.docx", &src).unwrap()).unwrap();
    assert!(crate::io::json_depth(&crate::io::save_bytes("deep.json", &opened).unwrap()) > 128);

    let profile = Temp::new();
    let mut s = Session::new(opened.clone());
    s.dirty = true;
    s.enable_recovery(profile.0.clone(), Arc::new(|| {})).unwrap();
    settle(&mut s);
    save_now(&mut s);
    assert_eq!(s.recovery_error(), None);
    let id = s.recovery_slot.id.clone().unwrap();
    let files = Store::files(&profile.0.join(&id)).unwrap();
    assert_eq!(files.len(), 1);
    assert_eq!(read_snapshot(&files[0]).unwrap().document, opened);
    drop(s);

    let mut store = Store::new(profile.0.clone()).unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        store.scan().unwrap();
        if store.entries.contains_key(&id) {
            break;
        }
        assert!(std::time::Instant::now() < deadline, "the scan never saw the saved record {id}");
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert_eq!(load_retrying(&mut store, &id).document, opened);

    let too_deep = profile.0.join("too-deep.json");
    fs::write(&too_deep, "[".repeat(crate::io::NATIVE_MAX_DEPTH + 2)).unwrap();
    let err = read_snapshot(&too_deep).err().unwrap();
    assert!(err.contains("nested more than"), "unexpected error: {err}");
}
fn settle(s: &mut Session) {
    let end = Instant::now() + Duration::from_secs(5);
    loop {
        s.recovery_tick();
        if s.recovery_ready() && !s.recovery_busy() {
            break;
        }
        assert!(Instant::now() < end, "recovery did not finish");
        std::thread::sleep(Duration::from_millis(2));
    }
}
fn session(root: &Path) -> Session {
    let mut s = Session::new(Document::new());
    s.enable_recovery(root.to_owned(), Arc::new(|| {})).unwrap();
    settle(&mut s);
    s
}
/// Every open document's interval has passed.
fn due_now(s: &mut Session) {
    for d in s.recovery_docs() {
        d.slot.due = Instant::now();
    }
}
fn save_now(s: &mut Session) {
    due_now(s);
    s.recovery_tick();
    settle(s);
}
/// The records in the profile folder: the copies on disk.
fn records(root: &Path) -> Vec<String> {
    let mut ids: Vec<String> = fs::read_dir(root)
        .unwrap()
        .filter_map(|e| e.ok())
        .filter(|e| e.path().is_dir())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    ids.sort();
    ids
}

/// #3140: a save that lands right before the app closes can race the process exiting before
/// the now-redundant recovery copy is actually removed, so the next launch wrongly offers to
/// recover a document that was in fact saved cleanly. `finish_recovery` (desktop hosts call it
/// on exit, the same as they wait for pending print jobs) must discard it synchronously
/// instead, with no regular tick in between — simulating closing right after Save, not after
/// however long it'd take the next normal autosave tick to notice and clean up.
#[test]
fn finish_recovery_discards_its_own_copy_for_a_document_saved_right_before_exit() {
    let profile = Temp::new();
    let mut s = session(&profile.0);
    s.run("document.setText", &json!({"text": "About to be saved"})).unwrap();
    save_now(&mut s);
    assert_eq!(records(&profile.0).len(), 1, "a recovery copy exists for the dirty document");
    // A real Save does this, then the app can close on the very next frame, with no regular
    // recovery_tick() in between to notice `!s.dirty` and queue the discard itself.
    s.dirty = false;
    assert_eq!(records(&profile.0).len(), 1, "confirms the race: setting dirty=false alone (what Save does) doesn't discard anything by itself");
    s.finish_recovery();
    assert!(records(&profile.0).is_empty(), "finish_recovery should have discarded the now-redundant copy before returning");
}

/// `tick` resets `self.id` the moment the session's document no longer matches what it last
/// saw (so it never discards under a stale identity); `finish_recovery` must guard the same
/// way. Switching documents and exiting immediately, with no regular tick in between to reset
/// that identity, must not let the *new* (clean, blank) document's state discard the
/// *previous* document's still-live recovery copy.
#[test]
fn finish_recovery_does_not_discard_a_previous_document_s_copy_after_switching() {
    let profile = Temp::new();
    let mut s = session(&profile.0);
    s.run("document.setText", &json!({"text": "The document the user is still working on"})).unwrap();
    save_now(&mut s);
    assert_eq!(records(&profile.0).len(), 1, "a recovery copy exists for the dirty document");
    s.set_document(Document::new()); // the document is replaced, with no tick() in between
    assert!(!s.dirty, "a freshly switched-to document starts clean");
    s.finish_recovery();
    assert_eq!(records(&profile.0).len(), 1, "replacing the document must not discard the previous one's recovery copy");
    assert_eq!(s.recovery_documents().len(), 1, "no open document keeps it: it is listed");
}

#[test]
fn recovery_commands_only_address_known_profile_records() {
    use crate::file_access::{AutomationRoots, confine};
    let profile = Temp::new();
    let files = Temp::new();
    let original = files.0.join("original.txt");
    fs::write(&original, b"External synthetic original").unwrap();
    let roots = AutomationRoots::new(Some(&files.0), Some(&files.0)).unwrap().unwrap();
    let mut s = session(&profile.0);
    s.run("document.setText", &json!({"text": "Recoverable synthetic draft"})).unwrap();
    save_now(&mut s);
    drop(s);
    let mut s = session(&profile.0);
    let id = s.recovery_documents()[0].id.clone();
    confine(Some(&roots), || {
        // A command cannot use a file path or choose a different storage folder.
        for bad in [original.to_string_lossy().into_owned(), "../original.txt".into()] {
            for action in ["restore", "discard"] {
                let err = s.run("file.recover", &json!({action: bad, "root": files.0})).unwrap_err();
                assert!(err.to_string().contains("no such recovery copy"), "{err}");
            }
        }
        assert_eq!(s.recovery_documents().len(), 1);
        s.run("file.recover", &json!({"restore": id})).unwrap();
        settle(&mut s);
        assert!(s.path.is_none());
        assert!(s.dirty);
        assert_eq!(s.doc.plain_text(StoryRef::Body), "Recoverable synthetic draft");
        // The restored document keeps its copy there: it isn't listed, and can't be discarded.
        assert!(s.recovery_documents().is_empty());
        let err = s.run("file.recover", &json!({"discard": id})).unwrap_err();
        assert!(err.to_string().contains("no such recovery copy"), "{err}");
        settle(&mut s);
        assert_eq!(records(&profile.0), std::slice::from_ref(&id));
    });
    assert_eq!(fs::read(&original).unwrap(), b"External synthetic original");
    assert_eq!(fs::read_dir(&files.0).unwrap().count(), 1);
}

#[test]
fn failed_write_keeps_last_valid_generation_and_discovery_falls_back() {
    let t = Temp::new();
    let id = new_id().unwrap();
    let mut store = Store::new(t.0.clone()).unwrap();
    store.save(snapshot(&id, "First valid copy")).unwrap();
    let first = store.entries[&id].path.clone();
    let bytes = fs::read(&first).unwrap();
    // Simulate a final rename failure without relying on permissions (root can bypass them).
    let obstruction = t.0.join(&id).join("snapshot-00000000000000000002.json");
    fs::create_dir(&obstruction).unwrap();
    assert!(store.save(snapshot(&id, "Failed copy")).is_err());
    assert_eq!(fs::read(&first).unwrap(), bytes);
    fs::remove_dir(obstruction).unwrap();
    store.save(snapshot(&id, "Second valid copy")).unwrap();
    let second = store.entries[&id].path.clone();
    fs::write(second, b"{truncated").unwrap();
    drop(store);
    let mut reopened = reopen_reporting_unreadable(&t.0);
    assert_eq!(load_retrying(&mut reopened, &id).document.plain_text(StoryRef::Body), "First valid copy");
    // Never reuse the corrupt generation's name or prune the valid fallback.
    reopened.save(snapshot(&id, "Third valid copy")).unwrap();
    assert_eq!(fs::read(first).unwrap(), bytes);
    assert_eq!(Store::files(&t.0.join(&id)).unwrap().len(), 2);
}

#[test]
fn size_limit_and_lossy_values_fail_without_committing() {
    let mut out = Limited { inner: Vec::new(), remaining: 3, exceeded: false };
    assert!(out.write_all(b"four").is_err());
    assert!(out.inner.is_empty());
    assert!(out.exceeded);
    let t = Temp::new();
    let id = new_id().unwrap();
    let mut store = Store::new(t.0.clone()).unwrap();
    store.save(snapshot(&id, "valid")).unwrap();
    let first = store.entries[&id].path.clone();
    let bytes = fs::read(&first).unwrap();
    let mut invalid = snapshot(&id, "invalid");
    invalid.document.last_section.page_w = f32::NAN;
    assert!(store.save(invalid).is_err_and(|e| e.permanent));
    assert_eq!(fs::read(first).unwrap(), bytes);
    assert_eq!(Store::files(&t.0.join(id)).unwrap().len(), 1);
}

/// Copies are written with picture bytes in base64 (#586 follow-up); those written before kept
/// them as arrays of numbers and are still listed and restored, bytes intact.
#[test]
fn copies_with_byte_arrays_written_before_still_restore() {
    let t = Temp::new();
    let id = new_id().unwrap();
    let mut s = snapshot(&id, "Synthetic draft with a picture");
    s.generation = 1;
    s.document.media.insert("media/image1.png".into(), Arc::new(vec![0, 1, 127, 128, 254, 255]));
    let mut value = serde_json::to_value(&s).unwrap();
    assert_eq!(value["document"]["media"]["media/image1.png"], "AAF/gP7/");
    value["document"]["media"]["media/image1.png"] = json!([0, 1, 127, 128, 254, 255]);
    private_dir(&t.0.join(&id)).unwrap();
    fs::write(t.0.join(&id).join("snapshot-00000000000000000001.json"), serde_json::to_vec(&value).unwrap()).unwrap();
    let mut store = Store::new(t.0.clone()).unwrap();
    store.scan().unwrap();
    assert_eq!(store.inventory().len(), 1);
    assert_eq!(store.load(&id).unwrap().document, s.document);
}

#[test]
fn snapshot_that_cannot_be_copied_is_not_retried_until_the_document_changes() {
    // #2625: a failure caused by the snapshot itself (here a value the format cannot keep;
    // in the field, the 256 MiB limit) used to be rewritten every interval while dirty.
    let t = Temp::new();
    let mut s = session(&t.0);
    s.run("document.setText", &json!({"text": "Synthetic draft"})).unwrap();
    s.doc.last_section.page_w = f32::NAN;
    save_now(&mut s);
    assert!(s.recovery_error().is_some());
    assert!(s.recovery_wait().is_none());
    due_now(&mut s);
    s.recovery_tick();
    assert!(!s.recovery_busy(), "the unchanged document was snapshotted again");
    assert!(s.recovery_error().is_some());
    // An edit tries again.
    s.doc.last_section.page_w = 612.0;
    s.run("text.insert", &json!({"text": "!"})).unwrap();
    save_now(&mut s);
    assert!(s.recovery_error().is_none());
    assert_eq!(records(&t.0).len(), 1);
}

#[test]
fn recovery_warning_clears_only_after_the_failed_copy_succeeds() {
    let t = Temp::new();
    let mut s = session(&t.0);
    s.run("text.insert", &json!({"text": "First draft"})).unwrap();
    s.doc.last_section.page_w = f32::NAN;
    save_now(&mut s);
    let warning = s.recovery_error().unwrap().to_owned();
    assert_eq!(s.status, warning);
    // The desktop takes command feedback out of the session after a command.
    assert_eq!(std::mem::take(&mut s.status), warning);
    s.recovery_tick();
    assert_eq!(s.status, warning);
    let first = s.document_id();
    s.run("file.new", &json!({})).unwrap();
    s.run("text.insert", &json!({"text": "Other draft"})).unwrap();
    save_now(&mut s);
    assert_eq!(s.recovery_error(), Some(warning.as_str()));
    s.activate(first).unwrap();
    s.run("edit.undo", &json!({})).unwrap();
    due_now(&mut s);
    s.recovery_tick();
    assert!(s.recovery_busy());
    assert_eq!(s.status, warning);
    assert_eq!(s.recovery_error(), Some(warning.as_str()));
    settle(&mut s);
    assert_eq!(s.recovery_error(), None);
    assert!(s.status.is_empty());
}

#[test]
fn a_late_write_failure_does_not_follow_a_replaced_document() {
    let t = Temp::new();
    let mut s = session(&t.0);
    s.run("text.insert", &json!({"text": "Old draft"})).unwrap();
    s.doc.last_section.page_w = f32::NAN;
    due_now(&mut s);
    s.recovery_tick();
    assert!(s.recovery_busy());
    s.set_document(Document::from_text("Replacement"));
    settle(&mut s);
    assert_eq!(s.recovery_error(), None);
}

#[test]
fn blocking_cleanup_ignores_a_replaced_drafts_late_failure() {
    for protect in [true, false] {
        let t = Temp::new();
        let mut s = session(&t.0);
        s.run("text.insert", &json!({"text": "Old draft"})).unwrap();
        s.doc.last_section.page_w = f32::NAN;
        due_now(&mut s);
        s.recovery_tick();
        assert!(s.recovery_busy());
        s.set_document(Document::from_text("Replacement"));
        if protect {
            s.clear_recovery_before_password().unwrap();
        } else {
            s.finish_recovery();
        }
        assert_eq!(s.recovery_error(), None);
        assert!(s.status.is_empty());
    }
}

#[test]
fn a_warning_waits_for_a_command_message_then_returns_after_consumption() {
    let t = Temp::new();
    let mut s = session(&t.0);
    s.run("text.insert", &json!({"text": "Draft"})).unwrap();
    s.doc.last_section.page_w = f32::NAN;
    s.status = "Command result".into();
    save_now(&mut s);
    let warning = s.recovery_error().unwrap().to_owned();
    assert_eq!(std::mem::take(&mut s.status), "Command result");
    s.recovery_tick();
    assert_eq!(std::mem::take(&mut s.status), warning);
    s.recovery_tick();
    assert_eq!(s.status, warning);
}

#[test]
fn polling_a_successful_discard_separates_another_drafts_write_warning() {
    let t = Temp::new();
    let id = new_id().unwrap();
    Store::new(t.0.clone()).unwrap().save(snapshot(&id, "Other draft")).unwrap();
    let mut s = session(&t.0);
    s.run("text.insert", &json!({"text": "Current draft"})).unwrap();
    s.doc.last_section.page_w = f32::NAN;
    save_now(&mut s);
    let warning = s.recovery_error().unwrap().to_owned();
    s.run("file.recover", &json!({"discard": id})).unwrap();
    settle(&mut s);
    let result = s.run("file.recover", &json!({})).unwrap();
    assert_eq!(result["busy"], false);
    assert!(result["documents"].as_array().unwrap().is_empty());
    assert!(result["error"].is_null());
    assert_eq!(result["warning"], warning);
    assert_eq!(s.recovery_error(), Some(warning.as_str()));
}

#[test]
fn recovery_retry_preserves_a_newer_status() {
    let t = Temp::new();
    let mut s = session(&t.0);
    s.run("text.insert", &json!({"text": "Draft"})).unwrap();
    s.doc.last_section.page_w = f32::NAN;
    save_now(&mut s);
    assert!(s.recovery_error().is_some());
    s.run("edit.undo", &json!({})).unwrap();
    s.status = "A newer message".into();
    s.recovery_tick();
    assert_eq!(s.status, "A newer message");
    save_now(&mut s);
    assert_eq!(s.recovery_error(), None);
    assert_eq!(s.status, "A newer message");
}

#[test]
fn failed_pruning_cannot_push_a_record_beyond_the_discovery_limit() {
    let t = Temp::new();
    let id = new_id().unwrap();
    let mut store = Store::new(t.0.clone()).unwrap();
    store.save(snapshot(&id, "Last valid copy")).unwrap();
    let first = store.entries[&id].path.clone();
    let bytes = fs::read(&first).unwrap();
    // A failed cleanup must not allow the next write to exceed the reader's bound.
    for n in 2..=MAX_FILES {
        fs::write(t.0.join(&id).join(format!("snapshot-{n:020}.json")), b"{truncated").unwrap();
    }
    assert!(store.save(snapshot(&id, "New copy")).is_err());
    assert_eq!(fs::read(first).unwrap(), bytes);
    drop(store);
    let mut reopened = reopen_reporting_unreadable(&t.0);
    assert_eq!(load_retrying(&mut reopened, &id).document.plain_text(StoryRef::Body), "Last valid copy");
}

#[test]
fn failed_first_write_does_not_consume_a_record_slot() {
    let t = Temp::new();
    let mut store = Store::new(t.0.clone()).unwrap();
    let mut invalid = snapshot(&new_id().unwrap(), "Synthetic draft");
    invalid.document.last_section.page_w = f32::NAN;
    assert!(store.save(invalid).is_err());
    assert!(store.directories().unwrap().is_empty());
}

#[test]
fn discovery_reclaims_a_crashed_first_write_but_keeps_valid_records() {
    let t = Temp::new();
    let id = new_id().unwrap();
    let empty = new_id().unwrap();
    let mut store = Store::new(t.0.clone()).unwrap();
    store.save(snapshot(&id, "Valid synthetic draft")).unwrap();
    drop(store);
    let dir = t.0.join(&empty);
    private_dir(&dir).unwrap();
    fs::write(dir.join(format!("pending-{}.tmp", new_id().unwrap())), b"{unfinished").unwrap();
    let mut reopened = Store::new(t.0.clone()).unwrap();
    reopened.scan().unwrap();
    assert!(!dir.exists());
    assert_eq!(load_retrying(&mut reopened, &id).document.plain_text(StoryRef::Body), "Valid synthetic draft");
}

#[test]
fn live_records_are_locked_and_discard_releases_storage() {
    let t = Temp::new();
    let id = new_id().unwrap();
    let mut owner = Store::new(t.0.clone()).unwrap();
    owner.save(snapshot(&id, "live")).unwrap();
    let mut other = Store::new(t.0.clone()).unwrap();
    other.scan().unwrap();
    assert!(other.inventory().is_empty());
    assert!(other.discard(&id).is_err());
    assert!(other.discard("../outside").is_err());
    drop(owner);
    other.scan().unwrap();
    assert_eq!(other.inventory().len(), 1);
    other.discard(&id).unwrap();
    assert!(!t.0.join(id).exists(), "discard must release the record slot");
}

#[test]
fn new_draft_restarts_restores_unsaved_and_explicitly_discards() {
    let t = Temp::new();
    let mut s = session(&t.0);
    s.run("text.insert", &json!({"text": "Unsaved synthetic draft"})).unwrap();
    save_now(&mut s);
    assert!(s.recovery_wait().is_none(), "unchanged documents must not schedule idle work");
    let expected = s.doc.clone();
    drop(s);
    let mut s = session(&t.0);
    let id = s.recovery_documents()[0].id.clone();
    s.run("file.recover", &json!({"restore": id})).unwrap();
    settle(&mut s);
    assert_eq!(s.doc, expected);
    assert!(s.dirty && s.path.is_none());
    assert!(s.recovery_documents().is_empty(), "the restored document keeps the copy");
    // A crash leaves the restored document's copy, in the same record.
    drop(s);
    let mut s = session(&t.0);
    assert_eq!(s.recovery_documents().len(), 1);
    s.run("file.recover", &json!({"discard": id})).unwrap();
    settle(&mut s);
    save_now(&mut s);
    assert!(s.recovery_documents().is_empty());
    assert!(records(&t.0).is_empty());
}

#[test]
fn existing_file_is_unchanged_and_successful_save_removes_copy() {
    let t = Temp::new();
    let file = t.0.join("original.docx");
    let root = t.0.join("profile");
    crate::io::save_path(&file, &Document::from_text("Original business note")).unwrap();
    let original = fs::read(&file).unwrap();
    let mut s = session(&root);
    s.run("file.open", &json!({"path": file})).unwrap();
    s.run("text.insert", &json!({"text": "Unsaved edit. "})).unwrap();
    save_now(&mut s);
    let expected = s.doc.clone();
    drop(s);
    let mut s = session(&root);
    let id = s.recovery_documents()[0].id.clone();
    s.run("file.recover", &json!({"restore": id})).unwrap();
    settle(&mut s);
    assert_eq!(s.doc, expected);
    assert!(s.path.is_none() && s.dirty);
    assert_eq!(fs::read(&file).unwrap(), original);
    let saved = t.0.join("recovered.json");
    s.run("file.save", &json!({"path": saved})).unwrap();
    settle(&mut s);
    assert!(records(&root).is_empty());
    assert_eq!(fs::read(file).unwrap(), original);
}

#[test]
fn password_barrier_clears_in_flight_plaintext_and_blocks_new_copies() {
    let t = Temp::new();
    let mut s = session(&t.0);
    s.run("text.insert", &json!({"text": "Confidential synthetic draft"})).unwrap();
    due_now(&mut s);
    s.recovery_tick();
    assert!(s.recovery_busy());
    s.run("file.encrypt", &json!({"password": "synthetic-password"})).unwrap();
    assert!(records(&t.0).is_empty());
    s.run("text.insert", &json!({"text": "More confidential edits"})).unwrap();
    save_now(&mut s);
    assert!(fs::read_dir(&t.0).unwrap().next().is_none());
    // Removing protection makes future recovery possible again.
    s.run("file.encrypt", &json!({"password": null})).unwrap();
    save_now(&mut s);
    assert_eq!(records(&t.0).len(), 1);
}

#[test]
fn shutdown_reports_cleanup_failure_alongside_another_drafts_write_warning() {
    let t = Temp::new();
    let mut s = session(&t.0);
    s.run("text.insert", &json!({"text": "Saved work"})).unwrap();
    save_now(&mut s);
    let dir = t.0.join(records(&t.0).remove(0));
    fs::write(dir.join("unexpected"), b"unexpected").unwrap();
    let first = s.document_id();
    s.run("file.new", &json!({})).unwrap();
    s.run("text.insert", &json!({"text": "Other draft"})).unwrap();
    s.doc.last_section.page_w = f32::NAN;
    save_now(&mut s);
    let warning = s.recovery_error().unwrap().to_owned();
    s.with_document(first, |s| s.dirty = false).unwrap();
    let mut messages = Vec::new();
    s.finish_recovery_with(|error| messages.push(error.to_owned()));
    let cleanup = s.recovery.as_ref().unwrap().error.as_ref().expect("unexpected file blocks cleanup");
    assert_ne!(cleanup, &warning);
    assert!(messages.contains(cleanup), "the shutdown log needs the discard error");
    assert!(messages.contains(&warning));
    assert_eq!(s.recovery_error(), Some(warning.as_str()));
}

#[test]
fn failed_password_cleanup_rejects_protection_and_preserves_snapshot() {
    let t = Temp::new();
    let mut s = session(&t.0);
    s.run("text.insert", &json!({"text": "Synthetic text"})).unwrap();
    save_now(&mut s);
    let id = records(&t.0).remove(0);
    let dir = t.0.join(id);
    // An unknown file prevents removal: don't report that plaintext was purged.
    let first = Store::files(&dir).unwrap()[0].clone();
    let bytes = fs::read(&first).unwrap();
    fs::write(dir.join("unexpected"), b"unexpected").unwrap();
    assert!(s.run("file.encrypt", &json!({"password": "synthetic-password"})).is_err());
    assert!(s.password.is_none());
    assert_eq!(fs::read(first).unwrap(), bytes);
}

#[test]
fn delayed_restore_cannot_replace_new_edits() {
    let t = Temp::new();
    let mut s = session(&t.0);
    s.run("text.insert", &json!({"text": "Saved draft"})).unwrap();
    save_now(&mut s);
    drop(s);
    let mut s = session(&t.0);
    let id = s.recovery_documents()[0].id.clone();
    s.run("file.recover", &json!({"restore": id})).unwrap();
    s.run("text.insert", &json!({"text": "New work"})).unwrap();
    settle(&mut s);
    assert_eq!(s.doc.plain_text(StoryRef::Body), "New work");
    assert!(s.recovery_error().unwrap().contains("document changed"));
    let failure = s.recovery_error().unwrap().to_owned();
    save_now(&mut s);
    assert_eq!(s.run("file.recover", &json!({})).unwrap()["error"], failure);
}

/// A restore asked for in one document lands in that document, even when another document
/// is active while the copy loads.
#[test]
fn delayed_restore_lands_in_the_document_that_asked_for_it() {
    let t = Temp::new();
    let mut s = session(&t.0);
    s.run("text.insert", &json!({"text": "Saved draft"})).unwrap();
    save_now(&mut s);
    drop(s);
    let mut s = session(&t.0);
    let first = s.document_id();
    let id = s.recovery_documents()[0].id.clone();
    s.run("file.recover", &json!({"restore": id})).unwrap();
    s.run("file.new", &json!({})).unwrap();
    let second = s.document_id();
    s.run("text.insert", &json!({"text": "Other work"})).unwrap();
    settle(&mut s);
    assert_eq!(s.doc.plain_text(StoryRef::Body), "Other work", "the active document is left alone");
    assert_eq!(s.run("file.recover", &json!({})).unwrap()["busy"], true, "the requested restore is still pending");
    s.activate(first).unwrap();
    settle(&mut s);
    assert_eq!(s.run("file.recover", &json!({})).unwrap()["busy"], false);
    assert_eq!(s.doc.plain_text(StoryRef::Body), "Saved draft");
    assert_eq!(s.with_document(second, |s| s.doc.plain_text(StoryRef::Body)).unwrap(), "Other work");
    assert_eq!(s.documents().len(), 2);
}

fn waiting_for_inactive_target(root: &Path) -> (Session, u64, String) {
    let id = new_id().unwrap();
    Store::new(root.to_owned()).unwrap().save(snapshot(&id, "Saved draft")).unwrap();
    let mut s = session(root);
    let target = s.document_id();
    s.run("file.recover", &json!({"restore": id})).unwrap();
    s.run("file.new", &json!({})).unwrap();
    settle(&mut s);
    assert_eq!(s.run("file.recover", &json!({})).unwrap()["busy"], true);
    (s, target, id)
}

#[test]
fn changing_an_inactive_restore_target_releases_recovery_without_switching_documents() {
    let t = Temp::new();
    let (mut s, target, id) = waiting_for_inactive_target(&t.0);
    let active = s.document_id();
    s.with_document(target, |s| s.run("text.insert", &json!({"text": "New work"})).unwrap()).unwrap();
    assert_eq!(s.document_id(), active);
    settle(&mut s);
    let result = s.run("file.recover", &json!({})).unwrap();
    assert_eq!(result["busy"], false, "{result}");
    assert!(result["error"].as_str().is_some_and(|error| error.contains("cancelled")), "{result}");
    assert_eq!(s.document_id(), active);

    s.run("file.recover", &json!({"refresh": true})).unwrap();
    settle(&mut s);
    assert!(s.recovery_documents().iter().any(|copy| copy.id == id));
    s.run("file.recover", &json!({"discard": id})).unwrap();
    settle(&mut s);
    assert!(!s.recovery_documents().iter().any(|copy| copy.id == id));
    s.activate(target).unwrap();
    settle(&mut s);
    assert_eq!(s.doc.plain_text(StoryRef::Body), "New work");
}

#[test]
fn naming_or_saving_a_blank_target_cancels_a_pending_restore() {
    for save in [false, true] {
        for return_before_tick in [false, true] {
            let t = Temp::new();
            let (mut s, target, id) = waiting_for_inactive_target(&t.0);
            let path = t.0.join("Named.docx");
            s.with_document(target, |s| {
                if save {
                    s.run("file.saveAs", &json!({"path": path})).unwrap();
                } else {
                    s.run("file.rename", &json!({"name": "Named"})).unwrap();
                }
                assert!(!s.is_untouched_blank());
            })
            .unwrap();
            if return_before_tick {
                s.activate(target).unwrap();
            }
            let active = s.document_id();
            settle(&mut s);
            let result = s.run("file.recover", &json!({})).unwrap();
            assert_eq!(result["busy"], false, "{result}");
            assert!(result["error"].as_str().is_some_and(|error| error.contains("cancelled")), "{result}");
            assert_eq!(s.document_id(), active);
            assert!(s.recovery_documents().iter().any(|copy| copy.id == id));
            s.activate(target).unwrap();
            settle(&mut s);
            assert!(s.doc.plain_text(StoryRef::Body).is_empty());
            if save {
                assert_eq!(s.path.as_ref(), Some(&path));
            } else {
                assert_eq!(s.file_name.as_deref(), Some("Named"));
            }
        }
    }
}

#[test]
fn protecting_an_inactive_restore_target_cancels_even_without_a_text_edit() {
    let t = Temp::new();
    let (mut s, target, _) = waiting_for_inactive_target(&t.0);
    let active = s.document_id();
    s.with_document(target, |s| s.run("file.encrypt", &json!({"password": "synthetic-password"})).unwrap()).unwrap();
    settle(&mut s);
    let result = s.run("file.recover", &json!({})).unwrap();
    assert_eq!(result["busy"], false, "{result}");
    assert!(result["error"].as_str().is_some_and(|error| error.contains("cancelled")), "{result}");
    assert_eq!(s.document_id(), active);
    assert!(s.with_document(target, |s| s.password.is_some()).unwrap());
}

#[test]
fn removing_a_new_password_before_the_next_tick_does_not_revive_a_restore() {
    for reactivate in [false, true] {
        let t = Temp::new();
        let (mut s, target, id) = waiting_for_inactive_target(&t.0);
        s.with_document(target, |s| {
            s.run("file.encrypt", &json!({"password": "synthetic-password"})).unwrap();
            s.run("file.encrypt", &json!({"password": null})).unwrap();
        })
        .unwrap();
        if reactivate {
            s.activate(target).unwrap();
        }
        settle(&mut s);
        let result = s.run("file.recover", &json!({})).unwrap();
        assert_eq!(result["busy"], false, "{result}");
        assert!(result["error"].as_str().is_some_and(|error| error.contains("cancelled")), "{result}");
        assert!(s.recovery_documents().iter().any(|copy| copy.id == id));
        assert!(s.with_document(target, |s| s.doc.plain_text(StoryRef::Body).is_empty()).unwrap());
    }
}

#[test]
fn cancelling_a_restore_does_not_hide_another_drafts_failed_copy() {
    let t = Temp::new();
    let (mut s, target, _) = waiting_for_inactive_target(&t.0);
    s.run("text.insert", &json!({"text": "Other draft"})).unwrap();
    s.doc.last_section.page_w = f32::NAN;
    save_now(&mut s);
    let warning = s.recovery_error().unwrap().to_owned();
    s.close_document(target).unwrap();
    settle(&mut s);
    let result = s.run("file.recover", &json!({})).unwrap();
    assert!(result["error"].as_str().is_some_and(|error| error.contains("cancelled")), "{result}");
    assert_eq!(result["warning"], warning);
    assert_eq!(s.recovery_error(), Some(warning.as_str()));
    let cancellation = result["error"].as_str().unwrap();
    assert!(s.recovery_notices().eq([cancellation, warning.as_str()]));
    s.doc.last_section.page_w = 612.0;
    s.run("text.insert", &json!({"text": "!"})).unwrap();
    save_now(&mut s);
    let retry = s.run("file.recover", &json!({})).unwrap();
    assert!(retry["warning"].is_null());
    assert_eq!(retry["error"], result["error"]);
    assert!(s.recovery_notices().eq([cancellation]));
}

#[test]
fn a_refresh_cannot_replace_the_result_of_a_restore_waiting_for_its_document() {
    let t = Temp::new();
    let (mut s, target, _) = waiting_for_inactive_target(&t.0);
    let refresh = s.run("file.recover", &json!({"refresh": true}));
    s.close_document(target).unwrap();
    settle(&mut s);
    let result = s.run("file.recover", &json!({})).unwrap();
    assert_eq!(result["busy"], false);
    assert!(result["error"].as_str().is_some_and(|error| error.contains("cancelled")), "{result}");
    assert!(refresh.is_err(), "only a poll can proceed while the restore is pending");
    s.run("file.recover", &json!({"refresh": true})).unwrap();
    settle(&mut s);
    assert!(s.run("file.recover", &json!({})).unwrap()["error"].is_null());
}

#[test]
fn opening_protected_file_and_password_save_never_leave_plaintext_copies() {
    let t = Temp::new();
    let original = t.0.join("protected.docx");
    let root = t.0.join("profile");
    crate::io::save_path_with(
        &original,
        &Document::from_text("Synthetic confidential note"),
        Some("synthetic-password"),
        &crate::io::ExportOptions::default(),
    )
    .unwrap();
    let bytes = fs::read(&original).unwrap();
    let mut s = session(&root);
    s.run("file.open", &json!({"path": original, "password": "synthetic-password"})).unwrap();
    s.run("text.insert", &json!({"text": "Confidential edit"})).unwrap();
    save_now(&mut s);
    assert!(fs::read_dir(&root).unwrap().next().is_none());
    assert_eq!(fs::read(&original).unwrap(), bytes);
    s.run("file.new", &json!({})).unwrap();
    s.run("text.insert", &json!({"text": "New confidential draft"})).unwrap();
    save_now(&mut s);
    assert_eq!(records(&root).len(), 1);
    let saved = t.0.join("saved.docx");
    s.run("file.save", &json!({"path": saved, "password": "synthetic-password"})).unwrap();
    settle(&mut s);
    assert!(fs::read_dir(root).unwrap().next().is_none());
    assert_eq!(fs::read(original).unwrap(), bytes);
}

/// Each open document keeps its own recovery copy: switching between documents doesn't start
/// a new copy of either.
#[test]
fn each_open_document_keeps_its_own_copy() {
    let t = Temp::new();
    let mut s = session(&t.0);
    let first = s.document_id();
    s.run("text.insert", &json!({"text": "First synthetic draft"})).unwrap();
    save_now(&mut s);
    s.run("file.new", &json!({})).unwrap();
    settle(&mut s);
    s.run("text.insert", &json!({"text": "Second synthetic draft"})).unwrap();
    save_now(&mut s);
    s.activate(first).unwrap();
    s.run("text.insert", &json!({"text": ", edited"})).unwrap();
    save_now(&mut s);
    assert_eq!(records(&t.0).len(), 2, "one copy per document");
    assert!(s.recovery_documents().is_empty(), "the copies open documents keep are not listed");
}

#[test]
fn protection_after_document_switch_does_not_discard_another_draft() {
    let t = Temp::new();
    let mut s = session(&t.0);
    s.run("text.insert", &json!({"text": "First synthetic draft"})).unwrap();
    save_now(&mut s);
    let first = s.document_id();
    s.run("file.new", &json!({})).unwrap();
    // Protection can be commanded before the host's next recovery tick.
    s.run("file.encrypt", &json!({"password": "synthetic-password"})).unwrap();
    settle(&mut s);
    assert!(s.with_document(first, |s| s.recovery_slot.id.is_some()).unwrap());
    assert_eq!(records(&t.0).len(), 1, "the first draft is kept");
}

/// Two dirty documents, one of them parked since before its first copy: both get copies once
/// their interval has passed, without being made active.
#[test]
fn parked_documents_keep_their_copies() {
    let t = Temp::new();
    let mut s = session(&t.0);
    s.run("text.insert", &json!({"text": "Parked synthetic draft"})).unwrap();
    let parked = s.document_id();
    s.run("file.new", &json!({})).unwrap();
    s.run("text.insert", &json!({"text": "Active synthetic draft"})).unwrap();
    let active = s.document_id();
    assert_ne!(parked, active);
    save_now(&mut s);
    assert_eq!(s.document_id(), active, "the parked document was not made active");
    assert_eq!(records(&t.0).len(), 2, "both documents have copies");
    // An edit to the parked document reaches its copy too.
    s.with_document(parked, |s| s.run("text.insert", &json!({"text": ", edited"})).unwrap()).unwrap();
    let id = s.with_document(parked, |s| s.recovery_slot.id.clone()).unwrap().unwrap();
    save_now(&mut s);
    drop(s);
    let mut store = Store::new(t.0.clone()).unwrap();
    store.scan().unwrap();
    assert_eq!(load_retrying(&mut store, &id).document.plain_text(StoryRef::Body), "Parked synthetic draft, edited");
}

/// Closing a dirty document and saving another delete both their copies; a third document
/// keeps its own.
#[test]
fn closing_or_saving_a_document_deletes_only_its_copy() {
    let t = Temp::new();
    let files = Temp::new();
    let mut s = session(&t.0);
    let mut ids = Vec::new();
    for text in ["Closed draft", "Saved draft", "Kept draft"] {
        if !ids.is_empty() {
            s.run("file.new", &json!({})).unwrap();
        }
        s.run("text.insert", &json!({"text": text})).unwrap();
        ids.push(s.document_id());
    }
    save_now(&mut s);
    assert_eq!(records(&t.0).len(), 3);
    let kept = s.recovery_slot.id.clone().unwrap();
    s.close_document(ids[0]).unwrap();
    s.with_document(ids[1], |s| s.run("file.save", &json!({"path": files.0.join("saved.json")})).unwrap()).unwrap();
    settle(&mut s);
    assert_eq!(records(&t.0), [kept], "only the open dirty document's copy is left");
    assert!(s.recovery_documents().is_empty());
}

/// A crash with two dirty documents leaves two copies; the next run lists both and restores
/// each into a document of its own, beside the work already there.
#[test]
fn a_crash_leaves_every_dirty_document_s_copy() {
    let t = Temp::new();
    let mut s = session(&t.0);
    s.run("text.insert", &json!({"text": "First synthetic draft"})).unwrap();
    s.run("file.new", &json!({})).unwrap();
    s.run("text.insert", &json!({"text": "Second synthetic draft"})).unwrap();
    save_now(&mut s);
    drop(s); // no finish_recovery: the process died
    let mut s = session(&t.0);
    let copies = s.recovery_documents();
    assert_eq!(copies.len(), 2);
    s.run("text.insert", &json!({"text": "Work in progress"})).unwrap();
    let work = s.document_id();
    for copy in &copies {
        s.run("file.recover", &json!({"restore": copy.id})).unwrap();
        settle(&mut s);
    }
    assert!(s.recovery_documents().is_empty(), "the restored documents keep their copies");
    let mut texts: Vec<String> = s.documents().iter().map(|d| s.with_document(d.id, |s| s.doc.plain_text(StoryRef::Body)).unwrap()).collect();
    texts.sort();
    assert_eq!(texts, ["First synthetic draft", "Second synthetic draft", "Work in progress"]);
    assert!(s.with_document(work, |s| s.dirty).unwrap());
}

/// A clean exit deletes the copies of documents saved or closed since their last copy, the
/// parked ones' too, and keeps the dirty ones'.
#[test]
fn finish_recovery_covers_every_open_document() {
    let t = Temp::new();
    let files = Temp::new();
    let mut s = session(&t.0);
    let mut ids = Vec::new();
    for text in ["Saved draft", "Closed draft", "Dirty draft"] {
        if !ids.is_empty() {
            s.run("file.new", &json!({})).unwrap();
        }
        s.run("text.insert", &json!({"text": text})).unwrap();
        ids.push(s.document_id());
    }
    save_now(&mut s);
    assert_eq!(records(&t.0).len(), 3);
    let dirty = s.recovery_slot.id.clone().unwrap();
    // No tick between these and the exit.
    s.with_document(ids[0], |s| s.run("file.save", &json!({"path": files.0.join("saved.json")})).unwrap()).unwrap();
    s.close_document(ids[1]).unwrap();
    s.finish_recovery();
    assert_eq!(records(&t.0), [dirty]);
}

/// Removing a record's emptied folder waits out a file Windows hasn't finished deleting (another
/// process, such as an antivirus scanner, still has it open, so the folder isn't empty yet: os
/// error 145), which made saving with a password, and discarding a closed document's copy, fail
/// now and then. It doesn't wait on other errors, nor forever.
#[test]
fn removing_a_record_folder_waits_for_files_still_being_deleted() {
    let not_empty = || io::Error::from(io::ErrorKind::DirectoryNotEmpty);
    let mut pending = 3;
    let removed = remove_record_dir(Path::new("record"), |_| {
        if pending > 0 {
            pending -= 1;
            Err(not_empty())
        } else {
            Ok(())
        }
    });
    assert!(removed.is_ok(), "{removed:?}");
    assert_eq!(pending, 0);
    let mut calls = 0;
    let stuck = remove_record_dir(Path::new("record"), |_| {
        calls += 1;
        Err(not_empty())
    });
    assert_eq!(stuck.map_err(|e| e.kind()), Err(io::ErrorKind::DirectoryNotEmpty));
    assert_eq!(calls, REMOVE_RETRIES + 1);
    let mut calls = 0;
    let denied = remove_record_dir(Path::new("record"), |_| {
        calls += 1;
        Err(io::Error::from(io::ErrorKind::PermissionDenied))
    });
    assert_eq!(denied.map_err(|e| e.kind()), Err(io::ErrorKind::PermissionDenied));
    assert_eq!(calls, 1);
}

#[test]
fn interrupted_in_place_save_backup_is_discovered_restored_and_discarded() {
    let profile = Temp::new();
    let files = Temp::new();
    let dest = files.0.join("contract.docx");
    let orig_bytes = crate::io::save_bytes("contract.docx", &Document::from_text("Intact before interrupted overwrite.")).unwrap();
    // Simulate a crash mid-overwrite: destination is half-written/corrupted, while the
    // pre-save backup and its durable manifest remain under `<recovery_root>/in-place/<id>/`.
    fs::write(&dest, b"CORRUPT_HALF_WRITTEN").unwrap();
    let id = new_id().unwrap();
    let ip_dir = in_place_dir(&profile.0).join(&id);
    private_dir(&ip_dir).unwrap();
    fs::write(ip_dir.join("backup.bin"), &orig_bytes).unwrap();
    let manifest = InPlaceBackupManifest {
        version: 1,
        id: id.clone(),
        destination: dest.clone(),
        name: "contract.docx".into(),
        saved_at: crate::cmd::now_iso(),
        external_backup: None,
        expires_at_unix_secs: None,
        routine_retention: false,
        backup_fingerprint: None,
    };
    fs::write(ip_dir.join("manifest.json"), serde_json::to_vec(&manifest).unwrap()).unwrap();

    let mut s = session(&profile.0);
    let docs = s.recovery_documents();
    assert_eq!(docs.len(), 1);
    assert_eq!(docs[0].id, id);
    assert_eq!(docs[0].name, "contract.docx");

    s.run("file.recover", &json!({"restore": id})).unwrap();
    settle(&mut s);
    assert_eq!(s.doc.plain_text(StoryRef::Body), "Intact before interrupted overwrite.");
    assert!(s.recovery_documents().is_empty(), "restored document holds its backup slot");

    // Discard via closing / Don't Save removes the in-place backup folder cleanly.
    s.discard_recovery_copy();
    s.finish_recovery();
    assert!(!ip_dir.exists());

    // Re-create a separate interrupted backup with staged.bin too, and verify explicit discard removes both.
    let id2 = new_id().unwrap();
    let ip_dir2 = in_place_dir(&profile.0).join(&id2);
    private_dir(&ip_dir2).unwrap();
    fs::write(ip_dir2.join("backup.bin"), &orig_bytes).unwrap();
    fs::write(ip_dir2.join("staged.bin"), b"staged replacement").unwrap();
    let manifest2 = InPlaceBackupManifest {
        version: 1,
        id: id2.clone(),
        destination: dest.clone(),
        name: "contract.docx".into(),
        saved_at: crate::cmd::now_iso(),
        external_backup: None,
        expires_at_unix_secs: None,
        routine_retention: false,
        backup_fingerprint: None,
    };
    fs::write(ip_dir2.join("manifest.json"), serde_json::to_vec(&manifest2).unwrap()).unwrap();

    // Also create an orphaned post-save dir (manifest.json already removed, leftover backup.bin + staged.bin).
    let orphan_id = new_id().unwrap();
    let orphan_dir = in_place_dir(&profile.0).join(&orphan_id);
    private_dir(&orphan_dir).unwrap();
    fs::write(orphan_dir.join("backup.bin"), b"stale backup").unwrap();
    fs::write(orphan_dir.join("staged.bin"), b"stale staged").unwrap();

    let mut s2 = session(&profile.0);
    assert!(!orphan_dir.exists(), "orphaned backup without manifest.json must be swept on scan");
    assert_eq!(s2.recovery_documents().len(), 1);
    s2.run("file.recover", &json!({"discard": id2})).unwrap();
    settle(&mut s2);
    assert!(s2.recovery_documents().is_empty());
    assert!(!ip_dir2.exists());
    let _ = dest;
}

#[test]
fn in_place_backup_survives_failed_snapshot_save_and_prunes_on_commit() {
    let profile = Temp::new();
    let files = Temp::new();
    let dest = files.0.join("report.docx");
    let orig_bytes = crate::io::save_bytes("report.docx", &Document::from_text("Original before failure.")).unwrap();

    let id = new_id().unwrap();
    let ip_dir = in_place_dir(&profile.0).join(&id);
    private_dir(&ip_dir).unwrap();
    fs::write(ip_dir.join("backup.bin"), &orig_bytes).unwrap();
    let manifest = InPlaceBackupManifest {
        version: 1,
        id: id.clone(),
        destination: dest.clone(),
        name: "report.docx".into(),
        saved_at: crate::cmd::now_iso(),
        external_backup: None,
        expires_at_unix_secs: None,
        routine_retention: false,
        backup_fingerprint: None,
    };
    fs::write(ip_dir.join("manifest.json"), serde_json::to_vec(&manifest).unwrap()).unwrap();

    // Exhaust disk budget via another record so Store::save fails before committing.
    let blocker_id = new_id().unwrap();
    let blocker_dir = profile.0.join(&blocker_id);
    private_dir(&blocker_dir).unwrap();
    let blocker_file = blocker_dir.join("snapshot-00000000000000000001.json");
    let f = File::create(&blocker_file).unwrap();
    f.set_len(DISK_BUDGET).unwrap();
    drop(f);

    let mut store = Store::new(profile.0.clone()).unwrap();
    let _ = store.scan();
    let loaded = load_retrying(&mut store, &id);
    assert_eq!(loaded.document.plain_text(StoryRef::Body), "Original before failure.");
    assert!(store.locks.contains_key(&(LockKind::InPlace, id.clone())));
    assert!(!store.locks.contains_key(&(LockKind::Snapshot, id.clone())));

    // Failed snapshot save must clean only the empty snapshot dir and preserve backup.bin + in-place lock.
    let err = store.save(snapshot(&id, "Edited after restore")).unwrap_err();
    assert!(!err.message.is_empty());
    assert!(ip_dir.join("backup.bin").exists());
    assert!(ip_dir.join("manifest.json").exists());
    assert!(store.locks.contains_key(&(LockKind::InPlace, id.clone())));

    // Once disk budget is available, committing the replacement snapshot prunes the in-place backup and retires its lock.
    fs::remove_dir_all(&blocker_dir).unwrap();
    store.save(snapshot(&id, "Edited after restore")).unwrap();
    assert!(!ip_dir.exists());
    assert!(!store.locks.contains_key(&(LockKind::InPlace, id.clone())));
    assert!(store.locks.contains_key(&(LockKind::Snapshot, id)));
}

#[test]
fn in_place_discovery_accepts_up_to_300_mib_and_rejects_above() {
    let profile = Temp::new();
    let id_ok = new_id().unwrap();
    let dir_ok = in_place_dir(&profile.0).join(&id_ok);
    private_dir(&dir_ok).unwrap();
    let f_ok = File::create(dir_ok.join("backup.bin")).unwrap();
    f_ok.set_len(260 << 20).unwrap();
    drop(f_ok);
    let m_ok = InPlaceBackupManifest {
        version: 1,
        id: id_ok.clone(),
        destination: profile.0.join("big.docx"),
        name: "big.docx".into(),
        saved_at: crate::cmd::now_iso(),
        external_backup: None,
        expires_at_unix_secs: None,
        routine_retention: false,
        backup_fingerprint: None,
    };
    fs::write(dir_ok.join("manifest.json"), serde_json::to_vec(&m_ok).unwrap()).unwrap();

    let mut store = Store::new(profile.0.clone()).unwrap();
    store.scan().unwrap();
    assert_eq!(store.inventory().iter().map(|i| i.id.as_str()).collect::<Vec<_>>(), vec![id_ok.as_str()]);

    let id_over = new_id().unwrap();
    let dir_over = in_place_dir(&profile.0).join(&id_over);
    private_dir(&dir_over).unwrap();
    let f_over = File::create(dir_over.join("backup.bin")).unwrap();
    f_over.set_len(MAX_IN_PLACE_BACKUP_BYTES + 1).unwrap();
    drop(f_over);
    let m_over = InPlaceBackupManifest {
        version: 1,
        id: id_over,
        destination: profile.0.join("too-big.docx"),
        name: "too-big.docx".into(),
        saved_at: crate::cmd::now_iso(),
        external_backup: None,
        expires_at_unix_secs: None,
        routine_retention: false,
        backup_fingerprint: None,
    };
    fs::write(dir_over.join("manifest.json"), serde_json::to_vec(&m_over).unwrap()).unwrap();

    let mut store2 = Store::new(profile.0.clone()).unwrap();
    assert!(store2.scan().is_err());
    assert_eq!(store2.inventory().iter().map(|i| i.id.as_str()).collect::<Vec<_>>(), vec![id_ok.as_str()]);
}

#[test]
fn committing_snapshot_retires_in_place_backup_while_keeping_staged_separately_recoverable() {
    let profile = Temp::new();
    let files = Temp::new();
    let dest = files.0.join("contract.docx");
    let orig_bytes = crate::io::save_bytes("contract.docx", &Document::from_text("Previous version from backup.")).unwrap();
    let staged_bytes = crate::io::save_bytes("contract.docx", &Document::from_text("New version from staged.")).unwrap();

    let id = new_id().unwrap();
    let ip_dir = in_place_dir(&profile.0).join(&id);
    private_dir(&ip_dir).unwrap();
    fs::write(ip_dir.join("backup.bin"), &orig_bytes).unwrap();
    fs::write(ip_dir.join("staged.bin"), &staged_bytes).unwrap();
    let manifest = InPlaceBackupManifest {
        version: 1,
        id: id.clone(),
        destination: dest.clone(),
        name: "contract.docx".into(),
        saved_at: crate::cmd::now_iso(),
        external_backup: None,
        expires_at_unix_secs: None,
        routine_retention: false,
        backup_fingerprint: None,
    };
    fs::write(ip_dir.join("manifest.json"), serde_json::to_vec(&manifest).unwrap()).unwrap();

    let mut store = Store::new(profile.0.clone()).unwrap();
    store.scan().unwrap();
    let loaded = load_retrying(&mut store, &id);
    assert_eq!(loaded.document.plain_text(StoryRef::Body), "Previous version from backup.");

    // Committing a recovery snapshot supersedes `backup.bin`, but must keep `staged.bin` separately recoverable.
    store.save(snapshot(&id, "Edited recovered version")).unwrap();
    assert!(!ip_dir.exists(), "superseded backup.bin dir should be retired");

    let inv = store.inventory();
    assert_eq!(inv.len(), 2, "both the committed snapshot and the promoted staged copy should be listed");
    let staged_id = inv.iter().map(|info| info.id.clone()).find(|entry_id| entry_id != &id).expect("staged entry must exist");

    // Re-scanning from disk sees both entries and loads the staged version under its own ID.
    drop(store);
    let mut store2 = Store::new(profile.0.clone()).unwrap();
    store2.scan().unwrap();
    let staged_loaded = load_retrying(&mut store2, &staged_id);
    assert_eq!(staged_loaded.document.plain_text(StoryRef::Body), "New version from staged.");

    // Discarding the snapshot record leaves the separately promoted staged entry intact until explicitly discarded.
    store2.discard(&id).unwrap();
    assert_eq!(store2.inventory().iter().map(|i| i.id.as_str()).collect::<Vec<_>>(), vec![staged_id.as_str()]);
    store2.discard(&staged_id).unwrap();
    assert!(store2.inventory().is_empty());
    let _ = dest;
}

#[test]
fn scan_in_place_ignores_would_block_and_reports_non_contention_lock_errors() {
    let profile = Temp::new();
    let id = new_id().unwrap();
    let ip_base = in_place_dir(&profile.0);
    let ip_dir = ip_base.join(&id);
    private_dir(&ip_dir).unwrap();
    let orig_bytes = crate::io::save_bytes("note.docx", &Document::from_text("Recovered note.")).unwrap();
    fs::write(ip_dir.join("backup.bin"), &orig_bytes).unwrap();
    let manifest = InPlaceBackupManifest {
        version: 1,
        id: id.clone(),
        destination: profile.0.join("note.docx"),
        name: "note.docx".into(),
        saved_at: crate::cmd::now_iso(),
        external_backup: None,
        expires_at_unix_secs: None,
        routine_retention: false,
        backup_fingerprint: None,
    };
    fs::write(ip_dir.join("manifest.json"), serde_json::to_vec(&manifest).unwrap()).unwrap();

    // Contention (`WouldBlock`) on owner.lock skips the live entry without failing the scan.
    let owner_lock_path = ip_dir.join("owner.lock");
    let owner_guard = private_file(&owner_lock_path, false).unwrap();
    owner_guard.lock().unwrap();
    let mut store_blocked = Store::new(profile.0.clone()).unwrap();
    store_blocked.scan().unwrap();
    assert!(store_blocked.inventory().is_empty());
    drop(owner_guard);

    // Non-WouldBlock error on owner.lock (e.g. a directory blocking the lock path) is reported.
    fs::remove_file(&owner_lock_path).unwrap();
    fs::create_dir(&owner_lock_path).unwrap();
    let mut store_owner_err = Store::new(profile.0.clone()).unwrap();
    assert!(store_owner_err.scan().is_err());
    fs::remove_dir(&owner_lock_path).unwrap();

    // Contention (`WouldBlock`) on in-place.lock skips without failing the scan.
    let reg_lock = lock_in_place_registration(&ip_base).unwrap();
    let mut store_reg_blocked = Store::new(profile.0.clone()).unwrap();
    store_reg_blocked.scan().unwrap();
    assert!(store_reg_blocked.inventory().is_empty());
    drop(reg_lock);

    // Non-WouldBlock error on in-place.lock (a directory at the lock path) is reported.
    let reg_lock_path = ip_base.with_file_name("in-place.lock");
    fs::remove_file(&reg_lock_path).unwrap();
    fs::create_dir(&reg_lock_path).unwrap();
    let mut store_reg_err = Store::new(profile.0.clone()).unwrap();
    assert!(store_reg_err.scan().is_err());
}

#[test]
fn retained_move_aside_backup_expires_on_scan_and_is_reclaimable_via_file_recover() {
    let profile = Temp::new();
    let files = Temp::new();
    let dest = files.0.join("contract.docx");
    let orig_bytes = crate::io::save_bytes("contract.docx", &Document::from_text("Retained original.")).unwrap();

    // 1. Active routine retained backup: does not pollute recovery_documents(), counts as retained, and is reclaimable.
    let active_dir = files.0.join(".wordcraft-save-backup-dir-100-1.tmp");
    private_dir(&active_dir).unwrap();
    let active_orig = active_dir.join("backup.orig");
    fs::write(&active_orig, &orig_bytes).unwrap();
    let active_id = new_id().unwrap();
    let active_ip_dir = in_place_dir(&profile.0).join(&active_id);
    private_dir(&active_ip_dir).unwrap();
    let active_manifest = InPlaceBackupManifest {
        version: 1,
        id: active_id,
        destination: dest.clone(),
        name: "contract.docx".into(),
        saved_at: crate::cmd::now_iso(),
        external_backup: Some(active_orig),
        expires_at_unix_secs: Some(unix_secs_now().saturating_add(3600)),
        routine_retention: true,
        backup_fingerprint: None,
    };
    fs::write(active_ip_dir.join("manifest.json"), serde_json::to_vec(&active_manifest).unwrap()).unwrap();

    // 2. Expired retained backup: swept automatically during initial scan().
    let expired_dir = files.0.join(".wordcraft-save-backup-dir-100-2.tmp");
    private_dir(&expired_dir).unwrap();
    let expired_orig = expired_dir.join("backup.orig");
    fs::write(&expired_orig, &orig_bytes).unwrap();
    let expired_id = new_id().unwrap();
    let expired_ip_dir = in_place_dir(&profile.0).join(&expired_id);
    private_dir(&expired_ip_dir).unwrap();
    let expired_manifest = InPlaceBackupManifest {
        version: 1,
        id: expired_id,
        destination: dest.clone(),
        name: "contract.docx".into(),
        saved_at: crate::cmd::now_iso(),
        external_backup: Some(expired_orig),
        expires_at_unix_secs: Some(1),
        routine_retention: true,
        backup_fingerprint: None,
    };
    fs::write(expired_ip_dir.join("manifest.json"), serde_json::to_vec(&expired_manifest).unwrap()).unwrap();

    // 3. Stale registration whose external backup was already pruned: swept automatically on scan().
    let stale_id = new_id().unwrap();
    let stale_ip_dir = in_place_dir(&profile.0).join(&stale_id);
    private_dir(&stale_ip_dir).unwrap();
    let stale_manifest = InPlaceBackupManifest {
        version: 1,
        id: stale_id,
        destination: dest.clone(),
        name: "contract.docx".into(),
        saved_at: crate::cmd::now_iso(),
        external_backup: Some(files.0.join(".wordcraft-save-backup-dir-100-3.tmp").join("backup.orig")),
        expires_at_unix_secs: Some(unix_secs_now().saturating_add(3600)),
        routine_retention: true,
        backup_fingerprint: None,
    };
    fs::write(stale_ip_dir.join("manifest.json"), serde_json::to_vec(&stale_manifest).unwrap()).unwrap();

    let mut s = session(&profile.0);
    assert!(!expired_dir.exists(), "expired backup dir must be removed on scan");
    assert!(!expired_ip_dir.exists(), "expired recovery registration must be removed on scan");
    assert!(!stale_ip_dir.exists(), "stale registration must be removed on scan");
    assert!(s.recovery_documents().is_empty(), "routine retained backup must not trigger crash recovery list");
    assert_eq!(s.recovery_retained_backup_count(), 1);

    let status = s.run("file.recover", &json!({})).unwrap();
    assert_eq!(status["retainedBackupCount"], 1);

    s.run("file.recover", &json!({"reclaimBackups": true})).unwrap();
    settle(&mut s);
    assert_eq!(s.recovery_retained_backup_count(), 0);
    assert!(!active_dir.exists(), "reclaiming backups must remove retained backup folder");
    assert!(!active_ip_dir.exists(), "reclaiming backups must remove recovery registration");

    // 4. Non-routine retained backup (e.g. concurrent modification): listed in recovery_documents() and discardable.
    let conflict_dir = files.0.join(".wordcraft-save-backup-dir-100-4.tmp");
    private_dir(&conflict_dir).unwrap();
    let conflict_orig = conflict_dir.join("backup.orig");
    fs::write(&conflict_orig, &orig_bytes).unwrap();
    let conflict_id = new_id().unwrap();
    let conflict_ip_dir = in_place_dir(&profile.0).join(&conflict_id);
    private_dir(&conflict_ip_dir).unwrap();
    let conflict_manifest = InPlaceBackupManifest {
        version: 1,
        id: conflict_id.clone(),
        destination: dest,
        name: "contract.docx".into(),
        saved_at: crate::cmd::now_iso(),
        external_backup: Some(conflict_orig),
        expires_at_unix_secs: Some(unix_secs_now().saturating_add(3600)),
        routine_retention: false,
        backup_fingerprint: None,
    };
    fs::write(conflict_ip_dir.join("manifest.json"), serde_json::to_vec(&conflict_manifest).unwrap()).unwrap();

    let mut s2 = session(&profile.0);
    assert_eq!(s2.recovery_retained_backup_count(), 0);
    assert_eq!(s2.recovery_documents().iter().map(|d| d.id.as_str()).collect::<Vec<_>>(), vec![conflict_id.as_str()]);
    s2.run("file.recover", &json!({"discard": conflict_id})).unwrap();
    settle(&mut s2);
    assert!(s2.recovery_documents().is_empty());
    assert!(!conflict_dir.exists(), "discarding a conflicted retained backup must remove its folder");
    assert!(!conflict_ip_dir.exists(), "discarding must remove recovery registration");
}

#[test]
fn reclaim_discovers_new_registrations_and_exposes_changed_retained_backups() {
    let profile = Temp::new();
    let files = Temp::new();
    let dest = files.0.join("notes.docx");
    let orig_bytes = crate::io::save_bytes("notes.docx", &Document::from_text("Original notes.")).unwrap();

    // Start the session before any retained backup exists on disk.
    let mut s = session(&profile.0);
    assert_eq!(s.recovery_retained_backup_count(), 0);
    assert!(s.recovery_documents().is_empty());

    // 1. Register an unchanged routine-retention external backup after startup without calling refresh.
    let unchanged_dir = files.0.join(".wordcraft-save-backup-dir-200-1.tmp");
    private_dir(&unchanged_dir).unwrap();
    let unchanged_orig = unchanged_dir.join("backup.orig");
    fs::write(&unchanged_orig, &orig_bytes).unwrap();
    let unchanged_fp = crate::io::backup_file_fingerprint(&unchanged_orig).unwrap();
    let unchanged_id = new_id().unwrap();
    let unchanged_ip_dir = in_place_dir(&profile.0).join(&unchanged_id);
    private_dir(&unchanged_ip_dir).unwrap();
    let unchanged_manifest = InPlaceBackupManifest {
        version: 1,
        id: unchanged_id,
        destination: dest.clone(),
        name: "notes.docx".into(),
        saved_at: crate::cmd::now_iso(),
        external_backup: Some(unchanged_orig),
        expires_at_unix_secs: Some(unix_secs_now().saturating_add(3600)),
        routine_retention: true,
        backup_fingerprint: Some(unchanged_fp),
    };
    fs::write(unchanged_ip_dir.join("manifest.json"), serde_json::to_vec(&unchanged_manifest).unwrap()).unwrap();

    // 2. Register a routine-retention external backup that was modified after verification.
    let changed_dir = files.0.join(".wordcraft-save-backup-dir-200-2.tmp");
    private_dir(&changed_dir).unwrap();
    let changed_orig = changed_dir.join("backup.orig");
    fs::write(&changed_orig, &orig_bytes).unwrap();
    let before_fp = crate::io::backup_file_fingerprint(&changed_orig).unwrap();
    let late_bytes = crate::io::save_bytes("notes.docx", &Document::from_text("Late external write.")).unwrap();
    fs::write(&changed_orig, &late_bytes).unwrap();
    let changed_id = new_id().unwrap();
    let changed_ip_dir = in_place_dir(&profile.0).join(&changed_id);
    private_dir(&changed_ip_dir).unwrap();
    let changed_manifest = InPlaceBackupManifest {
        version: 1,
        id: changed_id.clone(),
        destination: dest,
        name: "notes.docx".into(),
        saved_at: crate::cmd::now_iso(),
        external_backup: Some(changed_orig.clone()),
        expires_at_unix_secs: Some(1),
        routine_retention: true,
        backup_fingerprint: Some(before_fp),
    };
    fs::write(changed_ip_dir.join("manifest.json"), serde_json::to_vec(&changed_manifest).unwrap()).unwrap();

    // Calling reclaimBackups directly (without a separate refresh) must discover and reclaim the unchanged
    // backup while exposing the changed backup as a recovery copy.
    s.run("file.recover", &json!({"reclaimBackups": true})).unwrap();
    settle(&mut s);
    assert!(!unchanged_dir.exists(), "unchanged retained backup must be reclaimed");
    assert!(!unchanged_ip_dir.exists(), "unchanged registration must be removed");
    assert!(changed_orig.exists(), "changed retained backup must not be deleted");
    assert_eq!(s.recovery_retained_backup_count(), 0);
    assert_eq!(s.recovery_documents().iter().map(|d| d.id.as_str()).collect::<Vec<_>>(), vec![changed_id.as_str()]);
}

#[test]
fn refresh_preserves_pending_flag_when_worker_is_busy() {
    let profile = Temp::new();
    let mut r = Recovery::start(profile.0.clone(), Arc::new(|| {})).unwrap();
    let initial = r.receive(true).unwrap();
    r.apply(initial);
    assert!(r.documents.is_empty());

    // Start a scan so the worker is busy when `request_refresh` and `refresh` run.
    r.refresh().unwrap();
    assert!(r.busy);
    r.request_refresh();
    assert!(r.refresh_pending);
    assert!(r.refresh().is_err(), "refresh while worker is busy must fail");
    assert!(r.refresh_pending, "failed refresh while busy must preserve refresh_pending");

    let inflight = r.receive(true).unwrap();
    r.apply(inflight);
    assert!(r.documents.is_empty());

    // Register a new recovery copy now; the preserved `refresh_pending` flag must trigger a scan on tick.
    let id = new_id().unwrap();
    let ip_dir = in_place_dir(&profile.0).join(&id);
    private_dir(&ip_dir).unwrap();
    let orig_bytes = crate::io::save_bytes("deferred.docx", &Document::from_text("Deferred discovery.")).unwrap();
    fs::write(ip_dir.join("backup.bin"), &orig_bytes).unwrap();
    let manifest = InPlaceBackupManifest {
        version: 1,
        id: id.clone(),
        destination: profile.0.join("deferred.docx"),
        name: "deferred.docx".into(),
        saved_at: crate::cmd::now_iso(),
        external_backup: None,
        expires_at_unix_secs: None,
        routine_retention: false,
        backup_fingerprint: None,
    };
    fs::write(ip_dir.join("manifest.json"), serde_json::to_vec(&manifest).unwrap()).unwrap();

    r.tick(std::iter::empty(), Instant::now()).unwrap();
    assert!(!r.refresh_pending);
    let refreshed = r.receive(true).unwrap();
    r.apply(refreshed);
    assert_eq!(r.documents.iter().map(|d| d.id.as_str()).collect::<Vec<_>>(), vec![id.as_str()]);
}

#[test]
fn reclaim_reclaims_healthy_targets_during_partial_scan_and_stops_on_fatal_scan_error() {
    let profile = Temp::new();
    let files = Temp::new();
    let dest = files.0.join("notes.docx");
    let orig_bytes = crate::io::save_bytes("notes.docx", &Document::from_text("Healthy backup.")).unwrap();

    let healthy_dir = files.0.join(".wordcraft-save-backup-dir-300-1.tmp");
    private_dir(&healthy_dir).unwrap();
    let healthy_orig = healthy_dir.join("backup.orig");
    fs::write(&healthy_orig, &orig_bytes).unwrap();
    let healthy_fp = crate::io::backup_file_fingerprint(&healthy_orig).unwrap();
    let healthy_id = new_id().unwrap();
    let healthy_ip_dir = in_place_dir(&profile.0).join(&healthy_id);
    private_dir(&healthy_ip_dir).unwrap();
    let healthy_manifest = InPlaceBackupManifest {
        version: 1,
        id: healthy_id,
        destination: dest,
        name: "notes.docx".into(),
        saved_at: crate::cmd::now_iso(),
        external_backup: Some(healthy_orig.clone()),
        expires_at_unix_secs: Some(unix_secs_now().saturating_add(3600)),
        routine_retention: true,
        backup_fingerprint: Some(healthy_fp),
    };
    fs::write(healthy_ip_dir.join("manifest.json"), serde_json::to_vec(&healthy_manifest).unwrap()).unwrap();

    // Add an unrelated corrupt snapshot record that triggers a partial-read warning during scan.
    let corrupt_id = new_id().unwrap();
    let corrupt_dir = profile.0.join(&corrupt_id);
    private_dir(&corrupt_dir).unwrap();
    fs::write(corrupt_dir.join("snapshot-00000000000000000001.json"), b"{corrupt json").unwrap();

    let mut store = Store::new(profile.0.clone()).unwrap();
    let err = store.reclaim_retained_backups().unwrap_err();
    assert!(err.contains("could not be read"), "expected partial-read warning, got: {err}");
    assert!(!healthy_dir.exists(), "healthy retained backup must still be reclaimed during partial scan");
    assert!(!healthy_ip_dir.exists(), "healthy retained registration must be removed during partial scan");
    assert_eq!(store.retained_backup_count(), 0);

    // Fatal scan error must never proceed to reclaim entries already cached in `store.in_place_entries`.
    let fatal_profile = Temp::new();
    let fatal_dir = files.0.join(".wordcraft-save-backup-dir-300-2.tmp");
    private_dir(&fatal_dir).unwrap();
    let fatal_orig = fatal_dir.join("backup.orig");
    fs::write(&fatal_orig, &orig_bytes).unwrap();
    let fatal_fp = crate::io::backup_file_fingerprint(&fatal_orig).unwrap();
    let fatal_id = new_id().unwrap();
    let fatal_ip_dir = in_place_dir(&fatal_profile.0).join(&fatal_id);
    private_dir(&fatal_ip_dir).unwrap();
    let fatal_manifest = InPlaceBackupManifest {
        version: 1,
        id: fatal_id,
        destination: files.0.join("fatal.docx"),
        name: "fatal.docx".into(),
        saved_at: crate::cmd::now_iso(),
        external_backup: Some(fatal_orig.clone()),
        expires_at_unix_secs: Some(unix_secs_now().saturating_add(3600)),
        routine_retention: true,
        backup_fingerprint: Some(fatal_fp),
    };
    fs::write(fatal_ip_dir.join("manifest.json"), serde_json::to_vec(&fatal_manifest).unwrap()).unwrap();

    let mut fatal_store = Store::new(fatal_profile.0.clone()).unwrap();
    fatal_store.scan().unwrap();
    assert_eq!(fatal_store.retained_backup_count(), 1);
    let moved_ip_base = fatal_profile.0.join("in-place-moved");
    fs::rename(in_place_dir(&fatal_profile.0), &moved_ip_base).unwrap();
    fs::write(in_place_dir(&fatal_profile.0), b"not a directory").unwrap();

    let fatal_err = fatal_store.reclaim_retained_backups().unwrap_err();
    assert!(fatal_err.contains("not a directory"), "{fatal_err}");
    assert!(fatal_orig.exists(), "fatal scan failure must not proceed to reclamation");
    assert!(moved_ip_base.exists());
}

#[test]
fn cleanup_preserves_backup_modified_between_scan_and_reclaim_or_expiry() {
    let profile = Temp::new();
    let files = Temp::new();
    let dest = files.0.join("contract.docx");
    let orig_bytes = crate::io::save_bytes("contract.docx", &Document::from_text("Before late write.")).unwrap();
    let late_bytes = crate::io::save_bytes("contract.docx", &Document::from_text("After late write.")).unwrap();

    // 1. Reclaim race: unchanged during scan(), modified before discard_in_place_dir_checked commits.
    let reclaim_dir = files.0.join(".wordcraft-save-backup-dir-400-1.tmp");
    private_dir(&reclaim_dir).unwrap();
    let reclaim_orig = reclaim_dir.join("backup.orig");
    fs::write(&reclaim_orig, &orig_bytes).unwrap();
    fs::write(reclaim_dir.join("committed"), b"marker").unwrap();
    let reclaim_fp = crate::io::backup_file_fingerprint(&reclaim_orig).unwrap();
    let reclaim_id = new_id().unwrap();
    let reclaim_ip_dir = in_place_dir(&profile.0).join(&reclaim_id);
    private_dir(&reclaim_ip_dir).unwrap();
    let reclaim_manifest = InPlaceBackupManifest {
        version: 1,
        id: reclaim_id.clone(),
        destination: dest.clone(),
        name: "contract.docx".into(),
        saved_at: crate::cmd::now_iso(),
        external_backup: Some(reclaim_orig.clone()),
        expires_at_unix_secs: Some(unix_secs_now().saturating_add(3600)),
        routine_retention: true,
        backup_fingerprint: Some(reclaim_fp.clone()),
    };
    fs::write(reclaim_ip_dir.join("manifest.json"), serde_json::to_vec(&reclaim_manifest).unwrap()).unwrap();

    let mut store = Store::new(profile.0.clone()).unwrap();
    store.scan().unwrap();
    assert_eq!(store.retained_backup_count(), 1);
    assert!(store.inventory().is_empty());

    // Simulate an existing writer modifying backup.orig between scan and cleanup.
    fs::write(&reclaim_orig, &late_bytes).unwrap();
    store.discard_in_place_dir_checked(&reclaim_id, &reclaim_ip_dir, true, Some(&reclaim_fp)).unwrap();
    assert!(reclaim_orig.exists(), "changed backup.orig must be preserved when modified before reclaim");
    assert_eq!(fs::read(&reclaim_orig).unwrap(), late_bytes);
    assert!(!reclaim_dir.join("committed").exists());
    let updated_manifest = read_in_place_manifest(&reclaim_ip_dir.join("manifest.json"), &reclaim_id).unwrap();
    assert!(!updated_manifest.routine_retention);
    assert_eq!(updated_manifest.expires_at_unix_secs, None);
    assert_eq!(store.retained_backup_count(), 0);
    assert_eq!(store.inventory().iter().map(|d| d.id.as_str()).collect::<Vec<_>>(), vec![reclaim_id.as_str()]);

    // 2. Expiry cleanup: locked file check in cleanup_external_backup preserves mismatched content and scan exposes it.
    let expiry_dir = files.0.join(".wordcraft-save-backup-dir-400-2.tmp");
    private_dir(&expiry_dir).unwrap();
    let expiry_orig = expiry_dir.join("backup.orig");
    fs::write(&expiry_orig, &orig_bytes).unwrap();
    let expiry_fp = crate::io::backup_file_fingerprint(&expiry_orig).unwrap();
    fs::write(&expiry_orig, &late_bytes).unwrap();
    assert!(matches!(cleanup_external_backup(&expiry_orig, true, Some(&expiry_fp)).unwrap(), ExternalBackupCleanup::PreservedModified));
    assert!(expiry_orig.exists(), "expired backup with mismatched fingerprint must be preserved");

    let expiry_id = new_id().unwrap();
    let expiry_ip_dir = in_place_dir(&profile.0).join(&expiry_id);
    private_dir(&expiry_ip_dir).unwrap();
    let expiry_manifest = InPlaceBackupManifest {
        version: 1,
        id: expiry_id.clone(),
        destination: dest,
        name: "contract.docx".into(),
        saved_at: crate::cmd::now_iso(),
        external_backup: Some(expiry_orig.clone()),
        expires_at_unix_secs: Some(1),
        routine_retention: true,
        backup_fingerprint: Some(expiry_fp),
    };
    fs::write(expiry_ip_dir.join("manifest.json"), serde_json::to_vec(&expiry_manifest).unwrap()).unwrap();
    store.scan().unwrap();
    assert!(expiry_orig.exists(), "expired modified backup must survive scan expiry cleanup");
    let demoted_expiry = read_in_place_manifest(&expiry_ip_dir.join("manifest.json"), &expiry_id).unwrap();
    assert!(!demoted_expiry.routine_retention);
    assert_eq!(demoted_expiry.expires_at_unix_secs, None);
    assert_eq!(store.inventory().iter().filter(|d| d.id == expiry_id).count(), 1);
}

#[test]
fn manifest_persistence_is_atomic_and_propagates_errors() {
    let profile = Temp::new();
    let files = Temp::new();
    let dest = files.0.join("report.docx");
    let orig_bytes = crate::io::save_bytes("report.docx", &Document::from_text("Initial.")).unwrap();
    let late_bytes = crate::io::save_bytes("report.docx", &Document::from_text("Changed externally.")).unwrap();

    let ext_dir = files.0.join(".wordcraft-save-backup-dir-500-1.tmp");
    private_dir(&ext_dir).unwrap();
    let ext_orig = ext_dir.join("backup.orig");
    fs::write(&ext_orig, &orig_bytes).unwrap();
    let before_fp = crate::io::backup_file_fingerprint(&ext_orig).unwrap();

    let id = new_id().unwrap();
    let ip_dir = in_place_dir(&profile.0).join(&id);
    private_dir(&ip_dir).unwrap();
    let initial_manifest = InPlaceBackupManifest {
        version: 1,
        id: id.clone(),
        destination: dest,
        name: "report.docx".into(),
        saved_at: crate::cmd::now_iso(),
        external_backup: Some(ext_orig.clone()),
        expires_at_unix_secs: Some(unix_secs_now().saturating_add(3600)),
        routine_retention: true,
        backup_fingerprint: Some(before_fp.clone()),
    };
    write_in_place_manifest(&ip_dir, &initial_manifest).unwrap();

    // Simulate a partial write / ENOSPC error before rename: previous manifest must stay intact and readable.
    let mut updated_manifest = initial_manifest.clone();
    updated_manifest.routine_retention = false;
    updated_manifest.expires_at_unix_secs = None;
    let err = write_in_place_manifest_with(&ip_dir, &updated_manifest, |file, encoded| {
        file.write_all(&encoded[..encoded.len() / 2])?;
        Err(io::Error::other("simulated ENOSPC"))
    })
    .unwrap_err();
    assert!(err.to_string().contains("simulated ENOSPC"));
    let remaining_tmps: Vec<_> =
        fs::read_dir(&ip_dir).unwrap().map(|e| e.unwrap().file_name()).filter(|name| is_pending_in_place_manifest(name)).collect();
    assert!(remaining_tmps.is_empty(), "failed manifest update must clean up its temp file");
    let preserved = read_in_place_manifest(&ip_dir.join("manifest.json"), &id).unwrap();
    assert!(preserved.routine_retention);
    assert_eq!(preserved.backup_fingerprint.as_deref(), Some(before_fp.as_str()));

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        // Restores the folder's mode even if an assertion panics, so the temp folder can be removed.
        struct Restore(PathBuf, fs::Permissions);
        impl Drop for Restore {
            fn drop(&mut self) {
                let _ = fs::set_permissions(&self.0, self.1.clone());
            }
        }

        // The record's lock exists before the folder turns read-only, so the scan gets as far as
        // updating the manifest (which needs a new temp file in the folder) and fails there.
        private_file(&ip_dir.join("owner.lock"), false).unwrap();
        fs::write(&ext_orig, &late_bytes).unwrap();
        let _restore = Restore(ip_dir.clone(), fs::metadata(&ip_dir).unwrap().permissions());
        fs::set_permissions(&ip_dir, fs::Permissions::from_mode(0o500)).unwrap();

        // Running as root, the folder isn't read-only to us and nothing fails: skip the check.
        if fs::File::create(ip_dir.join("probe")).is_err() {
            let mut store = Store::new(profile.0.clone()).unwrap();
            let scan_err = store.scan().unwrap_err();
            assert!(scan_err.contains("could not be read"), "{scan_err}");
            let reclaim_err = store.discard_in_place_dir_checked(&id, &ip_dir, true, Some(&before_fp)).unwrap_err();
            assert!(!reclaim_err.is_empty());

            drop(_restore);
            // Because the failed update did not truncate `manifest.json`, the next scan recovers and exposes it.
            store.scan().unwrap();
            assert_eq!(store.retained_backup_count(), 0);
            assert_eq!(store.inventory().iter().map(|d| d.id.as_str()).collect::<Vec<_>>(), vec![id.as_str()]);
        } else {
            let _ = fs::remove_file(ip_dir.join("probe"));
        }
    }
    let _ = late_bytes;
}
