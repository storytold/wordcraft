use super::*;
use egui_kittest::kittest::{NodeT as _, Queryable};
use serde_json::json;

/// The whole app in the shared harness, past the frames the fonts need.
fn harness(a: WordApp) -> egui_kittest::Harness<'static, WordApp> {
    let mut h = crate::test_harness::builder().with_size(egui::vec2(1440.0, 900.0)).build_ui_state(app_frame, a);
    crate::test_harness::frames(&mut h, 6);
    h
}

/// Like [`harness`], in the integrated frame the desktop app draws on Windows and Linux (S-L417): the title bar draws
/// the caption buttons. The shared test spec has no decided frame, so the bar draws none.
fn integrated_harness(a: WordApp) -> egui_kittest::Harness<'static, WordApp> {
    use craft::ui::shell::{Caption, CaptionFamily, Captions, Frame};
    use craft::window::policy::{Decision, Desktop, DesktopKind};
    let spec = || {
        let layout = craft::window::Layout { left: vec![], right: vec![Caption::Minimize, Caption::Maximize, Caption::Close] };
        let frame = Frame::Integrated(Captions { family: CaptionFamily::Windows, layout });
        let desktop = Desktop { kind: DesktopKind::Other, ssd: None, gtk_theme: None, icon_theme: None };
        // The command catalog follows the shell OS, not the caption family (Option+Q types on macOS).
        let mut spec = crate::test_harness::install_spec();
        spec.shell_info.os = craft::host::target::Os::Windows;
        spec.frame(Decision { frame, overridden: None, desktop })
    };
    let mut h = crate::test_harness::builder_with(spec).with_size(egui::vec2(1440.0, 900.0)).build_ui_state(app_frame, a);
    crate::test_harness::frames(&mut h, 6);
    h
}

fn app_frame(ui: &mut egui::Ui, app: &mut WordApp) {
    let ctx = ui.ctx().clone();
    app.logic(&ctx);
    app.ui(ui);
}

/// Presses and releases `button` over `at` the way a person does: the pointer arrives and rests a frame before the
/// press, and the release is a frame of its own. The framework opens a menu from its opener on that sequence;
/// kittest's `click` sends the move, press and release in one frame.
fn click_at(h: &mut egui_kittest::Harness<'static, WordApp>, at: egui::Pos2, button: egui::PointerButton) {
    h.event(egui::Event::PointerMoved(at));
    crate::test_harness::frames(h, 2);
    h.event(egui::Event::PointerButton { pos: at, button, pressed: true, modifiers: egui::Modifiers::NONE });
    crate::test_harness::frames(h, 1);
    h.event(egui::Event::PointerButton { pos: at, button, pressed: false, modifiers: egui::Modifiers::NONE });
    // The menu opens in the pass after the release and settles over the passes after that.
    crate::test_harness::frames(h, 6);
}

/// The title bar's title: its button (the bar also names a group of the same text).
fn title_rect(h: &egui_kittest::Harness<'static, WordApp>) -> egui::Rect {
    h.get_by_role_and_label(egui::accesskit::Role::Button, "Document1 \u{2014} Not saved").rect()
}

/// The viewport commands the next `steps` passes send.
fn commands_over(h: &mut egui_kittest::Harness<'static, WordApp>, steps: usize) -> Vec<egui::ViewportCommand> {
    let mut sent = Vec::new();
    for _ in 0..steps {
        crate::test_harness::step(h);
        sent.extend(h.output().viewport_output.values().flat_map(|v| v.commands.iter().cloned()));
    }
    sent
}

/// Whether a primary drag from `at` asks the OS to move the window.
fn drag_moves_the_window(h: &mut egui_kittest::Harness<'static, WordApp>, at: egui::Pos2) -> bool {
    let to = at + egui::vec2(40.0, 0.0);
    h.event(egui::Event::PointerMoved(at));
    h.event(egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed: true, modifiers: egui::Modifiers::NONE });
    let mut sent = commands_over(h, 2);
    h.event(egui::Event::PointerMoved(to));
    sent.extend(commands_over(h, 2));
    h.event(egui::Event::PointerButton { pos: to, button: egui::PointerButton::Primary, pressed: false, modifiers: egui::Modifiers::NONE });
    sent.extend(commands_over(h, 2));
    sent.iter().any(|c| matches!(c, egui::ViewportCommand::StartDrag))
}

fn new_app() -> WordApp {
    WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), crate::Services::default())
}

/// How [`autosave_harness`] has the saved file in its window.
#[derive(Debug, PartialEq)]
enum Reopen {
    /// The window that saved it.
    No,
    /// Opened in a fresh window, read from disk.
    FromDisk,
    /// Opened in a fresh window from its bytes, which only names the file.
    FromBytes,
}

/// A saved .docx (so AutoSave can cover it), or the same file opened in a fresh window as
/// `reopen` says, with the title bar drawn over it. `files` answers a later Save As pick.
fn autosave_harness(
    reopen: Reopen,
    files: &std::sync::Arc<craft::host::ScriptedFiles>,
) -> (egui_kittest::Harness<'static, WordApp>, std::path::PathBuf) {
    let dir = std::env::temp_dir().join(format!("wordcraft-ui-autosave-label-{}-{reopen:?}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("draft.docx");
    let mut a = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), crate::Services::default())
        .with_host(std::sync::Arc::new(craft::host::Host::builder(crate::APP).files(files.clone()).build()));
    a.run("text.insert", json!({"text": "Hello"})).unwrap();
    a.run("file.save", json!({"path": path.to_string_lossy()})).unwrap();
    assert!(a.autosaves(), "a saved .docx is covered by AutoSave");
    if reopen != Reopen::No {
        a = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), crate::Services::default())
            .with_host(std::sync::Arc::new(craft::host::Host::builder(crate::APP).files(files.clone()).build()));
        if reopen == Reopen::FromBytes {
            let data = wordcraft_engine::cmd::insert::base64_encode(&std::fs::read(&path).unwrap());
            a.execute("file.open", json!({"path": path.to_string_lossy(), "data": data})).unwrap();
        } else {
            a.run("file.open", json!({"path": path.to_string_lossy()})).unwrap();
        }
        assert!(!a.autosaves(), "an opened file waits for the user's go-ahead");
    }
    let h = harness(a);
    (h, dir)
}

/// #3370: clicking the AutoSave switch label toggles AutoSave on and off.
#[test]
fn clicking_the_autosave_label_toggles_autosave() {
    let files = std::sync::Arc::new(craft::host::ScriptedFiles::new());
    let (mut h, dir) = autosave_harness(Reopen::No, &files);
    assert!(h.state().autosaves());
    h.get_by_label("AutoSave").click();
    crate::test_harness::frames(&mut h, 2);
    assert!(!h.state().autosaves(), "clicking the text turns AutoSave off");
    h.get_by_label("AutoSave").click();
    crate::test_harness::frames(&mut h, 2);
    assert!(h.state().autosaves(), "and clicking it again turns it back on");
    let _ = std::fs::remove_dir_all(&dir);
}

