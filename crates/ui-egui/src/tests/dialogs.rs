use super::*;
use crate::dialogs::host::FormHost;
use crate::dialogs::{RecipientDraft, RecipientListDialog};
use craft::host::{AppInfo, Host, Picked, ScriptedFiles};
use std::sync::Arc;

/// One frame of the app in `ctx`, so the dialog host shows, settles and answers what was asked
/// since the last one. A test keeps one context, so what the host keeps in egui memory lasts
/// between frames.
fn pump(a: &mut WordApp, ctx: &egui::Context) {
    crate::test_harness::pass(ctx, a, egui::RawInput::default());
}

/// An app on `document` whose file service is `files` (app.H1).
fn app_over(files: &Arc<ScriptedFiles>, document: wordcraft_doc::Document) -> WordApp {
    let host = Host::builder(AppInfo { id: "wordcraft-test", name: "WordCraft", version: "0" }).files(files.clone()).build();
    WordApp::new(Session::new(document), Services::default()).with_host(Arc::new(host))
}

/// A file dropped on the window, as the platform delivers it.
#[cfg(not(target_arch = "wasm32"))]
fn drop_file(a: &mut WordApp, path: &std::path::Path) {
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    drop_files(a, vec![craft::platform::open::DroppedFile { path: Some(path.to_path_buf()), name, bytes: None, handle: None }]);
}

/// The key of the dialog the host has open, if any.
fn open_key(a: &WordApp) -> Option<String> {
    a.dialog_host.open_dialogs().into_iter().find_map(|d| d.key)
}

/// The JSON fields of the open dialog `key`.
fn fields_of(a: &WordApp, key: &str) -> Option<Value> {
    a.dialog_host.open_dialogs().into_iter().find(|d| d.key.as_deref() == Some(key)).and_then(|d| d.fields)
}

/// #4857: with the whole table selected, a row check box the rows differ in shows as mixed and
/// changes nothing left alone; clicked, OK sets it for every selected row.
#[test]
fn table_properties_dialog_sets_every_selected_row() {
    let mut a = app();
    a.run("insert.table", json!({"rows": 3, "cols": 2})).unwrap();
    a.run("table.properties", json!({"allowBreak": false})).unwrap();
    a.run("table.selectTable", json!({})).unwrap();
    a.run("table.properties", json!({})).unwrap();
    let ctx = crate::test_harness::context();
    pump(&mut a, &ctx);
    let Some(host) = a.dialog_host.get::<FormHost<dialogs::TableProperties>>() else { panic!("no table dialog: {:?}", open_key(&a)) };
    let mixed = &host.form().form.mixed;
    assert!(mixed.contains("allowBreak") && !mixed.contains("headerRow"), "{mixed:?}");
    // OK with the mixed box left alone changes no row.
    let rows_breaking = |a: &WordApp| {
        let (tp, _, _) = a.session.sel.focus.path.cell().unwrap();
        a.session.doc.table(a.session.sel.focus.story, &tp).unwrap().rows.iter().map(|r| r.props.cant_split).collect::<Vec<_>>()
    };
    let before = rows_breaking(&a);
    let depth = a.session.undo_depth();
    let id = a.dialog_host.open_dialogs().first().map(|d| d.id).expect("the dialog is open");
    // The held OK files on the first confirm after a shown pass and finishes on a later one (S-L291): the
    // return says nothing, the passes and the document do.
    let _ = a.dialog_host.confirm_by_id(&ctx, id);
    for _ in 0..3 {
        pump(&mut a, &ctx);
    }
    assert!(a.dialog_host.open_dialogs().is_empty(), "OK closes the dialog");
    assert_eq!(rows_breaking(&a), before, "a mixed box left alone changes nothing");
    assert_eq!(a.session.undo_depth(), depth, "and records no edit");
    a.run("table.selectTable", json!({})).unwrap();
    a.run("table.properties", json!({})).unwrap();

    // Drawn: one click on the mixed box turns breaking on for every row.
    let mut h = crate::test_harness::builder().with_size(egui::vec2(1440.0, 900.0)).build_eframe(|_| a);
    for _ in 0..4 {
        h.step();
    }
    h.get_by_label("Allow row to break across pages").click();
    for _ in 0..4 {
        h.step();
    }
    h.get_by_label("OK").click();
    for _ in 0..4 {
        h.step();
    }
    let a = h.state();
    assert!(a.dialog_host.open_dialogs().is_empty(), "OK closes the dialog");
    let (tp, _, _) = a.session.sel.focus.path.cell().unwrap();
    let t = a.session.doc.table(a.session.sel.focus.story, &tp).unwrap();
    assert_eq!(t.rows.iter().map(|r| r.props.cant_split).collect::<Vec<_>>(), [false, false, false]);
    let g = dialogs::TableForm::read(a).unwrap();
    assert!(g.mixed.is_empty() && g.allow_break, "reopened, the box is plainly on");
}

/// Table Layout › Cell Margins opens with the table defaults and does not replace imported
/// values until the user changes a value and confirms.
#[test]
fn cell_margins_button_preserves_existing_values_until_confirmed() {
    let mut a = app();
    a.run("insert.table", json!({"rows": 1, "cols": 1})).unwrap();
    let (tp, _, _) = a.session.sel.focus.path.cell().unwrap();
    let table = a.session.doc.table_mut(a.session.sel.focus.story, &tp).unwrap();
    table.props.cell_margins = Some([3.0, 6.0, 9.0, 12.0]);
    table.rows[0].cells[0].props.margins = Some([1.0, 2.0, 3.0, 4.0]);

    let ctx = crate::test_harness::context();
    let frame = |a: &mut WordApp| pump(a, &ctx);
    // A dialog opens once the window's context is known: after its first frame.
    frame(&mut a);
    let id = dialogs::open(&mut a, "tableCellMargins", &json!({})).expect("the dialog opens");
    frame(&mut a);
    let fields = fields_of(&a, "tableCellMargins").expect("the dialog has fields");
    let side = |k: &str| fields.get(k).and_then(Value::as_f64);
    assert_eq!((side("top"), side("left"), side("bottom"), side("right")), (Some(3.0), Some(6.0), Some(9.0), Some(12.0)));
    let depth = a.session.undo_depth();
    // The return of `confirm_by_id` is not asserted (S-L291): the held OK finishes on a later pass.
    let _ = a.dialog_host.confirm_by_id(&ctx, id);
    for _ in 0..3 {
        frame(&mut a);
    }
    let table = a.session.doc.table(a.session.sel.focus.story, &tp).unwrap();
    assert_eq!(table.props.cell_margins, Some([3.0, 6.0, 9.0, 12.0]), "an untouched dialog does not reset margins");
    assert_eq!(a.session.undo_depth(), depth, "an untouched dialog writes no table props");

    let id = dialogs::open(&mut a, "tableCellMargins", &json!({})).expect("the dialog opens");
    frame(&mut a);
    a.dialog_host.set_json_field(&ctx, id, "right", json!(18.0)).unwrap();
    frame(&mut a);
    let _ = a.dialog_host.confirm_by_id(&ctx, id);
    for _ in 0..3 {
        frame(&mut a);
    }
    let table = a.session.doc.table(a.session.sel.focus.story, &tp).unwrap();
    assert_eq!(table.props.cell_margins, Some([3.0, 6.0, 9.0, 18.0]));
    assert_eq!(table.rows[0].cells[0].props.margins, Some([1.0, 2.0, 3.0, 4.0]), "cell-specific margins remain intact");

    // A table with no direct margins stays without them: the style's or fallback margins the
    // dialog shows are not written back.
    let mut b = app();
    b.run("insert.table", json!({"rows": 1, "cols": 1})).unwrap();
    let (tp, _, _) = b.session.sel.focus.path.cell().unwrap();
    assert_eq!(b.session.doc.table(b.session.sel.focus.story, &tp).unwrap().props.cell_margins, None);
    let ctx = crate::test_harness::context();
    pump(&mut b, &ctx);
    let id = dialogs::open(&mut b, "tableCellMargins", &json!({})).expect("the dialog opens");
    pump(&mut b, &ctx);
    let depth = b.session.undo_depth();
    let _ = b.dialog_host.confirm_by_id(&ctx, id);
    for _ in 0..3 {
        pump(&mut b, &ctx);
    }
    assert_eq!(b.session.doc.table(b.session.sel.focus.story, &tp).unwrap().props.cell_margins, None, "untouched, no direct margins appear");
    assert_eq!(b.session.undo_depth(), depth);
}