/// #3307: a file opened, not saved, in this window had the switch greyed out, and clicking it
/// asked for Save As. Clicking it now turns AutoSave on for that file.
#[test]
fn clicking_autosave_on_an_opened_file_turns_it_on() {
    let files = std::sync::Arc::new(craft::host::ScriptedFiles::new());
    let (mut h, dir) = autosave_harness(Reopen::FromDisk, &files);
    h.get_by_label("AutoSave").click();
    crate::test_harness::frames(&mut h, 2);
    assert!(h.state().autosaves(), "the switch turned AutoSave on");
    assert!(h.state().dialog_host.is_empty() && h.state().file_dialog.is_none(), "without Save As");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A document opened from bytes only names its file, so the switch can't hand that file to
/// AutoSave: it shows the block and clicking it asks for Save As, after which AutoSave is on.
#[test]
fn clicking_autosave_on_a_document_opened_from_bytes_asks_for_save_as() {
    let files = std::sync::Arc::new(craft::host::ScriptedFiles::new());
    let (mut h, dir) = autosave_harness(Reopen::FromBytes, &files);
    assert_eq!(h.state().autosave_switch_block(), Some(crate::AutoSaveBlock::NotSavedHere));
    let copy = dir.join("copy.docx");
    files.queue(craft::host::Picked::Paths(vec![copy.clone()]));
    h.get_by_label("AutoSave").click();
    crate::test_harness::frames(&mut h, 2);
    assert!(copy.is_file(), "Save As saved a copy");
    assert!(h.state().autosaves(), "AutoSave covers the copy");
    let _ = std::fs::remove_dir_all(&dir);
}

/// #701: the arrow beside Undo lists the session's undo steps, newest first; clicking the third
/// row undoes three steps at once.
#[test]
fn undo_list_matches_the_session_and_undoes_up_to_the_clicked_row() {
    use egui::accesskit::Role;
    let mut a = new_app();
    a.run("text.insert", json!({"text": "Hello"})).unwrap();
    a.run("select.all", json!({})).unwrap();
    a.run("format.bold", json!({})).unwrap();
    a.run("format.italic", json!({})).unwrap();
    a.run("caret.docEnd", json!({})).unwrap();
    a.run("text.insert", json!({"text": " world"})).unwrap();
    let session: Vec<String> = a.session.undo_history().into_iter().map(str::to_string).collect();
    assert_eq!(session, ["Typing", "Italic", "Bold", "Typing"]);
    assert_eq!(undo_list_rows(&a), session);

    let mut h = harness(a);
    h.get_by_label("Undo History").click();
    crate::test_harness::frames(&mut h, 3);
    assert_eq!(h.query_all_by_role(Role::ListBoxOption).count(), 4, "one row per step");
    h.get_by_role_and_label(Role::ListBoxOption, "Bold").click();
    crate::test_harness::frames(&mut h, 3);
    assert_eq!(h.state().session.undo_history(), ["Typing"], "three steps undone in one go");
    assert_eq!(h.state().session.doc.plain_text(wordcraft_doc::StoryRef::Body), "Hello");
    assert_eq!(h.query_all_by_role(Role::ListBoxOption).count(), 0, "the list closes");
}

/// The Undo History arrow belongs to Undo: it stands nearer to Undo than to Redo, on a button as high as Undo.
#[test]
fn the_undo_arrow_stands_by_undo() {
    use egui::accesskit::Role;
    let h = harness(new_app());
    let rect = |name: &str| h.get_by_role_and_label(Role::Button, name).rect();
    let (undo, arrow, redo) = (rect("Undo"), rect("Undo History"), rect("Redo"));
    assert!(arrow.center().x - undo.center().x < redo.center().x - arrow.center().x, "Undo at {undo}, its arrow at {arrow}, Redo at {redo}");
    assert!((arrow.top() - undo.top()).abs() < 1.0 && (arrow.bottom() - undo.bottom()).abs() < 1.0, "Undo at {undo}, its arrow at {arrow}");
}

/// #3040: clicking a row in the Undo History popover undoes the step and returns keyboard focus
/// to the document so typing continues immediately.
#[test]
fn undo_list_row_returns_focus_to_the_document() {
    use egui::accesskit::Role;
    let mut a = new_app();
    a.run("text.insert", json!({"text": "Hello"})).unwrap();
    assert_eq!(a.session.undo_history().len(), 1);

    let mut h = harness(a);
    assert!(h.state().canvas.focused(&h.ctx), "canvas starts focused");

    let arrow = h.get_by_label("Undo History").rect().center();
    click_at(&mut h, arrow, egui::PointerButton::Primary);
    assert_eq!(h.query_all_by_role(Role::ListBoxOption).count(), 1, "the arrow opens the Undo list");
    assert!(!h.state().canvas.focused(&h.ctx), "the open Undo list holds the keyboard");

    let row = h.get_by_role_and_label(Role::ListBoxOption, "Typing").rect().center();
    click_at(&mut h, row, egui::PointerButton::Primary);
    assert_eq!(h.query_all_by_role(Role::ListBoxOption).count(), 0, "picking a row closes the Undo list");
    assert!(h.state().session.undo_history().is_empty(), "the step was undone");
    assert_eq!(h.state().session.doc.plain_text(wordcraft_doc::StoryRef::Body), "", "the undone text is gone");
    assert!(h.state().canvas.focused(&h.ctx), "the row click returns focus to the document");

    h.event(egui::Event::Text("!".into()));
    crate::test_harness::frames(&mut h, 2);
    assert_eq!(
        h.state().session.doc.plain_text(wordcraft_doc::StoryRef::Body),
        "!",
        "typing reaches the document immediately after picking an Undo list row"
    );
}

/// #1903: Cancel closes the undo list popover without undoing any steps.
#[test]
fn undo_list_cancel_closes_without_undoing() {
    use egui::accesskit::Role;
    let mut a = new_app();
    a.run("text.insert", json!({"text": "Hello"})).unwrap();
    let before: Vec<String> = a.session.undo_history().into_iter().map(str::to_string).collect();
    assert!(!before.is_empty());
    let text_before = a.session.doc.plain_text(wordcraft_doc::StoryRef::Body).to_string();

    let mut h = harness(a);
    h.get_by_label("Undo History").click();
    crate::test_harness::frames(&mut h, 3);
    assert_eq!(h.query_all_by_role(Role::ListBoxOption).count(), 1, "one row for typing");

    let cancel = h.get_by_role_and_label(Role::Button, "Cancel");
    cancel.click();
    crate::test_harness::frames(&mut h, 3);

    let after: Vec<String> = h.state().session.undo_history().into_iter().map(str::to_string).collect();
    assert_eq!(after, before, "nothing undone");
    assert_eq!(h.state().session.doc.plain_text(wordcraft_doc::StoryRef::Body), text_before, "document text unchanged");
    assert_eq!(h.query_all_by_role(Role::ListBoxOption).count(), 0, "Cancel closes the list");
}

/// #1975: the zoom percentage gains and loses digits (9% → 100% → 500%); the controls to its
/// left must not shift with it.
#[test]
fn status_bar_controls_hold_still_across_zoom_levels() {
    let mut h = harness(new_app());
    let names = ["Focus", "Print Layout", "Web Layout"];
    let mut seen: Vec<(f64, Vec<f32>)> = Vec::new();
    // 9% is under the engine's floor (10%) and the canvas clamps to it, so the digits go 2, 3, 3.
    for zoom in [10.0_f64, 25.0, 100.0, 500.0] {
        h.state_mut().run("view.zoom", json!({"value": zoom})).unwrap();
        crate::test_harness::frames(&mut h, 3);
        let xs = names.iter().map(|name| h.get_by_label(name).rect().min.x).collect();
        seen.push((zoom, xs));
    }
    let first = seen[0].1.clone();
    for (zoom, xs) in &seen {
        assert_eq!(xs, &first, "status bar controls moved at {zoom}% zoom");
    }
}

/// The status bar shows the zoom the page is at, also when the zoom was set outside the bar (the Zoom dialog, View ›
/// Zoom, a script) and nothing touches the window after it.
#[test]
fn the_status_bar_shows_a_zoom_set_outside_it() {
    use egui::accesskit::Role;
    let mut h = harness(new_app());
    h.state_mut().run("view.zoom", json!({"value": 75})).unwrap();
    crate::test_harness::frames(&mut h, 3);

    let page = h.state().canvas.zoom();
    assert!((page - 0.75).abs() < 1e-3, "the page is at {page}");
    assert!(h.query_by_role_and_label(Role::Button, "75%").is_some(), "the percentage is not the page's");
    let slider = h.get_by_role_and_label(Role::Slider, "Zoom").accesskit_node().numeric_value().expect("the slider's value");
    assert!((slider - page).abs() < 1e-3, "the slider is at {slider}, the page at {page}");
}

/// The status bar's view buttons are icons, as the old app's (Read Mode, Print Layout, Web Layout in that order),
/// each named by its view and the current view pressed.
#[test]
fn status_bar_view_buttons_are_icons_with_the_view_pressed() {
    use egui::accesskit::{Role, Toggled};
    let h = harness(new_app());
    let names = ["Read Mode", "Print Layout", "Web Layout"];
    let rects: Vec<egui::Rect> = names.iter().map(|name| h.get_by_role_and_label(Role::Button, name).rect()).collect();
    for (name, r) in names.iter().zip(&rects) {
        assert!(r.width() <= r.height() + 4.0, "{name} shows its icon only: {r:?}");
    }
    assert!(rects.windows(2).all(|w| w[0].min.x < w[1].min.x), "Read Mode, Print Layout, Web Layout from the start: {rects:?}");
    let pressed: Vec<bool> =
        names.iter().map(|name| h.get_by_role_and_label(Role::Button, name).accesskit_node().toggled() == Some(Toggled::True)).collect();
    assert_eq!(pressed, [false, true, false], "Print Layout, the view, alone is pressed");
}

/// #2797: the status bar's totals are the Word Count dialog's numbers (words, characters with
/// spaces, characters without spaces), and its selection line counts the selection the same way.
#[test]
fn the_status_bar_totals_are_the_word_count_dialogs_numbers() {
    let mut a = new_app();
    a.run("text.insert", json!({"text": "Hello world.\nSecond line"})).unwrap();
    // Straight from the engine: `a.run` would only open the Word Count dialog (#240).
    let stats = a.session.run("review.wordCount", &json!({})).unwrap();
    let counts = a.cached_status_counts();
    assert_eq!(counts.words, stats["words"].as_u64().unwrap_or_default() as usize, "words, as the dialog counts them");
    assert_eq!(counts.chars, stats["charactersWithSpaces"].as_u64().unwrap_or_default() as usize, "characters with spaces");
    assert_eq!(counts.chars_no_spaces, stats["characters"].as_u64().unwrap_or_default() as usize, "characters without spaces");
    // "world." selected: its own count of the chosen unit over the document's total.
    a.run("select.text", json!({"text": "world."})).unwrap();
    let line = |unit: StatusCount| {
        let selected = crate::count_in_unit(&a.session.selected_text(), unit);
        status_count_text(unit, counts.in_unit(unit), Some(selected))
    };
    assert_eq!(line(StatusCount::Words), "1 of 4 words");
    assert_eq!(line(StatusCount::Characters), "6 of 23 characters");
    assert_eq!(line(StatusCount::CharactersNoSpaces), "6 of 21 characters (no spaces)");
}

#[test]
fn cached_status_count_words_matches_full_counts_across_edits() {
    let mut a = new_app();
    a.run("text.insert", json!({"text": "one two"})).unwrap();
    assert_eq!(a.cached_status_count(StatusCount::Words), 2);

    a.run("text.insert", json!({"text": " three four"})).unwrap();
    assert_eq!(a.cached_status_count(StatusCount::Words), 4);
    assert_eq!(a.cached_status_count(StatusCount::Words), a.cached_status_counts().words);
    assert_eq!(a.cached_status_count(StatusCount::Characters), a.cached_status_counts().chars);
}

#[test]
fn previews_style_gallery_reuses_arc_until_styles_change() {
    let mut a = new_app();
    let rev = a.session.rev();
    let first = a.previews.style_gallery(&a.session.doc, rev);
    let second = a.previews.style_gallery(&a.session.doc, rev);
    assert!(std::sync::Arc::ptr_eq(&first, &second), "same rev should reuse cached style gallery Arc");
    assert!(!first.is_empty());

    a.run("text.insert", json!({"text": "changed"})).unwrap();
    let typed = a.previews.style_gallery(&a.session.doc, a.session.rev());
    assert!(std::sync::Arc::ptr_eq(&second, &typed), "text edit with identical style sheet reuses gallery Arc");

    a.run("styles.create", json!({"name": "Stage7TestStyle", "fromSelection": false})).unwrap();
    let updated = a.previews.style_gallery(&a.session.doc, a.session.rev());
    assert!(!std::sync::Arc::ptr_eq(&typed, &updated), "changing styles refreshes style gallery");
    assert!(updated.iter().any(|(_, name)| name == "Stage7TestStyle"));
}

/// The status bar's actions, through its menus by name: the count row sets the unit and is kept between
/// runs, Overtype switches back to inserting.
#[test]
fn the_status_bar_actions_run_their_commands() {
    let mut a = new_app();
    a.run("text.insert", json!({"text": "Hello world.\nSecond line"})).unwrap();
    a.session.prefs.overtype = true;
    let mut h = harness(a);
    assert_eq!(h.state().ui.status_count, StatusCount::Words);
    let at = h.get_by_label("4 words").rect().center();
    click_at(&mut h, at, egui::PointerButton::Secondary);
    h.get_by_label("Characters (with spaces)").click();
    crate::test_harness::frames(&mut h, 3);
    assert_eq!(h.state().ui.status_count, StatusCount::Characters, "the menu's choice is taken");
    assert!(h.query_by_label("23 characters").is_some(), "the count changes at once");
    h.get_by_label("Overtype").click();
    crate::test_harness::frames(&mut h, 3);
    assert!(!h.state().session.prefs.overtype, "back to inserting");
    // The choice comes back after a restart.
    let saved = serde_json::to_vec(&h.state().prefs()).unwrap();
    let mut b = new_app();
    b.apply_prefs(serde_json::from_slice::<crate::prefs::Prefs>(&saved).unwrap());
    assert_eq!(b.ui.status_count, StatusCount::Characters, "kept between runs");
}

/// The status bar's "editing a non-body story" line named every one of them "Editing
/// header/footer", footnotes and endnotes included — it only ever checked "not the body,
/// not a text box", with no regard for which kind of part it actually was.
#[test]
fn status_bar_names_the_actual_part_being_edited() {
    let mut a = new_app();
    a.run("text.insert", json!({"text": "Body text"})).unwrap();
    a.run("references.footnote", json!({})).unwrap();
    let mut h = harness(a);
    assert!(h.query_by_label("Editing footnote").is_some());
    h.state_mut().run("caret.docEnd", json!({})).unwrap();
    h.state_mut().run("references.endnote", json!({})).unwrap();
    crate::test_harness::frames(&mut h, 3);
    assert!(h.query_by_label("Editing endnote").is_some());
    h.state_mut().run("insert.createHeader", json!({})).unwrap();
    crate::test_harness::frames(&mut h, 3);
    assert!(h.query_by_label("Editing header/footer").is_some());
}

/// #5124: in the integrated frame the title bar moves the window whatever is open over it (the Font dialog,
/// the File page), its title stays clear of the caption buttons, and Close asks the OS to close the window,
/// which goes through the unsaved-documents guard, instead of closing anything itself.
#[test]
fn the_integrated_title_bar_moves_and_closes_the_window() {
    use egui::accesskit::Role;
    let mut h = integrated_harness(new_app());
    let title = title_rect(&h);
    assert!(h.query_by_role_and_label(Role::Button, "Close").is_some(), "the caption buttons are drawn");
    for caption in ["Minimize", "Maximize", "Restore", "Close"] {
        if let Some(button) = h.query_by_role_and_label(Role::Button, caption) {
            assert!(!button.rect().intersects(title), "the title is clear of {caption}");
        }
    }
    // A free point of the bar beside the title.
    let at = egui::pos2(title.max.x + 8.0, title.center().y);

    for (command, params) in [("ui.dialog", json!({"name": "font"})), ("ui.backstage", json!({"value": true}))] {
        let mut h = integrated_harness(new_app());
        h.state_mut().run(command, params).unwrap();
        crate::test_harness::frames(&mut h, 4);
        assert!(drag_moves_the_window(&mut h, at), "{command}: the window still moves by its title bar");
    }

    h.get_by_role_and_label(Role::Button, "Close").click();
    let sent = commands_over(&mut h, 3);
    assert!(sent.iter().any(|c| matches!(c, egui::ViewportCommand::Close)), "Close asks the OS to close the window");
    assert!(h.state().has_document(), "and closes nothing by itself");
}

/// In the integrated frame the page band takes over the window actions while the editor is hidden.
#[test]
fn backstage_pages_keep_the_integrated_window_controls() {
    use egui::accesskit::Role;
    for page in ["home", "options"] {
        let mut h = integrated_harness(new_app());
        h.state_mut().run("ui.backstage", json!({"value": true, "page": page})).unwrap();
        crate::test_harness::frames(&mut h, 5);
        // The File rail also has Close, for the document. The window's button is in the top band.
        let close = h.query_all_by_role_and_label(Role::Button, "Close").map(|n| n.rect()).min_by(|a, b| a.top().total_cmp(&b.top())).expect("Close");
        let at = egui::pos2(h.ctx.content_rect().center().x, close.center().y);
        assert!(drag_moves_the_window(&mut h, at), "{page}: dragging the page band moves the window");
        h.query_all_by_role_and_label(Role::Button, "Close").find(|n| n.rect() == close).expect("window Close").click();
        assert!(commands_over(&mut h, 3).iter().any(|c| matches!(c, egui::ViewportCommand::Close)), "{page}: Close asks the OS to close");
    }
}

/// Even when the labels fold down to icons the search trigger stays on the strip, clear of both neighbours.
fn search_on_strip(h: &egui_kittest::Harness<'static, WordApp>) -> egui::Rect {
    use egui::accesskit::Role;
    let search = h.get_by_role_and_label(Role::Button, "Search (Alt+Q)").rect();
    let comments = h.get_by_role_and_label(Role::Button, "Comments").rect();
    let tabs = h.query_all_by_role(Role::Tab).map(|t| t.rect()).filter(|r| r.contains(egui::pos2(r.center().x, comments.center().y)));
    let last = tabs.max_by(|a, b| a.right().total_cmp(&b.right())).expect("ribbon tabs");
    assert!(search.contains(egui::pos2(search.center().x, last.center().y)), "{search:?} should be on the tab row {last:?}");
    assert!(last.right() <= search.left() && search.right() <= comments.left(), "{last:?}, {search:?}, {comments:?}");
    search
}

/// Opening Search from the keyboard should return focus to the button on Escape.
fn check_search_focus_return(h: &mut egui_kittest::Harness<'static, WordApp>, name: &str) {
    use egui::accesskit::Role;
    h.get_by_role_and_label(Role::Button, name).focus();
    crate::test_harness::frames(h, 3);
    assert!(h.get_by_role_and_label(Role::Button, name).is_focused());
    h.key_press(egui::Key::Enter);
    crate::test_harness::frames(h, 3);
    assert!(h.get_by_role_and_label(Role::TextInput, "Search commands").is_focused());
    h.key_press(egui::Key::Escape);
    crate::test_harness::frames(h, 3);
    assert!(h.get_by_role_and_label(Role::Button, name).is_focused(), "Escape returns focus to {name}");
}

#[test]
fn the_integrated_strip_keeps_search_reachable_at_minimum_width_with_large_controls() {
    let mut app = new_app();
    app.run("ui.interfaceSize", json!({"percent": 150})).unwrap();
    let mut h = integrated_harness(app);
    h.set_size(crate::window_geometry::MIN_SIZE);
    crate::test_harness::frames(&mut h, 6);
    let search = search_on_strip(&h);
    let close = h.get_by_role_and_label(egui::accesskit::Role::Button, "Close").rect();
    assert!(h.ctx.content_rect().contains_rect(search) && close.bottom() <= search.top(), "search {search:?} below the captions {close:?}");
    click_at(&mut h, search.center(), egui::PointerButton::Primary);
    assert!(h.state().chrome.search, "the compact search button opens the palette");
    h.key_press(egui::Key::Escape);
    crate::test_harness::frames(&mut h, 3);
    h.key_press(egui::Key::F10);
    crate::test_harness::frame(&mut h);
    assert!(h.state().keytips_active && !h.state().chrome.search);
    h.key_press(egui::Key::Q);
    crate::test_harness::frames(&mut h, 3);
    assert!(h.state().chrome.search && !h.state().keytips_active, "F10, Q opens search when its label is hidden");
}

#[test]
fn integrated_search_stays_available_when_the_shell_hides_the_ribbon() {
    use craft::ui::runtime::commands::{ChromeCommand, CommandSet as _};
    use egui::accesskit::Role;
    // Tab edits the document. Customize Keyboard can give Show or Hide Panels another shortcut.
    let mut app = new_app();
    app.session.keymap_mut().insert(ChromeCommand::TogglePanels.id(), vec!["Ctrl+Alt+Shift+F9".into()]);
    let mut h = integrated_harness(app);
    let strip = search_on_strip(&h);
    let toggle = |h: &mut egui_kittest::Harness<'static, WordApp>| {
        h.key_press_modifiers(egui::Modifiers { ctrl: true, command: true, alt: true, shift: true, ..Default::default() }, egui::Key::F9);
        crate::test_harness::frames(h, 4);
    };
    toggle(&mut h);
    assert!(h.query_by_label("Comments").is_none() && h.query_by_label("Search (Alt+Q)").is_none(), "the ribbon is hidden");
    let name = "Search commands and help";
    let search = h.get_by_role_and_label(Role::Button, name).rect();
    assert!(search.bottom() <= strip.top(), "Search moved to the title bar");
    let ctx = h.ctx.clone();
    h.state_mut().canvas.focus_page(&ctx);
    crate::test_harness::frames(&mut h, 2);
    assert!(h.state().canvas.focused(&ctx));
    click_at(&mut h, search.center(), egui::PointerButton::Primary);
    assert!(h.state().chrome.search);
    h.key_press(egui::Key::Escape);
    crate::test_harness::frames(&mut h, 3);
    assert!(!h.state().chrome.search);
    h.event(egui::Event::Text("X".into()));
    crate::test_harness::frames(&mut h, 2);
    assert_eq!(h.state().session.doc.plain_text(wordcraft_doc::StoryRef::Body), "X", "typing resumes in the document after Escape");
    assert!(h.state().canvas.focused(&ctx));
    check_search_focus_return(&mut h, name);
    toggle(&mut h);
    search_on_strip(&h);
    assert!(h.query_by_label(name).is_none(), "no duplicate trigger");
}