/// #55: a password-protected document asks for its password (after Save Changes) instead of
/// opening blank; scripts get the error instead of a dialog; Encrypt with Password asks for one.
#[test]
fn password_protected_documents_ask_for_the_password() {
    let dir = scratch("password");
    let path = dir.join("locked.docx");
    let mut s = Session::new(wordcraft_doc::Document::from_text("Locked away"));
    s.run("file.save", &json!({"path": path.to_string_lossy(), "password": "sesame"})).unwrap();

    let ctx = crate::test_harness::context();
    let mut a = typed();
    assert!(a.execute("file.open", json!({"path": path.to_string_lossy()})).is_err(), "a script gets the error");
    assert_eq!(open_key(&a), None);
    a.run("file.open", json!({"path": path.to_string_lossy()})).unwrap();
    pump(&mut a, &ctx);
    assert_eq!(open_key(&a).as_deref(), Some("password"));
    assert!(body_text(&a).contains(UNSAVED), "nothing opens until the password fits");
    let state = fields_of(&a, "password").expect("the prompt has fields").to_string();
    assert!(state.contains("locked.docx") && !state.contains("sesame"));

    let mut b = app();
    b.run("file.encrypt", json!({})).unwrap();
    pump(&mut b, &ctx);
    assert_eq!(open_key(&b).as_deref(), Some("encryptPassword"));
    let mut c = app();
    c.run("file.encrypt", json!({"password": null})).unwrap();
    pump(&mut c, &ctx);
    assert_eq!(open_key(&c), None, "null removes the password without asking");
    let _ = std::fs::remove_dir_all(&dir);
}

/// #778: Edit Recipient List shows every record with the list's filter and sort, and its
/// Filter and Sort section maps to `mailings.filterRecipients`.
#[test]
fn recipient_list_dialog_carries_the_filter() {
    let mut a = app();
    a.run("mailings.recipients", json!({"csv": "Name,City\nAda,London\nAlan,Wilmslow\nGrace,London"})).unwrap();
    a.run(
        "mailings.filterRecipients",
        json!({"rules": [{"field": "City", "op": "equal", "value": "London"}], "sort": [{"field": "Name", "descending": true}]}),
    )
    .unwrap();
    a.run("mailings.editRecipients", json!({})).unwrap();
    pump(&mut a, &crate::test_harness::context());
    let Some(RecipientListDialog { draft: RecipientDraft { rows, filter, fields }, .. }) = a.dialog_host.get::<RecipientListDialog>() else {
        panic!("no recipient dialog")
    };
    assert_eq!(rows.len(), 3, "every record, not only the filtered ones");
    assert!(filter.open);
    let params = filter.params(fields);
    // A rule or sort key on a field renamed or removed in the table drops (#1287).
    assert_eq!(filter.params(&["Name".to_string()]), json!({"rules": [], "sort": [{"field": "Name", "descending": true}]}));
    assert_eq!(params["rules"], json!([{"field": "City", "op": "equal", "value": "London", "join": "and"}]));
    assert_eq!(params["sort"], json!([{"field": "Name", "descending": true}]));
    // Applying the dialog's filter to a reloaded list gives the same records.
    a.run("mailings.recipients", json!({"csv": "Name,City\nAda,London\nAlan,Wilmslow\nGrace,London"})).unwrap();
    a.run("mailings.filterRecipients", params).unwrap();
    let names: Vec<&str> = a.session.merge.rows.iter().map(|r| r[0].as_str()).collect();
    assert_eq!(names, ["Grace", "Ada"]);
    assert!(open_filters("recipients")[0].1.contains(&"xls"));
}

/// #1576: Find in list and "only records that will be merged" hide rows from the grid
/// without touching the list; the shown rows keep their real indices for edit and remove.
#[test]
fn recipient_list_search_and_merged_view() {
    let fields: Vec<String> = vec!["Name".into(), "City".into()];
    let rows: Vec<Vec<String>> = [["Ada", "London"], ["Alan", "Wilmslow"], ["Grace", "LONDON"], ["Émile", "Paris"]]
        .iter()
        .map(|r| r.iter().map(|c| c.to_string()).collect())
        .collect();
    let none = dialogs::visible_recipients(&rows, None, "", false);
    assert_eq!(none, [0, 1, 2, 3], "no search, no filter: every row");
    // Search: any cell, any case, including non-ASCII.
    assert_eq!(dialogs::visible_recipients(&rows, None, "london", false), [0, 2]);
    assert_eq!(dialogs::visible_recipients(&rows, None, "  AL ", false), [1], "trimmed, any case");
    assert_eq!(dialogs::visible_recipients(&rows, None, "émi", false), [3]);
    let greek = vec![vec!["ΟΣ".to_string()], vec!["ος".to_string()], vec!["Αλφα".to_string()]];
    assert_eq!(dialogs::visible_recipients(&greek, None, "ος", false), [0, 1], "final sigma matches capital sigma");
    assert_eq!(dialogs::visible_recipients(&rows, None, "ÉMI", false), [3]);
    assert!(dialogs::visible_recipients(&rows, None, "zzz", false).is_empty());
    // Filter only: City = London keeps Ada and Grace.
    let mut filter = dialogs::RecipientFilter::default();
    filter.rules.push(dialogs::FilterRow {
        field: "City".into(),
        op: wordcraft_engine::cmd::mailings::FilterOp::Equal,
        value: "London".into(),
        or: false,
    });
    let order = dialogs::merge_order(&fields, &rows, &filter).unwrap();
    assert_eq!(order, [Some(1), None, Some(2), None]);
    assert_eq!(dialogs::visible_recipients(&rows, Some(&order), "", false), [0, 1, 2, 3], "unchecked: excluded rows still shown");
    assert_eq!(dialogs::visible_recipients(&rows, Some(&order), "", true), [0, 2]);
    // Both: search within the merged records.
    assert_eq!(dialogs::visible_recipients(&rows, Some(&order), "grace", true), [2]);
    assert!(dialogs::visible_recipients(&rows, Some(&order), "alan", true).is_empty());
    // No filter: only_merged hides nothing.
    assert_eq!(dialogs::visible_recipients(&rows, None, "", true), [0, 1, 2, 3]);
    // Removing the first shown row removes the real record, not row 0.
    let shown = dialogs::visible_recipients(&rows, None, "grace", false);
    let mut edited = rows.clone();
    edited.remove(shown[0]);
    assert_eq!(edited.iter().map(|r| r[0].as_str()).collect::<Vec<_>>(), ["Ada", "Alan", "Émile"]);
    // Hostile order (shorter than the list) never panics; missing entries count as excluded.
    assert_eq!(dialogs::visible_recipients(&rows, Some(&[Some(1)]), "", true), [0]);
    // The view settings don't reach the merge.
    let mut viewed = filter.clone();
    viewed.find = "grace".into();
    viewed.only_merged = true;
    assert_eq!(viewed.params(&fields), filter.params(&fields));
}