#[test]
fn search_follows_a_live_frame_change_between_the_ribbon_and_title_bar() {
    use craft::ui::runtime::windows::WindowHost;
    use craft::ui::shell::Frame;
    use craft::window::policy::{Decision, Desktop, DesktopKind};
    let mut h = integrated_harness(new_app());
    let host = WindowHost::of(&h.ctx);
    let integrated = host.frame();
    let desktop = Desktop { kind: DesktopKind::Other, ssd: None, gtk_theme: None, icon_theme: None };
    let strip = search_on_strip(&h);
    assert!(host.set_root_frame(Decision { frame: Frame::Native, overridden: None, desktop: desktop.clone() }));
    crate::test_harness::frames(&mut h, 4);
    assert!(h.query_by_label("Search (Alt+Q)").is_none(), "the ribbon must give up its trigger");
    let field = h.get_by_label("Search commands and help").rect();
    assert!(field.bottom() <= strip.top(), "the native frame leaves Search in the title bar: {field:?}");
    assert!(host.set_root_frame(Decision { frame: integrated, overridden: None, desktop }));
    crate::test_harness::frames(&mut h, 4);
    search_on_strip(&h);
    assert!(h.query_by_label("Search commands and help").is_none(), "no duplicate field");
}

#[test]
fn search_follows_screen_mode_in_an_integrated_window() {
    use craft::ui::shell::ScreenMode;
    use egui::accesskit::Role;
    let mut h = integrated_harness(new_app());
    let strip = search_on_strip(&h);
    for mode in [ScreenMode::FullScreenWithMenuBar, ScreenMode::Focus, ScreenMode::Immersive] {
        h.state_mut().follow_screen_mode(mode);
        crate::test_harness::frames(&mut h, 4);
        assert!(h.query_by_label("Search (Alt+Q)").is_none(), "{mode:?} has no ribbon Search button");
        if mode == ScreenMode::Focus {
            assert!(h.query_by_label("Exit Focus").is_some());
            assert!(h.query_by_label("Search commands and help").is_none(), "Focus hides Search");
        } else {
            let field = h.get_by_role_and_label(Role::TextInput, "Search commands and help").rect();
            assert!(field.bottom() <= strip.top(), "{mode:?} puts Search above the usual tab row: {field:?}");
        }
        h.state_mut().follow_screen_mode(ScreenMode::Standard);
        crate::test_harness::frames(&mut h, 4);
        search_on_strip(&h);
        assert!(h.query_by_label("Search commands and help").is_none(), "no duplicate field after {mode:?}");
    }
}

// Both modes replace the title bar. Rendering the screen bar alone would still pass if
// the title bar's cache lost its mode key, so check that separately before drawing.
#[test]
fn the_title_bar_cannot_replay_the_strip_layout_in_focus_or_immersive_mode() {
    use craft::ui::shell::ScreenMode;
    let mut h = integrated_harness(new_app());
    let app = h.state_mut();
    let standard = app.title_bar_slot_version().expect("the settled bar is cached");
    for mode in [ScreenMode::Focus, ScreenMode::Immersive] {
        app.follow_screen_mode(mode);
        assert_ne!(app.title_bar_slot_version(), Some(standard), "{mode:?}");
    }
    app.follow_screen_mode(ScreenMode::Standard);
    assert_eq!(app.title_bar_slot_version(), Some(standard));
}

#[test]
fn integrated_search_fits_between_tabs_and_actions_and_opens() {
    let mut h = integrated_harness(new_app());
    let search = search_on_strip(&h);
    click_at(&mut h, search.center(), egui::PointerButton::Primary);
    crate::test_harness::frames(&mut h, 2);
    assert!(h.state().chrome.search, "clicking {search:?} opens the palette");
    assert!(h.query_by_label_contains("Word Count").is_some(), "the open palette offers commands");
    h.key_press(egui::Key::Escape);
    crate::test_harness::frames(&mut h, 3);
    assert!(!h.state().chrome.search);
    check_search_focus_return(&mut h, "Search (Alt+Q)");
    h.key_combination_modifiers(egui::Modifiers::ALT, &[egui::Key::Q]);
    crate::test_harness::frames(&mut h, 3);
    assert!(h.state().chrome.search, "Alt+Q reopens the palette");
}

#[test]
fn opening_ribbon_search_keeps_the_discord_label_in_place() {
    use egui::accesskit::Role;
    let mut app = new_app();
    app.ui.show_discord = true;
    let mut h = integrated_harness(app);
    // The label fits here unless the centred palette is counted as part of the title bar.
    h.set_size(egui::vec2(900.0, 700.0));
    crate::test_harness::frames(&mut h, 6);
    let discord = |h: &egui_kittest::Harness<'static, WordApp>| {
        let button = h.get_by_role_and_label(Role::Button, "Discord").rect();
        // The icon alone has the same accessible name.
        assert!(painted_on_row_of(h, button).iter().any(|(text, rect)| text == "Discord" && button.contains(rect.center())));
        button
    };
    let before = discord(&h);
    let search = search_on_strip(&h);
    click_at(&mut h, search.center(), egui::PointerButton::Primary);
    assert!(h.get_by_role_and_label(Role::TextInput, "Search commands").is_focused());
    assert_eq!(discord(&h), before);
}

/// Under the OS's own title bar (a native frame) the app's bar still names the document in its middle, as the old
/// bar did: the title is drawn as its Rename Document button, not only given as the bar's accessible name.
#[test]
fn the_title_shows_in_a_native_frame() {
    use craft::ui::shell::Frame;
    use craft::window::policy::{Decision, Desktop, DesktopKind};
    use egui::accesskit::Role;
    let spec = || {
        let desktop = Desktop { kind: DesktopKind::Other, ssd: None, gtk_theme: None, icon_theme: None };
        crate::test_harness::install_spec().frame(Decision { frame: Frame::Native, overridden: None, desktop })
    };
    let mut h = crate::test_harness::builder_with(spec).with_size(egui::vec2(1440.0, 900.0)).build_ui_state(app_frame, new_app());
    crate::test_harness::frames(&mut h, 6);
    let shown = h.query_all_by_label_contains("Not saved").any(|n| n.accesskit_node().role() == Role::Button);
    assert!(shown, "the document title is drawn in the bar");
}

/// #1945: Hide Quick Access Toolbar, the last item of the toolbar's menu, takes the toolbar's
/// buttons and its … button out of the title bar, which keeps its title; the command brings
/// them back.
#[test]
fn hide_quick_access_toolbar_takes_the_toolbar_out_of_the_title_bar() {
    let mut h = harness(new_app());
    assert!(h.query_by_label("Customize Quick Access Toolbar").is_some(), "the … button is drawn");
    let at = h.get_by_label("Customize Quick Access Toolbar").rect().center();
    click_at(&mut h, at, egui::PointerButton::Primary);
    h.get_by_label("Hide Quick Access Toolbar").click();
    crate::test_harness::frames(&mut h, 3);
    assert!(!h.state().ui.quick_access_toolbar, "the menu's last item hides the toolbar");
    assert!(h.query_by_label("Hide Quick Access Toolbar").is_none(), "and closes the menu");
    assert!(h.query_by_label("Customize Quick Access Toolbar").is_none(), "so is the … button");
    assert!(h.query_all_by_label_contains("Not saved").count() > 0, "the title is still drawn");
    h.state_mut().run("ui.quickAccessToolbar", json!({"value": true})).unwrap();
    crate::test_harness::frames(&mut h, 3);
    assert!(h.query_by_label("Customize Quick Access Toolbar").is_some(), "the … button is back");
}

#[test]
fn the_font_box_warns_where_the_status_bar_does_and_before_typing() {
    let mut a = new_app();
    let missing = "Wordcraft Nowhere Face";
    // An empty paragraph in a missing font: no letters show it yet, still worth a warning.
    a.session.run("select.all", &json!({})).unwrap();
    a.session.run("format.font", &json!({"name": missing})).unwrap();
    assert!(a.font_box_warning(missing).is_some(), "an empty paragraph warns");
    // Text in it: the status bar's list decides.
    a.session.run("text.insert", &json!({"text": "Hello"})).unwrap();
    let l = a.session.layout();
    let (list, _) = a.cached_missing_fonts(&l);
    assert!(list.iter().any(|f| f.font == missing), "{list:?}");
    assert!(a.font_box_warning(missing).is_some());
    // A missing font just picked at the end of text in an installed one: the next letter will be
    // drawn in a substitute, so the box warns before it is typed.
    a.session.run("select.all", &json!({})).unwrap();
    a.session.run("format.font", &json!({"name": "JetBrains Mono"})).unwrap();
    a.session.run("caret.docEnd", &json!({})).unwrap();
    a.session.run("format.font", &json!({"name": "Wordcraft Just Picked"})).unwrap();
    assert!(a.font_box_warning("Wordcraft Just Picked").is_some(), "picked at the caret");
    // Over a selection the box shows the selected text's font, which the list decides.
    a.session.run("select.all", &json!({})).unwrap();
    assert!(a.font_box_warning("Wordcraft Half Typed").is_none());
}

#[test]
fn the_east_asian_font_box_names_the_face_its_text_is_drawn_in() {
    // MS Mincho is roman in many font tables; the run's font is drawn in Cambria then, but CJK
    // text never is: it goes to the run's font or a fallback face.
    let mincho = "Wordcraft Mincho Gone";
    let mut doc = wordcraft_doc::Document::new();
    doc.settings.roman_fonts = vec![mincho.into()];
    let mut a = WordApp::new(wordcraft_engine::Session::new(doc), crate::Services::default());
    let want = wordcraft_engine::cmd::font::east_asian_shown_as(&a.session.doc, mincho, "JetBrains Mono");
    assert!(want.is_some(), "not installed");
    assert_eq!(a.east_asian_font_box_warning(mincho, "JetBrains Mono"), want, "an empty paragraph warns");
}

#[test]
fn the_font_dialog_warns_for_a_missing_font_over_a_selection() {
    // Selected Latin text: no East Asian text shows the Asian font, and none shows a font just
    // typed into the dialog, so the list has neither; OK would apply them all the same.
    let mut a = new_app();
    a.session.run("text.insert", &json!({"text": "Hello"})).unwrap();
    a.session.run("select.all", &json!({})).unwrap();
    a.session.run("format.font", &json!({"name": "JetBrains Mono"})).unwrap();
    assert!(a.east_asian_font_box_warning("Wordcraft Mincho Gone", "JetBrains Mono").is_some(), "the Asian box");
    assert!(a.font_dialog_warning("Wordcraft Dialog Gone").is_some(), "the Latin box");
    assert!(a.font_dialog_warning("JetBrains Mono").is_none(), "an installed font");
    // The ribbon's box over the selection shows the selected text's font: the list decides.
    assert!(a.font_box_warning("Wordcraft Dialog Gone").is_none());
}

#[test]
fn the_asian_box_names_the_face_cjk_text_gets_even_for_a_font_latin_text_uses() {
    // The status bar lists the font with the face its Latin text is drawn in; Chinese, Japanese
    // and Korean text in it would go to the Latin text font or a fallback face instead.
    let gone = "Wordcraft Both Ways Gone";
    let mut a = new_app();
    a.session.run("text.insert", &json!({"text": "Hello"})).unwrap();
    a.session.run("select.all", &json!({})).unwrap();
    a.session.run("format.font", &json!({"name": gone})).unwrap();
    assert!(a.font_box_warning(gone).is_some(), "listed for its Latin text");
    let want = wordcraft_engine::cmd::font::east_asian_shown_as(&a.session.doc, gone, "JetBrains Mono");
    assert!(want.is_some());
    assert_eq!(a.east_asian_font_box_warning(gone, "JetBrains Mono"), want);
}

/// The whole app at `width` × 700 with the interface at `percent`, Discord shown, a selection over a document with
/// Track Changes on, past the frames the fonts need.
fn narrow_harness(width: f32, percent: u16) -> egui_kittest::Harness<'static, WordApp> {
    let mut a = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::from_text("Several words here")), crate::Services::default());
    a.ui.show_discord = true;
    a.run("ui.interfaceSize", json!({"percent": percent})).unwrap();
    a.run("review.trackChanges", json!({"value": true})).unwrap();
    a.run("select.all", json!({})).unwrap();
    let mut h = crate::test_harness::builder().with_size(egui::vec2(width, 700.0)).build_ui_state(app_frame, a);
    crate::test_harness::frames(&mut h, 6);
    h
}

/// The controls on the row of `anchor` (its vertical middle inside theirs): (label, rect).
fn controls_on_row_of(h: &egui_kittest::Harness<'static, WordApp>, anchor: egui::Rect) -> Vec<(String, egui::Rect)> {
    use egui::accesskit::Role;
    let roles = [Role::Button, Role::Switch, Role::CheckBox, Role::ComboBox, Role::SearchInput, Role::TextInput, Role::Slider];
    let y = anchor.center().y;
    roles
        .into_iter()
        .flat_map(|role| {
            h.query_all_by_role(role).map(|n| (n.accesskit_node().label().unwrap_or_default().to_string(), n.rect())).collect::<Vec<_>>()
        })
        // A field's editor is an unnamed text input inside the named field (Search, the combo boxes): a part of the
        // control, not another control.
        .filter(|(l, r)| !l.is_empty() && r.width() > 0.0 && r.min.y <= y && y <= r.max.y)
        .collect()
}

/// #5886: down to the 600 pt minimum width (and half-screen split widths, at 100 % and 150 %) the title bar's
/// controls stay inside the window and none covers another: the search gives way instead of covering the Quick
/// Access Toolbar.
#[test]
fn title_bar_controls_never_overlap_in_a_narrow_window() {
    for percent in [100, 150] {
        for width in [crate::window_geometry::MIN_SIZE.x, 640.0, 683.0, 760.0, 1440.0] {
            let h = narrow_harness(width, percent);
            let right = h.ctx.content_rect().max.x;
            // The bar is named by the title it shows (turning Track Changes on edited the document). The title itself
            // gives way first in a narrow window, so the row is the bar's.
            let bar = h.get_by_role_and_label(egui::accesskit::Role::Group, "Document1 \u{2014} Edited").rect();
            let nodes = controls_on_row_of(&h, bar);
            assert!(nodes.iter().any(|(l, _)| l == "Search commands and help"), "{percent}% {width}: {nodes:?}");
            for (i, (la, a)) in nodes.iter().enumerate() {
                assert!(a.max.x <= right + 0.5, "{percent}% {width}: {la} runs off the window");
                for (lb, b) in nodes.iter().skip(i + 1) {
                    assert!(a.max.x <= b.min.x + 0.5 || b.max.x <= a.min.x + 0.5, "{percent}% {width}: {la} {a:?} overlaps {lb} {b:?}");
                }
            }
        }
    }
}

/// Flattens nested `Shape::Vec` and replayed `Shape::PaintChunk` groups into `out`.
pub(crate) fn collect_shapes<'a>(shapes: &'a [egui::epaint::ClippedShape], out: &mut Vec<&'a egui::Shape>) {
    fn walk<'a>(shape: &'a egui::Shape, out: &mut Vec<&'a egui::Shape>) {
        match shape {
            egui::Shape::Vec(children) => children.iter().for_each(|c| walk(c, out)),
            egui::Shape::PaintChunk(chunk) => chunk.iter().for_each(|c| walk(&c.shape, out)),
            other => out.push(other),
        }
    }
    for clipped in shapes {
        walk(&clipped.shape, out);
    }
}

/// The texts the last frame painted on the row of `anchor` (its vertical middle inside theirs), each with the part of
/// it its clip lets show.
fn painted_on_row_of(h: &egui_kittest::Harness<'static, WordApp>, anchor: egui::Rect) -> Vec<(String, egui::Rect)> {
    fn walk(shape: &egui::Shape, clip: egui::Rect, y: f32, out: &mut Vec<(String, egui::Rect)>) {
        match shape {
            egui::Shape::Vec(children) => children.iter().for_each(|c| walk(c, clip, y, out)),
            egui::Shape::PaintChunk(chunk) => chunk.iter().for_each(|c| walk(&c.shape, clip.intersect(c.clip_rect), y, out)),
            egui::Shape::Text(t) => {
                let r = shape.visual_bounding_rect().intersect(clip);
                if r.is_positive() && r.min.y <= y && y <= r.max.y {
                    out.push((t.galley.text().to_string(), r));
                }
            }
            _ => {}
        }
    }
    let y = anchor.center().y;
    let mut out = Vec::new();
    for c in &h.output().shapes {
        walk(&c.shape, c.clip_rect, y, &mut out);
    }
    out
}

/// #5886: the status bar's texts stop before its controls on the right; in a narrow window the ones that don't fit
/// are left out or shortened instead of drawn over Focus, the views and the zoom. The page is always shown.
///
/// The bar's readouts are members of a framework `Bar`, whose body scrolls under its end region: a member its view
/// shows only in part is not painted (and takes no click) until a scroll brings it in whole, while it keeps its
/// accessibility node and stop so Tab reaches and reveals it. So what is drawn is read from the painted texts, not
/// from the nodes' rects.
#[test]
fn status_bar_texts_stop_before_the_controls_in_a_narrow_window() {
    for percent in [100, 150] {
        for width in [crate::window_geometry::MIN_SIZE.x, 640.0, 683.0, 760.0, 1440.0] {
            let h = narrow_harness(width, percent);
            let focus = h.get_by_role_and_label(egui::accesskit::Role::Button, "Focus").rect();
            let painted = painted_on_row_of(&h, focus);
            assert!(painted.iter().any(|(t, _)| t == "Page 1 of 1"), "{percent}% {width}: the page is always shown: {painted:?}");
            // The controls' own texts: Focus and the zoom percentage (the views and the zoom buttons are icons).
            for (text, r) in painted.iter().filter(|(t, _)| t != "Focus" && !t.ends_with('%')) {
                assert!(r.max.x <= focus.min.x + 0.5, "{percent}% {width}: {text:?} is drawn to {}, past the controls at {}", r.max.x, focus.min.x);
            }
        }
    }
    let wide = narrow_harness(1440.0, 100);
    let focus = wide.get_by_role_and_label(egui::accesskit::Role::Button, "Focus").rect();
    assert!(painted_on_row_of(&wide, focus).iter().any(|(t, _)| t == "Track Changes: On"), "a wide window shows everything");
}

/// #5886: `Fit` picks the fullest step that fits, settles in one pass per unmeasured step, and drops stale
/// widths when a step's own width changes.
#[test]
fn status_fit_settles_and_resizes_without_discard_loops() {
    let mut fit = super::Fit::default();
    assert_eq!(fit.step(), 0);

    // Narrow room (200): measures step 0 (300), then step 1 (180 <= 200), and settles at step 1.
    assert!(fit.note(0, 300.0, 200.0));
    assert_eq!(fit.step(), 1);
    assert!(fit.note(1, 180.0, 200.0));
    assert_eq!(fit.step(), 1);
    assert!(!fit.note(1, 180.0, 200.0));

    // Widening room (400) immediately selects cached step 0 without re-measuring step 1.
    assert!(fit.note(1, 180.0, 400.0));
    assert_eq!(fit.step(), 0);
    assert!(!fit.note(0, 300.0, 400.0));

    // A width change at step 0 invalidates cached widths for other steps.
    assert!(fit.note(0, 320.0, 200.0));
    assert_eq!(fit.step(), 1);
}