/// #1576 review: while a cell is edited the grid keeps its rows, so a record the edit stops
/// matching stays put instead of sliding another record under the cursor; and New Entry
/// shows every row, so the new, empty entry can't be hidden.
#[test]
fn recipient_grid_holds_its_rows_while_a_cell_is_edited() {
    let mut held = None;
    // Not editing: whatever matches now.
    assert_eq!(dialogs::hold_rows(vec![0, 2], &mut held, false, 4), [0, 2]);
    assert_eq!(held, None);
    // Editing starts: the rows shown then are held…
    assert_eq!(dialogs::hold_rows(vec![0, 2], &mut held, true, 4), [0, 2]);
    // …even when the edit makes row 0 stop matching.
    assert_eq!(dialogs::hold_rows(vec![2], &mut held, true, 4), [0, 2]);
    // A held row past the end of a shrunk list is dropped, never indexed.
    assert_eq!(dialogs::hold_rows(vec![], &mut held, true, 1), [0]);
    // Editing ends: the view catches up.
    assert_eq!(dialogs::hold_rows(vec![2], &mut held, false, 4), [2]);
    assert_eq!(held, None);
    assert_eq!(dialogs::hold_rows(vec![1], &mut held, true, 4), [1], "a new edit holds the new rows");

    let mut filter = dialogs::RecipientFilter { find: "grace".into(), only_merged: true, held: Some(vec![1]), ..Default::default() };
    filter.show_all();
    assert!(filter.find.is_empty() && !filter.only_merged && filter.held.is_none());
}

/// #1576: the real Edit Recipient List grid in a harness (the dialog body, without the app
/// around it): Find, merged-only, an edit while the search hides rows, remove, New Entry.
#[test]
fn recipient_grid_edits_the_right_record_through_the_ui() {
    use egui_kittest::kittest::Queryable;
    type State = WordApp;
    let mut a = app();
    a.run("mailings.recipients", json!({"csv": "Name,City\nAda,London\nAlan,Wilmslow\nGrace,London\nÉmile,Paris"})).unwrap();
    a.run("mailings.filterRecipients", json!({"rules": [{"field": "City", "op": "equal", "value": "London"}]})).unwrap();
    dialogs::open(&mut a, "recipientList", &json!({})).expect("the dialog opens");
    let mut h = crate::test_harness::builder().with_size(egui::vec2(1440.0, 900.0)).build_eframe(|_| a);
    h.run_steps(4);
    let dlg = |h: &egui_kittest::Harness<'_, State>| {
        let d = h.state().dialog_host.get::<RecipientListDialog>().expect("the recipient dialog is open");
        (d.draft.rows.clone(), d.draft.filter.clone())
    };
    // The records the grid shows: one Remove part per row on screen.
    let cells = |h: &egui_kittest::Harness<'_, State>| h.query_all_by_label("Remove recipient").count();
    // A record's cell field, found by the text it holds.
    // A macro, as the node it finds borrows the harness for as long as the caller keeps it.
    macro_rules! cell_of {
        ($h:expr, $text:expr) => {
            $h.query_all_by_role(egui::accesskit::Role::TextInput).find(|n| n.value().as_deref() == Some($text)).expect("the record's cell is shown")
        };
    }
    let names = |h: &egui_kittest::Harness<'_, State>| dlg(h).0.iter().map(|r| r[0].clone()).collect::<Vec<_>>();
    // Find in list: the first text box. Grace is the only match.
    let find = h.query_all_by_role(egui::accesskit::Role::TextInput).next().unwrap();
    find.click();
    h.run_steps(2);
    h.query_all_by_role(egui::accesskit::Role::TextInput).next().unwrap().type_text("grace");
    h.run_steps(3);
    assert_eq!(dlg(&h).1.find, "grace");
    assert!(cells(&h) == 1, "search hides the other rows");
    // Merged-only on top of it: still Grace (London is kept).
    h.get_by_label("Show only records that will be merged").click();
    h.run_steps(3);
    assert!(dlg(&h).1.only_merged && cells(&h) == 1);
    // Edit Grace's cell to something the search no longer matches: the row stays, and the
    // edit lands on record 2, not on the first visible row's index.
    cell_of!(h, "Grace").click();
    h.run_steps(2);
    h.event(egui::Event::Key {
        key: egui::Key::A,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers { command: true, ..Default::default() },
    });
    cell_of!(h, "Grace").type_text("Zed");
    h.run_steps(3);
    assert_eq!(names(&h), ["Ada", "Alan", "Zed", "Émile"]);
    assert_eq!(dlg(&h).1.held, Some(vec![2]), "rows are held while the cell has the keyboard");
    assert_eq!(cells(&h), 1);
    // Remove the one shown record, by its Remove part.
    h.get_by_label("Remove recipient").click();
    h.run_steps(3);
    assert_eq!(names(&h), ["Ada", "Alan", "Émile"]);
    assert!(dlg(&h).1.held.is_none());
    // New Entry clears the view and appends an empty record.
    h.get_by_label("New Entry").click();
    h.run_steps(3);
    assert_eq!(dlg(&h).0, vec![vec!["Ada", "London"], vec!["Alan", "Wilmslow"], vec!["Émile", "Paris"], vec!["", ""]]);
    assert!(dlg(&h).1.find.is_empty() && !dlg(&h).1.only_merged);
}

/// Desktop: Use an Existing List… picks a file and loads it as recipients, not as a document.
#[test]
fn an_existing_list_picked_on_the_desktop_loads_recipients() {
    let dir = scratch("recipients");
    let csv = dir.join("people.csv");
    std::fs::write(&csv, "First Name,City\nAda,London\nAlan,Wilmslow\n").unwrap();
    let files = Arc::new(ScriptedFiles::answering([Picked::Paths(vec![csv.clone()])]));
    let mut a = app_over(&files, wordcraft_doc::Document::new());
    a.run("text.insert", json!({"text": UNSAVED})).unwrap();
    a.run("ui.openRecipientList", json!({})).unwrap();
    pump(&mut a, &crate::test_harness::context());
    assert_eq!(files.requests().first().map(|r| r.purpose.as_str()), Some("recipients"), "the host can offer CSV files");
    assert_eq!(a.session.merge.headers, vec!["First Name", "City"]);
    assert_eq!(a.session.merge.rows.len(), 2);
    assert!(body_text(&a).contains(UNSAVED), "the document stays open");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Web: the picked file arrives through the inbox and loads as recipients, even as .txt; a
/// CSV dropped on the page does too. Anything else afterwards opens as before.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn an_existing_list_picked_on_the_web_loads_recipients() {
    // The scripted browser host holds each pick open until the test answers it with the file contents, as the page
    // does when the person has chosen.
    let files = Arc::new(ScriptedFiles::held().in_browser());
    let contents = |name: &str, bytes: &[u8]| Picked::Contents(vec![(name.into(), bytes.to_vec())]);
    let mut a = app_over(&files, wordcraft_doc::Document::new());
    a.run("text.insert", json!({"text": UNSAVED})).unwrap();
    let ctx = crate::test_harness::context();
    assert_eq!(a.run("ui.openRecipientList", json!({})).unwrap(), json!({"pending": true}));
    assert_eq!(files.requests().first().map(|r| r.purpose.as_str()), Some("recipients"));
    files.answer(contents("people.txt", b"Name\tCity\nAda\tLondon\n"));
    pump(&mut a, &ctx);
    assert_eq!(a.session.merge.headers, vec!["Name", "City"]);
    assert!(!a.recipient_list_pending);
    assert!(body_text(&a).contains(UNSAVED), "the document stays open");
    a.run("ui.openRecipientList", json!({})).unwrap();
    files.answer(contents("more.csv", b"Name\nBo\nCy\n"));
    pump(&mut a, &ctx);
    assert_eq!(a.session.merge.rows.len(), 2);
    // A CSV picked through the picker must not turn the next .txt drop into recipients.
    a.run("ui.openRecipientList", json!({})).unwrap();
    files.answer(contents("people.csv", b"Name,City\nAda,London\n"));
    pump(&mut a, &ctx);
    assert!(!a.recipient_list_pending);
    let dir = scratch("recipients-web");
    let notes = dir.join("notes.txt");
    std::fs::write(&notes, "A plain text document.\nAnother line.\n").unwrap();
    drop_file(&mut a, &notes);
    pump(&mut a, &ctx);
    assert_eq!(prompt(&a), None, "the TXT opens like any document, beside the first");
    assert!(body_text(&a).contains("A plain text document."), "the TXT opened as a document");
    let first = a.session.documents().first().map(|d| d.id).unwrap();
    a.run("view.switchWindows", json!({"id": first})).unwrap();
    assert_eq!(a.session.merge.headers, vec!["Name", "City"], "the recipients stay with their document");
    // A cancelled picker leaves nothing pending once the user does something else.
    a.run("ui.openRecipientList", json!({})).unwrap();
    files.answer(Picked::Cancelled);
    a.run("format.bold", json!({})).unwrap();
    assert!(!a.recipient_list_pending);
    let _ = std::fs::remove_dir_all(&dir);
}