/// #5886: status bar controls fit is per-window and settles without repaint or discard loops across wide and narrow windows.
#[test]
fn status_bar_controls_width_cache_is_per_window_and_avoids_discard_loops() {
    use std::sync::Arc;
    use std::time::Duration;

    use craft::host::{Host, InlineJobs};
    use craft::ui::InstallSpec;
    use craft::ui::testing::windows::FakeSystem;
    use craft_ui_test_kit::windows::Windows as Kit;
    use egui::{Pos2, Rect, ViewportId, ViewportInfo, vec2};

    // 1. Multi-window rendering (`Kit`): both wide (800 pt root) and narrow (400 pt child) windows
    // render together on the same egui context each frame without overwriting each other's `status_fit`.
    // Run background texture renders inline so a page-picture wake from `TextureLoader` cannot race
    // the verification pass's `delay > Duration::ZERO` assertion.
    let jobs = Arc::new(InlineJobs);
    let kit = Kit::with(InstallSpec::new(craft::host::target::ShellInfo::default(), Arc::new(FakeSystem::new())).jobs(jobs.clone()));
    let host = Host::builder(crate::APP).i18n(crate::i18n::catalogs()).lang(craft::i18n::Lang::EN).jobs(jobs).build();
    let mut a = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::from_text("Hello")), crate::Services::default())
        .with_host(Arc::new(host));
    // A font catalog that is scanned already, for the same reason: at 1200 pt the ribbon has room for its font box,
    // which would scan the system's fonts on a thread, and the end of that scan asks for a frame at once.
    a.font_catalog = Some(crate::test_harness::fixed_catalog());

    let win1 = a.windows.shown();
    a.new_window();
    let win2 = a.windows.shown();
    assert_ne!(win1, win2, "two distinct windows open");

    let info = |rect: Rect, is_focused: bool| ViewportInfo {
        focused: Some(is_focused),
        inner_rect: Some(rect),
        outer_rect: Some(rect),
        ..Default::default()
    };
    let wide_rect = Rect::from_min_size(Pos2::ZERO, vec2(800.0, 600.0));
    let narrow_rect = Rect::from_min_size(Pos2::ZERO, vec2(400.0, 600.0));

    let step_kit = |a: &mut WordApp, focus_root: bool| {
        kit.root_info(info(wide_rect, focus_root));
        kit.child_info(info(narrow_rect, !focus_root));
        craft::ui::shell::embed::before_input(&kit.ctx, |out| a.frame_input(out));
        kit.frame(Vec::new(), Vec::new(), |ui| {
            a.logic(ui.ctx());
            craft::ui::shell::embed::logic(ui.ctx(), || a.close_decision());
            a.ui(ui);
        })
    };

    let mut out = step_kit(&mut a, true);
    for _ in 0..2 {
        out = step_kit(&mut a, true);
    }
    let child_vp = out.trees.iter().map(|(id, _)| *id).find(|id| *id != ViewportId::ROOT).expect("child viewport rendered");

    assert!(a.enter_window(win1));
    let fit1 = a.chrome.status_fit.clone();
    assert!(a.enter_window(win2));
    let fit2 = a.chrome.status_fit.clone();

    assert_eq!(fit1.step(), 0, "wide window stays at full controls step: {fit1:?}");
    assert!(fit2.step() >= 1, "narrow window compacts controls (step >= 1): {fit2:?}");
    assert_ne!(fit1, fit2, "per-window status fits are distinct");

    let has_zoom_slider = |out: &craft_ui_test_kit::windows::Out, vp: ViewportId| {
        let (_, tree) = out.trees.iter().find(|(id, _)| *id == vp).expect("viewport access tree");
        tree.keys().into_iter().any(|key| tree.role_of(key) == Some(craft::ui::contract::Role::SLIDER) && tree.name_of(key) == Some("Zoom"))
    };
    assert!(has_zoom_slider(&out, ViewportId::ROOT), "wide window keeps the Zoom slider");
    assert!(!has_zoom_slider(&out, child_vp), "narrow window drops the Zoom slider at step >= 1");

    let frame_out = step_kit(&mut a, false);
    assert!(has_zoom_slider(&frame_out, ViewportId::ROOT), "child-focused frame: wide window keeps Zoom slider");
    assert!(!has_zoom_slider(&frame_out, child_vp), "child-focused frame: narrow window keeps compact controls");
    assert!(a.enter_window(win1));
    assert_eq!(a.chrome.status_fit, fit1, "wide window 1 settled without changes");
    assert!(a.enter_window(win2));
    assert_eq!(a.chrome.status_fit, fit2, "narrow window 2 settled without changes");

    // 2. Direct single-pass inspection (`ctx.run_ui`): reuse `a` with one window, verify narrow (400 pt)
    // and wide (1200 pt) layouts settle to distinct steps and run in 1 pass with no immediate repaint loop.
    a.close_window(win2);
    assert!(a.enter_window(win1));

    let settle_one_pass = |app: &mut WordApp, width: f32, expect_compact: bool| -> super::Fit {
        let run_pass = |app: &mut WordApp| -> (usize, Duration) {
            let mut passes = 0;
            craft::ui::shell::embed::before_input(&kit.ctx, |out| app.frame_input(out));
            let full = kit.ctx.run_ui(
                egui::RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(width, 700.0))), ..Default::default() },
                |ui| {
                    crate::test_harness::logic(ui.ctx(), app);
                    app.ui(ui);
                    passes += 1;
                },
            );
            let delay = full.viewport_output.get(&ViewportId::ROOT).map_or(Duration::MAX, |v| v.repaint_delay);
            full.drop_without_applying_deltas();
            (passes, delay)
        };
        // The canvas requests one repaint when its page places settle, and the next pass renders the page picture
        // inline (`InlineJobs`) and requests one more repaint to upload it; wait for two consecutive calm passes
        // so both the status bar and the page view are at rest before asserting the single-pass steady state.
        let mut calm = 0;
        for _ in 0..8 {
            let (_, delay) = run_pass(app);
            let step_ok = if expect_compact { app.chrome.status_fit.step() >= 1 } else { app.chrome.status_fit.step() == 0 };
            calm = if delay > Duration::ZERO && step_ok { calm + 1 } else { 0 };
            if calm >= 2 {
                break;
            }
        }
        assert!(calm >= 2, "width {width}: failed to reach steady state within 8 passes");
        let settled = app.chrome.status_fit.clone();
        if expect_compact {
            assert!(settled.step() >= 1, "width {width}: settled at compact step: {settled:?}");
        } else {
            assert_eq!(settled.step(), 0, "width {width}: settled at full step: {settled:?}");
        }
        let (passes, delay) = run_pass(app);
        assert_eq!(passes, 1, "width {width}: completed in 1 pass (no discard loop)");
        assert!(delay > Duration::ZERO, "width {width}: requested no immediate repaint (delay {delay:?})");
        assert_eq!(app.chrome.status_fit, settled, "width {width}: status_fit remained unchanged");
        settled
    };

    let settled_narrow = settle_one_pass(&mut a, 400.0, true);
    let settled_wide = settle_one_pass(&mut a, 1200.0, false);
    assert_ne!(settled_narrow, settled_wide);
}

/// Finds the painted track and knob rects inside a rendered `craft::ui::choice::Switch`.
/// `Switch` sets `PARTS = false` and exposes only its `Role::Switch` node and toggled state, so
/// the thumb position is read from the unblurred filled shapes painted inside the switch rect.
fn switch_track_and_knob(shapes: &[egui::epaint::ClippedShape], switch_rect: egui::Rect) -> (egui::Rect, egui::Rect) {
    fn filled_rects(shape: &egui::Shape, inside: egui::Rect, out: &mut Vec<egui::Rect>) {
        match shape {
            egui::Shape::Vec(children) => children.iter().for_each(|c| filled_rects(c, inside, out)),
            egui::Shape::PaintChunk(chunk) => chunk.iter().for_each(|c| filled_rects(&c.shape, inside, out)),
            egui::Shape::Rect(r) if r.blur_width == 0.0 && r.fill != egui::Color32::TRANSPARENT && inside.contains_rect(r.rect) => {
                out.push(r.rect);
            }
            _ => {}
        }
    }
    let mut rects = Vec::new();
    for clipped in shapes {
        filled_rects(&clipped.shape, switch_rect.expand(1.0), &mut rects);
    }
    let track = rects
        .iter()
        .copied()
        .filter(|r| r.width() > r.height())
        .max_by(|a, b| a.area().total_cmp(&b.area()))
        .unwrap_or_else(|| panic!("expected painted switch track inside {switch_rect:?}: {rects:?}"));
    let knob = rects
        .iter()
        .copied()
        .filter(|r| track.contains_rect(*r) && r.width() < track.width())
        .max_by(|a, b| a.area().total_cmp(&b.area()))
        .unwrap_or_else(|| panic!("expected painted switch knob inside track {track:?}: {rects:?}"));
    (track, knob)
}

/// The AutoSave switch renders its knob on the right when on and on the left when off in a
/// left-to-right interface, and mirrors through `WordApp::root_env()` for an Arabic interface.
#[test]
fn the_autosave_knob_sits_right_when_on_and_mirrors_right_to_left() {
    use craft::i18n::Direction;
    use egui::accesskit::{Role, Toggled};

    struct ResetLang;
    impl Drop for ResetLang {
        fn drop(&mut self) {
            crate::i18n::apply_language(crate::i18n::Lang::EN);
        }
    }
    let _reset = ResetLang;

    let mut a = new_app();
    a.ui.animations = crate::theme::Animations::Off;
    a.ui.language = "en".into();
    // Mark the document as saved here without touching disk (`session.dirty` stays false).
    let path = std::path::PathBuf::from("draft.docx");
    // A save to the document's own file records both (`note_file_on_disk`): the file is read
    // from disk, so the switch can be turned on again after it has been turned off.
    a.session.path = Some(path.clone());
    a.autosave_path = Some(path.clone());
    a.read_from = Some(path);

    let mut h = harness(a);
    // Arabic UI labels draw even when built without `CRAFT_FONTS_DIR` (embedded Arabic faces).
    h.ctx.set_missing_glyph_policy(egui::MissingGlyphPolicy::Tofu);
    let mut measure = |lang: crate::i18n::Lang, on: bool| -> (egui::Rect, egui::Rect) {
        h.state_mut().run("ui.language", json!({"value": lang.code()})).unwrap();
        h.state_mut().run("file.autosave", json!({"value": on})).unwrap();
        let want_dir = if lang.rtl() { Direction::Rtl } else { Direction::Ltr };
        assert_eq!(h.state().root_env().direction, want_dir, "root_env supplies direction for {}", lang.code());
        assert_eq!(h.state().autosaves(), on);
        crate::test_harness::frames(&mut h, 4);

        let label = crate::i18n::tr(lang, "AutoSave");
        let node = h.get_by_role_and_label(Role::Switch, label);
        assert_eq!(node.accesskit_node().toggled(), Some(if on { Toggled::True } else { Toggled::False }));
        switch_track_and_knob(&h.output().shapes, node.rect())
    };

    let (ltr_on_track, ltr_on_knob) = measure(crate::i18n::Lang::EN, true);
    let (ltr_off_track, ltr_off_knob) = measure(crate::i18n::Lang::EN, false);
    assert!(ltr_on_knob.center().x > ltr_on_track.center().x, "left to right, on: knob sits right ({ltr_on_knob:?} in {ltr_on_track:?})");
    assert!(ltr_off_knob.center().x < ltr_off_track.center().x, "left to right, off: knob sits left ({ltr_off_knob:?} in {ltr_off_track:?})");

    let Some(ar) = crate::i18n::Lang::from_code("ar") else {
        eprintln!("skipped RTL check: built without the craft-i18n Arabic catalog (set CRAFT_I18N_DIR to a checkout)");
        return;
    };
    let (rtl_on_track, rtl_on_knob) = measure(ar, true);
    let (rtl_off_track, rtl_off_knob) = measure(ar, false);
    assert!(rtl_on_knob.center().x < rtl_on_track.center().x, "right to left, on: knob sits left ({rtl_on_knob:?} in {rtl_on_track:?})");
    assert!(rtl_off_knob.center().x > rtl_off_track.center().x, "right to left, off: knob sits right ({rtl_off_knob:?} in {rtl_off_track:?})");
    assert!(rtl_on_track.center().x > ltr_on_track.center().x, "right to left mirrors the AutoSave switch toward the start (right) edge");
    assert!(((ltr_on_knob.center().x - ltr_on_track.min.x) - (rtl_on_track.max.x - rtl_on_knob.center().x)).abs() <= 0.5);
    assert!(((ltr_off_knob.center().x - ltr_off_track.min.x) - (rtl_off_track.max.x - rtl_off_knob.center().x)).abs() <= 0.5);
}

/// Refs #7320: hovering buttons across the Ribbon, title bar (Quick Access Toolbar), and status
/// bar produces a settled rounded hover fill matching the active theme's hover state token, and
/// clears when unhovered.
#[test]
fn ribbon_and_chrome_buttons_have_responsive_hover_lighting_and_contrast() {
    use egui::accesskit::Role;

    fn to_color32(rgba: craft::theme::Rgba) -> egui::Color32 {
        egui::Color32::from(craft::theme::Srgba::from(rgba))
    }

    fn find_button_fill(shapes: &[egui::epaint::ClippedShape], rect: egui::Rect) -> Option<(egui::Color32, egui::CornerRadius)> {
        let mut flattened = Vec::new();
        collect_shapes(shapes, &mut flattened);
        flattened.into_iter().find_map(|s| match s {
            egui::Shape::Rect(r)
                if (r.rect.min.x - rect.min.x).abs() <= 1.5
                    && (r.rect.max.x - rect.max.x).abs() <= 1.5
                    && (r.rect.min.y - rect.min.y).abs() <= 1.5
                    && (r.rect.max.y - rect.max.y).abs() <= 1.5
                    && r.fill != egui::Color32::TRANSPARENT =>
            {
                Some((r.fill, r.corner_radius))
            }
            _ => None,
        })
    }

    for theme in ["light", "dark"] {
        let mut a = new_app();
        a.run("text.insert", json!({"text": "Hello"})).unwrap();
        a.run("select.all", json!({})).unwrap();
        a.run("ui.theme", json!({"value": theme})).unwrap();
        let mut h = crate::test_harness::builder().with_size(egui::vec2(1440.0, 700.0)).with_step_dt(0.016).build_ui_state(app_frame, a);
        // Ensure animation time is enabled so responsive tweening runs as in a live window.
        h.ctx.all_styles_mut(|s| s.animation_time = egui::Style::default().animation_time);
        crate::test_harness::frames(&mut h, 10);

        let env = craft::ui::runtime::env::Env::of_root(&h.ctx);
        let expected_hover = to_color32(env.tokens.color.state.hover);

        // Test representative buttons across Ribbon, title bar QAT, and status bar.
        for (role, label, desc) in [
            (Role::Button, "Cut", "Ribbon tool button"),
            (Role::Button, "Save", "Quick Access Toolbar button"),
            (Role::Button, "100%", "Status bar zoom button"),
        ] {
            let node = h.get_by_role_and_label(role, label);
            let rect = node.rect();
            assert!(rect.is_positive(), "{theme}: {desc} ({label}) must have positive rect");

            // Before hover: no hover fill plate
            let fill_before = find_button_fill(&h.output().shapes, rect);
            assert_eq!(fill_before, None, "{theme}: {desc} ({label}) must have no hover fill before hover");

            // Hover the control and allow animation to settle
            node.hover();
            crate::test_harness::frames(&mut h, 8);
            let fill_settled = find_button_fill(&h.output().shapes, rect);
            assert!(fill_settled.is_some(), "{theme}: {desc} ({label}) must produce settled hover shape");
            let (settled, radius) = fill_settled.unwrap();
            assert_eq!(settled, expected_hover, "{theme}: {desc} ({label}) settled hover fill must match theme hover token");
            assert!(
                radius.nw > 0 && radius.nw == radius.ne && radius.nw == radius.sw && radius.nw == radius.se,
                "{theme}: {desc} ({label}) corner radius must be uniformly rounded: {:?}",
                radius
            );

            // Leaving hover clears the hover fill plate
            h.event(egui::Event::PointerMoved(egui::pos2(0.0, 0.0)));
            crate::test_harness::frames(&mut h, 8);
            let fill_after = find_button_fill(&h.output().shapes, rect);
            assert_eq!(fill_after, None, "{theme}: {desc} ({label}) must clear hover fill after unhovering");
        }
    }
}

/// #7311: the title bar's Discord community button keeps its solid accent fill and contrasting
/// `on_strong` icon/label in both wide (pill with label) and narrow (compact icon-only) windows,
/// across Light and Dark themes, and still dispatches `ui.discord` when clicked.
#[test]
fn title_bar_discord_button_keeps_accent_fill_and_icon_contrast_in_wide_and_narrow_windows() {
    use egui::accesskit::Role;

    fn to_color32(rgba: craft::theme::Rgba) -> egui::Color32 {
        egui::Color32::from(craft::theme::Srgba::from(rgba))
    }

    for theme in ["light", "dark"] {
        for (width, expect_compact) in [(1440.0_f32, false), (520.0_f32, true)] {
            let mut a = new_app();
            a.ui.show_discord = true;
            a.run("ui.theme", json!({"value": theme})).unwrap();
            let mut h = crate::test_harness::builder().with_size(egui::vec2(width, 700.0)).build_ui_state(app_frame, a);
            crate::test_harness::frames(&mut h, 10);

            let node = h.get_by_role_and_label(Role::Button, "Discord");
            let rect = node.rect();
            assert!(rect.is_positive(), "{theme} {width}: Discord button must be laid out");
            if expect_compact {
                assert!(rect.width() <= rect.height() + 4.0, "{theme} {width}: expected compact icon-only Discord button, got {rect:?}");
            } else {
                assert!(rect.width() > rect.height() + 10.0, "{theme} {width}: expected full labelled Discord pill, got {rect:?}");
            }

            let env = craft::ui::runtime::env::Env::of_root(&h.ctx);
            let accent_strong = to_color32(env.tokens.color.accent.strong);
            let on_strong = to_color32(env.tokens.color.text.on_strong);

            let mut shapes = Vec::new();
            collect_shapes(&h.output().shapes, &mut shapes);

            let bg = shapes.iter().find_map(|s| match s {
                egui::Shape::Rect(r)
                    if (r.rect.min.x - rect.min.x).abs() <= 1.5
                        && (r.rect.max.x - rect.max.x).abs() <= 1.5
                        && (r.rect.min.y - rect.min.y).abs() <= 1.5
                        && (r.rect.max.y - rect.max.y).abs() <= 1.5
                        && r.fill != egui::Color32::TRANSPARENT =>
                {
                    Some(r)
                }
                _ => None,
            });
            let bg = bg.unwrap_or_else(|| panic!("{theme} {width}: expected a filled background rect for Discord button {rect:?}"));
            assert_eq!(bg.fill, accent_strong, "{theme} {width}: Discord button fill should be accent.strong");
            if !expect_compact {
                let min_pill_radius = (rect.height() / 2.0 - 1.5).floor().max(0.0) as u8;
                assert!(
                    bg.corner_radius.nw >= min_pill_radius,
                    "{theme} {width}: wide Discord button should have pill corners (>= {min_pill_radius}), got {:?}",
                    bg.corner_radius
                );
            }

            let icon_tinted_on_strong = shapes.iter().any(|s| match s {
                egui::Shape::Mesh(mesh) => {
                    let bounds = mesh.calc_bounds();
                    rect.expand(1.5).contains_rect(bounds) && !mesh.vertices.is_empty() && mesh.vertices.iter().all(|v| v.color == on_strong)
                }
                _ => false,
            });
            assert!(
                icon_tinted_on_strong,
                "{theme} {width}: Discord icon inside {rect:?} must paint in text.on_strong ({on_strong:?}), not accent ink"
            );

            if !expect_compact {
                let has_label = shapes.iter().any(|s| match s {
                    egui::Shape::Text(t) => rect.expand(1.5).contains_rect(s.visual_bounding_rect()) && t.galley.text() == "Discord",
                    _ => false,
                });
                assert!(has_label, "{theme} {width}: wide Discord pill must paint its \"Discord\" label");
            }

            // Clicking the button dispatches `ui.discord` and opens the community URL.
            h.get_by_role_and_label(Role::Button, "Discord").click();
            let mut opened = None;
            for _ in 0..4 {
                crate::test_harness::step(&mut h);
                for cmd in &h.output().platform_output.commands {
                    if let egui::OutputCommand::OpenUrl(url) = cmd {
                        opened = Some(url.url.clone());
                    }
                }
            }
            assert_eq!(
                opened.as_deref(),
                Some("https://discord.gg/artcraft"),
                "{theme} {width}: clicking the Discord button should open the community URL"
            );
        }
    }
}

/// #7445: the title bar's Discord community button uses the dedicated single-ink `discordPill` icon
/// with `on_strong` contrast over the solid accent pill, while the ribbon's Review › Help › Community
/// Discord button retains the branded `discord` icon with `class="accent"` ink.
#[test]
fn discord_icons_distinguish_title_bar_pill_and_ribbon_accent() {
    use egui::accesskit::Role;

    fn to_color32(rgba: craft::theme::Rgba) -> egui::Color32 {
        egui::Color32::from(craft::theme::Srgba::from(rgba))
    }

    for theme in ["light", "dark"] {
        let mut a = new_app();
        a.ui.show_discord = true;
        a.ui.language = "en".into();
        a.run("ui.theme", json!({"value": theme})).unwrap();
        a.run("ui.tab", json!({"tab": "Help"})).unwrap();

        let mut h = crate::test_harness::builder().with_size(egui::vec2(1440.0, 700.0)).build_ui_state(app_frame, a);
        crate::test_harness::frames(&mut h, 6);

        let env = craft::ui::runtime::env::Env::of_root(&h.ctx);
        let on_strong = to_color32(env.tokens.color.text.on_strong);
        let accent_solid = to_color32(env.tokens.color.accent.solid);

        let mut shapes = Vec::new();
        collect_shapes(&h.output().shapes, &mut shapes);

        // 1. Title-bar button uses discordPill icon (single-ink text.on_strong).
        let title_bar_node = h.get_by_role_and_label(Role::Button, "Discord");
        let title_bar_rect = title_bar_node.rect();
        assert!(title_bar_rect.is_positive(), "{theme}: Title-bar Discord button must be laid out");

        let title_bar_icon_on_strong = shapes.iter().any(|s| match s {
            egui::Shape::Mesh(mesh) => {
                let bounds = mesh.calc_bounds();
                title_bar_rect.expand(1.5).contains_rect(bounds) && !mesh.vertices.is_empty() && mesh.vertices.iter().all(|v| v.color == on_strong)
            }
            _ => false,
        });
        assert!(title_bar_icon_on_strong, "{theme}: Title-bar Discord icon inside {title_bar_rect:?} must paint in text.on_strong ({on_strong:?})");

        // 2. Ribbon Help › Community Discord button uses discord icon with class="accent".
        let ribbon_node = h
            .query_all_by_role(Role::Button)
            .find(|n| n.accesskit_node().label().is_some_and(|l| l.contains("Discord")) && n.rect() != title_bar_rect)
            .expect("Ribbon Community Discord button");
        let ribbon_rect = ribbon_node.rect();
        assert!(ribbon_rect.is_positive(), "{theme}: Ribbon Community Discord button must be laid out");

        let ribbon_icon_accent = shapes.iter().any(|s| match s {
            egui::Shape::Mesh(mesh) => {
                let bounds = mesh.calc_bounds();
                ribbon_rect.expand(1.5).contains_rect(bounds) && !mesh.vertices.is_empty() && mesh.vertices.iter().all(|v| v.color == accent_solid)
            }
            _ => false,
        });
        assert!(ribbon_icon_accent, "{theme}: Ribbon Community Discord icon inside {ribbon_rect:?} must paint in accent.solid ({accent_solid:?})");
    }
}