/// #712: Find, Replace and Go To open as in Word. Ctrl+F puts the keyboard in the Navigation
/// pane's search box (with the selected text in it), not a dialog.
#[test]
fn find_replace_and_go_to_keys_like_word() {
    let mut h = crate::test_harness::builder().with_size(egui::vec2(1440.0, 900.0)).build_eframe(|_| app());
    for _ in 0..6 {
        h.step();
    }
    let key = |key, modifiers| egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers };
    h.event(egui::Event::Text("Kilns fire clay. Kilns cool.".into()));
    h.step();
    let nav_query = |h: &egui_kittest::Harness<WordApp>| h.ctx.data(|d| d.get_temp::<String>(h.state().window_id("nav_query"))).unwrap_or_default();
    let release = |key, modifiers| egui::Event::Key { key, physical_key: None, pressed: false, repeat: false, modifiers };
    // Ctrl+F: the pane, and typing goes into its search box.
    h.event(key(egui::Key::F, egui::Modifiers::COMMAND));
    h.event(release(egui::Key::F, egui::Modifiers::COMMAND));
    h.step();
    h.step();
    assert!(h.state().session.view.nav_pane, "the Navigation pane opened");
    assert_eq!(h.state().ui.nav_tab, "results", "Find exposes its results (#2096)");
    assert!(h.state().dialog_host.open_dialogs().is_empty(), "no dialog: {:?}", open_key(h.state()));
    h.event(key(egui::Key::C, egui::Modifiers::NONE));
    h.event(release(egui::Key::C, egui::Modifiers::NONE));
    h.event(egui::Event::Text("cool".into()));
    h.step();
    h.step();
    assert_eq!(nav_query(&h), "cool", "typed into the pane's search box");
    assert_eq!(h.state().session.find.results.len(), 1);
    assert_eq!(h.state().session.doc.plain_text(wordcraft_doc::StoryRef::Body), "Kilns fire clay. Kilns cool.");
    // Manual navigation remains available until the next search edit.
    h.state_mut().ui.nav_tab = "headings".into();
    h.step();
    assert_eq!(h.state().ui.nav_tab, "headings");
    h.event(egui::Event::Text("missing".into()));
    h.step();
    h.step();
    assert_eq!(h.state().ui.nav_tab, "results", "editing the query reveals even an empty result list");
    assert!(h.state().session.find.results.is_empty());
    // With text selected, Ctrl+F searches for it.
    h.state_mut().ui.nav_tab = "pages".into();
    h.state_mut().run("select.text", json!({"text": "Kilns"})).unwrap();
    let ctx = h.ctx.clone();
    h.state_mut().canvas.focus_page(&ctx);
    h.step();
    h.event(key(egui::Key::F, egui::Modifiers::COMMAND));
    h.event(release(egui::Key::F, egui::Modifiers::COMMAND));
    h.step();
    h.step();
    assert_eq!(nav_query(&h), "Kilns");
    assert_eq!(h.state().ui.nav_tab, "results", "Find leaves Pages to show the selected-text matches");
    assert_eq!(h.state().session.find.results.len(), 2);
}

/// Repeating Find selects the displayed query even when the search field already owns the keyboard.
#[test]
fn find_selects_the_stored_query_once_when_invoked_again() {
    let mut a = app();
    a.run("text.insert", json!({"text": "Kilns fire clay."})).unwrap();
    let mut h = harness(a);
    h.run_steps(6);
    let ctx = h.ctx.clone();
    let find = |h: &mut Rig| press(h, egui::Key::F, egui::Modifiers::COMMAND);
    let type_query = |h: &mut Rig, text: &str| {
        h.event(egui::Event::Text(text.into()));
        h.run_steps(2);
    };
    let caret = h.state().session.sel.clone();

    find(&mut h);
    assert!(h.state().session.view.nav_pane);
    assert!(h.state().nav_query.is_empty());
    type_query(&mut h, "quokka");
    assert_eq!(h.state().nav_query, "quokka", "an empty Find field accepts typing");

    h.state_mut().run("view.navigationPane", json!({"value": false})).unwrap();
    h.state_mut().canvas.focus_page(&ctx);
    h.run_steps(2);
    assert!(!h.state().session.view.nav_pane);
    find(&mut h);
    assert!(h.state().session.view.nav_pane, "the shortcut reopens the pane");
    assert_eq!(h.state().nav_query, "quokka", "reopening keeps the displayed query until the user types");
    type_query(&mut h, "x");
    assert_eq!(h.state().nav_query, "x", "typing after reopening replaces the prior query");
    type_query(&mut h, "y");
    assert_eq!(h.state().nav_query, "xy", "ordinary typing continues at the caret");

    press(&mut h, egui::Key::Home, egui::Modifiers::NONE);
    h.state_mut().ui.nav_tab = "headings".into();
    h.step();
    find(&mut h);
    assert_eq!(h.state().ui.nav_tab, "results", "the Find shortcut reached the command from the focused field");
    type_query(&mut h, "z");
    assert_eq!(h.state().nav_query, "z", "a repeated Find selects the query even though focus stayed in the field");

    h.state_mut().canvas.focus_page(&ctx);
    h.run_steps(2);
    let field = h.get_by_label("Search document").rect();
    let pos = egui::pos2(field.right() - 32.0, field.center().y);
    h.event(egui::Event::PointerMoved(pos));
    h.step();
    for pressed in [true, false] {
        h.event(egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE });
        h.step();
    }
    type_query(&mut h, "q");
    assert_eq!(h.state().nav_query, "zq", "a pointer focus places the caret without selecting the query");
    assert_eq!(h.state().session.sel, caret, "testing the Find field keeps the document caret");
    assert_eq!(h.state().session.doc.plain_text(wordcraft_doc::StoryRef::Body), "Kilns fire clay.");
}

/// Inline-jobs Navigation pane harness: deterministic page picture renders without background-thread races.
fn nav_pane_inline_harness() -> egui_kittest::Harness<'static, WordApp> {
    let jobs = Arc::new(craft::host::InlineJobs);
    crate::test_harness::builder_with({
        let jobs = jobs.clone();
        move || crate::test_harness::install_spec().jobs(jobs)
    })
    .with_size(egui::vec2(800.0, 500.0))
    .with_max_steps(8)
    .build_eframe(move |_| {
        let host = Host::builder(crate::APP).files(Arc::new(ScriptedFiles::new())).jobs(jobs.clone()).build();
        WordApp::new(Session::new(wordcraft_doc::Document::new()), Services::default()).with_host(Arc::new(host))
    })
}

/// #8945: clicking a Navigation pane tab shows that view (the tab strip's selection event, not its overflow pick).
#[test]
fn nav_pane_tabs_switch_on_click() {
    // A page view that comes to rest draws once more at its exact size, so a switch settles in a few more frames.
    let mut h = nav_pane_inline_harness();
    h.state_mut().session.view.nav_pane = true;
    for _ in 0..2 {
        h.step();
    }
    for (label, key) in [("Pages", "pages"), ("Results", "results"), ("Headings", "headings")] {
        h.get_by_role_and_label(egui::accesskit::Role::Tab, label).click();
        // Wait for the tab switch without `h.run()`, since page texture loads can keep requesting repaints (#9658).
        for _ in 0..8 {
            h.step();
            if h.state().ui.nav_tab == key {
                break;
            }
        }
        h.run_steps(4);
        assert_eq!(h.state().ui.nav_tab, key);
    }
}

/// #5884: Table Properties dialog text wrapping options (None and Around).
#[test]
fn table_properties_text_wrapping() {
    let mut a = app();
    a.run("insert.table", json!({"rows": 2, "cols": 2})).unwrap();
    a.run("table.properties", json!({})).unwrap();
    let ctx = crate::test_harness::context();
    pump(&mut a, &ctx);
    let host = a.dialog_host.get::<FormHost<dialogs::TableProperties>>().unwrap();
    let basis = host.form().form.clone();
    assert!(basis.can_wrap, "top-level body table can wrap text");
    assert_eq!(basis.wrapping, "none");
    let mut w = basis.clone();
    w.wrapping = "around".into();
    assert_eq!(w.changes(&basis), json!({"wrapping": "around"}));

    a.run("table.properties", json!({"wrapping": "around"})).unwrap();
    let (tp, _, _) = a.session.sel.focus.path.cell().unwrap();
    let t = a.session.doc.table(a.session.sel.focus.story, &tp).unwrap();
    assert!(t.props.float.is_some(), "around wrapping floats the table");
    assert_eq!(dialogs::TableForm::read(&a).unwrap().wrapping, "around");

    a.run("table.properties", json!({"wrapping": "none"})).unwrap();
    let t = a.session.doc.table(a.session.sel.focus.story, &tp).unwrap();
    assert!(t.props.float.is_none(), "none wrapping places the table inline");
    assert_eq!(dialogs::TableForm::read(&a).unwrap().wrapping, "none");

    // Nested table cannot wrap around.
    a.run("insert.table", json!({"rows": 1, "cols": 1})).unwrap();
    let f_nested = dialogs::TableForm::read(&a).unwrap();
    assert!(!f_nested.can_wrap, "nested table cannot wrap text");
    assert_eq!(f_nested.wrapping, "none");
    let mut w_nested = f_nested.clone();
    w_nested.wrapping = "around".into();
    assert_eq!(w_nested.changes(&f_nested), json!({}), "disabled wrapping produces no command parameter");

    // Nested floating table can send "none" to unfloat.
    let mut f_nested_float = f_nested.clone();
    f_nested_float.wrapping = "around".into();
    let mut f_nested_unfloat = f_nested_float.clone();
    f_nested_unfloat.wrapping = "none".into();
    assert_eq!(f_nested_unfloat.changes(&f_nested_float), json!({"wrapping": "none"}));

    // When wrapping is around, indent is not emitted by TableForm changes.
    let mut w_indent = w.clone();
    w_indent.indent = 2.0;
    assert_eq!(w_indent.changes(&w), json!({}));
}

/// #9229: switching Navigation pane tabs keeps the active search highlights in the document.
#[test]
fn nav_pane_switching_tabs_keeps_search_highlights() {
    // A page view that comes to rest draws once more at its exact size, and inline jobs keep page picture
    // renders deterministic instead of racing the harness's settle loop on a background thread.
    let mut h = nav_pane_inline_harness();
    h.state_mut().run("document.setText", json!({"text": "Kilns fire clay. Kilns cool."})).unwrap();
    h.state_mut().session.view.nav_pane = true;
    for _ in 0..2 {
        h.step();
    }
    h.get_by_role_and_label(egui::accesskit::Role::TextInput, "Search document").focus();
    h.step();
    h.event(egui::Event::Text("Kilns".into()));
    h.step();
    h.step();
    assert_eq!(h.state().ui.nav_tab, "results");
    assert_eq!(h.state().session.find.results.len(), 2);

    let found_count = |h: &mut egui_kittest::Harness<WordApp>| {
        let lay = h.state_mut().session.layout();
        crate::canvas::mark_areas(h.state_mut(), &lay, &[]).iter().filter(|m| m.kind == craft::pages::ui::MarkKind::Found).count()
    };
    assert_eq!(found_count(&mut h), 2, "Results tab highlights both matches");

    for (label, key) in [("Headings", "headings"), ("Pages", "pages"), ("Results", "results")] {
        h.get_by_role_and_label(egui::accesskit::Role::Tab, label).click();
        // Wait for the tab and its marks; page textures can still be requesting repaints.
        for _ in 0..8 {
            h.step();
            if h.state().ui.nav_tab == key && found_count(&mut h) == 2 {
                break;
            }
        }
        // Step a few more frames so deferred commands or panel redraws cannot drop highlights unnoticed (#9657).
        h.run_steps(4);
        assert_eq!(h.state().ui.nav_tab, key);
        assert_eq!(found_count(&mut h), 2, "tab `{label}` must keep both search highlights");
    }
}

#[test]
fn find_next_from_dialog_does_not_paint_nav_pane_highlights_when_pane_query_differs() {
    let mut app = WordApp::new(Session::new(wordcraft_doc::Document::from_text("Kilns fire clay. Kilns cool.")), Services::default());
    app.session.view.nav_pane = true;
    let mut h = crate::test_harness::builder().with_size(egui::vec2(800.0, 500.0)).build_eframe(|_| app);
    for _ in 0..2 {
        h.step();
    }
    let found_count = |h: &mut egui_kittest::Harness<WordApp>| {
        let lay = h.state_mut().session.layout();
        crate::canvas::mark_areas(h.state_mut(), &lay, &[]).iter().filter(|m| m.kind == craft::pages::ui::MarkKind::Found).count()
    };

    // Navigation pane search box is empty: edit.findNext must not paint all matches.
    h.state_mut().run("edit.findNext", json!({"text": "Kilns"})).unwrap();
    h.step();
    assert_eq!(found_count(&mut h), 0, "empty nav pane search box must not highlight Find Next matches");

    // Navigation pane holds a different query ("cool"): edit.findNext for "Kilns" must not paint "Kilns" matches.
    h.get_by_role_and_label(egui::accesskit::Role::TextInput, "Search document").focus();
    h.step();
    h.event(egui::Event::Text("cool".into()));
    h.step();
    h.step();
    assert_eq!(found_count(&mut h), 1, "nav pane search highlights its own query");
    assert!(h.query_by_label("1 results").is_some(), "Results tab shows the matching count");
    h.state_mut().run("edit.findNext", json!({"text": "Kilns"})).unwrap();
    h.step();
    assert_eq!(found_count(&mut h), 0, "Find Next with a different query must not paint nav pane highlights");
    assert!(h.query_by_label("0 results").is_some(), "Results tab must not list matches from a different query");
}