/// #7319: view mode toggle buttons (Read Mode, Print Layout, Web Layout) in the status bar are grouped
/// with `Gap::Item` intra-group spacing, separated from Focus and Zoom controls via `Gap::Section`.
/// The Zoom slider has size `ControlSize::Md`, giving its thumb a 14 pt grab affordance matching sibling `IconButton`s.
#[test]
fn status_bar_view_mode_toggles_and_zoom_slider_proportions() {
    use egui::accesskit::Role;
    let h = harness(new_app());

    let focus = h.get_by_role_and_label(Role::Button, "Focus").rect();
    let read_mode = h.get_by_role_and_label(Role::Button, "Read Mode").rect();
    let print_layout = h.get_by_role_and_label(Role::Button, "Print Layout").rect();
    let web_layout = h.get_by_role_and_label(Role::Button, "Web Layout").rect();
    let zoom_out = h.get_by_role_and_label(Role::Button, "Zoom Out").rect();
    let slider = h.get_by_role_and_label(Role::Slider, "Zoom").rect();
    let zoom_in = h.get_by_role_and_label(Role::Button, "Zoom In").rect();

    let env = craft::ui::runtime::env::Env::of_root(&h.ctx);
    let gap_section = env.tokens.space.gap.section;
    let gap_item = env.tokens.space.gap.item;
    let gap_row = env.tokens.space.gap.row;
    let glyph_md = env.tokens.size.icon.glyph_md;

    // 1. Spacing and grouping:
    // Focus -> View modes group gap is Gap::Section.
    let focus_to_views_gap = read_mode.min.x - focus.max.x;
    assert!(
        (focus_to_views_gap - gap_section).abs() <= 0.5,
        "Focus and Read Mode should be separated by Gap::Section ({gap_section} pt), got {focus_to_views_gap}"
    );

    // Intra-group spacing between view mode toggle buttons is Gap::Item.
    let read_to_print_gap = print_layout.min.x - read_mode.max.x;
    let print_to_web_gap = web_layout.min.x - print_layout.max.x;
    assert!(
        (read_to_print_gap - gap_item).abs() <= 0.5,
        "Read Mode and Print Layout intra-group spacing should be Gap::Item ({gap_item} pt), got {read_to_print_gap}"
    );
    assert!(
        (print_to_web_gap - gap_item).abs() <= 0.5,
        "Print Layout and Web Layout intra-group spacing should be Gap::Item ({gap_item} pt), got {print_to_web_gap}"
    );

    // View modes group -> Zoom controls group gap is Gap::Section.
    let views_to_zoom_gap = zoom_out.min.x - web_layout.max.x;
    assert!(
        (views_to_zoom_gap - gap_section).abs() <= 0.5,
        "Web Layout and Zoom Out should be separated by Gap::Section ({gap_section} pt), got {views_to_zoom_gap}"
    );

    // Zoom controls intra-group spacing is default row gap (Gap::Row).
    let zoom_out_to_slider_gap = slider.min.x - zoom_out.max.x;
    let slider_to_zoom_in_gap = zoom_in.min.x - slider.max.x;
    assert!(
        (zoom_out_to_slider_gap - gap_row).abs() <= 0.5,
        "Zoom Out and Zoom Slider intra-group spacing should be Gap::Row ({gap_row} pt), got {zoom_out_to_slider_gap}"
    );
    assert!(
        (slider_to_zoom_in_gap - gap_row).abs() <= 0.5,
        "Zoom Slider and Zoom In intra-group spacing should be Gap::Row ({gap_row} pt), got {slider_to_zoom_in_gap}"
    );

    // 2. Zoom slider thumb proportions:
    // Slider thumb is rendered as a round knob sized at glyph_md (14 pt) for ControlSize::Md.
    let mut shapes = Vec::new();
    collect_shapes(&h.output().shapes, &mut shapes);

    let has_14pt_knob = shapes.iter().any(|s| match s {
        egui::Shape::Rect(r) => {
            let rect = r.rect;
            slider.expand(2.0).contains_rect(rect) && (rect.width() - glyph_md).abs() <= 0.5 && (rect.height() - glyph_md).abs() <= 0.5
        }
        _ => false,
    });
    assert!(has_14pt_knob, "Zoom slider should paint a {glyph_md} pt thumb (ControlSize::Md) matching 14 pt IconButton icons inside {slider:?}");
}

/// #11667: both the inline field and the ribbon button must open a working palette.
/// Previously the field accepted input while the list stayed closed and Enter did nothing.
#[test]
fn clicking_command_search_lists_matches_and_runs_the_typed_command() {
    use crate::test_harness::frames;
    use egui::accesskit::Role;

    for integrated in [false, true] {
        let mut h = if integrated { integrated_harness(new_app()) } else { harness(new_app()) };
        let (trigger, input) = if integrated {
            (search_on_strip(&h), "Search commands")
        } else {
            (h.get_by_role_and_label(Role::TextInput, "Search commands and help").rect(), "Search commands and help")
        };
        click_at(&mut h, trigger.center(), egui::PointerButton::Primary);
        assert!(h.query_by_label_contains("Word Count").is_some(), "a click shows suggestions");

        h.event(egui::Event::Text("word count".into()));
        frames(&mut h, 3);
        let field = h.get_by_role_and_label(Role::TextInput, input);
        assert_eq!(field.value().as_deref(), Some("word count"));
        h.key_press(egui::Key::Enter);
        frames(&mut h, 5);
        assert!(h.state().dialog_host.open_dialogs().iter().any(|d| d.key.as_deref() == Some("wordCount")), "Enter opens the matching dialog");
    }
}

/// The title bar's command search keeps its entries and their index between passes: building the index folds every
/// command's labels, and an idle window repaints for its caret (#7674). New commands, or another interface language,
/// build it again.
#[test]
fn the_title_bar_search_keeps_its_index_until_the_commands_or_the_language_change() {
    struct ResetLang;
    impl Drop for ResetLang {
        fn drop(&mut self) {
            crate::i18n::apply_language(crate::i18n::Lang::EN);
        }
    }
    let _reset = ResetLang;
    let index = |h: &egui_kittest::Harness<'static, WordApp>| {
        h.state().search_cache.as_ref().map(|cache| std::sync::Arc::clone(&cache.index)).expect("the title bar's search has its index")
    };

    let mut h = harness(new_app());
    let built = index(&h);
    crate::test_harness::frames(&mut h, 4);
    assert!(std::sync::Arc::ptr_eq(&built, &index(&h)), "idle passes keep the index");

    let same_commands = wordcraft_engine::Registry::new(h.state().session.registry.all().to_vec());
    h.state_mut().session.registry = std::sync::Arc::new(same_commands);
    crate::test_harness::frames(&mut h, 1);
    let rebuilt = index(&h);
    assert!(!std::sync::Arc::ptr_eq(&built, &rebuilt), "a new command registry builds it again");

    if crate::i18n::catalogs_embedded() {
        h.state_mut().run("ui.language", json!({"value": "de"})).unwrap();
        crate::test_harness::frames(&mut h, 2);
        assert_eq!(crate::i18n::current().code(), "de");
        assert!(!std::sync::Arc::ptr_eq(&rebuilt, &index(&h)), "another interface language builds it again");
    }
}

#[test]
fn slot_versions_stay_stable_while_idle_or_scrolling_and_invalidate_on_changes() {
    let mut app = new_app();
    let tb0 = app.title_bar_slot_version().expect("title bar memoizes while closed");
    let sb0 = app.status_bar_slot_version().expect("status bar memoizes without toast");
    let rb0 = app.ribbon_slot_version().expect("ribbon memoizes when settled");
    let sc0 = app.screen_bar_slot_version().expect("screen bar memoizes when closed");
    assert_eq!(app.title_bar_slot_version(), Some(tb0));
    assert_eq!(app.status_bar_slot_version(), Some(sb0));
    assert_eq!(app.ribbon_slot_version(), Some(rb0));
    assert_eq!(app.screen_bar_slot_version(), Some(sc0));

    // Canvas scrolling leaves title bar and ribbon slot versions unchanged while updating status bar.
    app.canvas.viewed_page = Some(4);
    assert_eq!(app.title_bar_slot_version(), Some(tb0));
    assert_eq!(app.ribbon_slot_version(), Some(rb0));
    assert_ne!(app.status_bar_slot_version(), Some(sb0));

    // Switching ribbon tab invalidates ribbon only; opening popups/keytips bypasses memoization.
    app.run("ui.tab", json!({"tab": "Insert"})).unwrap();
    assert_ne!(app.ribbon_slot_version(), Some(rb0));
    app.chrome.search = true;
    assert_eq!(app.title_bar_slot_version(), None);
    assert_eq!(app.screen_bar_slot_version(), None);
    app.chrome.search = false;
    app.chrome.undo_closing = Some((vec!["Typing".into()], Default::default()));
    assert_eq!(app.title_bar_slot_version(), None);
    app.chrome.undo_closing = None;
    app.keytips_active = true;
    assert_eq!(app.ribbon_slot_version(), None);
    assert_eq!(app.title_bar_slot_version(), None);

    // Mid-word typing on the Home tab leaves title_bar and ribbon slot versions stable after the
    // first edit makes the document dirty, while formatting changes still invalidate ribbon_slot_version.
    app.keytips_active = false;
    app.run("ui.tab", json!({"tab": "Home"})).unwrap();
    app.run("text.insert", json!({"text": "a"})).unwrap();
    let tb_dirty = app.title_bar_slot_version().expect("title bar memoizes after edit");
    let rb_typed = app.ribbon_slot_version().expect("ribbon memoizes during Home typing");
    app.run("text.insert", json!({"text": "b"})).unwrap();
    assert_eq!(app.title_bar_slot_version(), Some(tb_dirty));
    assert_eq!(app.ribbon_slot_version(), Some(rb_typed));
    app.run("format.bold", json!({"value": true})).unwrap();
    let rb_bold = app.ribbon_slot_version().expect("ribbon memoizes after bold");
    assert_ne!(rb_bold, rb_typed);

    // Editing a gallery pen or custom ribbon group command list invalidates ribbon_slot_version.
    if let Some(pen) = app.session.view.draw.pens.first_mut() {
        pen.width += 1.0;
        let rb_pen = app.ribbon_slot_version().expect("ribbon memoizes after pen edit");
        assert_ne!(rb_pen, rb_bold);
    }
    let rb_before_cmd = app.ribbon_slot_version();
    if let Some(group) = app.session.ribbon.tabs.first_mut().and_then(|t| t.groups.first_mut()) {
        group.commands.push("edit.paste".into());
        assert_ne!(app.ribbon_slot_version(), rb_before_cmd);
    }
}