#[test]
fn advanced_find_with_same_text_but_different_scope_or_options_does_not_repaint_nav_pane_highlights() {
    let cases = [
        ("in: selection", true, json!({"text": "Kilns", "in": "selection"})),
        ("matchCase", false, json!({"text": "Kilns", "matchCase": true})),
        ("wholeWord", false, json!({"text": "Kilns", "wholeWord": true})),
    ];
    for (label, select_first, params) in cases {
        let mut app =
            WordApp::new(Session::new(wordcraft_doc::Document::from_text("Kilns fire clay. kilns cool. Kilnstones warm.")), Services::default());
        app.session.view.nav_pane = true;
        let mut h = crate::test_harness::builder().with_size(egui::vec2(800.0, 500.0)).build_eframe(|_| app);
        h.run_steps(2);
        let found_count = |h: &mut egui_kittest::Harness<WordApp>| {
            let lay = h.state_mut().session.layout();
            crate::canvas::mark_areas(h.state_mut(), &lay, &[]).iter().filter(|m| m.kind == craft::pages::ui::MarkKind::Found).count()
        };

        h.get_by_role_and_label(egui::accesskit::Role::TextInput, "Search document").focus();
        h.step();
        h.event(egui::Event::Text("Kilns".into()));
        h.run_steps(2);
        assert_eq!(found_count(&mut h), 3, "{label}: nav pane search highlights all three matches");
        assert!(h.query_by_label("3 results").is_some(), "{label}: Results tab lists all three matches");

        if select_first {
            let start = wordcraft_doc::Pos::body(0, 0);
            let end = wordcraft_doc::Pos::body(0, 10);
            h.state_mut().run("select.range", json!({"anchor": start, "focus": end})).unwrap();
        }
        h.state_mut().run("edit.advancedFind", params).unwrap();
        h.run_steps(2);
        assert_eq!(h.state().session.find.query, "Kilns", "{label}: dialog searched the same text");
        assert!(!h.state().session.find.results.is_empty(), "{label}: dialog produced its own filtered results");
        assert_eq!(found_count(&mut h), 0, "{label}: dialog results must not replace nav pane highlights");
        assert!(h.query_by_label("0 results").is_some(), "{label}: Results tab must not show dialog-filtered results");
    }
}

#[test]
fn nav_query_edits_select_the_first_match_until_explicit_navigation() {
    let mut app = WordApp::new(Session::new(wordcraft_doc::Document::from_text("A word. Another word. Last word.")), Services::default());
    app.session.view.nav_pane = true;
    let mut h = crate::test_harness::builder().with_size(egui::vec2(800.0, 500.0)).build_eframe(|_| app);
    h.run_steps(2);
    h.get_by_role_and_label(egui::accesskit::Role::TextInput, "Search document").focus();
    h.step();

    let mut check_edit = |letter: Option<&str>, query: &str| {
        if let Some(text) = letter {
            h.event(egui::Event::Text(text.into()));
        } else {
            h.key_press(egui::Key::Backspace);
        }
        h.run_steps(2);
        let s = &h.state().session;
        assert_eq!(s.selected_text(), query);
        assert_eq!(s.sel.ordered(), s.find.results[0], "query {query}");
    };
    check_edit(Some("w"), "w");
    check_edit(Some("o"), "wo");
    check_edit(Some("r"), "wor");
    check_edit(Some("d"), "word");
    check_edit(None, "wor");
    check_edit(Some("d"), "word");

    for (command, index) in [("edit.findNext", 1), ("edit.findPrevious", 0)] {
        h.state_mut().run(command, json!({})).unwrap();
        let s = &h.state().session;
        assert_eq!(s.sel.ordered(), s.find.results[index], "{command}");
    }
}

#[test]
fn nav_query_edits_search_from_the_starting_caret_not_the_document_start() {
    let text = "word one. word two. mid caret here. word three. word four.";
    let mut app = WordApp::new(Session::new(wordcraft_doc::Document::from_text(text)), Services::default());
    app.session.view.nav_pane = true;
    let caret = text.find("mid").unwrap();
    app.session.sel = wordcraft_engine::Selection { anchor: wordcraft_doc::Pos::body(0, caret), focus: wordcraft_doc::Pos::body(0, caret) };
    let mut h = crate::test_harness::builder().with_size(egui::vec2(800.0, 500.0)).build_eframe(|_| app);
    h.run_steps(2);
    h.get_by_role_and_label(egui::accesskit::Role::TextInput, "Search document").focus();
    h.step();

    let after = text.find("word three").unwrap();
    for (letter, query) in [(Some("w"), "w"), (Some("o"), "wo"), (Some("r"), "wor"), (Some("d"), "word"), (None, "wor"), (Some("d"), "word")] {
        if let Some(l) = letter {
            h.event(egui::Event::Text(l.into()));
        } else {
            h.key_press(egui::Key::Backspace);
        }
        h.run_steps(2);
        let s = &h.state().session;
        assert_eq!(s.selected_text(), query);
        assert_eq!(s.sel.ordered().0.off, after, "query {query}: the first match after the starting caret, not the first in the document");
    }
}

#[test]
fn ctrl_f_with_a_word_selected_keeps_that_word_selected() {
    let text = "Kilns fire clay. Kilns cool. Kilns warm.";
    let mut app = WordApp::new(Session::new(wordcraft_doc::Document::from_text(text)), Services::default());
    app.session.view.nav_pane = true;
    // A forward selection over the second "Kilns": anchor at its start, focus at its end.
    let second = text.match_indices("Kilns").nth(1).unwrap().0;
    app.session.sel =
        wordcraft_engine::Selection { anchor: wordcraft_doc::Pos::body(0, second), focus: wordcraft_doc::Pos::body(0, second + "Kilns".len()) };
    let mut h = crate::test_harness::builder().with_size(egui::vec2(800.0, 500.0)).build_eframe(|_| app);
    h.run_steps(2);
    let ctx = h.ctx.clone();
    h.state_mut().canvas.focus_page(&ctx);
    h.step();
    let key = |key, modifiers| egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers };
    let release = |key, modifiers| egui::Event::Key { key, physical_key: None, pressed: false, repeat: false, modifiers };
    h.event(key(egui::Key::F, egui::Modifiers::COMMAND));
    h.event(release(egui::Key::F, egui::Modifiers::COMMAND));
    h.run_steps(2);
    let s = &h.state().session;
    assert_eq!(s.find.results.len(), 3);
    assert_eq!(s.selected_text(), "Kilns");
    // The session origin is the start of the selection, so the match found is the selected
    // word itself (the second hit), not the next one after the end of the selection.
    assert_eq!(s.sel.ordered(), s.find.results[1]);
    assert_eq!(s.sel.ordered().0.off, second);
}

#[test]
fn nav_origin_is_not_reused_in_another_document() {
    // One window shows both documents in turn (the web shape): an origin captured in the
    // first must not steer a search in the second, even when the second's selection and
    // revision happen to match what the first document's search left behind.
    let text_a = "word one. aaaa bbbb. word two.";
    let mut app = WordApp::new(Session::new(wordcraft_doc::Document::from_text(text_a)), Services::default());
    app.windows.single();
    app.session.view.nav_pane = true;
    let gap = text_a.find("bbbb").unwrap();
    app.session.sel = wordcraft_engine::Selection::caret(wordcraft_doc::Pos::body(0, gap));
    let mut h = crate::test_harness::builder().with_size(egui::vec2(800.0, 500.0)).build_eframe(|_| app);
    h.run_steps(2);
    let doc_a = h.state().session.document_id();
    h.get_by_role_and_label(egui::accesskit::Role::TextInput, "Search document").focus();
    h.step();
    h.event(egui::Event::Text("word".into()));
    h.run_steps(2);
    let two = text_a.find("word two").unwrap();
    assert_eq!(h.state().session.sel.ordered().0.off, two, "the search from the gap caret lands on word two");

    // The second document has the same layout, plus a "word" where the first had "bbbb":
    // the first document's origin (the gap) would land on it; a fresh origin is the
    // selection, which is put exactly where the first search landed.
    let text_b = "word one. aaaa word. word two.";
    h.state_mut().session.add_document(wordcraft_doc::Document::from_text(text_b));
    h.state_mut().session.view.nav_pane = true;
    h.run_steps(2);
    assert_ne!(h.state().session.document_id(), doc_a);
    let start = wordcraft_doc::Pos::body(0, two);
    let end = wordcraft_doc::Pos::body(0, two + 4);
    h.state_mut().run("select.range", json!({"anchor": start, "focus": end})).unwrap();
    h.run_steps(2);
    h.get_by_role_and_label(egui::accesskit::Role::TextInput, "Search document").focus();
    h.step();
    h.key_press(egui::Key::Backspace);
    h.run_steps(2);
    let s = &h.state().session;
    assert_eq!(s.selected_text(), "wor");
    assert_eq!(s.sel.ordered().0.off, two, "the edit searches from this document's selection, not the other document's origin");
}

#[test]
fn activating_the_selected_result_row_ends_the_search_session() {
    // "worn xx word": the search for "word" lands on the match at the end; clicking that
    // already-selected result and backspacing must not send the search back to "worn" —
    // activating a row ends the session the kept origin belongs to.
    let text = "worn xx word";
    let mut app = WordApp::new(Session::new(wordcraft_doc::Document::from_text(text)), Services::default());
    app.session.view.nav_pane = true;
    let mut h = crate::test_harness::builder().with_size(egui::vec2(800.0, 500.0)).build_eframe(|_| app);
    h.run_steps(2);
    h.get_by_role_and_label(egui::accesskit::Role::TextInput, "Search document").focus();
    h.step();
    h.event(egui::Event::Text("word".into()));
    h.run_steps(2);
    let word = text.find("word").unwrap();
    assert_eq!(h.state().session.sel.ordered().0.off, word);
    assert_eq!(h.state().session.sel.ordered().1.off, word + 4);

    h.get_by_label("worn xx word").click();
    h.run_steps(2);
    assert_eq!(h.state().session.sel.ordered().0.off, word, "the click selects the same match");

    h.get_by_role_and_label(egui::accesskit::Role::TextInput, "Search document").focus();
    h.step();
    h.key_press(egui::Key::Backspace);
    h.run_steps(2);
    let s = &h.state().session;
    assert_eq!(s.selected_text(), "wor");
    assert_eq!(s.sel.ordered().0.off, word, "the shortened query searches from the activated match, not back to worn");
}

#[test]
fn enter_on_the_only_result_ends_the_search_session() {
    // "worn xx word": "word" has one match, at the end, so Enter and Shift+Enter both wrap
    // back onto it and the selection does not move. Stepping is explicit navigation all the
    // same: the next query edit searches from that match, not from where the session
    // began — the rule a results-row pick already follows.
    let text = "worn xx word";
    for (modifiers, key_name) in [(egui::Modifiers::NONE, "Enter"), (egui::Modifiers::SHIFT, "Shift+Enter")] {
        let mut app = WordApp::new(Session::new(wordcraft_doc::Document::from_text(text)), Services::default());
        app.session.view.nav_pane = true;
        let mut h = crate::test_harness::builder().with_size(egui::vec2(800.0, 500.0)).build_eframe(|_| app);
        h.run_steps(2);
        h.get_by_role_and_label(egui::accesskit::Role::TextInput, "Search document").focus();
        h.step();
        h.event(egui::Event::Text("word".into()));
        h.run_steps(2);
        let word = text.find("word").unwrap();
        assert_eq!(h.state().session.sel.ordered().0.off, word, "{key_name}: the search lands on the only match");

        h.key_press_modifiers(modifiers, egui::Key::Enter);
        h.run_steps(2);
        assert_eq!(h.state().session.sel.ordered().0.off, word, "{key_name}: the step wraps back onto the only match");

        h.get_by_role_and_label(egui::accesskit::Role::TextInput, "Search document").focus();
        h.step();
        h.key_press(egui::Key::Backspace);
        h.run_steps(2);
        let s = &h.state().session;
        assert_eq!(s.selected_text(), "wor", "{key_name}");
        assert_eq!(s.sel.ordered().0.off, word, "{key_name}: the shortened query searches from the match the step left, not back to worn");
    }
}

#[test]
fn find_in_navigation_pane_searches_from_the_selection_and_keeps_the_origin() {
    let text = "Kilns fire clay. Kilns cool. Kilns warm.";
    let mut app = WordApp::new(Session::new(wordcraft_doc::Document::from_text(text)), Services::default());
    let second = text.match_indices("Kilns").nth(1).unwrap().0;
    app.session.sel =
        wordcraft_engine::Selection { anchor: wordcraft_doc::Pos::body(0, second), focus: wordcraft_doc::Pos::body(0, second + "Kilns".len()) };
    let mut h = crate::test_harness::builder().with_size(egui::vec2(800.0, 500.0)).build_eframe(|_| app);
    h.run_steps(2);
    let ctx = h.ctx.clone();
    crate::dialogs::find_in_navigation_pane(h.state_mut(), &ctx, "Kilns");
    h.run_steps(2);
    let s = &h.state().session;
    assert_eq!(s.find.results.len(), 3);
    // From the selection's start, not its end: the selected word itself is the match, as
    // with Ctrl+F — a search from the end would step to the third Kilns.
    assert_eq!(s.sel.ordered(), s.find.results[1]);
    assert_eq!(s.sel.ordered().0.off, second);

    // The origin it kept serves the pane's next edit, as the pane's own searches do.
    h.get_by_role_and_label(egui::accesskit::Role::TextInput, "Search document").focus();
    h.step();
    h.key_press(egui::Key::Backspace);
    h.run_steps(2);
    let s = &h.state().session;
    assert_eq!(s.selected_text(), "Kiln");
    assert_eq!(s.sel.ordered().0.off, second);
}

#[test]
fn find_next_after_nav_pane_search_keeps_nav_pane_highlights() {
    for command in ["edit.findNext", "edit.findPrevious"] {
        let mut app =
            WordApp::new(Session::new(wordcraft_doc::Document::from_text("Kilns fire clay. kilns cool. Kilnstones warm.")), Services::default());
        app.session.view.nav_pane = true;
        let mut h = crate::test_harness::builder().with_size(egui::vec2(800.0, 500.0)).build_eframe(|_| app);
        h.run_steps(2);
        let found_count = |h: &mut egui_kittest::Harness<WordApp>| {
            let lay = h.state_mut().session.layout();
            crate::canvas::mark_areas(h.state_mut(), &lay, &[]).iter().filter(|m| m.kind == craft::pages::ui::MarkKind::Found).count()
        };

        h.get_by_role_and_label(egui::accesskit::Role::TextInput, "Search document").focus();
        h.step();
        h.event(egui::Event::Text("Kilns".into()));
        h.run_steps(2);
        assert_eq!(found_count(&mut h), 3, "{command}: nav pane search highlights all three matches");

        h.state_mut().run(command, json!({})).unwrap();
        h.run_steps(2);
        assert_eq!(found_count(&mut h), 3, "{command}: stepping through the pane's hits keeps the highlights");
        assert!(h.query_by_label("3 results").is_some(), "{command}: Results tab still lists the matches");
    }
}