#[test]
fn status_bar_reruns_for_marks_field_codes_and_dictionary_generation_at_same_rev() {
    use egui::accesskit::Role;
    use egui_kittest::kittest::By;

    struct RemoveWord(&'static str);
    impl Drop for RemoveWord {
        fn drop(&mut self) {
            wordcraft_engine::proof::remove_word(self.0);
        }
    }

    let hidden = wordcraft_doc::CharProps { hidden: Some(true), ..Default::default() };
    let mut doc = wordcraft_doc::Document::from_text("Visible");
    // A short page keeps layout cheap while letting a few hidden lines or expanded fields spill onto page 2.
    doc.last_section.page_h = 120.0;
    doc.last_section.margin_top = 18.0;
    doc.last_section.margin_bottom = 18.0;
    for i in 0..8 {
        doc.body.push(wordcraft_doc::para_block(wordcraft_doc::Paragraph::with_text(&format!("Hidden line {i}"), hidden.clone())));
    }
    let mut app = WordApp::new(wordcraft_engine::Session::new(doc), crate::Services::default());
    app.ui.language = "en".into();
    for _ in 0..10 {
        app.run("insert.field", json!({"instr": "AUTHOR \\* UPPER \\* MERGEFORMAT", "result": "x"})).unwrap();
    }

    let mut h = crate::test_harness::builder().with_size(egui::vec2(1000.0, 400.0)).build_ui_state(app_frame, app);
    crate::test_harness::frames(&mut h, 2);

    let page_button = |h: &egui_kittest::Harness<'static, WordApp>| -> String {
        h.query_all(By::new().role(Role::Button).label_contains("Page "))
            .next()
            .expect("status bar page button")
            .accesskit_node()
            .label()
            .expect("page button label")
    };
    assert_eq!(page_button(&h), "Page 1 of 1");

    let rev = h.state().session.rev();

    // 1. view.marks changes page count via relayout() at the same rev.
    let sb0 = h.state().status_bar_slot_version().unwrap();
    h.state_mut().run("view.marks", json!({"value": true})).unwrap();
    assert_eq!(h.state().session.rev(), rev);
    assert_ne!(h.state().status_bar_slot_version(), Some(sb0));
    crate::test_harness::frames(&mut h, 2);
    assert_ne!(page_button(&h), "Page 1 of 1", "status bar must rerun when view.marks changes page count");

    h.state_mut().run("view.marks", json!({"value": false})).unwrap();
    crate::test_harness::frames(&mut h, 2);
    assert_eq!(page_button(&h), "Page 1 of 1");

    // 2. prefs.marks.hidden changes page count at the same rev.
    let sb1 = h.state().status_bar_slot_version().unwrap();
    h.state_mut().session.prefs.marks.hidden = true;
    assert_ne!(h.state().status_bar_slot_version(), Some(sb1));
    crate::test_harness::frames(&mut h, 2);
    assert_ne!(page_button(&h), "Page 1 of 1", "status bar must rerun when prefs.marks.hidden changes page count");

    h.state_mut().session.prefs.marks.hidden = false;
    crate::test_harness::frames(&mut h, 2);
    assert_eq!(page_button(&h), "Page 1 of 1");

    // 3. view.fieldCodes changes page count via relayout() at the same rev.
    let sb2 = h.state().status_bar_slot_version().unwrap();
    h.state_mut().run("view.fieldCodes", json!({"value": true})).unwrap();
    assert_eq!(h.state().session.rev(), rev);
    assert_ne!(h.state().status_bar_slot_version(), Some(sb2));
    crate::test_harness::frames(&mut h, 2);
    assert_ne!(page_button(&h), "Page 1 of 1", "status bar must rerun when view.field_codes changes page count");

    // 4. dictionary_generation() invalidates both status_bar and Review-tab ribbon versions at the same rev.
    h.state_mut().run("ui.tab", json!({"tab": "Review"})).unwrap();
    let sb_dict = h.state().status_bar_slot_version().unwrap();
    let rb_dict = h.state().ribbon_slot_version().unwrap();
    let _guard = RemoveWord("slotversionprobe42");
    wordcraft_engine::proof::add_word("slotversionprobe42");
    assert_eq!(h.state().session.rev(), rev);
    assert_ne!(h.state().status_bar_slot_version(), Some(sb_dict));
    assert_ne!(h.state().ribbon_slot_version(), Some(rb_dict));
}

#[test]
fn ribbon_reruns_for_non_rev_state() {
    use egui::accesskit::{Role, Toggled};
    use egui_kittest::kittest::By;

    let mut app = new_app();
    app.ui.language = "en".into();
    app.run("insert.table", json!({"rows": 2, "cols": 2})).unwrap();
    app.run("ui.tab", json!({"tab": "Table Layout"})).unwrap();

    let mut h = crate::test_harness::builder().with_size(egui::vec2(2000.0, 360.0)).build_ui_state(app_frame, app);
    crate::test_harness::frames(&mut h, 2);

    // 1. table_tool toggles Draw Table selected state and clears on Escape at the same rev.
    let draw_toggled = |h: &egui_kittest::Harness<'static, WordApp>| -> Option<Toggled> {
        h.query_all(By::new().role(Role::Button).label_contains("Draw"))
            .find(|n| n.accesskit_node().label().is_some_and(|l| l.contains("Table")))
            .expect("Draw Table ribbon button")
            .accesskit_node()
            .toggled()
    };
    assert_eq!(draw_toggled(&h), Some(Toggled::False));
    let rev = h.state().session.rev();
    let rb_table = h.state().ribbon_slot_version().unwrap();
    h.state_mut().run("table.draw", json!({"on": true})).unwrap();
    assert_eq!(h.state().session.rev(), rev);
    assert_ne!(h.state().ribbon_slot_version(), Some(rb_table));
    crate::test_harness::frames(&mut h, 2);
    assert_eq!(draw_toggled(&h), Some(Toggled::True), "Draw Table button must show selected");

    h.key_press(egui::Key::Escape);
    crate::test_harness::frames(&mut h, 2);
    assert_eq!(h.state().session.rev(), rev);
    assert_eq!(draw_toggled(&h), Some(Toggled::False), "Draw Table button must clear after Escape");

    // 2. bib_style and doc.sources on References tab at the same rev.
    h.state_mut().run("ui.tab", json!({"tab": "References"})).unwrap();
    crate::test_harness::frames(&mut h, 2);
    assert!(h.query_by_label("Style: APA").is_some(), "expected initial APA style button");
    let rb_bib = h.state().ribbon_slot_version().unwrap();
    h.state_mut().session.bib_style = "MLA".into();
    assert_ne!(h.state().ribbon_slot_version(), Some(rb_bib));
    crate::test_harness::frames(&mut h, 2);
    assert!(h.query_by_label("Style: MLA").is_some(), "ribbon must rerun to show Style: MLA");

    let rb_src = h.state().ribbon_slot_version().unwrap();
    h.state_mut().session.doc.sources.push(wordcraft_doc::Source {
        tag: "S1".into(),
        author: "Doe".into(),
        title: "Book".into(),
        ..Default::default()
    });
    assert_ne!(h.state().ribbon_slot_version(), Some(rb_src));

    // 3. session.merge on Mailings tab at the same rev.
    h.state_mut().run("ui.tab", json!({"tab": "Mailings"})).unwrap();
    crate::test_harness::frames(&mut h, 2);
    let rb_merge = h.state().ribbon_slot_version().unwrap();
    h.state_mut().session.merge.rows = vec![vec!["Alice".into()], vec!["Bob".into()]];
    h.state_mut().session.merge.record = 1;
    assert_ne!(h.state().ribbon_slot_version(), Some(rb_merge));
    crate::test_harness::frames(&mut h, 2);
    let record_val = h.get_by_role_and_label(Role::SpinButton, "Record").accesskit_node().numeric_value();
    assert_eq!(record_val, Some(2.0), "Mailings tab must rerun to show updated record number");

    // 4. session.units(), canvas.link_from, ui.nav_tab, and remembered split-button colours at the same rev.
    let rb_units = h.state().ribbon_slot_version().unwrap();
    h.state_mut().session.prefs.units = Some(wordcraft_geom::Unit::Centimeters);
    assert_ne!(h.state().ribbon_slot_version(), Some(rb_units));

    let rb_link = h.state().ribbon_slot_version().unwrap();
    h.state_mut().canvas.link_from = Some(wordcraft_doc::Pos::body(0, 0));
    assert_ne!(h.state().ribbon_slot_version(), Some(rb_link));

    let rb_nav = h.state().ribbon_slot_version().unwrap();
    h.state_mut().ui.nav_tab = "results".into();
    assert_ne!(h.state().ribbon_slot_version(), Some(rb_nav));

    let rb_fc = h.state().ribbon_slot_version().unwrap();
    h.state_mut().canvas.last_font_color = "0070C0".into();
    assert_ne!(h.state().ribbon_slot_version(), Some(rb_fc));

    let rb_sh = h.state().ribbon_slot_version().unwrap();
    h.state_mut().canvas.last_shading = "E97132".into();
    assert_ne!(h.state().ribbon_slot_version(), Some(rb_sh));

    let rb_hl = h.state().ribbon_slot_version().unwrap();
    h.state_mut().canvas.last_highlight = "cyan".into();
    assert_ne!(h.state().ribbon_slot_version(), Some(rb_hl));
    assert_eq!(h.state().session.rev(), rev);
}

#[test]
fn ribbon_view_tab_and_context_menu_rerun_without_closing() {
    use egui::accesskit::{Role, Toggled};

    // 1. session.windows on View tab at the same rev (using window_ui so arrange::poll doesn't overwrite test state).
    let mut win_app = new_app();
    win_app.ui.language = "en".into();
    win_app.run("ui.tab", json!({"tab": "View"})).unwrap();
    let mut wh =
        crate::test_harness::builder().with_size(egui::vec2(2000.0, 360.0)).build_ui_state(|ui, app: &mut WordApp| app.window_ui(ui), win_app);
    crate::test_harness::frames(&mut wh, 2);
    let sync_toggled = |h: &egui_kittest::Harness<'static, WordApp>| -> Option<Toggled> {
        h.get_by_role_and_label(Role::Button, "Synchronous Scrolling").accesskit_node().toggled()
    };
    assert_eq!(sync_toggled(&wh), Some(Toggled::False));
    let win_rev = wh.state().session.rev();
    let rb_win = wh.state().ribbon_slot_version().unwrap();
    wh.state_mut().session.windows.sync_scroll = true;
    assert_eq!(wh.state().session.rev(), win_rev);
    assert_ne!(wh.state().ribbon_slot_version(), Some(rb_win));
    crate::test_harness::frames(&mut wh, 2);
    assert_eq!(sync_toggled(&wh), Some(Toggled::True), "View tab must rerun when session.windows changes");

    // 2. Ribbon context menu advances ribbon_slot_version each frame (keeping MemoView's Id) and stays open across idle frames.
    wh.state_mut().run("ui.tab", json!({"tab": "Home"})).unwrap();
    crate::test_harness::frames(&mut wh, 2);
    let bold_pos = wh.get_by_role_and_label(Role::Button, "Bold").rect().center();
    click_at(&mut wh, bold_pos, egui::PointerButton::Secondary);
    assert!(wh.query_by_label("Customize the Ribbon…").is_some(), "ribbon context menu must open");
    assert!(wh.state().chrome.ribbon_context_menu);
    let v_open = wh.state().ribbon_slot_version().expect("keeps MemoView mounted so Ribbon Id stays stable");
    crate::test_harness::frames(&mut wh, 3);
    assert!(wh.query_by_label("Customize the Ribbon…").is_some(), "ribbon context menu must stay open across idle frames");
    assert_ne!(wh.state().ribbon_slot_version(), Some(v_open), "version advances per frame while context menu is open");

    wh.key_press(egui::Key::Escape);
    crate::test_harness::frames(&mut wh, 2);
    assert!(wh.query_by_label("Customize the Ribbon…").is_none(), "Escape closes the ribbon context menu");
    assert!(!wh.state().chrome.ribbon_context_menu);
    let v_closed = wh.state().ribbon_slot_version().expect("ribbon memoizes again once context menu closes");
    crate::test_harness::frames(&mut wh, 2);
    assert_eq!(wh.state().ribbon_slot_version(), Some(v_closed));
}

#[test]
fn status_bar_version_tracks_layout_inputs_outside_rev_and_ignores_expired_messages() {
    let mut app = new_app();
    app.ui.language = "en".into();
    let rev = app.session.rev();

    // An expired message no longer holds the bar live (the field is only cleared on a document switch).
    app.status = Some(crate::Status { text: "done".into(), until: 0.0, tone: craft::theme::variant::Tone::Neutral });
    assert!(app.status_message().is_none());
    let sb0 = app.status_bar_slot_version().expect("an expired status message must not keep the bar live");
    app.status("shown now");
    assert_eq!(app.status_bar_slot_version(), None, "a message still showing runs the bar live");
    app.status = None;

    // Layout inputs that relayout() without bumping rev: Review > Display for Review, and Read Mode sizing.
    let changed = |app: &mut WordApp, f: &dyn Fn(&mut WordApp), what: &str| {
        let before = app.status_bar_slot_version().unwrap();
        f(app);
        assert_eq!(app.session.rev(), rev);
        assert_ne!(app.status_bar_slot_version(), Some(before), "{what}");
    };
    changed(&mut app, &|a| a.session.view.show_markup = !a.session.view.show_markup, "show_markup");
    changed(&mut app, &|a| a.session.view.read_width += 10.0, "read_width");
    changed(&mut app, &|a| a.session.view.read_height += 10.0, "read_height");
    changed(&mut app, &|a| a.session.view.read_line_spacing = Some(1.5), "read_line_spacing");
    changed(&mut app, &|a| a.session.view.read_column_width = Some(480.0), "read_column_width");
    changed(&mut app, &|a| a.chrome.page_total += 1, "page_total");
    assert_ne!(app.status_bar_slot_version(), Some(sb0));

    // The ribbon shows these toggles too.
    let rb = app.ribbon_slot_version().unwrap();
    app.session.view.field_codes = !app.session.view.field_codes;
    let rb1 = app.ribbon_slot_version().unwrap();
    assert_ne!(rb1, rb, "field_codes");
    app.session.prefs.marks.hidden = !app.session.prefs.marks.hidden;
    assert_ne!(app.ribbon_slot_version(), Some(rb1), "prefs.marks.hidden");
}