/// #9929: Find Next runs the pane's search again. After an edit has moved the matches, they are
/// still the pane's: the highlights and the Results list show them where they now are.
#[test]
fn find_next_after_an_edit_keeps_the_nav_pane_highlights_and_results() {
    let mut app =
        WordApp::new(Session::new(wordcraft_doc::Document::from_text("Kilns fire clay. kilns cool. Kilnstones warm.")), Services::default());
    app.session.view.nav_pane = true;
    let mut h = crate::test_harness::builder().with_size(egui::vec2(800.0, 500.0)).build_eframe(|_| app);
    h.run_steps(2);
    let found_count = |h: &mut egui_kittest::Harness<WordApp>| {
        let lay = h.state_mut().session.layout();
        crate::canvas::mark_areas(h.state_mut(), &lay, &[]).iter().filter(|m| m.kind == craft::pages::ui::MarkKind::Found).count()
    };
    h.get_by_role_and_label(egui::accesskit::Role::TextInput, "Search document").focus();
    h.step();
    h.event(egui::Event::Text("Kilns".into()));
    h.run_steps(2);
    assert_eq!(found_count(&mut h), 3);
    let before = h.state().session.find.results.clone();

    h.state_mut().run("caret.docStart", json!({})).unwrap();
    h.state_mut().run("text.insert", json!({"text": "Two "})).unwrap();
    h.state_mut().run("edit.findNext", json!({})).unwrap();
    h.run_steps(2);
    assert_ne!(h.state().session.find.results, before, "the edit moved the matches");
    assert_eq!(found_count(&mut h), 3, "the refreshed matches are still the pane's");
    assert!(h.query_by_label("3 results").is_some(), "the Results tab lists them");
}

/// Whether the Navigation pane's search field has the keyboard.
fn nav_field_focused(h: &Rig) -> bool {
    h.get_by_role_and_label(egui::accesskit::Role::TextInput, "Search document").is_focused()
}

/// The Navigation pane open on a document of `text`, the caret at its start and the keyboard in the pane's search field.
/// A `\u{c}` in `text` is a page break.
fn nav_search_field(text: &str) -> Rig {
    let mut a = app();
    for (at, page) in text.split('\u{c}').enumerate() {
        if at > 0 {
            a.run("layout.break", json!({"kind": "page"})).unwrap();
        }
        a.run("text.insert", json!({"text": page})).unwrap();
    }
    a.run("caret.docStart", json!({})).unwrap();
    a.session.view.nav_pane = true;
    let mut h = harness(a);
    h.run_steps(4);
    h.get_by_role_and_label(egui::accesskit::Role::TextInput, "Search document").focus();
    h.step();
    assert!(nav_field_focused(&h));
    h
}

/// Types `text` in one go.
fn type_text(h: &mut Rig, text: &str) {
    h.event(egui::Event::Text(text.into()));
    h.run_steps(2);
}

/// The search result the selection is on, counted from 0.
fn selected_result(h: &Rig) -> Option<usize> {
    let s = &h.state().session;
    s.find.results.iter().position(|result| *result == s.sel.ordered())
}

/// #5019: Enter in the Navigation pane's search field goes to the next result and Shift+Enter to the previous one, round
/// at the ends, as Find Next and Find Previous do. The page follows, and the field keeps the keyboard for the next Enter.
#[test]
fn enter_in_the_nav_pane_search_field_steps_through_the_results() {
    // One result on each page, so the page in view says which result the view is on.
    let mut h = nav_search_field("cat\u{c}cat\u{c}cat");
    type_text(&mut h, "cat");
    let body = |h: &Rig| h.state().session.doc.plain_text(wordcraft_doc::StoryRef::Body);
    let text = body(&h);
    assert_eq!((h.state().session.find.results.len(), selected_result(&h)), (3, Some(0)), "typing selects the first result");
    let (enter, shift_enter) = (egui::Modifiers::NONE, egui::Modifiers::SHIFT);
    for (modifiers, result, why) in [
        (enter, 1, "Enter goes to the next result"),
        (enter, 2, "and on from there"),
        (enter, 0, "from the last result round to the first"),
        (shift_enter, 2, "Shift+Enter goes back, from the first result round to the last"),
        (shift_enter, 1, "and on back from there"),
    ] {
        h.key_press_modifiers(modifiers, egui::Key::Enter);
        h.run_steps(4);
        assert_eq!(selected_result(&h), Some(result), "{why}");
        assert!(h.state().canvas.page_rects().any(|(page, _)| page == result), "{why}: its page is in view");
        assert!(nav_field_focused(&h), "{why}: the field keeps the keyboard");
    }
    assert_eq!(body(&h), text, "Enter types nothing into the document");
}

/// #5019: Enter goes through the field's own results also after another search (Find Next in the Find dialog), and the
/// Results list is the field's again. With the field empty it leaves that other search as it is.
#[test]
fn enter_in_the_nav_pane_search_field_searches_for_the_fields_text() {
    let start = |h: &Rig| h.state().session.sel.ordered().0.off;
    let mut h = nav_search_field("cat dog cat dog cat");
    type_text(&mut h, "cat");
    h.state_mut().run("edit.findNext", json!({"text": "dog"})).unwrap();
    h.step();
    assert_eq!(start(&h), 4);
    assert!(h.query_by_label("0 results").is_some(), "the list doesn't show another search's results");
    press(&mut h, egui::Key::Enter, egui::Modifiers::NONE);
    assert_eq!(start(&h), 8, "Enter goes to the next `cat`, not the next `dog`");
    assert!(h.query_by_label("3 results").is_some(), "the list shows the field's results again");

    press(&mut h, egui::Key::A, egui::Modifiers::COMMAND);
    press(&mut h, egui::Key::Backspace, egui::Modifiers::NONE);
    assert!(h.state().nav_query.is_empty());
    h.state_mut().run("edit.findNext", json!({"text": "dog"})).unwrap();
    press(&mut h, egui::Key::Enter, egui::Modifiers::NONE);
    assert_eq!((start(&h), h.state().session.find.query.as_str()), (12, "dog"), "Enter in the empty field does nothing");
}

/// #5019: only Enter and Shift+Enter step. The field reports Ctrl+Enter too, but that is Page Break's key: a step to the
/// next result would have Page Break replace that one instead of the one the user sees selected.
#[test]
fn ctrl_enter_in_the_nav_pane_search_field_does_not_step() {
    let mut h = nav_search_field("cat one, cat two, cat three");
    type_text(&mut h, "cat");
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Enter);
    h.run_steps(4);
    let body = h.state().session.doc.plain_text(wordcraft_doc::StoryRef::Body);
    assert!(body.contains("cat two, cat three"), "the results after the selected one stay as they are: {body:?}");
}

/// #5019: the Enter that confirms text composed with an input method (Japanese, Chinese, Korean) in the Navigation pane's
/// search field only confirms it: the search runs and selects its first result. The next Enter goes on from there.
#[test]
fn an_enter_that_confirms_composed_text_in_the_nav_pane_search_field_does_not_step() {
    let mut h = nav_search_field("にほん 1 にほん 2 にほん");
    h.event(egui::Event::Ime(egui::ImeEvent::Preedit { text: "にほん".into(), active_range_chars: None }));
    h.step();
    // The confirmed text and its Enter in one frame, as an input method can send them.
    let enter = |pressed| egui::Event::Key { key: egui::Key::Enter, physical_key: None, pressed, repeat: false, modifiers: egui::Modifiers::NONE };
    h.input_mut().events.extend([egui::Event::Ime(egui::ImeEvent::Commit("にほん".into())), enter(true), enter(false)]);
    h.run_steps(3);
    assert_eq!(h.state().nav_query, "にほん", "the composed text is searched for");
    assert_eq!(selected_result(&h), Some(0), "its first result stays selected");
    press(&mut h, egui::Key::Enter, egui::Modifiers::NONE);
    assert_eq!(selected_result(&h), Some(1), "the next Enter goes on");
}
