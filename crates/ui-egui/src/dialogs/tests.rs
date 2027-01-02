use super::*;
use craft::ui::dialog::{DialogId, HeldOk};
use egui_kittest::kittest::{NodeT, Queryable};
use serde_json::{Value as Json, json};
use wordcraft_doc::Pos;
use wordcraft_doc::props::Align;
use wordcraft_engine::Session;

use super::bookmarks::bookmark_names;
use super::find::goto_page;
use super::host::{FormHost, close_all};
use crate::dialogs::font::FontForm;
use crate::dialogs::paragraph::ParagraphHost; // PLAN: assumed (dialogs-w15): `ParagraphHost = FormHost<ParagraphForm>`, `ParagraphForm { pub format: ParagraphFormat }`
use craft::text::ui::character::ParagraphFormat;

/// The Font dialog on the host, as `open_form` opens it.
type FontHost = FormHost<FontForm>;
use crate::dialogs::page_setup::PageSetupHost;
use craft::pages::{Orientation, PageSetup, PageVerticalAlign};

// ---------------------------------------------------------------- helpers

fn body_of(app: &WordApp) -> String {
    app.session.doc.plain_text(wordcraft_doc::StoryRef::Body)
}

fn app_with(text: &str) -> WordApp {
    let mut app = WordApp::new(Session::new(wordcraft_doc::Document::new()), crate::Services::default());
    let _ = app.run("document.setText", json!({"text": text}));
    app
}

/// An app in Focus: the title bar's in-place search is hidden there, so `commands` opens the Search Commands dialog
/// (S-L305: `search_commands::open` alone decides between the two faces).
fn app_in_focus(text: &str) -> WordApp {
    let mut app = app_with(text);
    app.session.view.focus_mode = true;
    app
}

fn props(app: &WordApp) -> wordcraft_doc::props::ParaProps {
    app.session.doc.para_at(&app.session.sel.focus).map(|p| p.props.clone()).unwrap_or_default()
}

fn app_harness(app: WordApp) -> egui_kittest::Harness<'static, WordApp> {
    crate::test_harness::builder().with_size(egui::vec2(1440.0, 900.0)).build_ui_state(
        |ui, app: &mut WordApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        app,
    )
}

/// The keys of the open dialogs, bottom first.
fn open_keys(app: &WordApp) -> Vec<String> {
    app.dialog_host.open_dialogs().into_iter().filter_map(|d| d.key).collect()
}

fn is_open(app: &WordApp, key: &str) -> bool {
    open_keys(app).iter().any(|k| k == key)
}

fn id_of(app: &WordApp, key: &str) -> DialogId {
    app.dialog_host.open_dialogs().into_iter().find(|d| d.key.as_deref() == Some(key)).map(|d| d.id).unwrap_or_else(|| panic!("{key} is not open"))
}

/// The JSON fields of the open dialog `key`.
fn fields_of(app: &WordApp, key: &str) -> Json {
    app.dialog_host.open_dialogs().into_iter().find(|d| d.key.as_deref() == Some(key)).and_then(|d| d.fields).unwrap_or(Json::Null)
}

/// What the focused text box shows. The Search Commands and Icons boxes keep their query inside the framework's
/// palette and picker, which expose no JSON field, so the box is read as a user (or a screen reader) sees it.
fn focused_text(h: &egui_kittest::Harness<'_, WordApp>) -> String {
    use egui::accesskit::Role;
    [Role::TextInput, Role::SearchInput]
        .into_iter()
        .flat_map(|role| h.query_all(egui_kittest::kittest::By::new().role(role)))
        .find(|n| n.accesskit_node().is_focused())
        .and_then(|n| n.value())
        .unwrap_or_default()
}

/// Opens the named dialog through the name table and lets it show.
fn open_named(h: &mut egui_kittest::Harness<'_, WordApp>, name: &str, params: Json) -> DialogId {
    let opened = super::open(h.state_mut(), name, &params);
    h.run_steps(2);
    opened.unwrap_or_else(|| panic!("{name} opens nothing"))
}

fn set_field(h: &mut egui_kittest::Harness<'_, WordApp>, key: &str, field: &str, value: Json) {
    let id = id_of(h.state(), key);
    let ctx = h.ctx.clone();
    h.state_mut().dialog_host.set_json_field(&ctx, id, field, value).unwrap_or_else(|e| panic!("{key}.{field}: {e}"));
    h.run_steps(2);
}

fn press(h: &mut egui_kittest::Harness<'_, WordApp>, label: &str) {
    // A dialog over another hides the one beneath from the tree, so only the shown button answers.
    let shown: Vec<_> = h.query_all_by_role_and_label(egui::accesskit::Role::Button, label).filter(|n| !n.accesskit_node().is_hidden()).collect();
    assert_eq!(shown.len(), 1, "one shown {label} button");
    for button in shown {
        button.click();
    }
    h.run_steps(3);
}

fn confirm(h: &mut egui_kittest::Harness<'_, WordApp>, id: DialogId) {
    let ctx = h.ctx.clone();
    h.state_mut().dialog_host.confirm_by_id(&ctx, id);
    h.run_steps(3);
}

fn cancel(h: &mut egui_kittest::Harness<'_, WordApp>, id: DialogId) {
    let ctx = h.ctx.clone();
    h.state_mut().dialog_host.cancel_by_id(&ctx, id);
    h.run_steps(3);
}

/// Opens the Paragraph dialog, edits what it shows through its fields, as automation does, and answers OK.
fn apply_paragraph(h: &mut egui_kittest::Harness<'_, WordApp>, edit: impl FnOnce(&mut ParagraphFormat)) {
    let id = open_named(h, "paragraph", json!({}));
    let shown = h.state().dialog_host.get_by_id::<ParagraphHost>(id).map(|d| d.inner().format().clone()).unwrap_or_default();
    let mut format = shown.clone();
    edit(&mut format);
    let (Json::Object(before), Json::Object(after)) = (serde_json::to_value(&shown).unwrap(), serde_json::to_value(&format).unwrap()) else {
        panic!("a paragraph format is a JSON object");
    };
    let ctx = h.ctx.clone();
    for (field, value) in after.into_iter().filter(|(field, value)| before.get(field) != Some(value)) {
        h.state_mut().dialog_host.set_json_field(&ctx, id, &field, value).unwrap_or_else(|e| panic!("paragraph.{field}: {e}"));
    }
    h.run_steps(2);
    confirm(h, id);
}

/// What the Paragraph dialog shows for the selection.
fn shown_paragraph(h: &mut egui_kittest::Harness<'_, WordApp>) -> ParagraphFormat {
    let id = open_named(h, "paragraph", json!({}));
    let shown = h.state().dialog_host.get_by_id::<ParagraphHost>(id).map(|d| d.inner().format().clone()).unwrap_or_default();
    let ctx = h.ctx.clone();
    h.state_mut().dialog_host.cancel_by_id(&ctx, id);
    h.run_steps(2);
    shown
}

/// Opens the Font dialog, edits what it shows and answers OK.
fn apply_font(h: &mut egui_kittest::Harness<'_, WordApp>, edit: impl FnOnce(&mut FontForm)) {
    let id = open_named(h, "font", json!({}));
    if let Some(host) = h.state_mut().dialog_host.get_mut_by_id::<FontHost>(id) {
        edit(host.form_mut());
    }
    confirm(h, id);
}

fn para_props(app: &WordApp, i: usize) -> wordcraft_doc::props::ParaProps {
    app.session.doc.para(wordcraft_doc::StoryRef::Body, &wordcraft_doc::Path::top(i)).map(|p| p.props.clone()).unwrap_or_default()
}

/// Three paragraphs, the first centred, indented, 30 pt after, kept with the next and with a
/// line spacing of 6 (more than the dialog's box goes up to), all of them selected.
fn mixed_selection() -> WordApp {
    let mut app = app_with("One\nTwo\nThree");
    let _ = app.run("caret.docStart", json!({}));
    let props = json!({"align": "center", "indentLeft": 36, "spaceAfter": 30, "keepNext": true, "lineSpacing": {"rule": "multiple", "value": 6}});
    let _ = app.run("para.set", json!({ "props": props }));
    let _ = app.run("select.all", json!({}));
    app
}

fn char_props_at_start(app: &WordApp) -> wordcraft_doc::props::CharProps {
    app.session.doc.para_at(&Pos::body(0, 0)).map(|p| p.props_of_char(0).clone()).unwrap_or_default()
}

// ---------------------------------------------------------------- Paste Special, Insert Table, Go To

/// Paste Special lists and pastes the same formats the engine chose: the clipboard ownership
/// result must survive into the dialog's payload, or another program's copy could be replaced
/// by WordCraft's own fragment.
#[test]
fn paste_special_dialog_keeps_the_clipboard_ownership_result() {
    let a = WordApp::new(Session::new(wordcraft_doc::Document::from_text("")), crate::Services::default());
    let form = super::paste_special::PasteSpecialForm::read(&a, &json!({"text": "Bold", "privateClipboard": false}));
    // The form's fields as automation reads them.
    let form = serde_json::to_value(&form).unwrap();
    assert_eq!(form["formats"], json!(["text"]), "another program's copy isn't our fragment");
    assert_eq!(form["payload"].get("privateClipboard"), Some(&json!(false)));
    assert_eq!(form["payload"].get("text").and_then(Value::as_str), Some("Bold"));
}

/// #3931: hovering Insert › Table's grid asks the page for a preview of that table (rows by
/// columns) and changes nothing; leaving the grid drops it; a click inserts the table with no
/// preview left over for the page to show on top of it.
#[test]
fn the_table_grid_previews_the_hovered_table_until_the_click() {
    let mut a = WordApp::new(Session::new(wordcraft_doc::Document::from_text("Lanterns")), crate::Services::default());
    a.run("ui.tab", json!({"tab": "Insert"})).unwrap();
    let mut h = app_harness(a);
    h.run_steps(4);
    // The ribbon button is named "Table"; "Add a Table" is its tooltip.
    h.get_by_role_and_label(egui::accesskit::Role::Button, "Table").click();
    h.run_steps(3);
    // The row 3, column 4 square: the smallest node that names a 3-row, 4-column table. The framework's picker names
    // its squares "<columns>x<rows> Table".
    let at = h
        .query_all(egui_kittest::kittest::By::new().label_contains("4x3 Table"))
        .min_by(|a, b| (a.rect().width() * a.rect().height()).total_cmp(&(b.rect().width() * b.rect().height())))
        .expect("the grid's 4x3 square")
        .rect()
        .center();
    h.event(egui::Event::PointerMoved(at));
    h.run_steps(2);
    // The page takes the grid's request in the frame it is made (`canvas::shown_layout`), so the preview is read from
    // what the page shows: the previewed copy of the document.
    let previewed = |h: &egui_kittest::Harness<'_, WordApp>| {
        crate::canvas::page_doc(h.state()).body.iter().find_map(|b| b.as_table()).map(|t| (t.rows.len(), t.cols()))
    };
    assert_eq!(previewed(&h), Some((3, 4)), "three rows of four columns");
    assert!(h.query_all(egui_kittest::kittest::By::new().label_contains("4x3 Table")).next().is_some(), "the label reads columns x rows");
    assert!(h.state().session.doc.body.iter().all(|b| b.as_table().is_none()) && !h.state().session.can_undo());
    h.event(egui::Event::PointerMoved(egui::pos2(1400.0, 880.0)));
    h.run_steps(3);
    assert_eq!(previewed(&h), None, "off the grid nothing is previewed");
    h.event(egui::Event::PointerMoved(at));
    h.run_steps(2);
    h.event(egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed: true, modifiers: Default::default() });
    h.step();
    h.event(egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed: false, modifiers: Default::default() });
    h.run_steps(3);
    let t = h.state().session.doc.body.iter().find_map(|b| b.as_table()).expect("the click inserts the table");
    assert_eq!((t.rows.len(), t.cols()), (3, 4));
    assert_eq!(h.state().canvas.table_preview, None, "the inserted table isn't previewed again");
}

/// Go To's page box (#712): a number, +n / -n from the current page (a typographic minus
/// too), empty for the next page; anything else is refused.
#[test]
fn go_to_reads_its_page_box() {
    assert_eq!(goto_page("7"), Some(json!({"page": 7})));
    assert_eq!(goto_page(" +2 "), Some(json!({"pageBy": 2})));
    assert_eq!(goto_page("-1"), Some(json!({"pageBy": -1})));
    assert_eq!(goto_page("\u{2212}3"), Some(json!({"pageBy": -3})));
    assert_eq!(goto_page(""), Some(json!({"pageBy": 1})));
    for junk in ["0", "abc", "+x", "1.5", "99999999999999999999999"] {
        assert_eq!(goto_page(junk), None, "{junk}");
    }
}

// ---------------------------------------------------------------- Bookmark, Macros

/// Insert › Bookmark (#1236), as in Word: it opens on the bookmark around the caret, lists by
/// name, Go To selects a bookmark's text and Delete removes one — both leaving the dialog
/// open, Cancel then reading Close — and one undo brings the bookmark back.
#[test]
fn the_bookmark_dialog_goes_to_and_deletes_bookmarks() {
    let mut app = app_with("Alpha beta gamma");
    for (word, name) in [("Alpha", "_Hidden"), ("beta", "Zulu"), ("gamma", "Yankee")] {
        let _ = app.run("select.text", json!({"text": word}));
        let _ = app.run("insert.bookmark", json!({"name": name}));
    }
    let doc = &app.session.doc;
    assert_eq!(bookmark_names(doc, false, false), ["Yankee", "Zulu"], "by name, hidden ones left out");
    assert_eq!(bookmark_names(doc, true, false), ["Zulu", "Yankee"], "by location");
    assert_eq!(bookmark_names(doc, false, true), ["_Hidden", "Yankee", "Zulu"]);
    let _ = app.run("select.text", json!({"text": "gamma"}));
    let mut h = app_harness(app);
    h.run_steps(2);
    open_named(&mut h, "bookmark", json!({}));
    h.run_steps(2);
    // PLAN: assumed the Bookmark dialog's `json_fields` carry the name box as `name`.
    assert_eq!(fields_of(h.state(), "bookmark").get("name").and_then(Value::as_str), Some("Yankee"), "opens on the caret's bookmark");

    h.get_by_label("Zulu").click();
    h.run_steps(3);
    press(&mut h, "Go To");
    assert_eq!(h.state().session.selected_text(), "beta");
    assert!(is_open(h.state(), "bookmark"), "Go To leaves the dialog open");
    h.get_by_label("Zulu").click();
    h.run_steps(3);
    press(&mut h, "Delete");
    let names: Vec<String> = h.state().session.doc.bookmarks().into_iter().map(|(n, _)| n).collect();
    assert_eq!(names, ["_Hidden", "Yankee"]);
    assert!(is_open(h.state(), "bookmark"), "Delete leaves the dialog open");
    assert_eq!(fields_of(h.state(), "bookmark").get("name").and_then(Value::as_str), Some(""), "Delete clears the name box");
    assert_eq!(h.state().session.selected_text(), "beta", "the text stays selected");
    // Cancel now reads Close. The title bar's × carries that name too, so take the footer's: the lower of the two.
    h.query_all_by_role_and_label(egui::accesskit::Role::Button, "Close")
        .filter(|n| !n.accesskit_node().is_hidden())
        .max_by(|a, b| a.rect().top().total_cmp(&b.rect().top()))
        .expect("the footer's Close button")
        .click();
    h.run_steps(3);
    assert!(!is_open(h.state(), "bookmark"));
    let _ = h.state_mut().run("edit.undo", json!({}));
    assert_eq!(h.state().session.doc.bookmarks().len(), 3, "one undo step");
    // Add inserts the typed name at the selection.
    open_named(&mut h, "bookmark", json!({}));
    set_text_field(&mut h, "Bookmark name:", "Fresh");
    press(&mut h, "Add");
    assert!(h.state().session.doc.bookmarks().iter().any(|(n, _)| n == "Fresh"), "Add inserts the typed bookmark");
}

/// #4327: View › Macros opens a dialog that runs and records macros by the exact name listed
/// or typed; the command with a name to run or delete (what scripts send) still acts without one.
#[test]
fn the_macros_button_opens_a_dialog_that_runs_deletes_and_records() {
    let mut app = app_with("Start");
    for name in ["Greet", "Spare"] {
        app.run("tools.macros", json!({"define": {"name": name, "steps": [{"command": "text.insert", "params": {"text": name}}]}})).unwrap();
    }
    assert!(open_keys(&app).is_empty(), "defining a macro opens nothing");
    assert_eq!(app.run("tools.macros", json!({})).unwrap(), json!({"pending": "macros"}));
    let mut h = app_harness(app);
    h.run_steps(4);
    assert!(is_open(h.state(), "macros"));

    h.get_by_label("Greet").click();
    h.run_steps(3);
    press(&mut h, "Run");
    assert!(!is_open(h.state(), "macros"));
    assert!(body_of(h.state()).contains("Greet"), "the macro ran");

    // A macro whose name has spaces around it (only a script can make one) runs and is deleted by its exact listed name.
    let define_pad = |h: &mut egui_kittest::Harness<'_, WordApp>| {
        h.state_mut()
            .run("tools.macros", json!({"define": {"name": " Pad ", "steps": [{"command": "text.insert", "params": {"text": "Padded"}}]}}))
            .unwrap();
    };
    define_pad(&mut h);
    open_named(&mut h, "macros", json!({}));
    // The list shows the name trimmed (its matching trims the typed name); the press still carries the exact name.
    h.get_by_label("Pad").click();
    h.run_steps(3);
    press(&mut h, "Run");
    assert!(!is_open(h.state(), "macros"));
    assert!(body_of(h.state()).contains("Padded"), "the macro with spaces in its name ran");
    define_pad(&mut h);
    open_named(&mut h, "macros", json!({}));
    h.get_by_label("Pad").click();
    h.run_steps(3);
    press(&mut h, "Delete"); // PLAN: assumed Delete acts at once; a confirmation prompt would need its answer here.
    assert!(h.query_by_label("Pad").is_none(), "Delete removed the listed macro");
    assert!(!h.state().session.macros.contains_key(" Pad "), "the exact name was deleted");

    // Record starts a recording under the typed name.
    open_named(&mut h, "macros", json!({}));
    // Typed as a user does: the framework's name box holds its own draft while it has the keyboard, so a value set
    // through the JSON field under it is not what the next press reads.
    set_text_field(&mut h, "Macro name:", "Fresh");
    assert!(is_open(h.state(), "macros"), "typing in the name box keeps the dialog open");
    // The box keeps its text as a draft while it has the keyboard, so the dialog's JSON field is not yet what was
    // typed: read the box as a user does (the press below carries the same text to Record).
    assert_eq!(focused_text(&h), "Fresh", "the box shows the typed text");
    press(&mut h, "Record…");
    assert_eq!(h.state().session.recording.as_ref().map(|(n, _)| n.as_str()), Some("Fresh"));
    assert!(!is_open(h.state(), "macros"));
}

// ---------------------------------------------------------------- command search

/// #819: the text a shortcut sends with its key isn't typed into the box it opened, whether it
/// comes in the same frame or the next; real typing (a key press first) is.
#[test]
fn shortcut_text_is_swallowed_once() {
    let key = |key, alt| egui::Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers { alt, ..Default::default() },
    };
    let query = |h: &egui_kittest::Harness<'_, WordApp>| focused_text(h);
    // Frames as the app's driver runs them: a shortcut becomes a fired command only through the input hook
    // (`test_harness::frame`), which `run_steps` skips.
    let frames = crate::test_harness::frames;
    let fresh = || {
        let mut h = app_harness(app_in_focus("Text"));
        frames(&mut h, 4);
        h
    };
    // Alt+Q is the command search off macOS only (Option+Q types a character there; `tools.search` has no key).
    if !cfg!(target_os = "macos") {
        // The shortcut and its text in one frame.
        let mut h = fresh();
        h.event(key(egui::Key::Q, true));
        h.event(egui::Event::Text("q".into()));
        frames(&mut h, 3);
        // The app is in Focus, where the title bar's Search box is hidden, so the dialog takes the request (#5398).
        assert!(is_open(h.state(), "commands"), "Alt+Q opens the palette");
        assert_eq!(query(&h), "", "Alt+Q's q, same frame");
        // The text a frame late; then typing.
        let mut h = fresh();
        h.event(key(egui::Key::Q, true));
        frames(&mut h, 1);
        h.event(egui::Event::Text("q".into()));
        frames(&mut h, 1);
        assert_eq!(query(&h), "", "the q a frame late");
        h.event(key(egui::Key::B, false));
        h.event(egui::Event::Text("b".into()));
        frames(&mut h, 2);
        assert_eq!(query(&h), "b", "then typing lands");
    }
    // A palette opened by a click takes typing.
    let mut h = fresh();
    open_named(&mut h, "commands", json!({}));
    frames(&mut h, 3);
    h.event(key(egui::Key::B, false));
    h.event(egui::Event::Text("b".into()));
    frames(&mut h, 2);
    assert_eq!(query(&h), "b", "a click-opened box takes typing");
}

/// #3398: the interactive command-search result opens the paper-colour selector. The engine
/// command itself remains parameterised for scripts, agents and other programmatic callers.
#[test]
fn screen_paper_color_search_result_opens_general_options() {
    use wordcraft_engine::cmd::view::PaperColor;

    let mut h = app_harness(app_in_focus("Unchanged document"));
    // Frames as the app's driver runs them: the picked result's command reaches the app through the input hook.
    crate::test_harness::frames(&mut h, 3);
    open_named(&mut h, "commands", json!({}));
    // The palette keeps its query to itself: type it, as a user does.
    h.event(egui::Event::Text("screen paper color".into()));
    crate::test_harness::frames(&mut h, 3);
    // The palette's results are a list of options, not buttons.
    h.query(egui_kittest::kittest::By::new().role(egui::accesskit::Role::ListBoxOption).label_contains("Screen Paper Color"))
        .expect("the paper-colour command is a search result")
        .click();
    crate::test_harness::frames(&mut h, 3);

    assert!(h.state().ui.backstage);
    assert_eq!(h.state().ui.backstage_page, "options");
    assert_eq!(h.state().ui.options_pane, "general");
    assert_eq!(h.state().session.prefs.paper_color, PaperColor::Document, "opening the selector does not choose a preset");
}

/// #2986: a box that keeps the keyboard asks for focus only while it lacks it. `request_focus`
/// always interrupts IME; on X11 that recreates the XIM context, and Search asking every frame
/// left fcitx taking no keys at all. Once the box has focus, no frame interrupts, and typing lands;
/// after Tab takes the keyboard away, the box takes it back with one reset, not one per frame.
#[test]
fn boxes_that_keep_focus_do_not_interrupt_ime_every_frame() {
    // The dialog key and JSON field of the box each dialog types into; Go To is the Find dialog's `goToTarget`.
    // The Search Commands and Icons boxes keep their query in the framework's palette and picker: read the focused box.
    let typed = |h: &egui_kittest::Harness<'_, WordApp>, name: &str| -> String {
        let (key, field) = match name {
            "commands" | "icons" => return focused_text(h),
            "goto" => ("find", "goToTarget"),
            // Caption › New Label is its own form now (`NewLabelForm`), whose one field is the label's `name`.
            _ => (name, "name"),
        };
        fields_of(h.state(), key).get(field).and_then(Value::as_str).unwrap_or_default().to_string()
    };
    let key = |key| egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::NONE };
    for name in ["commands", "icons", "goto", "newLabel"] {
        let mut h = app_harness(app_in_focus("Unchanged document"));
        h.run_steps(2);
        let opened = super::open(h.state_mut(), name, &json!({}));
        assert!(opened.is_some(), "{name} opens");
        // The box takes the keyboard from the page in the first frames.
        h.run_steps(4);
        let interrupted = |h: &egui_kittest::Harness<'_, WordApp>| h.output().platform_output.ime.as_ref().map(|i| i.should_interrupt_composition);
        for frame in 0..6 {
            h.step();
            assert_eq!(interrupted(&h), Some(false), "{name}: frame {frame} resets the input method");
        }
        for (k, t) in [(egui::Key::A, "a"), (egui::Key::B, "b")] {
            h.event(key(k));
            h.event(egui::Event::Text(t.into()));
            h.step();
            assert_eq!(interrupted(&h), Some(false), "{name}: typing {t} resets the input method");
        }
        assert_eq!(typed(&h, name), "ab", "{name}: the keys reach the box");

        // Tab moves the keyboard to the dialog's next control and the box takes it back. As
        // egui-winit does, count a reset when IME comes back on or is interrupted while on.
        let reset = |h: &egui_kittest::Harness<'_, WordApp>, on: &mut bool| {
            let ime = h.output().platform_output.ime.as_ref();
            let reset = ime.is_some_and(|i| !*on || i.should_interrupt_composition);
            *on = ime.is_some();
            reset
        };
        let mut on = true;
        h.event(key(egui::Key::Tab));
        let mut back = 0;
        for _ in 0..4 {
            h.step();
            back += usize::from(reset(&h, &mut on));
        }
        // The framework owns where the keyboard goes: its palette and picker keep Tab inside their field, and a form
        // dialog's box hands the keyboard to the next control without asking for it back (the old app's per-box
        // request_focus is gone). Either way a hand-off costs at most two resets, and no frame after it resets.
        let keeps_tab = true;
        let resets = 0..=2;
        assert!(resets.contains(&back), "{name}: Tab and back reset the input method {back} times");
        for frame in 0..4 {
            h.step();
            assert!(!reset(&h, &mut on), "{name}: frame {frame} after Tab resets the input method");
        }
        if keeps_tab {
            // The palette and picker are the framework's: where Tab sends the keyboard from their field is theirs to
            // say (a dialog's next stop). A user takes the box back by clicking it, which is what happens here; the
            // text typed so far is still there.
            if let Some(field) = [egui::accesskit::Role::TextInput, egui::accesskit::Role::SearchInput]
                .into_iter()
                .find_map(|role| h.query_all(egui_kittest::kittest::By::new().role(role)).find(|n| n.value().as_deref() == Some("ab")))
            {
                field.click();
                for _ in 0..3 {
                    h.step();
                }
            }
        }
        h.event(key(egui::Key::C));
        h.event(egui::Event::Text("c".into()));
        h.step();
        assert_eq!(typed(&h, name), "abc", "{name}: the box has the keyboard back after Tab");
    }
}

// ---------------------------------------------------------------- Paragraph

#[test]
fn paragraph_dialog_leaves_what_the_selected_paragraphs_differ_in() {
    // #1346: OK gave every selected paragraph the caret paragraph's formatting, as three
    // undo steps.
    let mut h = app_harness(mixed_selection());
    h.run_steps(2);
    let was: Vec<_> = (0..3).map(|i| para_props(h.state(), i)).collect();
    let shown = shown_paragraph(&mut h);
    assert!(shown.align.is_none() && shown.before_text.is_none() && shown.space_after.is_none() && shown.line_spacing.is_none());
    assert_eq!(shown.breaks.as_ref().and_then(|b| b.keep_with_next), None, "the fields the paragraphs differ in show blank");
    let depth = h.state().session.undo_depth();
    apply_paragraph(&mut h, |_| {});
    assert_eq!((0..3).map(|i| para_props(h.state(), i)).collect::<Vec<_>>(), was, "an unchanged OK changes nothing");
    assert_eq!(h.state().session.undo_depth(), depth, "nor adds an undo step");
    // One field changed: just that one, in every paragraph, as one undo step.
    apply_paragraph(&mut h, |f| f.space_before = Some(6.0));
    assert_eq!(h.state().session.undo_depth(), depth + 1, "one undo step");
    for (i, was) in was.iter().enumerate() {
        assert_eq!(para_props(h.state(), i), wordcraft_doc::props::ParaProps { space_before: Some(6.0), ..was.clone() }, "paragraph {i}");
    }
    let _ = h.state_mut().run("edit.undo", json!({}));
    assert_eq!((0..3).map(|i| para_props(h.state(), i)).collect::<Vec<_>>(), was, "undo takes all of it back");
}

/// #3028: the records dialog refuses a range with no records itself; a good range merges into
/// a new document beside the unsaved one, asking nothing.
#[test]
fn merge_records_dialog_checks_the_range_before_merging() {
    let mut app = app_with("Dear ");
    let _ = app.run("mailings.recipients", json!({"csv": "Name\nAda\nAlan\nGrace"}));
    let _ = app.run("text.insert", json!({"text": "unsaved"}));
    assert!(app.session.dirty);
    let source = app.session.document_id();
    let mut h = app_harness(app);
    h.run_steps(3);
    let id = open_named(&mut h, "mergeRecords", json!({}));
    set_field(&mut h, "mergeRecords", "choice", json!(2));
    // The range fields are number fields: they hold numbers, not text.
    set_field(&mut h, "mergeRecords", "from", json!(3));
    set_field(&mut h, "mergeRecords", "to", json!(2));
    press(&mut h, "OK");
    assert!(is_open(h.state(), "mergeRecords"), "the dialog stays open");
    let held = h.state().dialog_host.held_state(id);
    assert!(matches!(held, Some(HeldOk::Refused(_))), "the range with no records is refused");
    set_field(&mut h, "mergeRecords", "to", json!(3));
    press(&mut h, "OK");
    assert!(!is_open(h.state(), "mergeRecords"), "nothing to ask about: the merge opens beside");
    assert_ne!(h.state().session.document_id(), source, "the merge is a new document");
    h.state_mut().run("view.switchWindows", json!({"id": source})).unwrap();
    assert!(body_of(h.state()).contains("unsaved"), "the unsaved document is still open");
}

/// #10942: typing fractional record numbers into From or To in the Merge Records / Merge to
/// Printer dialogs is refused instead of truncated to whole records.
#[test]
fn merge_records_dialog_refuses_fractional_record_numbers() {
    use egui::accesskit::Role;
    let decimal = crate::i18n::catalogs().format().separators().0;
    let type_box = |h: &mut egui_kittest::Harness<'_, WordApp>, label: &str, text: &str| {
        h.get_by_role_and_label(Role::SpinButton, label).click();
        crate::test_harness::frames(h, 2);
        h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
        crate::test_harness::frames(h, 1);
        h.get_by_role_and_label(Role::SpinButton, label).type_text(text);
        crate::test_harness::frames(h, 2);
    };
    for (dialog, button) in [("mergeRecords", "OK"), ("printRecords", "Print")] {
        let mut app = app_with("Dear ");
        let _ = app.run("mailings.recipients", json!({"csv": "Name\nAda\nAlan\nGrace"}));
        let source = app.session.document_id();
        let mut h = app_harness(app);
        crate::test_harness::frames(&mut h, 3);
        let id = open_named(&mut h, dialog, json!({}));
        crate::test_harness::frames(&mut h, 2);
        type_box(&mut h, "From:", &format!("1{decimal}9"));
        type_box(&mut h, "To:", &format!("2{decimal}5"));
        press(&mut h, button);
        assert!(is_open(h.state(), dialog), "{dialog}: stays open on fractional bounds");
        assert!(matches!(h.state().dialog_host.held_state(id), Some(HeldOk::Refused(_))), "{dialog}: refuses fractional from/to");
        assert_eq!(h.state().session.document_id(), source, "{dialog}: does not merge on fractional bounds");
        assert!(!h.state().ui.backstage && h.state().session.ui_requests.is_empty(), "{dialog}: does not print on fractional bounds");

        type_box(&mut h, "From:", "1");
        press(&mut h, button);
        assert!(is_open(h.state(), dialog), "{dialog}: stays open when only To is fractional");
        assert!(matches!(h.state().dialog_host.held_state(id), Some(HeldOk::Refused(_))), "{dialog}: refuses fractional to");
        assert_eq!(h.state().session.document_id(), source, "{dialog}: does not merge when To is fractional");

        type_box(&mut h, "To:", "2");
        press(&mut h, button);
        assert!(!is_open(h.state(), dialog), "{dialog}: closes once both bounds are whole numbers");
        assert_ne!(h.state().session.document_id(), source, "{dialog}: merges once both bounds are whole numbers");
    }
}

#[test]
fn paragraph_dialog_sets_only_the_options_that_changed() {
    // #512: mirror indents, suppress line numbers, don't hyphenate.
    let mut h = app_harness(app_with("Hello"));
    h.run_steps(2);
    apply_paragraph(&mut h, |_| {});
    let p = props(h.state());
    assert_eq!((p.mirror_indents, p.suppress_line_numbers, p.suppress_hyphens), (None, None, None));
    apply_paragraph(&mut h, |f| {
        f.mirror_indents = Some(Some(true));
        if let Some(b) = f.breaks.as_mut() {
            b.suppress_line_numbers = Some(true);
            b.dont_hyphenate = Some(true);
        }
    });
    let p = props(h.state());
    assert_eq!((p.mirror_indents, p.suppress_line_numbers, p.suppress_hyphens), (Some(true), Some(true), Some(true)));
    let shown = shown_paragraph(&mut h);
    assert_eq!(shown.mirror_indents, Some(Some(true)), "the dialog shows what is set");
    apply_paragraph(&mut h, |f| {
        if let Some(b) = f.breaks.as_mut() {
            b.dont_hyphenate = Some(false);
        }
    });
    assert_eq!(props(h.state()).suppress_hyphens, Some(false));
    assert_eq!(props(h.state()).mirror_indents, Some(true));
}

#[test]
fn paragraph_dialog_shows_direction_and_visual_alignment() {
    use craft::text::ui::character::{ParagraphAlign, ParagraphDirection};
    let mut app = app_with("سلام دنیا");
    let _ = app.run("para.rtl", json!({}));
    let _ = app.run("para.set", json!({"props": {"indentLeft": 36.0}}));
    let mut h = app_harness(app);
    h.run_steps(2);
    let shown = shown_paragraph(&mut h);
    assert_eq!(shown.direction, Some(Some(ParagraphDirection::RightToLeft)));
    assert_eq!(shown.align, Some(ParagraphAlign::Right), "a start-aligned right-to-left paragraph shows as right aligned");
    assert_eq!((shown.before_text, shown.after_text), (Some(0.0), Some(Some(36.0))), "the start indent is the right one");
}

#[test]
fn paragraph_dialog_ok_keeps_what_it_shows() {
    for (rtl, align) in [(false, "para.alignCenter"), (false, "para.alignRight"), (true, "para.alignLeft"), (true, "para.alignRight")] {
        let mut app = app_with("متن");
        let _ = app.run(if rtl { "para.rtl" } else { "para.ltr" }, json!({}));
        let _ = app.run(align, json!({}));
        let _ = app.run("para.set", json!({"props": {"indentLeft": 18.0, "indentRight": 9.0}}));
        let before = props(&app);
        let mut h = app_harness(app);
        h.run_steps(2);
        apply_paragraph(&mut h, |_| {});
        let after = props(h.state());
        assert_eq!((after.bidi, after.align), (before.bidi, before.align), "{align} in rtl={rtl}");
        assert_eq!((after.indent_left, after.indent_right), (Some(18.0), Some(9.0)), "{align} in rtl={rtl}");
    }
}

#[test]
fn paragraph_dialog_keeps_fixed_line_spacing() {
    use wordcraft_doc::props::LineSpacing;
    for (cmd, rule) in [(json!({"exactly": 24}), LineSpacing::Exactly(24.0)), (json!({"atLeast": 24}), LineSpacing::AtLeast(24.0))] {
        // OK without changes, and OK after changing only Keep with next (#467).
        let mut app = app_with("Example");
        let _ = app.run("para.lineSpacing", cmd.clone());
        let mut h = app_harness(app);
        h.run_steps(2);
        apply_paragraph(&mut h, |_| {});
        assert_eq!(props(h.state()).line_spacing, Some(rule), "unchanged OK, {cmd}");
        apply_paragraph(&mut h, |f| {
            if let Some(b) = f.breaks.as_mut() {
                b.keep_with_next = Some(true);
            }
        });
        let p = props(h.state());
        assert_eq!((p.line_spacing, p.keep_next), (Some(rule), Some(true)), "Keep with next, {cmd}");
    }
    // A changed value still sets a multiple.
    let mut app = app_with("Example");
    let _ = app.run("para.lineSpacing", json!({"exactly": 24}));
    let mut h = app_harness(app);
    h.run_steps(2);
    apply_paragraph(&mut h, |f| f.line_spacing = Some(craft::text::ui::character::LineSpacing::Multiple(1.5)));
    assert_eq!(props(h.state()).line_spacing, Some(LineSpacing::Multiple(1.5)));
}

/// The Paragraph dialog's Special box, as in Word: (none), First line or Hanging, By how much.
/// Hanging is a first-line indent below 0 and First line one above it; opened again, the dialog
/// shows the paragraph's kind and size, and (none) takes the indent away. The box's own rules
/// (half an inch from (none), By kept across kinds, 0 to 22", typed values counting once
/// committed) are the framework `ParagraphDialog`'s.
#[test]
fn paragraph_dialog_sets_first_line_and_hanging_indents() {
    use craft::text::ui::character::SpecialIndent;
    let mut h = app_harness(app_with("Some text"));
    h.run_steps(2);
    apply_paragraph(&mut h, |f| {
        f.special = Some(SpecialIndent::Hanging);
        f.by = Some(54.0);
    });
    assert_eq!(props(h.state()).indent_first, Some(-54.0), "a hanging indent of 0.75\"");
    let shown = shown_paragraph(&mut h);
    assert_eq!((shown.special, shown.by), (Some(SpecialIndent::Hanging), Some(54.0)), "opened again, it shows Hanging by 0.75\"");
    apply_paragraph(&mut h, |f| f.special = Some(SpecialIndent::FirstLine));
    assert_eq!(props(h.state()).indent_first, Some(54.0), "First line by the same size");
    apply_paragraph(&mut h, |f| f.special = Some(SpecialIndent::None));
    assert_eq!(props(h.state()).indent_first, Some(0.0), "(none) takes the indent away");
}

/// The Special box opens from the paragraph: a first-line indent above 0 shows First line by its
/// size, whichever measurement unit File › Options sets (centimetres, points), and a By set in the
/// dialog is the indent's size. The framework `ParagraphDialog` shows and reads By in that unit.
#[test]
fn paragraph_dialog_special_box_opens_from_the_paragraph_in_the_measurement_unit() {
    use craft::text::ui::character::SpecialIndent;
    let mut app = app_with("Some text");
    let _ = app.run("para.set", json!({"props": {"indentFirst": 28.35}}));
    app.session.prefs.units = Some(wordcraft_geom::Unit::Centimeters);
    let mut h = app_harness(app);
    h.run_steps(2);
    // The dialog holds points; the unit it shows them in is the one it opened with.
    let shown = shown_paragraph(&mut h);
    assert_eq!(shown.special, Some(SpecialIndent::FirstLine));
    assert!(shown.by.is_some_and(|by| (by - 28.35).abs() < 0.01), "1 cm: {:?}", shown.by);
    // 2 cm set over By.
    apply_paragraph(&mut h, |f| f.by = Some(56.69));
    let set = props(h.state()).indent_first.unwrap_or_default();
    assert!((set - 56.69).abs() < 0.05, "2 cm is {set} pt");
    // In points: the same indent, and Hanging keeps it, below 0.
    h.state_mut().session.prefs.units = Some(wordcraft_geom::Unit::Points);
    h.run_steps(2);
    let shown = shown_paragraph(&mut h);
    assert!(shown.by.is_some_and(|by| (by - set).abs() < 0.01), "in points: {:?}", shown.by);
    apply_paragraph(&mut h, |f| f.special = Some(SpecialIndent::Hanging));
    assert!((props(h.state()).indent_first.unwrap_or_default() + set).abs() < 0.01, "a hanging indent of the same size");
}
/// Selected paragraphs with different first-line indents: Special and By show blank, an unchanged
/// OK leaves each indent as it was, and a kind picked then sets all of them.
#[test]
fn paragraph_dialog_special_box_over_differing_first_line_indents() {
    let mut app = app_with("One\nTwo\nThree");
    let _ = app.run("caret.docStart", json!({}));
    let _ = app.run("para.set", json!({"props": {"indentLeft": 36, "indentFirst": 18}}));
    let _ = app.run("caret.down", json!({}));
    let _ = app.run("para.set", json!({"props": {"indentLeft": 36, "indentFirst": -18}}));
    let _ = app.run("select.all", json!({}));
    let was: Vec<_> = (0..3).map(|i| para_props(&app, i).indent_first).collect();
    assert_eq!(was, [Some(18.0), Some(-18.0), None]);
    let mut h = app_harness(app);
    h.run_steps(2);
    let shown = shown_paragraph(&mut h);
    // A First line and a Hanging indent of the same size: By is blank as well, so a kind picked starts at the
    // dialog's half inch rather than at that size.
    assert_eq!((shown.special, shown.by), (None, None), "Special and By show blank");
    apply_paragraph(&mut h, |_| {});
    assert_eq!((0..3).map(|i| para_props(h.state(), i).indent_first).collect::<Vec<_>>(), was, "an unchanged OK keeps each indent");
    // Hanging from the blank box, by half an inch: every selected paragraph.
    apply_paragraph(&mut h, |f| {
        f.special = Some(craft::text::ui::character::SpecialIndent::Hanging);
        f.by = Some(36.0);
    });
    assert_eq!((0..3).map(|i| para_props(h.state(), i).indent_first).collect::<Vec<_>>(), [Some(-36.0); 3]);
}

#[test]
fn paragraph_dialog_changes_direction() {
    use craft::text::ui::character::{ParagraphAlign, ParagraphDirection};
    let mut h = app_harness(app_with("Hello"));
    h.run_steps(2);
    // Right to left, aligned right on the page, 1" from the right edge.
    apply_paragraph(&mut h, |f| {
        f.direction = Some(Some(ParagraphDirection::RightToLeft));
        f.align = Some(ParagraphAlign::Right);
        f.after_text = Some(Some(72.0));
    });
    let p = props(h.state());
    assert_eq!(p.bidi, Some(true));
    assert_eq!(p.align, Some(Align::Left), "right on the page is the start edge");
    assert_eq!(p.indent_left, Some(72.0), "the right indent is the start indent");
    // A new direction alone keeps the alignment and indents where the dialog shows them.
    apply_paragraph(&mut h, |f| f.direction = Some(Some(ParagraphDirection::LeftToRight)));
    let p = props(h.state());
    assert_eq!((p.bidi, p.align, p.indent_left, p.indent_right), (Some(false), Some(Align::Right), Some(0.0), Some(72.0)));
}

// ---------------------------------------------------------------- Font

#[test]
fn font_dialog_reads_pending_markdown_source_formatting() {
    let doc = wordcraft_engine::io::open_bytes("font-dialog.md", b"Example\n").unwrap();
    let mut session = Session::new(doc);
    session.path = Some("font-dialog.md".into());
    let mut app = WordApp::new(session, crate::Services::default());
    app.session.run("select.text", &json!({"text": "Example"})).unwrap();
    let undo_before = app.session.undo_depth();
    app.session.run("view.markdownSource", &json!({"value": true})).unwrap();
    app.session.run("view.markdownSourceText", &json!({"text": "**Example**\n"})).unwrap();
    assert!(app.session.md_source.as_ref().unwrap().is_pending());
    assert_eq!(wordcraft_engine::cmd::format::cached_state(&app.session)["bold"], false);
    assert_eq!(app.session.undo_depth(), undo_before);

    app.run("ui.dialog", json!({"name": "font"})).unwrap();
    assert!(app.dialog_host.get::<FontHost>().unwrap().form().bold);
    assert!(!app.session.md_source.as_ref().unwrap().is_pending());
    assert_eq!(app.session.undo_depth(), undo_before + 1);

    app.session.run("view.markdownSource", &json!({"value": false})).unwrap();
    assert_eq!(app.session.undo_depth(), undo_before + 1);
    app.session.run("edit.undo", &json!({})).unwrap();
    assert_eq!(app.session.run("format.state", &json!({})).unwrap()["bold"], false);
}

#[test]
fn font_dialog_shows_asian_picker_for_a_named_face_text_or_locale_but_not_a_latin_fallback() {
    use std::sync::Arc;
    use wordcraft_doc::props::ThemeFont;
    use wordcraft_doc::{Path, StoryRef};

    let en = crate::i18n::Lang::EN;
    let ja = crate::i18n::fixture_lang("ja", "\tFont\tFont\n");
    assert_eq!(ja.code(), "ja");
    let latin = "Source Sans 3";
    for (text, lang, theme, expect_asian) in
        [("Example", en, true, false), ("Example", en, false, true), ("Example 日本", en, true, true), ("Example", ja, true, true)]
    {
        let mut app = app_with(text);
        let doc = &mut app.session.doc;
        let defaults = &mut Arc::make_mut(&mut doc.styles).default_chr;
        defaults.font = Some(latin.into());
        defaults.font_ea = Some("SimSun".into());
        let para = doc.para_mut(StoryRef::Body, &Path::top(0)).unwrap();
        para.format(0, para.len(), &|props| {
            if theme {
                props.font_ea_theme = Some(ThemeFont::MinorEastAsia);
            } else {
                props.font_ea = Some(latin.into());
            }
        })
        .unwrap();
        app.session.touch();
        app.run("select.all", json!({})).unwrap();
        let mut h = app_harness(app);
        h.run_steps(2);
        let before = h.state_mut().session.run("format.state", &json!({})).unwrap();
        assert_eq!(before["fontEastAsia"], latin, "both cases report the same displayed family");
        assert_eq!(before["namedEastAsianFont"], !theme, "format.state exposes whether the East Asian family is named");

        let previous = crate::i18n::current();
        crate::i18n::apply_language(lang);
        let opened = super::open(h.state_mut(), "font", &json!({}));
        crate::i18n::apply_language(previous);
        let id = opened.expect("Font dialog opened");
        h.run_steps(2);
        assert_eq!(fields_of(h.state(), "font")["asian"], expect_asian, "{text} in {}", lang.code());
        let visible = |label| h.query_all_by_label(label).any(|node| !node.accesskit_node().is_hidden());
        assert_eq!(visible("Asian text font:"), expect_asian);
        assert_eq!(visible("Latin text font:"), expect_asian);
        assert_eq!(visible("Font:"), !expect_asian);
        let props = char_props_at_start(h.state());
        let undo = h.state().session.undo_depth();
        confirm(&mut h, id);
        assert_eq!(h.state().session.undo_depth(), undo);
        let after = char_props_at_start(h.state());
        assert_eq!((after.font_ea_theme, after.font_ea), (props.font_ea_theme, props.font_ea));
        assert_eq!(h.state_mut().session.run("format.state", &json!({})).unwrap(), before);
    }
}

#[test]
fn font_dialog_shows_the_east_asian_theme_face_and_only_replaces_it_when_edited() {
    use std::sync::Arc;
    use wordcraft_doc::props::ThemeFont;
    use wordcraft_doc::{Path, StoryRef};

    let mut app = app_with("Example");
    let doc = &mut app.session.doc;
    Arc::make_mut(&mut doc.styles).default_chr.font_ea = Some("Times New Roman".into());
    doc.passthrough.insert("wordcraft:theme.fonts".into(), Arc::new(b"minor\tface\tea\tExample CJK Face\n".to_vec()));
    let para = doc.para_mut(StoryRef::Body, &Path::top(0)).unwrap();
    para.format(0, para.len(), &|props| props.font_ea_theme = Some(ThemeFont::MinorEastAsia)).unwrap();
    app.session.touch();
    app.run("select.all", json!({})).unwrap();
    let mut h = app_harness(app);
    h.run_steps(2);

    apply_font(&mut h, |form| {
        assert!(form.asian);
        assert_eq!(form.font_ea, "Example CJK Face");
    });
    let props = char_props_at_start(h.state());
    assert_eq!(props.font_ea_theme, Some(ThemeFont::MinorEastAsia), "unchanged OK keeps the theme slot");
    assert!(props.font_ea.is_none(), "the inherited name stays inherited");

    apply_font(&mut h, |form| {
        form.font_ea = "Times New Roman".into();
    });
    let props = char_props_at_start(h.state());
    assert_eq!(props.font_ea.as_deref(), Some("Times New Roman"));
    assert!(props.font_ea_theme.is_none(), "choosing the inherited name makes it an explicit replacement");
}

#[test]
fn font_dialog_sets_the_asian_and_latin_fonts_separately() {
    // #505: the Asian text font box and the Latin text font box each set their own font, and
    // OK leaves the one not changed as it was.
    let mut app = app_with("Hello 你好");
    let _ = app.run("select.all", json!({}));
    let fonts = |app: &WordApp| {
        let c = char_props_at_start(app);
        (c.font, c.font_ea)
    };
    let latin = fonts(&app).0;
    let mut h = app_harness(app);
    h.run_steps(2);
    apply_font(&mut h, |f| {
        assert!(f.asian, "Chinese text in the selection shows the Asian text font box");
        f.font_ea = "SimSun".into();
    });
    assert_eq!(fonts(h.state()), (latin, Some("SimSun".into())));
    apply_font(&mut h, |f| {
        assert_eq!(f.font_ea, "SimSun");
        f.font = "Georgia".into();
    });
    assert_eq!(fonts(h.state()), (Some("Georgia".into()), Some("SimSun".into())));
    // One undo step each.
    let _ = h.state_mut().run("edit.undo", json!({}));
    assert_eq!(fonts(h.state()).1.as_deref(), Some("SimSun"));
    assert_ne!(fonts(h.state()).0.as_deref(), Some("Georgia"));
}

/// #3859: the page's context menu closes when a modal dialog opens (Ctrl+D),
/// while modeless dialogs (Find/Replace) leave it open.
#[test]
fn a_modal_dialog_closes_the_context_menu() {
    let mut h = app_harness(WordApp::new(Session::new(wordcraft_doc::Document::from_text("Kilns")), crate::Services::default()));
    h.run_steps(6);

    let find_id = open_named(&mut h, "find", json!({}));
    h.run_steps(2);
    h.state_mut().run("ui.contextMenu", json!({})).unwrap();
    h.run_steps(2);
    assert!(h.state().canvas.context_menu_open, "a modeless dialog keeps the context menu open");
    cancel(&mut h, find_id);

    let id = open_named(&mut h, "font", json!({}));
    h.run_steps(2);
    assert!(!h.state().canvas.context_menu_open, "the modal dialog closed it");
    cancel(&mut h, id);
}

#[test]
fn font_dialog_ok_keeps_what_the_user_left_alone() {
    // Issue #466: OK sent every field, clearing small caps, spacing and double underline
    // when only the size changed.
    let mut app = app_with("Example");
    let _ = app.run("select.all", json!({}));
    let _ = app.run("format.set", json!({"props": {"smallCaps": true, "caps": true, "hidden": true, "spacing": 2, "underline": "double"}}));
    let mut h = app_harness(app);
    h.run_steps(2);
    apply_font(&mut h, |f| {
        assert!(f.small_caps, "the dialog shows small caps");
        assert_eq!(f.spacing, Some(2.0));
        f.size = Some(14.0);
    });
    let c = char_props_at_start(h.state());
    assert_eq!(c.size, Some(14.0));
    assert_eq!((c.small_caps, c.caps, c.hidden, c.spacing), (Some(true), Some(true), Some(true), Some(2.0)));
    assert_eq!(c.underline, Some(wordcraft_doc::props::Underline::Double));
    // A field the user does change still applies.
    apply_font(&mut h, |f| f.small_caps = false);
    let c = char_props_at_start(h.state());
    assert_eq!((c.small_caps, c.caps, c.size), (Some(false), Some(true), Some(14.0)));
}

/// Kerning for fonts and its Points and above size set `w:kern` on the selection in one undo
/// step; off is 0. Text that differs shows the box neither on nor off, and OK leaves each
/// run's own kerning.
#[test]
fn font_dialog_sets_kerning_for_fonts() {
    let mut app = app_with("Kerned plain");
    let _ = app.run("select.all", json!({}));
    let _ = app.run("format.set", json!({"props": {"kern": 0}}));
    let kern = |app: &WordApp, off| app.session.doc.para_at(&Pos::body(0, 0)).and_then(|p| p.props_of_char(off).kern);
    let mut h = app_harness(app);
    h.run_steps(2);
    apply_font(&mut h, |f| {
        assert_eq!((f.kern, f.kern_at), (Some(false), Some(12.0)), "off, offering 12 pt");
        f.kern = Some(true);
        f.kern_at = Some(16.0);
    });
    assert_eq!((kern(h.state(), 0), kern(h.state(), 7)), (Some(16.0), Some(16.0)));
    let _ = h.state_mut().run("edit.undo", json!({}));
    assert_eq!(kern(h.state(), 0), Some(0.0), "one undo step");
    let _ = h.state_mut().run("edit.redo", json!({}));
    apply_font(&mut h, |f| {
        assert_eq!((f.kern, f.kern_at), (Some(true), Some(16.0)));
        f.kern = Some(false);
    });
    assert_eq!((kern(h.state(), 0), kern(h.state(), 7)), (Some(0.0), Some(0.0)));
    let _ = h.state_mut().run("select.text", json!({"text": "Kerned"}));
    let _ = h.state_mut().run("format.set", json!({"props": {"kern": 14}}));
    let _ = h.state_mut().run("select.all", json!({}));
    apply_font(&mut h, |f| {
        assert_eq!(f.kern, None, "mixed kerning shows neither on nor off");
        f.size = Some(13.0);
    });
    assert_eq!((kern(h.state(), 0), kern(h.state(), 7)), (Some(14.0), Some(0.0)), "each run keeps its kerning");
}

/// #2786: Define New Bullet's Font… is the Font dialog, opened on the bullet's formatting. OK
/// hands the font, size and bold back to Define New Bullet without formatting the text;
/// Cancel, and the title bar's close box, go back with the form as it was.
#[test]
fn font_dialog_formats_a_bullet_and_hands_it_back() {
    use crate::dialogs_bullet::DefineBulletForm;
    type Bullet = FormHost<DefineBulletForm>;
    let back = |button: &str, edit: bool| -> (DefineBulletForm, wordcraft_doc::props::CharProps) {
        let mut app = app_with("Example");
        let _ = app.run("para.bullets", json!({"kind": "▪"}));
        let mut h = app_harness(app);
        h.run_steps(3);
        let parent = open_named(&mut h, "defineBullet", json!({}));
        if let Some(b) = h.state_mut().dialog_host.get_mut_by_id::<Bullet>(parent) {
            b.form_mut().font = "Arial".into();
        }
        h.run_steps(2);
        press(&mut h, "Font…");
        assert!(is_open(h.state(), "font"), "Font… opens the Font dialog over Define New Bullet");
        if edit {
            let id = id_of(h.state(), "font");
            if let Some(f) = h.state_mut().dialog_host.get_mut_by_id::<FontHost>(id) {
                f.form_mut().size = Some(16.0);
                f.form_mut().bold = true;
            }
            h.run_steps(2);
        }
        press(&mut h, button);
        assert!(!is_open(h.state(), "font"), "{button} closes the Font dialog");
        let form = h.state().dialog_host.get::<Bullet>().map(|b| b.form().clone()).expect("back to Define New Bullet");
        (form, char_props_at_start(h.state()))
    };
    let (f, text) = back("OK", true);
    assert_eq!((f.ch.as_str(), f.font.as_str(), f.size.as_str(), f.bold), ("▪", "Arial", "16", true));
    assert_ne!(text.bold, Some(true), "the text isn't formatted");
    assert_ne!(text.size, Some(16.0), "the text isn't formatted");
    for button in ["Cancel", "Close"] {
        let (f, _) = back(button, true);
        assert_eq!((f.font.as_str(), f.size.as_str(), f.bold), ("Arial", "", false), "{button} keeps the form");
    }
}

/// The Font dialog's missing-font notes update when the font in either box changes.
#[test]
fn font_dialog_missing_font_note_updates_when_font_changes() {
    use craft::ui::fonts::{I18nScripts, UiFonts};
    use egui::accesskit::Role;

    let mut app = app_with("Hello 你好");
    app.font_catalog = Some(crate::test_harness::fixed_catalog());
    let _ = app.run("select.all", json!({}));
    let _ = app.run("format.set", json!({"props": {"font": "JetBrains Mono", "fontEa": "JetBrains Mono"}}));
    let mut h = crate::test_harness::builder_with_fonts(|| UiFonts::new(&I18nScripts).languages(&["en"]).ui_language("en"))
        .with_size(egui::vec2(1440.0, 900.0))
        .build_ui_state(
            |ui, app: &mut WordApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            app,
        );
    h.run_steps(2);

    let id = open_named(&mut h, "font", json!({}));
    h.run_steps(2);
    {
        let form = h.state().dialog_host.get_by_id::<FontHost>(id).expect("font dialog open").form();
        assert_eq!(form.shown_as(), None, "installed Latin font starts with no note");
        assert_eq!(form.shown_as_ea(), None, "installed Asian font starts with no note");
    }

    let commit_box = |h: &mut egui_kittest::Harness<'_, WordApp>, label: &str, value: &str| {
        h.get_by_role_and_label(Role::ComboBox, label).click();
        h.step();
        h.event(egui::Event::Key { key: egui::Key::A, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::COMMAND });
        h.event(egui::Event::Key { key: egui::Key::A, physical_key: None, pressed: false, repeat: false, modifiers: egui::Modifiers::COMMAND });
        h.event(egui::Event::Text(value.into()));
        h.step();
        h.event(egui::Event::Key { key: egui::Key::Tab, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::NONE });
        h.event(egui::Event::Key { key: egui::Key::Tab, physical_key: None, pressed: false, repeat: false, modifiers: egui::Modifiers::NONE });
        h.run_steps(2);
    };

    commit_box(&mut h, "Latin text font:", "Wordcraft Dialog Gone");
    let want_latin = h.state_mut().font_dialog_warning("Wordcraft Dialog Gone");
    assert!(want_latin.is_some(), "missing Latin font has a substitute");
    {
        let form = h.state().dialog_host.get_by_id::<FontHost>(id).expect("font dialog open").form();
        assert_eq!(form.shown_as(), want_latin.as_deref(), "Latin missing-font note updates when the font changes");
    }

    commit_box(&mut h, "Asian text font:", "Wordcraft Mincho Gone");
    let want_ea = h.state_mut().east_asian_font_box_warning("Wordcraft Mincho Gone", "Wordcraft Dialog Gone");
    assert!(want_ea.is_some(), "missing Asian font has a substitute");
    {
        let form = h.state().dialog_host.get_by_id::<FontHost>(id).expect("font dialog open").form();
        assert_eq!(form.shown_as_ea(), want_ea.as_deref(), "Asian missing-font note updates when the font changes");
    }

    commit_box(&mut h, "Latin text font:", " JetBrains Mono ");
    {
        let form = h.state().dialog_host.get_by_id::<FontHost>(id).expect("font dialog open").form();
        assert_eq!(form.shown_as(), None, "restoring an installed Latin font clears its note");
    }
}

/// A font added or removed while the Font dialog is open (Add Font…, the control channel, another window) leaves
/// the font the user left alone: OK sent the name the box shows (宋体 for SimSun) once the font list changed under it.
#[test]
fn font_dialog_ok_keeps_the_font_when_fonts_change_while_it_is_open() {
    // A font named as the box shows the selection's font, so the box's name now goes to a font of its own.
    const SHOWN: &str = "Wcsong Shown 4";
    let mut font = std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/../../assets/fonts/JetBrainsMono-Regular.ttf")).unwrap();
    let utf16 = |s: &str| s.encode_utf16().flat_map(u16::to_be_bytes).collect::<Vec<u8>>();
    for (from, to) in [(utf16("JetBrains Mono"), utf16(SHOWN)), (b"JetBrains Mono".to_vec(), SHOWN.as_bytes().to_vec())] {
        let mut i = 0;
        while let Some(at) = font[i..].windows(from.len()).position(|w| w == from) {
            font[i + at..i + at + to.len()].copy_from_slice(&to);
            i += at + to.len();
        }
    }
    let data = wordcraft_engine::cmd::insert::base64_encode(&font);
    let mut app = app_with("Hello");
    let _ = app.run("select.all", json!({}));
    let _ = app.run("format.set", json!({"props": {"font": "SimSun", "fontCs": "SimSun"}}));
    let fonts = |app: &WordApp| {
        let c = char_props_at_start(app);
        (c.font, c.font_cs)
    };
    let before = fonts(&app);
    let mut h = app_harness(app);
    h.run_steps(2);
    let listed = |h: &mut egui_kittest::Harness<'_, WordApp>| h.state_mut().previews.families().iter().any(|f| f == SHOWN);
    assert!(!listed(&mut h), "{SHOWN} is not installed yet");

    // Added while the dialog is open, then removed while it is open again: OK sends no font either time.
    for (change, params) in [("font.add", json!({"data": data, "name": "WcsongShown4-Regular.ttf"})), ("font.remove", json!({"family": SHOWN}))] {
        let id = open_named(&mut h, "font", json!({}));
        h.state_mut().dialog_host.get_mut_by_id::<FontHost>(id).expect("font dialog open").form_mut().open_on_localized(SHOWN, "SimSun");
        h.run_steps(2);
        h.state_mut().run(change, params).unwrap_or_else(|e| panic!("{change}: {e}"));
        h.run_steps(2);
        assert_eq!(listed(&mut h), change == "font.add", "{change} changed the font list while the dialog is open");
        confirm(&mut h, id);
        assert!(!is_open(h.state(), "font"), "OK closes the dialog");
        assert_eq!(fonts(h.state()), before, "OK after {change} keeps the font the user left alone");
    }
}

#[test]
fn changing_font_to_missing_announces_note_in_live_region() {
    use egui::accesskit::{Live, Role};
    let catalog = craft::font_manager::Catalog::global();
    catalog.scan_in_background();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while !catalog.is_ready() && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert!(catalog.is_ready(), "font catalog finished scanning");

    let mut app = app_with("Hello");
    let _ = app.run("select.all", json!({}));
    let _ = app.run("format.set", json!({"props": {"font": "JetBrains Mono"}}));
    let mut h = app_harness(app);
    h.run_steps(2);
    let _id = open_named(&mut h, "font", json!({}));
    h.run_steps(2);
    let live_text = |h: &egui_kittest::Harness<'_, WordApp>| {
        h.query_all(egui_kittest::kittest::By::new().predicate(|n| n.role() == Role::Label && n.data().live() == Some(Live::Polite)))
            .filter_map(|n| n.accesskit_node().value())
            .collect::<Vec<_>>()
    };
    const MISSING: &str = "MissingScreenReaderFont";
    let substitute = h.state_mut().font_dialog_warning(MISSING).expect("missing font warning");
    let words = h.state().host.words().set::<craft::font_manager::missing::MissingFontsWords>();
    let note = format!("{} {}", words.shown_as.fill(&[("family", MISSING), ("face", &substitute)]), words.add_font.as_str());
    assert!(!live_text(&h).iter().any(|t| t == &note), "opening the dialog does not announce an unchanged note");

    h.get_by_role_and_label(Role::ComboBox, "Font:").click();
    h.step();
    h.event(egui::Event::Key { key: egui::Key::A, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::COMMAND });
    h.event(egui::Event::Key { key: egui::Key::A, physical_key: None, pressed: false, repeat: false, modifiers: egui::Modifiers::COMMAND });
    h.event(egui::Event::Text(MISSING.into()));
    h.step();
    h.event(egui::Event::Key { key: egui::Key::Tab, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::NONE });
    h.event(egui::Event::Key { key: egui::Key::Tab, physical_key: None, pressed: false, repeat: false, modifiers: egui::Modifiers::NONE });
    h.run_steps(3);

    {
        let form = h.state().dialog_host.get_by_id::<FontHost>(_id).expect("font dialog open").form();
        assert_eq!(form.shown_as(), Some(substitute.as_str()), "shown_as updated");
    }
    let announced = live_text(&h);
    assert!(announced.iter().any(|t| t == &note), "expected live announcement {note:?}, got {announced:?}");

    // #9670: switching to another missing font with the same substitute still announces the new note.
    const MISSING_TWO: &str = "MissingScreenReaderFontTwo";
    let sub_two = h.state_mut().font_dialog_warning(MISSING_TWO).expect("second missing font warning");
    assert_eq!(sub_two, substitute);
    let note_two = format!("{} {}", words.shown_as.fill(&[("family", MISSING_TWO), ("face", &sub_two)]), words.add_font.as_str());
    h.get_by_role_and_label(Role::ComboBox, "Font:").click();
    h.step();
    h.event(egui::Event::Key { key: egui::Key::A, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::COMMAND });
    h.event(egui::Event::Key { key: egui::Key::A, physical_key: None, pressed: false, repeat: false, modifiers: egui::Modifiers::COMMAND });
    h.event(egui::Event::Text(MISSING_TWO.into()));
    h.step();
    h.event(egui::Event::Key { key: egui::Key::Tab, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::NONE });
    h.event(egui::Event::Key { key: egui::Key::Tab, physical_key: None, pressed: false, repeat: false, modifiers: egui::Modifiers::NONE });
    h.run_steps(3);
    let announced = live_text(&h);
    assert!(announced.iter().any(|t| t == &note_two), "expected live announcement {note_two:?}, got {announced:?}");
}

// ---------------------------------------------------------------- Find and Replace

/// #4177: Replace All in the Find and Replace dialog, with Regular expressions on, expands
/// capture groups (`$2 $1`, `\2 \1`, `${name}`) instead of inserting them literally.
#[test]
fn replace_all_with_regex_groups_from_the_dialog() {
    for (with, want) in [("$2 $1", "John Smith and Jane Doe"), (r"\2 \1", "John Smith and Jane Doe"), ("${last}!", "Smith! and Doe!")] {
        let mut h = app_harness(app_with("Smith, John and Doe, Jane"));
        h.run_steps(2);
        h.state_mut().run("ui.dialog", json!({"name": "replace"})).unwrap();
        h.run_steps(2);
        set_field(&mut h, "find", "find", json!(r"(?<last>\w+), (\w+)")); // PLAN: assumed key `find` for the Find and Replace dialog
        set_field(&mut h, "find", "replace", json!(with));
        set_field(&mut h, "find", "regex", json!(true));
        h.get_by_label("Replace All").click();
        h.run_steps(2);
        assert_eq!(body_of(h.state()), want, "{with}");
    }
}

// ---------------------------------------------------------------- Page Setup

/// Opens Page Setup in `h`, edits the setup it shows (points) and answers OK.
fn page_setup(h: &mut egui_kittest::Harness<'_, WordApp>, edit: impl FnOnce(&mut PageSetup)) {
    let id = open_named(h, "pageSetup", json!({}));
    if let Some(host) = h.state_mut().dialog_host.get_mut_by_id::<PageSetupHost>(id) {
        edit(&mut host.setup);
    }
    h.run_steps(2);
    confirm(h, id);
}

/// The paper's width and height, in points.
fn paper_of(s: &PageSetup) -> (f32, f32) {
    (s.width as f32, s.height as f32)
}

/// Sets the paper to `w` by `h` points.
fn set_paper(s: &mut PageSetup, (w, h): (f32, f32)) {
    (s.width, s.height) = (f64::from(w), f64::from(h));
}

/// Sets the orientation.
fn set_landscape(s: &mut PageSetup, landscape: bool) {
    s.orientation = if landscape { Orientation::Landscape } else { Orientation::Portrait };
}

/// Sets the top, bottom, left and right margins, in points.
fn set_margins(s: &mut PageSetup, (t, b, l, r): (f32, f32, f32, f32)) {
    let m = &mut s.margins;
    (m.top, m.bottom, m.left, m.right) = (f64::from(t), f64::from(b), f64::from(l), f64::from(r));
}

/// The Page Setup paper size as opened, in points.
fn opened_paper(h: &mut egui_kittest::Harness<'_, WordApp>) -> (f32, f32) {
    let id = open_named(h, "pageSetup", json!({}));
    let paper = h.state().dialog_host.get_by_id::<PageSetupHost>(id).map(|d| paper_of(&d.setup)).unwrap_or_default();
    let ctx = h.ctx.clone();
    h.state_mut().dialog_host.cancel_by_id(&ctx, id);
    h.run_steps(2);
    paper
}

/// #1433: in a right-to-left interface, typing a number wider than the field's column into a
/// margin spin button keeps the dialog the same width; clicking the visible end of the blurred
/// field enters editing again, and entering a normal value restores the field.
#[test]
fn page_setup_rtl_large_margin_can_be_edited_again_after_blur() {
    use egui::accesskit::Role;
    let mut app = app_with("Page");
    app.run("ui.dialog", json!({"name": "pageSetup"})).unwrap();
    let ar = crate::i18n::fixture_lang("ar", "\tMargins\tMargins\n");
    let mut h = crate::test_harness::builder().with_size(egui::vec2(1440.0, 900.0)).build_ui_state(
        move |ui, app: &mut WordApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            // Draw the actual dialog in a fixture language even without embedded catalogs.
            crate::i18n::apply_language(ar);
            ctx.global_style_mut(|s| s.right_to_left = true);
            assert!(crate::i18n::current().rtl() && ctx.global_style().right_to_left);
            craft::ui::runtime::env::with_env(ui, |o| o.direction = Some(craft::i18n::Direction::Rtl), |ui| app.ui(ui));
            ctx.global_style_mut(|s| s.right_to_left = false);
            crate::i18n::apply_language(crate::i18n::Lang::EN);
        },
        app,
    );
    h.run_steps(4);
    let initial = h.get_by_role_and_label(Role::SpinButton, "Bottom").rect();
    assert!(h.get_by_role_and_label(Role::SpinButton, "Top").rect().center().x > initial.center().x, "the form is mirrored");
    let window = |h: &egui_kittest::Harness<'_, WordApp>| h.get_by_role_and_label(Role::Dialog, "Page Setup").rect();
    let before = window(&h).width();
    let id = id_of(h.state(), "pageSetup");
    let initial_bottom = h.state().dialog_host.get_by_id::<PageSetupHost>(id).unwrap().setup.margins.bottom;
    assert!(initial_bottom < craft::pages::setup::MAX_PAGE_SIDE, "initial margin starts below the upper bound: {initial_bottom}");
    h.get_by_role_and_label(Role::SpinButton, "Bottom").click();
    h.run_steps(2);
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    h.event(egui::Event::Paste(format!("1{}", "0".repeat(36))));
    h.run_steps(3);
    let id = id_of(h.state(), "pageSetup");
    let value = h.state().dialog_host.get_by_id::<PageSetupHost>(id).unwrap().setup.margins.bottom;
    assert!(
        value > initial_bottom && (value - craft::pages::setup::MAX_PAGE_SIDE).abs() < 1e-3,
        "oversized margin paste should be accepted and clamped to MAX_PAGE_SIDE: got {value}"
    );
    // While the 37-digit text is in the field, the dialog does not blow up to the typed text width.
    assert!(window(&h).width() <= before + 15.0);
    h.key_press(egui::Key::Tab);
    h.run_steps(3);
    let id = id_of(h.state(), "pageSetup");
    assert_eq!(h.state().dialog_host.get_by_id::<PageSetupHost>(id).unwrap().setup.margins.bottom, value);
    let field = h.get_by_role_and_label(Role::SpinButton, "Bottom");
    assert!(!field.is_focused());
    let wide = field.rect();
    let visible = wide.intersect(initial).intersect(window(&h));
    assert!(visible.is_positive());
    // The inline notice "Margins do not fit" may add a few points, but the dialog does not blow up to the typed text width.
    assert!(window(&h).width() <= before + 15.0);
    // The AccessKit bounds include clipped text: click the visible part, not their centre.
    let pos = visible.center();
    h.event(egui::Event::PointerMoved(pos));
    for pressed in [true, false] {
        h.event(egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE });
    }
    h.run_steps(3);
    assert!(h.get_by_role_and_label(Role::SpinButton, "Bottom").is_focused(), "the visible field enters editing");
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    h.event(egui::Event::Paste("2".into()));
    h.run_steps(3);
    h.key_press(egui::Key::Tab);
    h.run_steps(3);
    let id = id_of(h.state(), "pageSetup");
    let bottom = h.state().dialog_host.get_by_id::<PageSetupHost>(id).unwrap().setup.margins.bottom;
    let unit = crate::options::unit_kind(h.state().session.units());
    let expected =
        unit.to_pixels(2.0, 0.0, craft::ui::runtime::env::UnitKind::POINTS_PER_INCH, craft::ui::runtime::env::UnitKind::POINTS_PER_INCH).unwrap();
    assert!((bottom - expected).abs() < 1e-3, "the field accepts a normal value again: got {bottom}, expected {expected}");
    assert!(window(&h).width() <= before + 2.0);
}

/// #1433: Page Setup's Paper size shows the named size the section has, in either
/// orientation, and Custom size (None) for anything else.
#[test]
fn page_setup_reads_the_paper_size() {
    let mut h = app_harness(app_with("Page"));
    h.run_steps(2);
    let sect = |h: &egui_kittest::Harness<'_, WordApp>| wordcraft_engine::cmd::page::sect(&h.state().session);
    let (w, ht) = opened_paper(&mut h);
    assert!((w - sect(&h).page_w).abs() < 0.01 && (ht - sect(&h).page_h).abs() < 0.01, "{w}×{ht}");
    assert!(wordcraft_geom::paper_name(w, ht).is_some(), "a new document has a named size");
    let _ = h.state_mut().run("layout.size", json!({"name": "A4"}));
    let _ = h.state_mut().run("layout.orientation", json!({"value": "landscape"}));
    let (w, ht) = opened_paper(&mut h);
    assert!(w > ht, "landscape shows the wide side as the width: {w}×{ht}");
    assert_eq!(wordcraft_geom::paper_name(w, ht), Some("A4"));
    let _ = h.state_mut().run("layout.size", json!({"width": 300.0, "height": 500.0}));
    let (w, ht) = opened_paper(&mut h);
    assert_eq!(wordcraft_geom::paper_name(w, ht), None, "Custom size");
}

/// #1433: a custom width and height applied with OK set the section's size (before the
/// orientation, so a wide custom size ends up landscape); an unchanged size doesn't run
/// `layout.size`, and switching orientation alone only turns the page.
#[test]
fn page_setup_applies_a_custom_paper_size() {
    let size_steps = |app: &WordApp| app.session.undo_labels().iter().filter(|l| l.as_str() == "Size").count();
    let sect = |app: &WordApp| {
        let s = wordcraft_engine::cmd::page::sect(&app.session);
        (s.page_w.round(), s.page_h.round(), s.landscape)
    };
    // OK on an unchanged dialog leaves the size alone.
    let mut h = app_harness(app_with("Page"));
    h.run_steps(2);
    let before = sect(h.state());
    page_setup(&mut h, |_| {});
    assert!(!is_open(h.state(), "pageSetup"));
    assert_eq!((sect(h.state()), size_steps(h.state())), (before, 0), "no layout.size for an unchanged size");

    for ((w, ht), want) in [((400.0, 600.0), (400.0, 600.0, false)), ((800.0, 400.0), (800.0, 400.0, true))] {
        page_setup(&mut h, |f| {
            set_paper(f, (w, ht));
            set_landscape(f, w > ht);
        });
        assert_eq!(sect(h.state()), want, "{w}×{ht}");
    }
    assert_eq!(size_steps(h.state()), 2);

    // Portrait again with the same paper: the dialog swaps width and height, which is no new size.
    page_setup(&mut h, |f| {
        let (w, ht) = paper_of(f);
        set_paper(f, (ht, w));
        set_landscape(f, false);
    });
    assert_eq!(sect(h.state()), (400.0, 800.0, false));
    assert_eq!(size_steps(h.state()), 2, "turning the page isn't a new size");
}

/// #1433: Page Setup checks the new size and margins together: a page its margins don't fit
/// keeps the dialog open with a message and applies nothing; a smaller page with smaller
/// margins applies (margins first, so no step is refused on the way).
#[test]
fn page_setup_refuses_margins_that_dont_fit_and_applies_smaller_ones_first() {
    let mut h = app_harness(app_with("Page"));
    h.run_steps(2);
    let before = wordcraft_engine::cmd::page::sect(&h.state().session);
    let undo = h.state().session.undo_depth();
    let id = open_named(&mut h, "pageSetup", json!({}));
    if let Some(d) = h.state_mut().dialog_host.get_mut_by_id::<PageSetupHost>(id) {
        set_paper(&mut d.setup, (100.0, 500.0));
    }
    h.run_steps(2);
    confirm(&mut h, id);
    assert!(is_open(h.state(), "pageSetup"), "stays open");
    let held = h.state().dialog_host.held_state(id);
    assert!(matches!(held, Some(HeldOk::Refused(_))), "with a message");
    assert_eq!((wordcraft_engine::cmd::page::sect(&h.state().session), h.state().session.undo_depth()), (before, undo), "nothing applied");

    if let Some(d) = h.state_mut().dialog_host.get_mut_by_id::<PageSetupHost>(id) {
        set_margins(&mut d.setup, (18.0, 18.0, 18.0, 18.0));
    }
    h.run_steps(2);
    confirm(&mut h, id);
    assert!(!is_open(h.state(), "pageSetup"));
    let s = wordcraft_engine::cmd::page::sect(&h.state().session);
    assert_eq!((s.page_w.round(), s.page_h.round(), s.margin_left.round(), s.margin_top.round()), (100.0, 500.0, 18.0, 18.0));
}

/// #9412: the final fit uses the submitted gutter. When the paper also shrinks,
/// the size-first check still uses the gutter already in the document.
#[test]
fn page_setup_accepts_a_reduced_gutter_and_refuses_an_invalid_increase() {
    let section = |h: &egui_kittest::Harness<'_, WordApp>| wordcraft_engine::cmd::page::sect(&h.state().session);
    for width in [595.0, 700.0] {
        let mut app = app_with("Page");
        let s = &mut app.session.doc.last_section;
        (s.page_w, s.page_h, s.landscape) = (width, 420.0, true);
        (s.margin_top, s.margin_bottom, s.margin_left, s.margin_right, s.gutter) = (50.0, 50.0, 230.0, 230.0, 120.0);
        let mut h = app_harness(app);
        let before = section(&h);
        let undo = h.state().session.undo_depth();

        page_setup(&mut h, |setup| {
            set_paper(setup, (595.0, 420.0));
            setup.gutter = 20.0;
        });
        assert!(!is_open(h.state(), "pageSetup"), "width {width}: the submitted margins fit");
        let after = section(&h);
        assert_eq!((after.page_w, after.page_h, after.landscape), (595.0, 420.0, true));
        assert_eq!((after.margin_left, after.margin_right, after.gutter), (230.0, 230.0, 20.0));
        assert_eq!(h.state().session.undo_depth(), undo + 1, "the accepted change is one step");

        let id = open_named(&mut h, "pageSetup", json!({}));
        h.state_mut().dialog_host.get_mut_by_id::<PageSetupHost>(id).unwrap().setup.gutter = 120.0;
        h.run_steps(2);
        confirm(&mut h, id);
        assert!(is_open(h.state(), "pageSetup"));
        assert!(matches!(h.state().dialog_host.held_state(id), Some(HeldOk::Refused(_))));
        assert_eq!((section(&h), h.state().session.undo_depth()), (after, undo + 1), "the refused change leaves no step");

        let ctx = h.ctx.clone();
        h.state_mut().dialog_host.cancel_by_id(&ctx, id);
        h.run_steps(2);
        h.state_mut().run("edit.undo", json!({})).unwrap();
        assert_eq!(section(&h), before, "one undo restores the whole section");
    }
}

#[test]
fn page_setup_leaves_the_gutter_unchanged_until_the_final_margins() {
    let mut app = app_with("Page");
    let s = &mut app.session.doc.last_section;
    (s.page_w, s.page_h) = (500.0, 900.0);
    (s.margin_top, s.margin_bottom, s.margin_left, s.margin_right, s.gutter) = (400.0, 400.0, 50.0, 50.0, 20.0);
    let mut h = app_harness(app);
    let before = wordcraft_engine::cmd::page::sect(&h.state().session);
    let undo = h.state().session.undo_depth();
    page_setup(&mut h, |setup| {
        set_paper(setup, (700.0, 800.0));
        set_margins(setup, (200.0, 200.0, 220.0, 220.0));
        setup.gutter = 100.0;
    });
    // Old margins do not fit the new height, and the new margins plus gutter
    // do not fit the old width. Only the intermediate zero margins fit both.
    assert!(!is_open(h.state(), "pageSetup"));
    let after = wordcraft_engine::cmd::page::sect(&h.state().session);
    assert_eq!((after.page_w, after.page_h, after.gutter), (700.0, 800.0, 100.0));
    assert_eq!((after.margin_top, after.margin_bottom, after.margin_left, after.margin_right), (200.0, 200.0, 220.0, 220.0));
    assert_eq!(h.state().session.undo_depth(), undo + 1);
    h.state_mut().run("edit.undo", json!({})).unwrap();
    assert_eq!(wordcraft_engine::cmd::page::sect(&h.state().session), before);
}

/// #9579: a reduced gutter must clear the sizing command in the temporary-margins path.
#[test]
fn page_setup_stages_a_reduced_gutter_before_resizing() {
    let section = |h: &egui_kittest::Harness<'_, WordApp>| wordcraft_engine::cmd::page::sect(&h.state().session);
    for (old_size, old_margins, old_gutter, new_size, new_margins, new_gutter) in [
        // The reported portrait edit, where neither direct order fits.
        ((600.0, 900.0), (400.0, 400.0, 20.0, 20.0), 500.0, (500.0, 1000.0), (450.0, 450.0, 20.0, 20.0), 20.0),
        // The same fallback while keeping an unchanged exact top margin.
        ((600.0, 900.0), (-400.0, 400.0, 20.0, 20.0), 500.0, (500.0, 1000.0), (-400.0, 500.0, 20.0, 20.0), 20.0),
        // Even the reduced gutter cannot fit the turned old width of 600 pt.
        ((900.0, 600.0), (20.0, 20.0, 20.0, 20.0), 800.0, (650.0, 800.0), (30.0, 30.0, 10.0, 10.0), 590.0),
        // #9667: a larger or unchanged gutter on a rotated page also clears the turned old width.
        ((900.0, 600.0), (20.0, 20.0, 100.0, 100.0), 590.0, (700.0, 800.0), (20.0, 20.0, 10.0, 10.0), 600.0),
        ((900.0, 600.0), (20.0, 20.0, 100.0, 100.0), 590.0, (700.0, 800.0), (20.0, 20.0, 10.0, 10.0), 590.0),
    ] {
        let mut app = app_with("Page");
        let s = &mut app.session.doc.last_section;
        (s.page_w, s.page_h, s.landscape) = (old_size.0, old_size.1, old_size.0 > old_size.1);
        (s.margin_top, s.margin_bottom, s.margin_left, s.margin_right) = old_margins;
        s.gutter = old_gutter;
        let mut h = app_harness(app);
        let (before, depth) = (section(&h), h.state().session.undo_depth());

        let id = open_named(&mut h, "pageSetup", json!({}));
        let setup = &mut h.state_mut().dialog_host.get_mut_by_id::<PageSetupHost>(id).unwrap().setup;
        set_paper(setup, new_size);
        set_landscape(setup, new_size.0 > new_size.1);
        set_margins(setup, new_margins);
        setup.gutter = f64::from(new_size.0);
        h.run_steps(2);
        confirm(&mut h, id);
        assert!(is_open(h.state(), "pageSetup"));
        assert!(matches!(h.state().dialog_host.held_state(id), Some(HeldOk::Refused(_))));
        assert_eq!((&section(&h), h.state().session.undo_depth()), (&before, depth));

        h.state_mut().dialog_host.get_mut_by_id::<PageSetupHost>(id).unwrap().setup.gutter = f64::from(new_gutter);
        h.run_steps(2);
        confirm(&mut h, id);
        assert!(!is_open(h.state(), "pageSetup"), "the submitted page and gutter fit: {new_size:?}, {new_gutter}");
        let after = section(&h);
        assert_eq!((after.page_w, after.page_h, after.landscape, after.gutter), (new_size.0, new_size.1, false, new_gutter));
        assert_eq!((after.margin_top, after.margin_bottom, after.margin_left, after.margin_right), new_margins);
        assert_eq!(h.state().session.undo_depth(), depth + 1);
        h.state_mut().run("edit.undo", json!({})).unwrap();
        assert_eq!((&section(&h), h.state().session.undo_depth()), (&before, depth));
    }
}

/// #7108: an exact (negative) top or bottom margin Page Setup's OK didn't change stays exact
/// when another side changes, as with the ruler and `layout.margins`; one changed in the
/// dialog takes the value shown.
#[test]
fn page_setup_keeps_an_exact_margin_it_didnt_change() {
    let mut h = app_harness(app_with("Page"));
    h.run_steps(2);
    let sect = |h: &egui_kittest::Harness<'_, WordApp>| wordcraft_engine::cmd::page::sect(&h.state().session);
    {
        let x = &mut h.state_mut().session.doc.last_section;
        (x.margin_top, x.margin_bottom) = (-60.0, -40.0);
    }
    page_setup(&mut h, |f| f.margins.left = 80.0);
    assert!(!is_open(h.state(), "pageSetup"));
    let x = sect(&h);
    assert_eq!((x.margin_top, x.margin_bottom, x.margin_left), (-60.0, -40.0, 80.0), "the exact margins kept");
    page_setup(&mut h, |f| f.margins.top = 50.0);
    let x = sect(&h);
    assert_eq!((x.margin_top, x.margin_bottom, x.margin_left), (50.0, -40.0, 80.0), "the changed one set, the other kept");
}

#[test]
fn page_setup_turning_page_keeps_exact_margin_size_on_new_side() {
    let mut h = app_harness(app_with("Page"));
    h.run_steps(2);
    let sect = |h: &egui_kittest::Harness<'_, WordApp>| wordcraft_engine::cmd::page::sect(&h.state().session);
    {
        let x = &mut h.state_mut().session.doc.last_section;
        (x.margin_top, x.margin_bottom, x.margin_left, x.margin_right) = (-60.0, -40.0, 72.0, 54.0);
    }
    // Turning portrait -> landscape in the dialog rotates the shown margins (top -> right, bottom -> left).
    page_setup(&mut h, |f| {
        set_landscape(f, true);
        let (t, b, l, r) = (f.margins.top, f.margins.bottom, f.margins.left, f.margins.right);
        (f.margins.top, f.margins.bottom, f.margins.left, f.margins.right) = (l, r, b, t);
    });
    assert!(!is_open(h.state(), "pageSetup"));
    let x = sect(&h);
    assert!(x.landscape);
    assert_eq!((x.margin_top, x.margin_bottom, x.margin_left, x.margin_right), (72.0, 54.0, 40.0, 60.0));
}

/// #1433: one OK in Page Setup is one undo step, whichever order its commands run in (the
/// size first; the margins first; margins of 0 in between), and Undo restores the section.
#[test]
fn page_setup_ok_is_one_undo_step() {
    let sect = |h: &egui_kittest::Harness<'_, WordApp>| wordcraft_engine::cmd::page::sect(&h.state().session);
    let apply = |h: &mut egui_kittest::Harness<'_, WordApp>, (w, ht): (f32, f32), (t, b, l, r): (f32, f32, f32, f32)| {
        page_setup(h, |f| {
            set_paper(f, (w, ht));
            set_landscape(f, w > ht);
            set_margins(f, (t, b, l, r));
        });
    };
    // Size first, then orientation and margins.
    let mut h = app_harness(app_with("Page"));
    h.run_steps(2);
    let (before, depth) = (sect(&h), h.state().session.undo_depth());
    apply(&mut h, (400.0, 600.0), (36.0, 36.0, 36.0, 36.0));
    assert!(!is_open(h.state(), "pageSetup"));
    assert_eq!((sect(&h).page_w, sect(&h).margin_left), (400.0, 36.0));
    assert_eq!(h.state().session.undo_depth(), depth + 1, "one step");
    h.state_mut().run("edit.undo", json!({})).unwrap();
    assert_eq!(sect(&h), before, "one undo restores the section");

    // Neither size first nor margins first fits on the way: margins of 0 in between.
    h.state_mut().run("layout.margins", json!({"top": 72.0, "bottom": 72.0, "left": 250.0, "right": 250.0})).unwrap();
    let (before, depth) = (sect(&h), h.state().session.undo_depth());
    apply(&mut h, (300.0, 900.0), (400.0, 400.0, 36.0, 36.0));
    assert!(!is_open(h.state(), "pageSetup"));
    let s = sect(&h);
    assert_eq!((s.page_w, s.page_h, s.margin_top, s.margin_left), (300.0, 900.0, 400.0, 36.0));
    assert_eq!(h.state().session.undo_depth(), depth + 1, "one step");
    h.state_mut().run("edit.undo", json!({})).unwrap();
    assert_eq!(sect(&h), before, "one undo restores the section");
}

/// #1433: a command the dialog runs that fails (here `layout.size`, refused by the second
/// selected section's margins) shows its error, keeps the dialog open and leaves the
/// document and the undo stack as they were.
#[test]
fn page_setup_shows_a_refused_command_and_applies_nothing() {
    let mut app = app_with("one");
    app.run("layout.break", json!({"kind": "nextPage"})).unwrap();
    app.run("text.insert", json!({"text": "two"})).unwrap();
    app.run("layout.margins", json!({"left": 150.0, "right": 150.0})).unwrap();
    // Both sections selected, the first one's settings in the dialog.
    app.run("select.all", json!({})).unwrap();
    let sel = &mut app.session.sel;
    std::mem::swap(&mut sel.anchor, &mut sel.focus);
    let doc = app.session.doc.sections().iter().map(|(_, x)| (*x).clone()).collect::<Vec<_>>();
    let depth = app.session.undo_depth();
    let mut h = app_harness(app);
    h.run_steps(2);
    let id = open_named(&mut h, "pageSetup", json!({}));
    if let Some(d) = h.state_mut().dialog_host.get_mut_by_id::<PageSetupHost>(id) {
        set_paper(&mut d.setup, (300.0, 500.0));
        set_margins(&mut d.setup, (72.0, 72.0, 72.0, 72.0));
    }
    h.run_steps(2);
    confirm(&mut h, id);
    assert!(is_open(h.state(), "pageSetup"), "stays open with the error");
    let held = h.state().dialog_host.held_state(id);
    assert!(matches!(held, Some(HeldOk::Refused(_))), "the refused command is shown");
    let after = h.state().session.doc.sections().iter().map(|(_, x)| (*x).clone()).collect::<Vec<_>>();
    assert_eq!((after, h.state().session.undo_depth()), (doc, depth), "nothing applied");
}

/// #1230: Page Setup's Different first page check box gives the title page no page number
/// (its footer is the empty first-page one), in one undo step, with Odd & Even left as it was.
#[test]
fn page_setup_different_first_page_leaves_the_title_page_unnumbered() {
    let mut app = app_with("Title");
    app.run("insert.pageBreak", json!({})).unwrap();
    app.run("text.insert", json!({"text": "Body"})).unwrap();
    app.run("insert.pageNumber", json!({"position": "bottom", "align": "center"})).unwrap();
    let _ = app.run("insert.closeHeader", json!({}));
    assert!(app.session.layout().pages[0].footer_story.is_some(), "page 1 is numbered");
    let depth = app.session.undo_depth();
    let mut h = app_harness(app);
    h.run_steps(2);
    let id = open_named(&mut h, "pageSetup", json!({}));
    let shown = h.state().dialog_host.get_by_id::<PageSetupHost>(id).map(|d| (d.setup.different_first, d.setup.different_odd_even));
    assert_eq!(shown, Some((false, false)), "shows the section's values");
    if let Some(d) = h.state_mut().dialog_host.get_mut_by_id::<PageSetupHost>(id) {
        d.setup.different_first = true;
    }
    h.run_steps(2);
    confirm(&mut h, id);
    let s = &mut h.state_mut().session;
    let sect = wordcraft_engine::cmd::page::sect(s);
    assert!(sect.title_page);
    assert!(!s.doc.settings.even_odd_headers, "left as it was");
    assert_eq!(s.undo_depth(), depth + 1, "one undo step");
    let pages = &s.layout().pages;
    assert!(pages[0].footer_story.is_none(), "the title page shows no page number");
    assert!(pages[1].footer_story.is_some(), "the next page keeps its number");
}

/// #1320: each changed Layout value (vertical alignment, Different first page, Odd & Even)
/// sends only its own command, in one undo step, and leaves the other two as they were.
#[test]
fn page_setup_each_layout_value_sends_only_its_own_command() {
    use wordcraft_doc::section::PageVAlign;
    for case in 0..3 {
        let mut h = app_harness(app_with("Body"));
        h.run_steps(2);
        let sect = |h: &egui_kittest::Harness<'_, WordApp>| wordcraft_engine::cmd::page::sect(&h.state().session);
        let before = sect(&h);
        let depth = h.state().session.undo_depth();
        page_setup(&mut h, |f| match case {
            0 => f.vertical_align = PageVerticalAlign::Justify,
            1 => f.different_first = true,
            _ => f.different_odd_even = true,
        });
        let after = sect(&h);
        let even_odd = h.state().session.doc.settings.even_odd_headers;
        assert_eq!(h.state().session.undo_depth(), depth + 1, "case {case}: one undo step");
        let valign_changed = after.valign != before.valign;
        assert_eq!(
            (valign_changed, after.title_page, even_odd),
            match case {
                0 => (true, false, false),
                1 => (false, true, false),
                _ => (false, false, true),
            },
            "case {case}: only its own value changed"
        );
        if case == 0 {
            assert_eq!(after.valign, PageVAlign::Justify);
        }
    }
}

// ---------------------------------------------------------------- SmartArt text pane

/// #2701: in the SmartArt Text Pane, Tab demotes and Shift+Tab promotes the focused item, as
/// Word's pane does; the row keeps its focus, so the next Tab acts on the same item. An item
/// that can't go down a level (the one before it isn't deeper) is left as it is.
#[test]
fn text_pane_tab_demotes_and_shift_tab_promotes_the_focused_item() {
    let mut app = WordApp::new(Session::new(wordcraft_doc::Document::new()), crate::Services::default());
    app.run("insert.smartArt", json!({"layout": "hierarchy"})).unwrap();
    app.run("smartArt.textPane", json!({"value": true})).unwrap();
    let levels = |app: &WordApp| {
        wordcraft_engine::cmd::smart_art::selected_smart_art(&app.session).map(|g| g.items.iter().map(|i| i.level).collect::<Vec<u8>>())
    };
    assert_eq!(levels(&app), Some([0, 1, 2, 1, 2, 2].to_vec()), "Lead, Design, Sketches, Build, Code, Tests");
    let mut h = app_harness(app);
    h.run_steps(2);
    // Focus a pane row: the text box with this value (the graphic drawn on the page shows the
    // same words as shape names, so match by role).
    let focus_row = |h: &mut egui_kittest::Harness<'static, WordApp>, text: &str| {
        let node = h
            .query_all(egui_kittest::kittest::By::new().role(egui::accesskit::Role::TextInput).value(text))
            .next()
            .unwrap_or_else(|| panic!("no text box for {text}"));
        // A click is how a user focuses a row; it focuses through the framework's own focus stops.
        node.click();
        h.run_steps(3);
    };
    let tab = |h: &mut egui_kittest::Harness<'static, WordApp>, shift: bool| {
        if shift {
            h.key_press_modifiers(egui::Modifiers::SHIFT, egui::Key::Tab);
        } else {
            h.key_press(egui::Key::Tab);
        }
        h.run_steps(2);
    };
    // Focus "Design" (the second top-level item, at level 1): Tab can't demote it, because
    // the item before it ("Lead") is shallower — Word leaves the level alone.
    focus_row(&mut h, "Design");
    assert_eq!(h.state().smart_art_item, Some(1), "the pane remembers the focused row");
    tab(&mut h, false);
    assert_eq!(levels(h.state()), Some([0, 1, 2, 1, 2, 2].to_vec()), "Tab on an item that can't go down changes nothing");
    assert_eq!(h.state().smart_art_item, Some(1), "the row keeps focus after a refused demote");
    // Focus "Build" (level 1 after the deeper "Sketches"): Tab demotes it and its sub-items,
    // and the next Tab (the row stayed focused) demotes them again; Shift+Tab promotes back.
    focus_row(&mut h, "Build");
    tab(&mut h, false);
    assert_eq!(levels(h.state()), Some([0, 1, 2, 2, 3, 3].to_vec()), "Tab demotes the focused item");
    tab(&mut h, false);
    assert_eq!(levels(h.state()), Some([0, 1, 2, 3, 4, 4].to_vec()), "the same row takes the next Tab");
    tab(&mut h, true);
    assert_eq!(levels(h.state()), Some([0, 1, 2, 2, 3, 3].to_vec()), "Shift+Tab promotes them back");
}

// ---------------------------------------------------------------- Custom Properties

/// Type into a dialog text field, replacing what is there (as a user would: click, select
/// all, type over).
fn set_text_field(h: &mut egui_kittest::Harness<'_, WordApp>, label: &str, text: &str) {
    h.get_by_role_and_label(egui::accesskit::Role::TextInput, label).click();
    h.run_steps(2);
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    h.key_press(egui::Key::Backspace);
    h.run_steps(1);
    h.get_by_role_and_label(egui::accesskit::Role::TextInput, label).type_text(text);
    h.run_steps(2);
}

/// Whether the dialog shows a notice: a bad-tone notice is an Alert node. The framework's one live Status node is
/// always in the tree (empty when nothing is announced), so it does not count unless it carries text.
fn notice_shown(h: &egui_kittest::Harness<'_, WordApp>) -> bool {
    h.query_all(egui_kittest::kittest::By::new().predicate(|n| {
        n.role() == egui::accesskit::Role::Alert || (n.role() == egui::accesskit::Role::Status && n.label().is_some_and(|l| !l.is_empty()))
    }))
    .next()
    .is_some()
}

/// A harness with File › Info › Advanced Properties… opened on `app`.
fn custom_properties(app: WordApp) -> egui_kittest::Harness<'static, WordApp> {
    let mut app = app;
    let _ = app.run("ui.backstage", json!({"value": true, "page": "info"}));
    let mut h = app_harness(app);
    h.run_steps(4);
    h.get_by_label("Advanced Properties…").click();
    h.run_steps(4);
    assert!(is_open(h.state(), "customProperties"), "opens from File › Info");
    h
}

/// #2982: File › Info's Advanced Properties… opens the Custom Properties dialog; it lists
/// the document's custom properties, and Add / Modify / Delete edit a working copy that OK
/// applies as one undoable `file.properties` step, Cancel discarding it.
#[test]
fn the_custom_properties_dialog_adds_edits_and_deletes_in_one_step() {
    let mut app = app_with("Report body");
    let _ = app.run("file.properties", json!({"custom": {"Status": "draft", "Owner": "Mira"}}));
    let mut h = custom_properties(app);
    assert!(h.query_by_label("Status = draft").is_some(), "the list shows the properties");
    // A row is selected, so the buttons act on it.
    assert!(!h.get_by_role_and_label(egui::accesskit::Role::Button, "Modify").accesskit_node().is_disabled());
    assert!(!h.get_by_role_and_label(egui::accesskit::Role::Button, "Delete").accesskit_node().is_disabled());
    // Add one through the form.
    set_text_field(&mut h, "Name:", "Reviewer");
    set_text_field(&mut h, "Value:", "Ada");
    press(&mut h, "Add");
    assert!(h.query_by_label("Reviewer = Ada").is_some(), "Add appends the typed property");
    // A duplicate name in another case replaces its value.
    set_text_field(&mut h, "Name:", "status");
    set_text_field(&mut h, "Value:", "final");
    press(&mut h, "Add");
    assert!(h.query_by_label("Status = final").is_some(), "the duplicate replaced the value");
    // Selecting a row fills the boxes; Modify changes its value.
    h.get_by_label("Reviewer = Ada").click();
    h.run_steps(2);
    assert_eq!(h.get_by_role_and_label(egui::accesskit::Role::TextInput, "Name:").value().as_deref(), Some("Reviewer"));
    assert_eq!(h.get_by_role_and_label(egui::accesskit::Role::TextInput, "Value:").value().as_deref(), Some("Ada"));
    set_text_field(&mut h, "Value:", "Ada L.");
    press(&mut h, "Modify");
    assert!(h.query_by_label("Reviewer = Ada L.").is_some(), "Modify keeps the edited value");
    // Delete another property, so the modified value is saved before that one goes.
    h.get_by_label("Owner = Mira").click();
    h.run_steps(2);
    press(&mut h, "Delete");
    assert!(h.query_by_label("Owner = Mira").is_none(), "Delete removes the selected property");
    // OK: one call, so one undo step, marking the document changed.
    let depth = h.state().session.undo_depth();
    h.state_mut().session.dirty = false;
    h.step();
    press(&mut h, "OK");
    h.run_steps(2);
    assert!(!is_open(h.state(), "customProperties"), "OK closes the dialog");
    let props: Vec<(String, String)> = h.state().session.doc.custom_props.iter().map(|p| (p.name.clone(), p.value.clone())).collect();
    assert_eq!(props, [("Status".to_string(), "final".to_string()), ("Reviewer".to_string(), "Ada L.".to_string())]);
    assert!(h.state().session.dirty, "the document is marked changed");
    assert_eq!(h.state().session.undo_depth(), depth + 1, "one undo step");
    // One undo brings the old values back.
    let _ = h.state_mut().run("edit.undo", json!({}));
    assert_eq!(h.state().session.doc.custom_prop("Status"), Some("draft"), "one undo step");
    assert_eq!(h.state().session.doc.custom_prop("Owner"), Some("Mira"));
    assert_eq!(h.state().session.doc.custom_prop("Reviewer"), None);
}

/// #2982: a rename that changes only the case of the name is still a rename. Modify and OK
/// must send the old spelling as a removal and the new one as a value, or the stored
/// spelling never changes.
#[test]
fn the_custom_properties_dialog_keeps_a_case_only_rename() {
    let mut app = app_with("Report body");
    let _ = app.run("file.properties", json!({"custom": {"Status": "draft"}}));
    let mut h = custom_properties(app);
    // Select the property and change only the case of its name, keeping the value.
    h.get_by_label("Status = draft").click();
    h.run_steps(2);
    set_text_field(&mut h, "Name:", "status");
    assert_eq!(h.get_by_role_and_label(egui::accesskit::Role::TextInput, "Value:").value().as_deref(), Some("draft"));
    press(&mut h, "Modify");
    assert!(h.query_by_label("status = draft").is_some(), "the list shows the new spelling");
    press(&mut h, "OK");
    h.run_steps(2);
    assert!(!is_open(h.state(), "customProperties"), "OK closes the dialog");
    let props: Vec<(String, String)> = h.state().session.doc.custom_props.iter().map(|p| (p.name.clone(), p.value.clone())).collect();
    assert_eq!(props, [("status".to_string(), "draft".to_string())], "the stored spelling follows the rename");
}

/// #4767: a dialog rename keeps the imported bookmark association through the command
/// boundary, Undo/Redo and a DOCX save, including a rename that changes only letter case.
#[test]
fn custom_property_rename_keeps_bookmark_link_through_docx() {
    for (name, linked, replacement) in [("Renamed", true, false), ("status", true, false), ("Taken", true, true), ("Taken", false, true)] {
        let mut app = app_with("Original linked content");
        app.session.run("select.all", &json!({})).unwrap();
        app.session.run("insert.bookmark", &json!({"name": "OriginalBookmark"})).unwrap();
        app.session.run("file.properties", &json!({"custom": {"Status": "draft"}})).unwrap();
        app.session.doc.custom_props[0].link_target = linked.then(|| "OriginalBookmark".into());
        if replacement {
            app.session.run("insert.bookmark", &json!({"name": "OtherBookmark"})).unwrap();
            app.session.doc.set_custom_prop("Taken", "draft");
            app.session.doc.custom_props[1].link_target = Some("OtherBookmark".into());
        }
        let original = app.session.doc.custom_props.clone();
        let mut h = custom_properties(app);
        set_text_field(&mut h, "Name:", name);
        press(&mut h, "Modify");
        press(&mut h, "OK");
        h.run_steps(2);
        let changed = h.state().session.doc.custom_props.clone();
        assert_eq!(changed[0].name, name);
        assert_eq!(changed.len(), 1);
        assert_eq!(changed[0].link_target.as_deref(), linked.then_some("OriginalBookmark"));
        let bytes = wordcraft_engine::io::save_bytes("linked.docx", &h.state().session.doc).unwrap();
        let reopened = wordcraft_engine::io::open_bytes("linked.docx", &bytes).unwrap();
        assert_eq!(reopened.custom_props, changed);
        h.state_mut().session.run("edit.undo", &json!({})).unwrap();
        assert_eq!(h.state().session.doc.custom_props, original);
        h.state_mut().session.run("edit.redo", &json!({})).unwrap();
        assert_eq!(h.state().session.doc.custom_props, changed);
    }
}

/// #2982: Cancel leaves the document as it was; empty names are refused with a message in
/// the dialog; the Name box stops at Word's limit; and the last deletion shows the empty
/// state with Modify and Delete disabled.
#[test]
fn the_custom_properties_dialog_cancel_changes_nothing_and_refuses_bad_names() {
    let mut app = app_with("Report body");
    let _ = app.run("file.properties", json!({"custom": {"Status": "draft"}}));
    let mut h = custom_properties(app);
    let depth = h.state().session.undo_depth();
    // Empty and blank names are refused, with the message shown, keeping the list as it was.
    assert!(!notice_shown(&h), "no message before a refusal");
    set_text_field(&mut h, "Name:", "");
    press(&mut h, "Add");
    assert!(notice_shown(&h), "an empty name shows the message");
    set_text_field(&mut h, "Name:", "   ");
    press(&mut h, "Add");
    assert!(notice_shown(&h), "a whitespace name shows the message");
    assert!(h.query_by_label("Status = draft").is_some(), "nothing was added");
    // The Name box caps typing at Word's limit.
    set_text_field(&mut h, "Name:", &"x".repeat(wordcraft_engine::cmd::file::MAX_CUSTOM_NAME + 20));
    let typed = h.get_by_role_and_label(egui::accesskit::Role::TextInput, "Name:").value().unwrap_or_default();
    assert_eq!(typed.chars().count(), wordcraft_engine::cmd::file::MAX_CUSTOM_NAME, "the Name box stops at the limit");
    // A valid entry, so Cancel has something to discard.
    set_text_field(&mut h, "Name:", "Reviewer");
    set_text_field(&mut h, "Value:", "Ada");
    press(&mut h, "Add");
    assert!(h.query_by_label("Reviewer = Ada").is_some());
    // Deleting every row shows the empty state and disables Modify and Delete.
    h.get_by_label("Reviewer = Ada").click();
    h.run_steps(2);
    press(&mut h, "Delete");
    h.get_by_label("Status = draft").click();
    h.run_steps(2);
    press(&mut h, "Delete");

    assert!(h.get_by_role_and_label(egui::accesskit::Role::Button, "Modify").accesskit_node().is_disabled());
    assert!(h.get_by_role_and_label(egui::accesskit::Role::Button, "Delete").accesskit_node().is_disabled());
    press(&mut h, "Cancel");
    h.run_steps(2);
    assert!(!is_open(h.state(), "customProperties"), "Cancel closes the dialog");
    let names: Vec<&str> = h.state().session.doc.custom_props.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(names, ["Status"], "the document is untouched");
    assert_eq!(h.state().session.undo_depth(), depth, "no step was recorded");
}

/// #2982: imported non-text properties (a number, Zotero's raw XML) stay as they are: Add
/// and Modify refuse to turn one into text, while Delete still removes it.
#[test]
fn the_custom_properties_dialog_leaves_imported_non_text_properties_alone() {
    let mut app = app_with("Report body");
    let _ = app.run("file.properties", json!({"custom": {"Status": "draft"}}));
    app.session.doc.custom_props.push(wordcraft_doc::CustomProp { name: "Count".into(), kind: "i4".into(), value: "7".into(), ..Default::default() });
    let mut h = custom_properties(app);
    assert!(h.query_by_label("Count = 7").is_some(), "the imported property is listed");
    // Add with its name is refused rather than replacing it with text.
    set_text_field(&mut h, "Name:", "count");
    set_text_field(&mut h, "Value:", "8");
    press(&mut h, "Add");
    assert!(notice_shown(&h), "Add refuses the non-text name");
    assert!(h.query_by_label("Count = 7").is_some(), "it keeps its value");
    // Modify of the non-text property itself is refused.
    h.get_by_label("Count = 7").click();
    h.run_steps(2);
    set_text_field(&mut h, "Value:", "8");
    press(&mut h, "Modify");
    assert!(notice_shown(&h), "Modify refuses the non-text property");
    assert!(h.query_by_label("Count = 7").is_some(), "its value is unchanged");
    // Renaming a text property onto a non-text one is refused too.
    h.get_by_label("Status = draft").click();
    h.run_steps(2);
    set_text_field(&mut h, "Name:", "Count");
    press(&mut h, "Modify");
    assert!(notice_shown(&h), "a rename onto it is refused");
    assert!(h.query_by_label("Status = draft").is_some(), "the text property keeps its name");
    // Delete still removes it outright.
    h.get_by_label("Count = 7").click();
    h.run_steps(2);
    press(&mut h, "Delete");
    assert!(h.query_by_label("Count = 7").is_none(), "Delete removes a non-text property");
    press(&mut h, "Cancel");
    h.run_steps(2);
    let kinds: Vec<(&str, &str)> = h.state().session.doc.custom_props.iter().map(|p| (p.name.as_str(), p.kind.as_str())).collect();
    assert_eq!(kinds, [("Status", "lpwstr"), ("Count", "i4")], "Cancel leaves the imported property as it was");
}

/// #6745: drawing Compare never checks the default folder; Browse does, and starts there. The
/// picked file lands in the row.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn compare_checks_the_default_folder_only_when_browsing() {
    use crate::file_dialogs::DEFAULT_FOLDER_CHECKS;

    let folder = std::path::absolute(std::env::temp_dir().join(format!("wordcraft-compare-default-folder-{}", std::process::id()))).unwrap();
    std::fs::create_dir_all(&folder).unwrap();
    let files = std::sync::Arc::new(craft::host::ScriptedFiles::held());
    let host =
        craft::host::Host::builder(craft::host::AppInfo { id: "wordcraft-test", name: "WordCraft", version: "0" }).files(files.clone()).build();
    let mut a = WordApp::new(Session::new(wordcraft_doc::Document::new()), crate::Services::default()).with_host(std::sync::Arc::new(host));
    a.session.prefs.default_file_location = Some(folder.to_string_lossy().into_owned());
    let mut h = app_harness(a);
    let frames = |h: &mut egui_kittest::Harness<'_, WordApp>, count: usize| (0..count).for_each(|_| crate::test_harness::frame(h));
    let checks = || DEFAULT_FOLDER_CHECKS.with(std::cell::Cell::get);
    frames(&mut h, 4);

    // Draw the dialog for several frames without browsing
    let before = checks();
    super::open(h.state_mut(), "compare", &json!({})).expect("compare opens");
    frames(&mut h, 6);
    assert_eq!(checks(), before, "drawing the dialog does not check the folder");
    assert!(files.requests().is_empty());

    // Browse next to Revised document checks the folder once and starts there
    h.query_all_by_role_and_label(egui::accesskit::Role::Button, "Browse…").last().expect("the revised row has Browse").click();
    frames(&mut h, 3);
    assert_eq!(checks(), before + 1, "Browse checks the folder once");
    let requests = files.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].default_directory.as_deref(), Some(folder.as_path()), "Browse starts in the default folder");

    // The picked file lands in the row
    files.answer(craft::host::Picked::Paths(vec![folder.join("revised.docx")]));
    frames(&mut h, 3);
    assert_eq!(fields_of(h.state(), "compare")["revised"], json!(folder.join("revised.docx").to_string_lossy()));
    let _ = std::fs::remove_dir_all(&folder);
}

// ---------------------------------------------------------------- modality and names

/// #3859: a dialog is modal, as in Word. While Font is open, typing (from the frame it opens),
/// Mod+O and a click on File reach nothing behind it, and the dialog itself still works. Find
/// and Replace is modeless: with it open, File still opens.
#[test]
fn modal_dialogs_block_the_window_behind_them() {
    // Every pick the app asks for is recorded, none answered.
    let files = std::sync::Arc::new(craft::host::ScriptedFiles::held());
    let host =
        craft::host::Host::builder(craft::host::AppInfo { id: "wordcraft-test", name: "WordCraft", version: "0" }).files(files.clone()).build();
    let a = WordApp::new(Session::new(wordcraft_doc::Document::new()), crate::Services::default()).with_host(std::sync::Arc::new(host));
    let mut h = app_harness(a);
    h.run_steps(6);
    // A new window's page takes the keyboard from the first click or command; here nothing has asked for it yet.
    let ctx = h.ctx.clone();
    h.state_mut().canvas.focus_page(&ctx);
    h.run_steps(2);
    h.event(egui::Event::Text("Kilns".into()));
    h.run_steps(2);
    assert_eq!(body_of(h.state()), "Kilns");

    super::open(h.state_mut(), "font", &json!({})).expect("font opens");
    // The dialog shows from the next pass and takes the input from then on; keys that arrive with the very frame that
    // opens it were read by the page beneath before it ran, as the framework documents (`DialogHost::open`).
    h.run_steps(2);
    h.event(egui::Event::Text("x".into()));
    h.event(egui::Event::Key { key: egui::Key::O, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::COMMAND });
    h.run_steps(2);
    assert_eq!(body_of(h.state()), "Kilns", "typing doesn't reach the document");
    assert!(files.requests().is_empty(), "Mod+O opens nothing");
    h.run_steps(2);
    h.get_by_label("File").click();
    h.run_steps(4);
    assert!(!h.state().ui.backstage, "File doesn't open");
    press(&mut h, "Cancel");
    assert!(!is_open(h.state(), "font"), "Cancel closes the dialog");
    h.event(egui::Event::Text("!".into()));
    h.run_steps(2);
    assert_eq!(body_of(h.state()), "Kilns!", "the document takes typing again");

    open_named(&mut h, "find", json!({}));
    h.get_by_label("File").click();
    h.run_steps(4);
    assert!(h.state().ui.backstage, "File opens beside Find");
}

/// Dismissing a dialog opened from a non-canvas command or control returns keyboard focus to the page (#7458).
#[test]
fn dismissing_a_dialog_from_non_canvas_control_returns_keyboard_focus_to_page() {
    let mut h = app_harness(WordApp::new(Session::new(wordcraft_doc::Document::new()), crate::Services::default()));
    h.run_steps(6);

    // 1. Move focus to a control outside the canvas (Navigation pane search box)
    h.state_mut().run("view.navigationPane", json!({"value": true})).unwrap();
    h.run_steps(3);
    h.get_by_role_and_label(egui::accesskit::Role::TextInput, "Search document").click();
    h.run_steps(2);
    assert!(h.get_by_role_and_label(egui::accesskit::Role::TextInput, "Search document").is_focused());
    assert!(!h.state().canvas.focused(&h.ctx), "canvas does not have focus");

    // Open a dialog via command while Navigation pane has focus
    h.state_mut().run("ui.dialog", json!({"name": "font"})).unwrap();
    h.run_steps(3);
    assert!(is_open(h.state(), "font"), "font dialog is open");

    // Dismiss with Escape
    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    assert!(!is_open(h.state(), "font"), "font dialog closed");

    // Canvas must have regained keyboard focus
    assert!(h.state().canvas.focused(&h.ctx), "the document canvas took keyboard focus back");
    h.event(egui::Event::Text("!".into()));
    h.run_steps(2);
    assert_eq!(body_of(h.state()), "!", "typing reached the document canvas");

    // 2. Focus Navigation pane search box again, open dialog, and dismiss via Cancel button
    h.get_by_role_and_label(egui::accesskit::Role::TextInput, "Search document").click();
    h.run_steps(2);
    assert!(h.get_by_role_and_label(egui::accesskit::Role::TextInput, "Search document").is_focused());
    assert!(!h.state().canvas.focused(&h.ctx), "canvas does not have focus");

    h.state_mut().run("ui.dialog", json!({"name": "font"})).unwrap();
    h.run_steps(3);
    assert!(is_open(h.state(), "font"), "font dialog is open");

    press(&mut h, "Cancel");
    h.run_steps(3);
    assert!(!is_open(h.state(), "font"), "font dialog closed");

    assert!(h.state().canvas.focused(&h.ctx), "the document canvas took keyboard focus back after Cancel");
    h.event(egui::Event::Text("?".into()));
    h.run_steps(2);
    assert_eq!(body_of(h.state()), "!?", "typing reached the document canvas after Cancel");
}

/// #4076: a modeless form must leave the page usable even after its list has taken the keyboard.
#[test]
fn a_page_click_beside_cross_reference_moves_the_caret_but_font_blocks_it() {
    use craft::ui::runtime::overlay::{OpenFilter, any_open};
    use egui::{Event, Key, PointerButton, accesskit::Role};

    let doc = wordcraft_doc::Document::from_text("Juniper\nBefore the bend");
    let mut app = WordApp::new(Session::new(doc), crate::Services::default());
    app.run("styles.apply", json!({"style": "Heading 1"})).unwrap();
    app.run("view.zoom", json!({"value": 150})).unwrap(); // Leave the text to the left of both forms.
    let mut h = crate::test_harness::builder().with_size(egui::vec2(1440.0, 900.0)).with_step_dt(0.1).build_eframe(|_| app);
    h.run_steps(6);

    let target = Pos::body(1, 2);
    let c = h.state_mut().session.layout().caret(&target).expect("caret in Before");
    let at = crate::canvas::page_to_screen(h.state_mut(), c.page, c.x, c.top + c.height / 2.0).unwrap();
    let click = |h: &mut egui_kittest::Harness<'_, WordApp>| {
        let button = |pressed| Event::PointerButton { pos: at, button: PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE };
        h.event(Event::PointerMoved(at));
        h.step();
        h.event(button(true));
        h.step();
        let origin = h.ctx.input(|i| i.pointer.press_origin()).expect("the press reached egui");
        assert_eq!(crate::canvas::pos_from_screen(h.state_mut(), origin).as_ref(), Some(&target), "same text under the press");
        let page_pressed = h.state().canvas.drag_selecting();
        h.event(button(false));
        h.run_steps(3);
        assert!(!h.ctx.input(|i| i.pointer.primary_down()), "the button was released");
        page_pressed
    };

    // Prove this click places a caret, then move away so a blocked click cannot pass.
    assert!(click(&mut h), "the unobstructed page took the press");
    let landed = h.state().session.sel.clone();
    assert!(landed.is_collapsed() && landed.focus == target);
    h.key_press(Key::ArrowRight);
    h.run_steps(3);
    let start = h.state().session.sel.clone();
    assert_ne!(start.focus, target);

    h.state_mut().run("format.fontDialog", json!({})).unwrap();
    h.run_steps(4);
    assert!(at.x < h.get_by_role_and_label(Role::Dialog, "Font").rect().left());
    assert!(any_open(&h.ctx, OpenFilter::Modal), "Font has a modal layer");
    assert!(!click(&mut h), "Font blocks the page press");
    assert_eq!(h.state().session.sel, start);
    assert!(is_open(h.state(), "font"));
    press(&mut h, "Cancel");
    assert!(!is_open(h.state(), "font"));

    h.state_mut().run("insert.crossReference", json!({})).unwrap();
    h.run_steps(4);
    h.get_by_role_and_label(Role::ListItem, "Juniper").click();
    h.run_steps(3);
    assert!(h.get_by_role_and_label(Role::ListItem, "Juniper").is_focused());
    assert!(!h.state().canvas.focused(&h.ctx));
    assert!(at.x < h.get_by_role_and_label(Role::Dialog, "Cross-reference").rect().left());
    assert_eq!(h.state().session.sel, start);
    let page_pressed = click(&mut h);
    assert!(is_open(h.state(), "crossReference"), "the form stays open beside the document");
    let host_modal = h.state().modal_open();
    let layer_modal = any_open(&h.ctx, OpenFilter::Modal);
    let row_focused = h.get_by_role_and_label(Role::ListItem, "Juniper").is_focused();
    let page_focused = h.state().canvas.focused(&h.ctx);
    assert_eq!(h.state().session.sel, landed, "modal: host={host_modal}, layer={layer_modal}; page press={page_pressed}; row focus={row_focused}");
    assert!(page_focused && !row_focused, "caret moved, but focus: row={row_focused}, page={page_focused}");

    assert!(!body_of(h.state()).contains('x'), "the text has no x yet");
    h.event(Event::Text("x".into()));
    h.run_steps(2);
    assert!(body_of(h.state()).contains('x'), "typing after the page click reaches the document");
    assert!(is_open(h.state(), "crossReference"), "the form is still open after typing");
}

/// Which dialogs leave the window working (#3859, Word for Mac 16.114.1): `shows_modal` and
/// `modal_open` agree with it for each.
#[test]
fn find_symbol_mark_entry_cross_reference_and_merge_fields_are_modeless() {
    let mut h = app_harness(app_with("Text"));
    h.run_steps(3);
    assert!(!h.state().dialog_host.shows_modal(), "nothing open");
    assert!(!h.state().modal_open());
    for (name, modal) in [
        ("find", false),
        ("replace", false),
        ("goto", false),
        ("symbol", false),
        ("crossReference", false),
        ("markEntry", false),
        ("insertMergeField", false),
        ("font", true),
        ("paragraph", true),
        ("pageSetup", true),
        ("wordCount", true),
        ("bookmark", true),
        ("insertTable", true),
        ("colors", true),
    ] {
        let opened = super::open(h.state_mut(), name, &json!({}));
        assert!(opened.is_some(), "{name} opens");
        h.run_steps(2);
        assert_eq!(h.state().dialog_host.shows_modal(), modal, "{name}");
        assert_eq!(h.state().modal_open(), modal, "{name}: modal_open");
        let ctx = h.ctx.clone();
        close_all(h.state_mut(), &ctx);
        h.run_steps(2);
        assert!(!h.state().dialog_host.shows_modal(), "{name}: closed");
    }
}

/// #3859: Escape in the fallback file chooser over a modal dialog (`templates`) cancels only the
/// chooser; the dialog under it, drawn first on `dialog_host`, stays open and regains the top
/// of the stack.
#[test]
fn escape_in_the_browser_leaves_the_dialog_under_it_open() {
    use std::sync::Arc;

    use craft::browse::places::{FakeDirectories, FolderCache};
    use craft::dialogs::ui::FileChooser;
    use craft::host::{ManualJobs, PickRequest, Wake};
    use craft::ui::dialog::DialogResult;

    let mut h = app_harness(app_with(""));
    h.run_steps(6);
    // A new window's page takes the keyboard from the first click or command; establish focus so
    // the later blocked-input check actually tests modal blocking.
    let ctx = h.ctx.clone();
    h.state_mut().canvas.focus_page(&ctx);
    h.run_steps(2);
    h.event(egui::Event::Text("a".into()));
    h.run_steps(2);
    assert_eq!(body_of(h.state()), "a", "the page takes typing while no modal is open");

    open_named(&mut h, "templates", json!({}));
    assert_eq!(open_keys(h.state()), ["templates"]);

    let jobs = Arc::new(ManualJobs::new());
    let folders = FolderCache::new(Arc::new(FakeDirectories::new().folder("/d/drafts").file("/d/House.dotx")), jobs.clone(), Wake::none());
    let req = PickRequest::open("template").directory("/d").fallback(true);
    h.state_mut().dialog_host.open(FileChooser::new(req, None, folders));
    for _ in 0..4 {
        jobs.run_all();
        h.step();
    }

    assert!(h.state().dialog_host.is_open::<FileChooser>(), "browser is open");
    let open = h.state().dialog_host.open_dialogs();
    assert_eq!(open.len(), 2, "browser is stacked over templates");
    let ids: Vec<_> = open.iter().map(|d| d.id).collect();
    assert_eq!(
        ids,
        [craft::ui::dialog::dialog_id("templates"), craft::ui::dialog::dialog_id("fileChooser")],
        "browser is stacked on top of templates"
    );
    let listed = open.into_iter().find_map(|d| d.fields.and_then(|f| f.get("listed").cloned()));
    assert_eq!(listed, Some(json!(true)), "the chooser finished listing its folder");

    h.key_press(egui::Key::Escape);
    h.run_steps(3);

    assert!(!h.state().dialog_host.is_open::<FileChooser>(), "Escape closes the browser");
    assert_eq!(h.state_mut().dialog_host.take::<FileChooser>(), Some(DialogResult::Cancel), "Escape cancels the browser");
    assert_eq!(open_keys(h.state()), ["templates"], "and leaves the dialog under it open");

    h.event(egui::Event::Text("x".into()));
    h.run_steps(2);
    assert_eq!(body_of(h.state()), "a", "the document behind templates stays blocked");
    assert!(is_open(h.state(), "templates"), "templates stays open");

    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    assert!(!is_open(h.state(), "templates"), "a second Escape closes templates once it is back on top");
    assert!(h.state().dialog_host.is_empty(), "all dialogs are closed");
}

/// Every dialog name the name table knows opens its dialog under the key the host reports, or
/// nothing where its condition isn't met; scripts and every command use this table (dg.A2).
#[test]
fn every_dialog_name_opens_its_dialog_or_none() {
    // PLAN: keys are assumed equal to the names, except the three Find tabs (one dialog) and
    // `restrictEditing`, which opens a pane.
    let always = [
        "bookmark",
        "macros",
        "commands",
        "icons",
        "goto",
        "newLabel",
        "mergeRecords",
        "pageSetup",
        "font",
        "paragraph",
        "wordCount",
        "insertTable",
        "symbol",
        "crossReference",
        "markEntry",
        "insertMergeField",
        "defineBullet",
        "customProperties",
        "recipientList",
        "newRecipientList",
        "columns",
        "enclose",
        "phonetic",
        "asianTypography",
        "paragraphSort",
        "tabs",
        "borders",
        "pageBorders",
        "shading",
        "defineList",
        "trackChangesOptions",
        "link",
        "pasteSpecial",
        "watermark",
        "renameDocument",
        "zoom",
        "noteOptions",
        "customizeKeyboard",
        "newStyle",
        "manageStyles",
        "templates",
        "about",
        "fontDownload",
        "compare",
    ];
    // PLAN: the keys of the names added above are assumed equal to the names, except the border tabs (one dialog).
    for name in always {
        let mut a = app_with("Some text\nMore text");
        // The hosted parameter dialogs open nothing before the window's context is known.
        a.ctx = Some(egui::Context::default());
        a.run("mailings.recipients", json!({"csv": "Name\nAda\nAlan"})).unwrap();
        let _ = a.run("select.all", json!({}));
        // The in-place title-bar search takes `commands` unless the screen hides it.
        a.session.view.focus_mode = name == "commands";
        let opened = super::open(&mut a, name, &json!({}));
        assert!(opened.is_some(), "{name} opens");
        let keys = open_keys(&a);
        let expect = match name {
            "goto" => "find",
            // The framework's About dialog keys itself `help.about` whichever tab it opens on.
            "about" | "contributors" | "models" | "languageData" => "help.about",
            "pageBorders" | "shading" => "borders",
            // Type a New List is the Recipient List dialog started on an empty list.
            "newRecipientList" => "recipientList",
            _ => name,
        };
        assert!(keys.iter().any(|k| k == expect), "{name}: open keys are {keys:?}");
    }
    for name in ["find", "replace"] {
        let mut a = app_with("x");
        assert!(super::open(&mut a, name, &json!({})).is_some(), "{name}");
        assert!(is_open(&a, "find"), "{name} opens the one Find and Replace dialog");
    }
    // Needs a selected chart: nothing opens without one.
    for name in ["changeChartType", "chartData", "chartTitle", "nonsense"] {
        let mut a = app_with("x");
        assert!(super::open(&mut a, name, &json!({})).is_none(), "{name}: no dialog");
        assert!(open_keys(&a).is_empty(), "{name}: nothing is open");
    }
    // Restrict Editing is a pane, not a dialog.
    let mut a = app_with("x");
    let _ = super::open(&mut a, "restrictEditing", &json!({}));
    assert!(a.restrict.open, "restrictEditing opens its pane");
    assert!(open_keys(&a).is_empty());
}

// ---------------------------------------------------------------- Zoom

/// The Zoom dialog opens on the view's zoom in percent: the view keeps 1.0 for 100%, which the dialog showed as 1.
#[test]
fn zoom_opens_on_the_view_percent() {
    let mut a = app_with("x");
    a.session.view.zoom = 1.0;
    let id = super::open(&mut a, "zoom", &json!({})).expect("zoom opens");
    let shown = a.dialog_host.get_by_id::<super::dialogs_view::ZoomDialog>(id).map(super::dialogs_view::ZoomDialog::percent);
    assert_eq!(shown, Some(100.0));
}

/// A fit button in the Zoom dialog's body closes it and fits the view, as the old dialog's row of buttons did.
#[test]
fn zoom_fit_button_fits_the_view() {
    let mut a = app_with("x");
    a.ctx = Some(egui::Context::default());
    let _ = super::open(&mut a, "zoom", &json!({}));
    let mut h = app_harness(a);
    h.run_steps(2);
    h.get_by_label("Many pages").click();
    h.run_steps(3);
    assert!(!is_open(h.state(), "zoom"), "the fit button closes the dialog");
    assert_eq!(h.state().session.view.fit, "multiplePages");
}

/// Word Count shows a plain table, each label with its count to its right on its line, over Close and Cancel.
#[test]
fn word_count_shows_label_and_count_on_a_line_over_close_and_cancel() {
    let mut h = app_harness(app_with("Kilns and wheels"));
    h.run_steps(2);
    super::open(h.state_mut(), "wordCount", &json!({})).expect("word count opens");
    h.run_steps(4);
    // "Kilns and wheels": 16 characters with spaces.
    let label = h.get_by_label("Characters (with spaces)").rect();
    let count = h.get_by_label("16").rect();
    assert!((label.center().y - count.center().y).abs() < 1.0 && label.max.x < count.min.x, "the count stands right of its label");
    let button = egui::accesskit::Role::Button;
    // The title bar's × carries the name Close too; the footer's is the lower of the two.
    let closes: Vec<_> = h.query_all_by_role_and_label(button, "Close").filter(|n| !n.accesskit_node().is_hidden()).collect();
    assert!(!closes.is_empty(), "a Close button");
    h.get_by_role_and_label(button, "Cancel").click();
    h.run_steps(3);
    assert!(!is_open(h.state(), "wordCount"), "Cancel closes Word Count");
}

/// Reopening Word Count preserves the "Count words in text boxes and notes" setting.
#[test]
fn word_count_keeps_include_text_boxes_setting_across_reopens() {
    use egui::accesskit::{Role, Toggled};
    let mut app = app_with("one two three ");
    let _ = app.run("insert.textBox", json!({"text": "four five six seven"}));
    let mut h = app_harness(app);
    h.run_steps(2);

    let box_label = "Count words in text boxes and notes";
    let box_toggled = |h: &egui_kittest::Harness<'_, WordApp>| h.get_by_role_and_label(Role::CheckBox, box_label).accesskit_node().toggled();
    let word_count_is = |h: &egui_kittest::Harness<'_, WordApp>, expected: &str| {
        let words_rect = h.get_by_label("Words").rect();
        h.query_all_by_label(expected).any(|n| (n.rect().center().y - words_rect.center().y).abs() < 1.0)
    };

    super::open(h.state_mut(), "wordCount", &json!({})).expect("word count opens");
    h.run_steps(3);
    assert_eq!(box_toggled(&h), Some(Toggled::True));
    assert!(word_count_is(&h, "7"), "counts text boxes on first open");

    h.get_by_role_and_label(Role::CheckBox, box_label).click();
    h.run_steps(3);
    assert_eq!(box_toggled(&h), Some(Toggled::False));
    assert!(!h.state().session.prefs.count_notes);
    assert!(word_count_is(&h, "3"), "excludes text boxes after unticking");

    h.get_by_role_and_label(Role::Button, "Cancel").click();
    h.run_steps(3);
    assert!(!is_open(h.state(), "wordCount"));
    assert!(!h.state().session.prefs.count_notes);

    super::open(h.state_mut(), "wordCount", &json!({})).expect("word count reopens");
    h.run_steps(3);
    assert!(!h.state().session.prefs.count_notes, "reopening must not turn count_notes back on");
    assert_eq!(box_toggled(&h), Some(Toggled::False), "checkbox stays unticked across reopens");
    assert!(word_count_is(&h, "3"), "reopened count still excludes text boxes");
}

/// #8139: while Word Count is open, automation changes to `includeTextBoxes` stay in effect
/// and update the dialog instead of being overwritten by the dialog's own checkbox copy.
#[test]
fn word_count_dialog_follows_automation_and_user_toggles() {
    use egui::accesskit::{Role, Toggled};
    let mut app = app_with("one two three ");
    let _ = app.run("insert.textBox", json!({"text": "four five six seven"}));
    let mut h = app_harness(app);
    h.run_steps(2);

    let box_label = "Count words in text boxes and notes";
    let box_toggled = |h: &egui_kittest::Harness<'_, WordApp>| h.get_by_role_and_label(Role::CheckBox, box_label).accesskit_node().toggled();
    let word_count_is = |h: &egui_kittest::Harness<'_, WordApp>, expected: &str| {
        let words_rect = h.get_by_label("Words").rect();
        h.query_all_by_label(expected).any(|n| (n.rect().center().y - words_rect.center().y).abs() < 1.0)
    };

    super::open(h.state_mut(), "wordCount", &json!({})).expect("word count opens");
    h.run_steps(3);
    assert!(h.state().session.prefs.count_notes);
    assert_eq!(box_toggled(&h), Some(Toggled::True));
    assert!(word_count_is(&h, "7"));

    h.state_mut().run("review.wordCount", json!({"includeTextBoxes": false})).unwrap();
    h.run_steps(3);
    assert!(!h.state().session.prefs.count_notes, "open dialog must not overwrite automation change");
    assert_eq!(box_toggled(&h), Some(Toggled::False), "checkbox clears to reflect automation change");
    assert!(word_count_is(&h, "3"), "count updates to exclude text boxes");

    h.get_by_role_and_label(Role::CheckBox, box_label).click();
    h.run_steps(3);
    assert!(h.state().session.prefs.count_notes, "user toggle updates preference");
    assert_eq!(box_toggled(&h), Some(Toggled::True));
    assert!(word_count_is(&h, "7"), "count updates to include text boxes");
}

/// #1885: the close control is at the title bar's right end; a click in the close box
/// closes the dialog; one just under the title bar leaves it open; a drag that starts on the box
/// doesn't move the dialog.
#[test]
fn the_title_bar_close_box_is_the_whole_corner() {
    use egui::accesskit::Role;
    fn press(h: &mut egui_kittest::Harness<'_, WordApp>, from: egui::Pos2, to: egui::Pos2) {
        let button =
            |pos, pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE };
        h.event(egui::Event::PointerMoved(from));
        h.step();
        h.event(button(from, true));
        h.step();
        if to != from {
            h.event(egui::Event::PointerMoved(to));
            h.step();
        }
        h.event(button(to, false));
        for _ in 0..4 {
            h.step();
        }
    }
    let mut app = app_with("Some text");
    super::open(&mut app, "wordCount", &json!({})).expect("word count opens");
    let mut h = app_harness(app);
    h.run_steps(4);
    assert!(is_open(h.state(), "wordCount"), "dialog is open");
    let before = h.get_by_role_and_label(Role::Dialog, "Word Count").rect();
    let closes: Vec<_> = h.query_all_by_role_and_label(Role::Button, "Close").filter(|n| !n.accesskit_node().is_hidden()).collect();
    let close_box = closes.into_iter().min_by(|a, b| a.rect().min.y.total_cmp(&b.rect().min.y)).expect("title bar close");
    let bx = close_box.rect();
    assert!((bx.top() - before.top()).abs() <= 10.0, "box {bx:?} is in the title bar area of {before:?}");
    assert!(
        bx.right() <= before.right() && before.right() - bx.right() <= 10.0 && bx.left() > before.center().x,
        "close button sits at the right: {bx:?} in {before:?}"
    );
    let under = egui::pos2(bx.center().x, bx.bottom() + 4.0);
    press(&mut h, under, under);
    assert!(is_open(h.state(), "wordCount"), "a click under the title bar keeps the dialog");
    let at = bx.center();
    press(&mut h, at, at + egui::vec2(-150.0, 90.0));
    assert!(is_open(h.state(), "wordCount"), "a drag from the box isn't a click");
    let after = h.get_by_role_and_label(Role::Dialog, "Word Count").rect();
    assert!((after.min - before.min).length() <= 1.0, "the box isn't a drag handle: {before:?} -> {after:?}");
    press(&mut h, at, at);
    assert!(!is_open(h.state(), "wordCount"), "a click in the box closes the dialog");
}

// ---------------------------------------------------------------- Font layout

/// The Font dialog stands as the old one did: the Effects check boxes two to a line (Bold beside Italic, Underline
/// beside Strikethrough), and Kerning for fonts' size on the check box's line with "Points and above" after it.
#[test]
fn font_dialog_effects_stand_two_to_a_line_and_kerning_on_one() {
    let mut h = app_harness(app_with("Kilns"));
    h.run_steps(2);
    super::open(h.state_mut(), "font", &json!({})).expect("font opens");
    h.run_steps(4);
    let rect = |h: &egui_kittest::Harness<'_, WordApp>, role: egui::accesskit::Role, label: &str| h.get_by_role_and_label(role, label).rect();
    let check = egui::accesskit::Role::CheckBox;
    let same_line = |a: egui::Rect, b: egui::Rect| (a.center().y - b.center().y).abs() < 1.0 && a.max.x <= b.min.x;
    assert!(same_line(rect(&h, check, "Bold"), rect(&h, check, "Italic")), "Italic stands beside Bold");
    assert!(same_line(rect(&h, check, "Strikethrough"), rect(&h, check, "Double strikethrough")), "Double strikethrough stands beside Strikethrough");
    let kern = rect(&h, check, "Kerning for fonts:");
    // The size field and the text after it share the name; the field comes first.
    let size = h.query_all_by_label("Points and above").map(|node| node.rect()).min_by(|a, b| a.min.x.total_cmp(&b.min.x)).expect("the kerning size");
    assert!((kern.center().y - size.center().y).abs() < 4.0 && kern.max.x <= size.min.x, "the kerning size is on the check box's line");
}

/// #5057: keep the accessibility contract when dialogs move onto the framework.
#[test]
fn dialogs_their_tabs_and_colour_fields_say_what_they_are() {
    use egui::accesskit::Role;
    let mut app = app_with("Lanterns");
    // The framework palette lists the document theme; use a known colour rather than its default.
    app.session.doc.settings.theme_colors = vec![wordcraft_doc::Rgb(0xC0, 0, 0)];
    let mut h = app_harness(app);
    open_named(&mut h, "paragraph", json!({}));
    assert!(h.query_by_role_and_label(Role::Dialog, "Paragraph").is_some(), "Paragraph is a dialog");
    assert!(h.query_by_role_and_label(Role::Window, "Paragraph").is_none(), "not only a window");
    assert_eq!(h.get_by_role_and_label(Role::Tab, "Indents and Spacing").accesskit_node().is_selected(), Some(true));
    assert_eq!(h.get_by_role_and_label(Role::Tab, "Line and Page Breaks").accesskit_node().is_selected(), Some(false));
    assert!(h.query_by_role_and_label(Role::Button, "Indents and Spacing").is_none(), "not a button");
    let ctx = h.ctx.clone();
    close_all(h.state_mut(), &ctx);
    h.run_steps(2);
    open_named(&mut h, "font", json!({}));
    // The framework's split field has a face and a menu arrow; the latter opens the palette.
    h.query_all_by_role_and_label(Role::Button, "Font color: Automatic").last().expect("named colour field").click();
    h.run_steps(3);
    assert!(h.query_by_label("#C00000").is_some(), "the swatches say their colour");
    h.get_by_label("#C00000").click();
    h.run_steps(3);
    assert!(h.query_all_by_role_and_label(Role::Button, "Font color: #C00000").next().is_some(), "the field says the colour picked");
}

/// #5057: every caller retains its translated label and selected colour.
#[test]
fn colour_fields_say_their_label_and_colour_in_the_interface_language() {
    use egui::accesskit::Role;
    let mut app = app_with("Lanterns");
    // The framework palette lists the document theme; use a known colour rather than its default.
    app.session.doc.settings.theme_colors = vec![wordcraft_doc::Rgb(0xC0, 0, 0)];
    let mut h = app_harness(app);
    for (dialog, names) in [("font", vec!["Font color: Automatic"]), ("borders", vec!["Color: Automatic"]), ("shading", vec!["Fill No Color"])] {
        let ctx = h.ctx.clone();
        close_all(h.state_mut(), &ctx);
        h.run_steps(2);
        open_named(&mut h, dialog, json!({}));
        for name in names {
            assert!(h.query_all_by_role_and_label(Role::Button, name).next().is_some(), "{dialog}: {name}");
        }
    }
    h.query_all_by_role_and_label(Role::Button, "Fill No Color").last().expect("shading colour field").click();
    h.run_steps(3);
    h.get_by_label("#C00000").click();
    h.run_steps(3);
    assert!(h.query_all_by_role_and_label(Role::Button, "Fill #C00000").next().is_some());
    let ctx = h.ctx.clone();
    close_all(h.state_mut(), &ctx);
    h.state_mut().run("insert.table", json!({"rows": 2, "cols": 2})).unwrap();
    open_named(&mut h, "newTableStyle", json!({}));
    for name in ["Font color: No Color", "Fill color: No Color"] {
        assert!(h.query_all_by_role_and_label(Role::Button, name).next().is_some(), "newTableStyle: {name}");
    }

    // Draw the shared app field directly: the app frame selects its configured language.
    crate::i18n::apply_language(crate::i18n::fixture_lang(
        "x-fixture",
        "\tFont color:\tFont-color-FX:\n\tAutomatic\tAutomatic-FX\n\tFill\tFill-FX\n\tNo Color\tNo-Color-FX\n",
    ));
    let mut h = crate::test_harness::builder().with_size(egui::vec2(600.0, 300.0)).build_ui_state(
        |ui, values: &mut [String; 2]| {
            use crate::colors::{AutoFace, ColorFieldEmpty, Palette, color_field};
            use craft::ui::runtime::env::Label;
            ui.push_id("font", |ui| {
                let empty = ColorFieldEmpty::Automatic {
                    label: Label::from(tl!("Automatic")),
                    value: "auto",
                    face: AutoFace::One(craft::theme::Srgba::rgb(0.0, 0.0, 0.0)),
                };
                color_field(ui, &Label::from(tl!("Font color:")), &mut values[0], &empty, &Palette::default());
            });
            ui.push_id("fill", |ui| {
                color_field(ui, &Label::from(tl!("Fill")), &mut values[1], &ColorFieldEmpty::NoColor, &Palette::default());
            });
        },
        ["auto".to_string(), String::new()],
    );
    h.run_steps(3);
    let found: Vec<_> = ["Font-color-FX: Automatic-FX", "Fill-FX No-Color-FX"]
        .into_iter()
        .map(|name| (name, h.query_all_by_role_and_label(Role::Button, name).next().is_some()))
        .collect();
    crate::i18n::apply_language(crate::i18n::Lang::EN);
    for (name, present) in found {
        assert!(present, "the translated field is {name}");
    }
}

/// #7446: the SmartArt picker renders compact layout tiles capped at three rows (PICKER_HEIGHT = 304),
/// instead of expanding each thumbnail to default card dimensions (~132×132 pt) and overflowing.
#[test]
fn smartart_layout_cells_keep_productions_size() {
    use egui::accesskit::Role;

    let mut h = app_harness(app_with("Text"));
    open_named(&mut h, "insertSmartArt", json!({}));
    crate::test_harness::frames(&mut h, 4);
    let cell = h.get_by_role_and_label(Role::ListItem, "Basic List").rect();
    assert!(cell.width() <= 80.0 && cell.height() <= 102.0, "a layout cell is 75×93, got {:?}", cell.size());
    let grid = h.get_by_role_and_label(Role::ListBox, "Layouts").rect();
    assert!(grid.height() <= 304.0, "the picker is three 96 pt rows, got {:?}", grid.size());
}

/// #7456: the Insert Chart dialog renders compact chart type tiles in its 3-column gallery,
/// instead of expanding each thumbnail to default card dimensions (~132×104 pt) and ballooning the grid.
#[test]
fn insert_chart_tiles_render_within_compact_bounds() {
    use egui::accesskit::Role;

    let mut h = app_harness(app_with("Text"));
    open_named(&mut h, "insertChart", json!({}));
    crate::test_harness::frames(&mut h, 4);
    let cell = h.get_by_role_and_label(Role::ListItem, "Clustered Column").rect();
    assert!(cell.width() <= 90.0 && cell.height() <= 92.0, "chart tile should be compact (~85×87 pt), got {:?}", cell.size());
    let grid = h.get_by_role_and_label(Role::ListBox, "Chart types").rect();
    assert!(grid.width() <= 380.0, "3-column chart types grid should not exceed comfortable dialog proportions (~360 pt), got {:?}", grid.size());
}

/// The shake starts and ends where the dialog is and swings at most 6 points either way (#3859, #4076, #7321).
#[test]
fn the_shake_comes_back_to_rest() {
    assert_eq!(chrome::shake_offset(0.0), 0.0);
    assert!(chrome::shake_offset(1.0).abs() < 1e-4);
    assert!((0..=100).map(|i| chrome::shake_offset(i as f32 / 100.0).abs()).all(|x| x <= 6.0));
    assert!((0..=100).any(|i| chrome::shake_offset(i as f32 / 100.0).abs() > 3.0), "it does move");
}

/// #7321: clicking beside the Save Changes modal dialog nudges it (or flashes its edge under reduced motion),
/// repeat clicks mid-nudge leave the animation running without restarting, and closing clears the nudge state.
#[test]
fn unsaved_changes_dialog_shakes_on_outside_click_and_clears_on_close() {
    for animations in ["on", "off"] {
        let mut app = WordApp::new(Session::new(wordcraft_doc::Document::new()), crate::Services::default());
        app.run("text.insert", json!({"text": "Unsaved"})).unwrap();
        app.run("ui.animations", json!({"value": animations})).unwrap();
        let mut h = crate::test_harness::builder().with_size(egui::vec2(1440.0, 900.0)).with_step_dt(1.0 / 60.0).build_eframe(|_| app);
        h.run_steps(6);

        // Attempt window close while dirty. Prompt opens peacefully without shaking.
        h.input_mut().viewports.entry(egui::ViewportId::ROOT).or_default().events.push(egui::ViewportEvent::Close);
        h.run_steps(6);

        let prompt_id = h.state().closing.as_ref().and_then(|c| c.prompt).expect("Save Changes prompt is open");
        let key = chrome::nudge_id(&h.ctx, prompt_id);
        let started = |h: &egui_kittest::Harness<'_, WordApp>| h.ctx.data(|d| d.get_temp::<f64>(key));

        assert_eq!(started(&h), None, "{animations:?}: prompt opens peacefully without shaking");

        let rect = craft::ui::runtime::overlay::top(&h.ctx)
            .and_then(|id| craft::ui::runtime::overlay::entry(&h.ctx, id))
            .map(|e| e.rect)
            .or_else(|| h.ctx.memory(|m| m.top_modal_layer().and_then(|l| m.area_rect(l.id))))
            .expect("dialog rect exists");

        let look = |h: &egui_kittest::Harness<'_, WordApp>| {
            let shapes = &h.output().shapes;
            let mut flat = Vec::new();
            fn walk<'a>(s: &'a egui::Shape, out: &mut Vec<&'a egui::Shape>) {
                match s {
                    egui::Shape::Vec(children) => {
                        for c in children {
                            walk(c, out);
                        }
                    }
                    other => out.push(other),
                }
            }
            for c in shapes {
                walk(&c.shape, &mut flat);
            }
            let save_x = flat.iter().find_map(|s| match s {
                egui::Shape::Text(t) if t.galley.text() == "Save" || t.galley.text() == "Don't Save" || t.galley.text() == "Cancel" => Some(t.pos.x),
                _ => None,
            });
            let border_flashes = flat
                .iter()
                .filter(|s| {
                    matches!(
                        s,
                        egui::Shape::Rect(r)
                            if r.stroke.width > 0.0
                                && r.fill == egui::Color32::TRANSPARENT
                                && r.rect.expand(4.0).contains_rect(rect)
                                && rect.expand(8.0).contains_rect(r.rect)
                    )
                })
                .count();
            (save_x, border_flashes)
        };

        let rest_pos = look(&h).0;
        let baseline_flashes = look(&h).1;

        // Clicking beside the dialog triggers the nudge
        let beside = egui::pos2(rect.min.x - 20.0, rect.min.y - 20.0);
        assert!(!rect.contains(beside));

        h.event(egui::Event::PointerMoved(beside));
        h.event(egui::Event::PointerButton { pos: beside, button: egui::PointerButton::Primary, pressed: true, modifiers: egui::Modifiers::NONE });
        h.step();
        h.event(egui::Event::PointerButton { pos: beside, button: egui::PointerButton::Primary, pressed: false, modifiers: egui::Modifiers::NONE });
        h.step();

        let first = started(&h).expect("clicking outside nudges the dialog");
        let mut looks = vec![look(&h)];

        // Repeat outside click while it runs does not restart it
        h.event(egui::Event::PointerMoved(beside));
        h.event(egui::Event::PointerButton { pos: beside, button: egui::PointerButton::Primary, pressed: true, modifiers: egui::Modifiers::NONE });
        h.step();
        h.event(egui::Event::PointerButton { pos: beside, button: egui::PointerButton::Primary, pressed: false, modifiers: egui::Modifiers::NONE });
        h.step();
        assert_eq!(started(&h), Some(first), "{animations:?}: repeat click does not reset start time mid-nudge");

        for _ in 0..6 {
            h.step();
            looks.push(look(&h));
        }

        if animations == "on" {
            assert!(looks.iter().any(|l| l.0 != rest_pos), "it shakes horizontally under full animations");
        } else {
            assert!(looks.iter().any(|l| l.1 > baseline_flashes), "it flashes accent border under reduced motion");
            assert!(looks.iter().all(|l| l.0 == rest_pos), "it does not translate horizontally under reduced motion");
        }

        // Run until shake completes
        h.run_steps(30);
        let final_look = look(&h);
        assert_eq!(final_look.0, rest_pos, "it comes back to rest");
        assert_eq!(final_look.1, baseline_flashes, "border flash ends at rest");

        // Cancel closes the dialog and forgets nudge
        h.state_mut().run("ui.saveChanges", json!({"answer": "cancel"})).unwrap();
        h.step();
        assert_eq!(started(&h), None, "{animations:?}: closing the dialog clears nudge state");
    }
}

/// #7321: ordinary click inside a dialog with a popup open does not shake it;
/// clicking outside the dialog shakes it; closing clears nudge so reopening within 0.4s opens still.
#[test]
fn modal_dialog_with_open_popup_does_not_shake_on_inside_click_but_shakes_on_outside_click() {
    let app = WordApp::new(Session::new(wordcraft_doc::Document::new()), crate::Services::default());
    let mut h = crate::test_harness::builder().with_size(egui::vec2(1440.0, 900.0)).with_step_dt(1.0 / 60.0).build_eframe(|_| app);
    h.run_steps(6);
    let id = super::open(h.state_mut(), "font", &json!({})).expect("font dialog opens");
    h.run_steps(4);

    // Open a dropdown popup inside the Font dialog
    let buttons: Vec<_> =
        h.query_all_by_role_and_label(egui::accesskit::Role::Button, "Font color: Automatic").filter(|n| !n.accesskit_node().is_hidden()).collect();
    assert!(!buttons.is_empty(), "Font color button exists");
    buttons.last().unwrap().click();
    h.run_steps(3);

    // Verify a popup is open on top of the overlay stack
    let top = craft::ui::runtime::overlay::top(&h.ctx).expect("top overlay entry exists");
    let top_entry = craft::ui::runtime::overlay::entry(&h.ctx, top).expect("top entry exists");
    assert_eq!(top_entry.rank, craft::ui::runtime::overlay::Rank::Popup, "top entry is popup");

    // Resolve the target modal dialog's own overlay entry by traversing parents
    let mut cur = top_entry.clone();
    while let Some(parent) = cur.parent.and_then(|p| craft::ui::runtime::overlay::entry(&h.ctx, p)) {
        if cur.rank.is_modal() {
            break;
        }
        cur = parent;
    }
    assert!(cur.rank.is_modal(), "found modal dialog overlay entry");
    let modal_rect = cur.rect;
    let popup_rect = top_entry.rect;

    // A click inside the modal dialog (on body padding, outside the popup) must NOT nudge
    let inside_point = egui::pos2(modal_rect.min.x + 40.0, modal_rect.min.y + 40.0);
    assert!(modal_rect.contains(inside_point), "point is inside dialog");
    assert!(!popup_rect.contains(inside_point), "point is outside popup");

    h.event(egui::Event::PointerMoved(inside_point));
    h.event(egui::Event::PointerButton { pos: inside_point, button: egui::PointerButton::Primary, pressed: true, modifiers: egui::Modifiers::NONE });
    h.step();
    h.event(egui::Event::PointerButton { pos: inside_point, button: egui::PointerButton::Primary, pressed: false, modifiers: egui::Modifiers::NONE });
    h.step();

    let key = chrome::nudge_id(&h.ctx, id);
    assert!(h.ctx.data(|d| d.get_temp::<f64>(key)).is_none(), "click inside dialog with popup open does not nudge");
    assert!(h.state().dialog_host.get_dyn(id).is_some(), "dialog remains open after inside click");
    // The click is outside the menu, so it closes the menu (and nothing else); open it again for the next click.
    let top_rank = |ctx: &egui::Context| {
        craft::ui::runtime::overlay::top(ctx).and_then(|top| craft::ui::runtime::overlay::entry(ctx, top)).map(|entry| entry.rank)
    };
    assert_ne!(top_rank(&h.ctx), Some(craft::ui::runtime::overlay::Rank::Popup), "a click on the dialog closes its open menu");
    let buttons: Vec<_> =
        h.query_all_by_role_and_label(egui::accesskit::Role::Button, "Font color: Automatic").filter(|n| !n.accesskit_node().is_hidden()).collect();
    buttons.last().expect("Font color button exists").click();
    h.run_steps(3);
    assert_eq!(top_rank(&h.ctx), Some(craft::ui::runtime::overlay::Rank::Popup), "the menu opens again");

    // A click inside the popup itself (or an extension of the popup) must also NOT nudge
    let popup_point = popup_rect.center();
    h.event(egui::Event::PointerMoved(popup_point));
    h.event(egui::Event::PointerButton { pos: popup_point, button: egui::PointerButton::Primary, pressed: true, modifiers: egui::Modifiers::NONE });
    h.step();
    h.event(egui::Event::PointerButton { pos: popup_point, button: egui::PointerButton::Primary, pressed: false, modifiers: egui::Modifiers::NONE });
    h.step();
    assert!(h.ctx.data(|d| d.get_temp::<f64>(key)).is_none(), "click inside popup does not nudge");

    // Dismiss the open dropdown popup
    h.event(egui::Event::Key { key: egui::Key::Escape, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::NONE });
    h.step();
    h.event(egui::Event::Key { key: egui::Key::Escape, physical_key: None, pressed: false, repeat: false, modifiers: egui::Modifiers::NONE });
    h.step();

    // A click outside the modal dialog (even completed within a single frame) MUST nudge it
    let beside_point = egui::pos2(modal_rect.min.x - 20.0, modal_rect.min.y - 20.0);
    assert!(!modal_rect.contains(beside_point), "point is outside dialog");

    h.event(egui::Event::PointerMoved(beside_point));
    h.event(egui::Event::PointerButton { pos: beside_point, button: egui::PointerButton::Primary, pressed: true, modifiers: egui::Modifiers::NONE });
    h.event(egui::Event::PointerButton { pos: beside_point, button: egui::PointerButton::Primary, pressed: false, modifiers: egui::Modifiers::NONE });
    h.step();

    assert!(h.ctx.data(|d| d.get_temp::<f64>(key)).is_some(), "click outside dialog nudges it");

    let serial1 = h.state().dialog_host.open_serial(id).expect("dialog has open serial");

    // Closing the dialog clears the nudge
    let ctx = h.ctx.clone();
    h.state_mut().dialog_host.cancel_by_id(&ctx, id);
    h.run_steps(3);
    assert!(h.ctx.data(|d| d.get_temp::<f64>(key)).is_none(), "closing dialog clears nudge");

    // Reopening the dialog gets a new open serial and starts still
    let id2 = super::open(h.state_mut(), "font", &json!({})).expect("font dialog reopens");
    let serial2 = h.state().dialog_host.open_serial(id2).expect("reopened dialog has open serial");
    assert_ne!(serial1, serial2, "successive opens have distinct open serials");
    h.run_steps(2);
    let key2 = chrome::nudge_id(&h.ctx, id2);
    assert!(h.ctx.data(|d| d.get_temp::<f64>(key2)).is_none(), "reopened dialog starts still");
}

/// #7976: a text box, number box, drop-down or radio group has an accessible name but draws no caption of its own;
/// the dialog must draw one beside or above it, or the field reads as a bare box.
#[test]
fn bare_fields_and_groups_draw_their_captions() {
    use egui::accesskit::Role;
    for (dialog, captions) in [
        ("envelopes", &["Delivery address", "Return address", "Envelope size"][..]),
        ("dropCap", &["Position", "Lines to drop"][..]),
        ("mergeRecords", &["To:"][..]),
        ("printRecords", &["To:"][..]),
    ] {
        let mut h = app_harness(app_with("Lanterns"));
        h.state_mut().run("ui.dialog", json!({"name": dialog})).unwrap();
        h.run_steps(6);
        for caption in captions {
            let drawn = h.query_all(egui_kittest::kittest::By::new().role(Role::Label).label_contains(caption)).count();
            assert!(drawn > 0, "{dialog} draws no caption \"{caption}\"");
        }
    }
}

/// #7976: a caption is drawn once. A group inside a titled section, or a box after a radio that says the same
/// words, must not repeat them as a second caption.
#[test]
fn captions_are_not_drawn_twice() {
    use egui::accesskit::Role;
    for (dialog, caption) in
        [("trackChangesOptions", "Balloons"), ("trackChangesOptions", "Comments"), ("pageNumbers", "Start at"), ("tableSort", "My list has")]
    {
        let mut app = app_with("Lanterns");
        if dialog == "tableSort" {
            app.run("insert.table", json!({"rows": 3, "cols": 3})).unwrap();
        }
        let mut h = app_harness(app);
        h.state_mut().run("ui.dialog", json!({"name": dialog})).unwrap();
        h.run_steps(6);
        let drawn = h.query_all(egui_kittest::kittest::By::new().role(Role::Label).label_contains(caption)).count();
        assert!(drawn <= 1, "{dialog} draws \"{caption}\" {drawn} times");
    }
}

/// #7977: a preview picture is drawn at a sample size, not at the icon side it takes by default.
#[test]
fn dialog_previews_are_drawn_larger_than_a_control() {
    use egui::accesskit::Role;
    for dialog in ["enclose", "defineBullet"] {
        let mut h = app_harness(app_with("Lanterns"));
        h.state_mut().run("ui.dialog", json!({"name": dialog})).unwrap();
        h.run_steps(6);
        let preview = h.get_by_role_and_label(Role::Image, "Preview").rect();
        let button = h.get_by_role_and_label(Role::Button, "Cancel").rect();
        assert!(
            preview.height() > 2.0 * button.height(),
            "{dialog}: the preview is {}pt high beside a {}pt button",
            preview.height(),
            button.height()
        );
    }
}
/// #7977: Borders and Shading draws its edge preview at sample size, not as a thumbnail.
#[test]
fn borders_preview_is_larger_than_a_thumbnail() {
    use egui::accesskit::Role;
    let mut h = app_harness(app_with("Lanterns"));
    h.state_mut().run("ui.dialog", json!({"name": "borders"})).unwrap();
    h.run_steps(6);
    let preview = h.get_by_role_and_label(Role::Group, "Preview").rect();
    let button = h.get_by_role_and_label(Role::Button, "Cancel").rect();
    assert!(preview.height() > 2.0 * button.height(), "the preview is {}pt high beside a {}pt button", preview.height(), button.height());
}

/// #7982: Custom Properties' hint wraps inside the dialog instead of running under the Cancel button.
#[test]
fn custom_properties_hint_does_not_run_under_the_buttons() {
    use egui::accesskit::Role;
    let mut h = app_harness(app_with("Lanterns"));
    h.state_mut().run("ui.dialog", json!({"name": "customProperties"})).unwrap();
    h.run_steps(6);
    let hint = h.get_by_label_contains("Text properties only").rect();
    let cancel = h.get_by_role_and_label(Role::Button, "Cancel").rect();
    let value = h.get_by_role_and_label(Role::TextInput, "Value:").rect();
    assert!(!hint.intersects(cancel) && !value.intersects(cancel), "the hint {hint:?} or Value {value:?} overlaps Cancel {cancel:?}");
}

/// #7970: Cell Margins shows the table's points in the interface unit (0.19 cm, not 5.4 cm), and OK without
/// an edit leaves the table's margins as they were.
#[test]
fn cell_margins_dialog_shows_points_in_the_interface_unit_and_ok_changes_nothing() {
    let mut app = app_with("");
    let _ = app.run("insert.table", json!({"rows": 1, "cols": 1}));
    app.session.prefs.units = Some(wordcraft_geom::Unit::Centimeters);
    let mut h = app_harness(app);
    h.run_steps(2);
    let (tp, _, _) = h.state().session.sel.focus.path.cell().unwrap();
    let margins =
        |h: &egui_kittest::Harness<'_, WordApp>| h.state().session.doc.table(h.state().session.sel.focus.story, &tp).unwrap().props.cell_margins;
    let before = margins(&h);
    let _ = h.state_mut().run("ui.dialog", json!({"name": "tableCellMargins"}));
    h.run_steps(3);
    let left = h.get_by_role_and_label(egui::accesskit::Role::SpinButton, "Left").value().unwrap_or_default();
    let shown: f64 = left.trim_end_matches(|c: char| !c.is_ascii_digit()).replace(',', ".").parse().unwrap_or(f64::NAN);
    assert!(shown < 1.0, "5.4 pt is about 0.19 cm, not the point count: {left:?}");
    let id = id_of(h.state(), "tableCellMargins");
    let ctx = h.ctx.clone();
    let _ = h.state_mut().dialog_host.confirm_by_id(&ctx, id);
    h.run_steps(4);
    assert_eq!(margins(&h), before, "OK without an edit writes no margins");
}

/// #7970: a width typed into Cell Margins in the interface unit reaches the table in points (1 cm is about 28 pt).
#[test]
fn cell_margins_dialog_converts_a_typed_length_back_to_points() {
    let mut app = app_with("");
    let _ = app.run("insert.table", json!({"rows": 1, "cols": 1}));
    app.session.prefs.units = Some(wordcraft_geom::Unit::Centimeters);
    let mut h = app_harness(app);
    h.run_steps(2);
    let (tp, _, _) = h.state().session.sel.focus.path.cell().unwrap();
    let _ = h.state_mut().run("ui.dialog", json!({"name": "tableCellMargins"}));
    h.run_steps(3);
    h.get_by_role_and_label(egui::accesskit::Role::SpinButton, "Left").click();
    h.run_steps(3);
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    h.event(egui::Event::Paste("1".into()));
    h.run_steps(3);
    h.key_press(egui::Key::Tab);
    h.run_steps(3);
    let id = id_of(h.state(), "tableCellMargins");
    let ctx = h.ctx.clone();
    let _ = h.state_mut().dialog_host.confirm_by_id(&ctx, id);
    h.run_steps(4);
    let left = h.state().session.doc.table(h.state().session.sel.focus.story, &tp).unwrap().props.cell_margins.map(|m| m[1]);
    assert!(left.is_some_and(|l| (l - 28.35).abs() < 0.5), "1 cm is about 28.35 pt: {left:?}");
}

/// #7980: the Organizer shows this document's styles and the other file's side by side, with Copy, Delete and
/// Rename between them and the template chooser under the list it controls.
#[test]
fn organizer_shows_both_lists_and_its_buttons() {
    use egui::accesskit::Role;
    let mut h = app_harness(app_with(""));
    h.run_steps(2);
    let _ = h.state_mut().run("ui.dialog", json!({"name": "organizer"}));
    h.run_steps(4);
    let rect = |h: &egui_kittest::Harness<'_, WordApp>, role, name: &str| h.get_by_role_and_label(role, name).rect();
    let mine = rect(&h, Role::List, "Document");
    let other = rect(&h, Role::List, "Template");
    assert!(mine.is_positive() && other.is_positive() && mine.right() <= other.left(), "the lists stand side by side: {mine:?} {other:?}");
    // Each list is wider than the button column between them, empty (no other file) or not.
    let rename = rect(&h, Role::Button, "Rename…");
    assert!(mine.width() > rename.width() && other.width() > rename.width(), "the lists are wider than the buttons: {mine:?} {other:?} {rename:?}");
    // The ribbon has its own Copy: the one that counts stands between the lists.
    for name in ["Copy", "Delete", "Rename…"] {
        let between = h
            .query_all(egui_kittest::kittest::By::new().role(Role::Button).label(name))
            .any(|b| b.rect().left() >= mine.right() - 1.0 && b.rect().right() <= other.left() + 1.0);
        assert!(between, "{name} stands between the lists {mine:?} {other:?}");
    }
    let heading = rect(&h, Role::Label, "Template");
    let path = rect(&h, Role::TextInput, "Template");
    let browse = rect(&h, Role::Button, "Browse…");
    assert!(heading.bottom() <= other.top(), "the empty template pane has a visible heading");
    assert!(path.left() >= other.left() - 1.0 && path.top() >= other.bottom(), "the path is below the template list: {path:?} {other:?}");
    assert!(
        browse.left() >= path.right() && browse.center().y >= path.top() && browse.center().y <= path.bottom(),
        "Browse sits beside the template path: {browse:?} {path:?}"
    );
}

/// Part of #7980: the Organizer's two lists have a visible frame, as before the port; without it an empty list is a
/// blank patch.
#[test]
fn the_organizer_lists_are_framed() {
    use egui::accesskit::Role;
    fn rects<'a>(shape: &'a egui::Shape, out: &mut Vec<&'a egui::epaint::RectShape>) {
        match shape {
            egui::Shape::Vec(inner) => inner.iter().for_each(|s| rects(s, out)),
            egui::Shape::Rect(r) => out.push(r),
            _ => {}
        }
    }
    let mut h = app_harness(app_with(""));
    h.run_steps(2);
    let _ = h.state_mut().run("ui.dialog", json!({"name": "organizer"}));
    h.run_steps(4);
    let mut seen = Vec::new();
    h.output().shapes.iter().for_each(|c| rects(&c.shape, &mut seen));
    for label in ["Document", "Template"] {
        let list = h.get_by_role_and_label(Role::List, label).rect();
        assert!(
            seen.iter().any(|r| r.stroke.width > 0.0
                && r.stroke.color.a() > 0
                && r.rect.contains_rect(list.shrink(2.0))
                && list.expand(2.0).contains_rect(r.rect)),
            "the list {label:?} {list:?} has a border"
        );
    }
}

/// Part of #7981 and #7980: the lists of Customize Ribbon and its Quick Access Toolbar page have a visible
/// frame, as before the port; without it an empty list is a blank patch.
#[test]
fn the_ribbon_customizer_lists_are_framed() {
    use egui::accesskit::Role;
    fn rects<'a>(shape: &'a egui::Shape, out: &mut Vec<&'a egui::epaint::RectShape>) {
        match shape {
            egui::Shape::Vec(inner) => inner.iter().for_each(|s| rects(s, out)),
            egui::Shape::Rect(r) => out.push(r),
            _ => {}
        }
    }
    fn assert_framed(h: &egui_kittest::Harness<'_, WordApp>, label: &str) {
        let list = h.get_by_role_and_label(Role::List, label).rect();
        let mut seen = Vec::new();
        h.output().shapes.iter().for_each(|c| rects(&c.shape, &mut seen));
        assert!(
            seen.iter().any(|r| r.stroke.width > 0.0
                && r.stroke.color.a() > 0
                && r.rect.contains_rect(list.shrink(2.0))
                && list.expand(2.0).contains_rect(r.rect)),
            "the list {label:?} {list:?} has a border"
        );
    }
    let mut h = app_harness(app_with(""));
    open_named(&mut h, "customizeRibbon", json!({}));
    assert_framed(&h, "Categories:");
    assert_framed(&h, "Commands:");
    assert_framed(&h, "Ribbon tabs");
    h.get_by_role_and_label(Role::Tab, "Quick Access Toolbar").click();
    h.run_steps(3);
    assert_framed(&h, "Quick Access Toolbar");
}

// ---------------------------------------------------------------- Manage Styles

/// Manage Styles opens on the paragraph style at the caret when no explicit `style` parameter is given,
/// and honors an explicit `params["style"]` when provided.
#[test]
fn manage_styles_opens_on_caret_style() {
    let mut app = app_with("Title line\nBody line");
    app.run("para.style", json!({"style": "Heading2"})).unwrap();
    let list = wordcraft_engine::cmd::para::manage_list(&app.session, false);
    let first_id = list.as_array().and_then(|a| a.first()).and_then(|v| v.get("id")).and_then(Json::as_str).unwrap_or_default();
    assert_ne!(first_id, "Heading2", "Heading2 must not be the first style so the test checks caret selection");

    let mut h = app_harness(app);
    h.run_steps(2);
    let _ = h.state_mut().run("styles.manage", json!({}));
    h.run_steps(3);
    assert!(is_open(h.state(), "manageStyles"), "styles.manage opens Manage Styles");
    assert_eq!(fields_of(h.state(), "manageStyles")["selected"], "Heading2", "Manage Styles starts on the caret's style");
    assert!(!h.get_by_label("New Style…").accesskit_node().is_disabled());
    assert!(
        h.query_all(egui_kittest::kittest::By::new()).any(|n| n.accesskit_node().label().is_some_and(|l| l.contains("Based on: Normal"))),
        "the dialog body renders the selected Heading 2 style's description"
    );
    let manage_id = id_of(h.state(), "manageStyles");
    cancel(&mut h, manage_id);

    open_named(&mut h, "manageStyles", json!({"style": "Heading1"}));
    assert_eq!(fields_of(h.state(), "manageStyles")["selected"], "Heading1", "explicit style param still overrides caret style");
}

/// #5833: Modify Style rejects a tab it does not draw and keeps the previous selection.
#[test]
fn modify_style_rejects_unsupported_tab() {
    let mut h = app_harness(app_with("Body text."));
    crate::test_harness::frames(&mut h, 2);
    let try_tab = |h: &mut egui_kittest::Harness<'_, WordApp>, id: DialogId, tab: Json| {
        let ctx = h.ctx.clone();
        h.state_mut().dialog_host.set_json_field(&ctx, id, "tab", tab)
    };

    let id = open_named(&mut h, "modifyStyle", json!({"style": "FootnoteText"}));
    assert!(try_tab(&mut h, id, json!(1)).is_ok());
    assert_eq!(fields_of(h.state(), "modifyStyle")["tab"], json!(1));
    for bad in [json!(2), json!(255), json!(-1), json!("1")] {
        assert!(try_tab(&mut h, id, bad.clone()).is_err(), "{bad} is refused");
        assert_eq!(fields_of(h.state(), "modifyStyle")["tab"], json!(1), "a refused tab keeps Paragraph selected");
    }
    let ctx = h.ctx.clone();
    close_all(h.state_mut(), &ctx);
    h.run_steps(2);

    let id = open_named(&mut h, "modifyStyle", json!({"style": "FootnoteReference"}));
    assert!(try_tab(&mut h, id, json!(1)).is_err(), "a character style has no Paragraph tab");
    assert_eq!(fields_of(h.state(), "modifyStyle")["tab"], json!(0), "the Font tab stays selected");
    assert!(try_tab(&mut h, id, json!(0)).is_ok());
}

/// #5833: a style aligned `distribute` shows the translated `Distributed` label rather than raw `"distribute"`.
#[test]
fn modify_style_displays_distributed_alignment_label() {
    use craft::ui::contract::Entry;

    let dist_entries = super::style_forms::alignment_entries("distribute");
    let dist_entry = dist_entries.iter().find(|e| e.value().map(String::as_str) == Some("distribute")).expect("distribute entry present");
    assert_eq!(dist_entry, &Entry::new("distribute".to_string(), super::styles::label(tl!("Distributed"))));

    let left_entries = super::style_forms::alignment_entries("left");
    assert!(left_entries.iter().all(|e| e.value().map(String::as_str) != Some("distribute")));
}

/// #5833: Modify Style offers paragraph formatting (alignment, indents, first line, line spacing)
/// on its Paragraph tab, allowing footnotes and styles to have indents without manually formatting
/// each footnote paragraph.
#[test]
fn modify_style_configures_paragraph_options_and_indents() {
    use egui::accesskit::Role;

    let mut app = app_with("Body text.");
    let fn_res = app.run("references.footnote", json!({"text": "Footnote body."})).unwrap();
    let fn_story = wordcraft_doc::StoryRef::Part(fn_res["id"].as_u64().unwrap() as u32);

    // Initially, FootnoteText has no first-line or left indent.
    let rp0 = app.session.doc.styles.resolve_para(&wordcraft_doc::ParaProps { style: Some("FootnoteText".into()), ..Default::default() });
    assert_eq!(rp0.indent_first, 0.0);
    assert_eq!(rp0.indent_left, 0.0);

    let mut h = app_harness(app);
    crate::test_harness::frames(&mut h, 2);

    // Opening Modify Style for a character style has isChar true and hides the Paragraph tab.
    open_named(&mut h, "modifyStyle", json!({"style": "FootnoteReference"}));
    assert_eq!(fields_of(h.state(), "modifyStyle")["isChar"], json!(true), "FootnoteReference is a character style");
    assert!(h.query_by_role_and_label(Role::Tab, "Paragraph").is_none());
    let ctx = h.ctx.clone();
    close_all(h.state_mut(), &ctx);
    h.run_steps(2);

    // Open Modify Style for FootnoteText and switch to the Paragraph tab.
    open_named(&mut h, "modifyStyle", json!({"style": "FootnoteText"}));
    assert_eq!(fields_of(h.state(), "modifyStyle")["isChar"], json!(false), "FootnoteText is a paragraph style");
    assert_eq!(fields_of(h.state(), "modifyStyle")["tab"], json!(0));

    h.get_by_role_and_label(Role::Tab, "Paragraph").click();
    crate::test_harness::frames(&mut h, 2);
    assert_eq!(fields_of(h.state(), "modifyStyle")["tab"], json!(1));

    set_field(&mut h, "modifyStyle", "first", json!(36.0));
    set_field(&mut h, "modifyStyle", "left", json!(18.0));
    set_field(&mut h, "modifyStyle", "align", json!("center"));
    press(&mut h, "OK");
    assert!(!is_open(h.state(), "modifyStyle"));

    // Style itself now resolves with updated first-line indent, left indent, and center alignment.
    let rp1 = h.state().session.doc.styles.resolve_para(&wordcraft_doc::ParaProps { style: Some("FootnoteText".into()), ..Default::default() });
    assert_eq!(rp1.indent_first, 36.0);
    assert_eq!(rp1.indent_left, 18.0);
    assert_eq!(rp1.align, wordcraft_doc::Align::Center);

    // Footnote paragraph in footnote story automatically inherits these style properties.
    let foot_para = h.state().session.doc.para(fn_story, &wordcraft_doc::Path::top(0)).unwrap();
    let foot_rp = h.state().session.doc.styles.resolve_para(&foot_para.props);
    assert_eq!(foot_rp.indent_first, 36.0);
    assert_eq!(foot_rp.indent_left, 18.0);
    assert_eq!(foot_rp.align, wordcraft_doc::Align::Center);
}

/// #5833: right-to-left styles round-trip unchanged on OK without swapping visual left/right coordinates,
/// and visual edits convert back to logical values on save.
#[test]
fn modify_style_rtl_round_trips_unchanged() {
    let mut app = app_with("نص عربي");
    app.run("styles.create", json!({"name": "RtlStyle", "basedOn": "Normal"})).unwrap();
    app.run(
        "styles.modify",
        json!({
            "style": "RtlStyle",
            "para": {
                "bidi": true,
                "indentLeft": 18.0,
                "indentRight": 36.0,
                "align": "left",
            },
        }),
    )
    .unwrap();

    let st_orig = app.session.doc.styles.get("RtlStyle").unwrap();
    assert_eq!(st_orig.para.bidi, Some(true));
    assert_eq!(st_orig.para.indent_left, Some(18.0));
    assert_eq!(st_orig.para.indent_right, Some(36.0));
    assert_eq!(st_orig.para.align, Some(wordcraft_doc::Align::Left));

    // Open Modify Style. In RTL, visual indents and alignment are displayed flipped:
    // visual Left = logical indent_right (36.0), visual Right = logical indent_left (18.0).
    // visual align = Align::Left.visual(true) = Align::Right ("right").
    let mut h = app_harness(app);
    crate::test_harness::frames(&mut h, 2);
    open_named(&mut h, "modifyStyle", json!({"style": "RtlStyle"}));
    let fields = fields_of(h.state(), "modifyStyle");
    assert_eq!(fields["bidi"], json!(true));
    assert!((fields["left"].as_f64().unwrap() - 36.0).abs() < 0.001);
    assert!((fields["right"].as_f64().unwrap() - 18.0).abs() < 0.001);
    assert_eq!(fields["align"], json!("right"));

    // Press OK with no edits.
    press(&mut h, "OK");
    assert!(!is_open(h.state(), "modifyStyle"));

    // Verify RTL style round-tripped unchanged: left and right indents and alignment did not swap.
    let st_after = h.state().session.doc.styles.get("RtlStyle").unwrap();
    assert_eq!(st_after.para.indent_left, Some(18.0));
    assert_eq!(st_after.para.indent_right, Some(36.0));
    assert_eq!(st_after.para.align, Some(wordcraft_doc::Align::Left));

    // Edit visual alignment in RTL dialog to visual "left" (which is logical "right").
    open_named(&mut h, "modifyStyle", json!({"style": "RtlStyle"}));
    set_field(&mut h, "modifyStyle", "align", json!("left"));
    press(&mut h, "OK");
    assert!(!is_open(h.state(), "modifyStyle"));

    let st_align_edit = h.state().session.doc.styles.get("RtlStyle").unwrap();
    assert_eq!(st_align_edit.para.align, Some(wordcraft_doc::Align::Right));
}

/// #5833: if `bidi` changes while Modify Style is open, visual indents and alignment convert
/// using the current direction rather than the stale opening direction.
#[test]
fn modify_style_uses_current_direction_when_bidi_changes_while_open() {
    let mut app = app_with("Hello");
    app.run("styles.create", json!({"name": "FlipDir", "basedOn": "Normal"})).unwrap();
    let mut h = app_harness(app);
    crate::test_harness::frames(&mut h, 2);

    open_named(&mut h, "modifyStyle", json!({"style": "FlipDir"}));
    assert_eq!(fields_of(h.state(), "modifyStyle")["bidi"], json!(false));

    // Agent switches the style to RTL while Modify Style is open.
    h.state_mut().run("styles.modify", json!({"style": "FlipDir", "para": {"bidi": true}})).unwrap();
    set_field(&mut h, "modifyStyle", "left", json!(30.0));
    set_field(&mut h, "modifyStyle", "align", json!("right"));
    press(&mut h, "OK");
    assert!(!is_open(h.state(), "modifyStyle"));

    let st = h.state().session.doc.styles.get("FlipDir").unwrap();
    assert_eq!(st.para.bidi, Some(true), "agent direction change is preserved");
    assert_eq!(st.para.indent_right, Some(30.0), "visual Left in RTL maps to logical indentRight");
    assert_eq!(st.para.indent_left, None, "logical indentLeft is untouched");
    assert_eq!(st.para.align, Some(wordcraft_doc::Align::Left), "visual right in RTL maps to logical Left");
}

/// #5833: character-unit indents on a paragraph style survive a font-only edit without
/// being cleared by cancel_char_indents.
#[test]
fn modify_style_character_indents_survive_font_only_edit() {
    let mut app = app_with("Sample document.");
    app.run("styles.create", json!({"name": "CharIndentStyle", "basedOn": "Normal"})).unwrap();
    app.run(
        "styles.modify",
        json!({
            "style": "CharIndentStyle",
            "para": {
                "indentFirstChars": 2.0,
                "indentLeftChars": 1.5,
            },
        }),
    )
    .unwrap();

    let st_orig = app.session.doc.styles.get("CharIndentStyle").unwrap();
    assert_eq!(st_orig.para.indent_first_chars, Some(2.0));
    assert_eq!(st_orig.para.indent_left_chars, Some(1.5));

    // Open Modify Style and edit only font size on the Font tab.
    let mut h = app_harness(app);
    crate::test_harness::frames(&mut h, 2);
    open_named(&mut h, "modifyStyle", json!({"style": "CharIndentStyle"}));
    set_field(&mut h, "modifyStyle", "size", json!(16.0));
    press(&mut h, "OK");
    assert!(!is_open(h.state(), "modifyStyle"));

    let st_after = h.state().session.doc.styles.get("CharIndentStyle").unwrap();
    assert_eq!(st_after.chr.size, Some(16.0));
    assert_eq!(st_after.para.indent_first_chars, Some(2.0), "indent_first_chars must survive font edit");
    assert_eq!(st_after.para.indent_left_chars, Some(1.5), "indent_left_chars must survive font edit");

    // Supplying both indentLeft and indentLeftChars preserves the explicit character-unit indent.
    h.state_mut()
        .run(
            "styles.modify",
            json!({
                "style": "CharIndentStyle",
                "para": {
                    "indentLeft": 24.0,
                    "indentLeftChars": 1.5,
                },
            }),
        )
        .unwrap();
    let st_both = h.state().session.doc.styles.get("CharIndentStyle").unwrap();
    assert_eq!(st_both.para.indent_left, Some(24.0));
    assert_eq!(st_both.para.indent_left_chars, Some(1.5), "explicit indentLeftChars must not be zeroed");

    // Editing only Left in Modify Style cancels indent_left_chars while leaving untouched indent_first_chars.
    open_named(&mut h, "modifyStyle", json!({"style": "CharIndentStyle"}));
    set_field(&mut h, "modifyStyle", "left", json!(30.0));
    press(&mut h, "OK");
    assert!(!is_open(h.state(), "modifyStyle"));

    let st_left_edit = h.state().session.doc.styles.get("CharIndentStyle").unwrap();
    assert_eq!(st_left_edit.para.indent_left, Some(30.0));
    assert_eq!(st_left_edit.para.indent_left_chars, Some(0.0), "editing Left must cancel indent_left_chars");
    assert_eq!(st_left_edit.para.indent_first_chars, Some(2.0), "untouched indent_first_chars must stay");
}

/// #10913: spacing in lines (`spaceBeforeLines` / `spaceAfterLines`) on a paragraph style survives
/// Modify Style OK when Before/After are untouched (including under a line grid, after opening the
/// Paragraph tab, and when inherited from a base style), while editing only Before cancels
/// `space_before_lines` without disturbing untouched `space_after_lines`.
#[test]
fn modify_style_spacing_in_lines_survives_untouched_edits() {
    use egui::accesskit::Role;
    use wordcraft_doc::section::{DocGrid, DocGridType};
    use wordcraft_doc::{Block, Path};

    let mut app = app_with("First\nSecond\nThird");
    app.session.doc.last_section.doc_grid = Some(DocGrid { kind: DocGridType::Lines, line_pitch: 18.0, char_space: 0 });
    app.run("styles.create", json!({"name": "LineSpaceStyle", "basedOn": "Normal"})).unwrap();
    app.run(
        "styles.modify",
        json!({
            "style": "LineSpaceStyle",
            "para": {
                "spaceBeforeLines": 1.0,
                "spaceAfterLines": 0.5,
            },
        }),
    )
    .unwrap();
    app.run("styles.create", json!({"name": "DerivedLineSpace", "basedOn": "LineSpaceStyle"})).unwrap();

    for block in app.session.doc.body.iter_mut() {
        if let Block::Para(p) = std::sync::Arc::make_mut(block) {
            p.props.style = Some("Normal".into());
            p.props.space_before = Some(0.0);
            p.props.space_after = Some(0.0);
            p.props.line_spacing = Some(wordcraft_doc::props::LineSpacing::Multiple(1.0));
        }
    }
    if let Some(Block::Para(p)) = app.session.doc.body.get_mut(1).map(std::sync::Arc::make_mut) {
        p.props.style = Some("LineSpaceStyle".into());
        p.props.space_before = None;
        p.props.space_after = None;
    }

    let st_init = app.session.doc.styles.get("LineSpaceStyle").unwrap();
    assert_eq!((st_init.para.space_before, st_init.para.space_after), (None, None));
    assert_eq!((st_init.para.space_before_lines, st_init.para.space_after_lines), (Some(1.0), Some(0.5)));

    let para_gaps = |a: &mut WordApp| -> (f32, f32) {
        let layout = a.session.layout();
        let y = |block: usize| {
            layout.pages[0]
                .items
                .iter()
                .find_map(|it| match it {
                    wordcraft_layout::Placed::Lines { path, y, .. } if *path == Path::top(block) => Some(*y),
                    _ => None,
                })
                .expect("paragraph placed on page 0")
        };
        (y(1) - y(0), y(2) - y(1))
    };

    let mut h = app_harness(app);
    crate::test_harness::frames(&mut h, 2);
    let (initial_before_gap, initial_after_gap) = para_gaps(h.state_mut());

    // Font-only edit on Modify Style must leave spacing in lines intact (1 line stays 18 pt on the grid, not 12 pt).
    open_named(&mut h, "modifyStyle", json!({"style": "LineSpaceStyle"}));
    set_field(&mut h, "modifyStyle", "bold", json!(true));
    press(&mut h, "OK");
    assert!(!is_open(h.state(), "modifyStyle"));

    let st_bold = h.state().session.doc.styles.get("LineSpaceStyle").unwrap();
    assert_eq!(st_bold.chr.bold, Some(true));
    assert_eq!(st_bold.para.space_before_lines, Some(1.0), "space_before_lines must survive font edit");
    assert_eq!(st_bold.para.space_after_lines, Some(0.5), "space_after_lines must survive font edit");
    assert_eq!(st_bold.para.space_before, None, "untouched space_before must not be written");
    assert_eq!(st_bold.para.space_after, None, "untouched space_after must not be written");
    let (before_after_bold, after_after_bold) = para_gaps(h.state_mut());
    assert!(
        (before_after_bold - initial_before_gap).abs() < 0.01 && (after_after_bold - initial_after_gap).abs() < 0.01,
        "line-grid spacing must stay unchanged after font-only edit"
    );

    // Visiting the Paragraph tab and editing alignment without touching Before/After keeps spacing in lines.
    open_named(&mut h, "modifyStyle", json!({"style": "LineSpaceStyle"}));
    h.get_by_role_and_label(Role::Tab, "Paragraph").click();
    crate::test_harness::frames(&mut h, 2);
    set_field(&mut h, "modifyStyle", "align", json!("center"));
    press(&mut h, "OK");
    assert!(!is_open(h.state(), "modifyStyle"));

    let st_align = h.state().session.doc.styles.get("LineSpaceStyle").unwrap();
    assert_eq!(st_align.para.align, Some(Align::Center));
    assert_eq!(st_align.para.space_before_lines, Some(1.0), "space_before_lines must survive Paragraph tab align edit");
    assert_eq!(st_align.para.space_after_lines, Some(0.5), "space_after_lines must survive Paragraph tab align edit");
    let (before_after_align, after_after_align) = para_gaps(h.state_mut());
    assert!(
        (before_after_align - initial_before_gap).abs() < 0.01 && (after_after_align - initial_after_gap).abs() < 0.01,
        "line-grid spacing must stay unchanged after align edit"
    );

    // Editing a derived style's font keeps inherited spacing in lines unset rather than writing 0 lines.
    open_named(&mut h, "modifyStyle", json!({"style": "DerivedLineSpace"}));
    set_field(&mut h, "modifyStyle", "italic", json!(true));
    press(&mut h, "OK");
    assert!(!is_open(h.state(), "modifyStyle"));

    let st_derived = h.state().session.doc.styles.get("DerivedLineSpace").unwrap();
    assert_eq!(st_derived.chr.italic, Some(true));
    assert_eq!(st_derived.para.space_before_lines, None, "derived style must keep inheriting space_before_lines");
    assert_eq!(st_derived.para.space_after_lines, None, "derived style must keep inheriting space_after_lines");

    // Editing only Before cancels space_before_lines while leaving untouched space_after_lines intact.
    open_named(&mut h, "modifyStyle", json!({"style": "LineSpaceStyle"}));
    set_field(&mut h, "modifyStyle", "before", json!(6.0));
    press(&mut h, "OK");
    assert!(!is_open(h.state(), "modifyStyle"));

    let st_before_edit = h.state().session.doc.styles.get("LineSpaceStyle").unwrap();
    assert_eq!(st_before_edit.para.space_before, Some(6.0));
    assert_eq!(st_before_edit.para.space_before_lines, Some(0.0), "editing Before must cancel space_before_lines");
    assert_eq!(st_before_edit.para.space_after_lines, Some(0.5), "untouched space_after_lines must stay");
    let (before_after_edit, after_after_edit) = para_gaps(h.state_mut());
    assert!(
        ((initial_before_gap - before_after_edit) - 12.0).abs() < 0.01,
        "changing 1 line (18 pt on grid) to 6 pt must reduce before gap by 12 pt (was {initial_before_gap}, now {before_after_edit})"
    );
    assert!(
        (after_after_edit - initial_after_gap).abs() < 0.01,
        "untouched space_after_lines must keep its 9 pt grid spacing (was {initial_after_gap}, now {after_after_edit})"
    );
}

/// #10913: fractional spacing in lines (e.g. 0.33 lines = 3.96 pt at 12 pt/line) does not drift when
/// the Paragraph tab renders and focuses Before/After without editing them.
#[test]
fn modify_style_fractional_spacing_in_lines_survives_paragraph_tab_focus() {
    use egui::accesskit::Role;

    let mut app = app_with("Sample.");
    app.run("styles.create", json!({"name": "FracLineSpace", "basedOn": "Normal"})).unwrap();
    app.run(
        "styles.modify",
        json!({
            "style": "FracLineSpace",
            "para": {
                "spaceBeforeLines": 0.33,
                "spaceAfterLines": 0.17,
            },
        }),
    )
    .unwrap();

    let mut h = app_harness(app);
    crate::test_harness::frames(&mut h, 2);
    open_named(&mut h, "modifyStyle", json!({"style": "FracLineSpace"}));
    h.get_by_role_and_label(Role::Tab, "Paragraph").click();
    crate::test_harness::frames(&mut h, 2);
    // Focus Before and move focus away without typing.
    h.get_by_role_and_label(Role::SpinButton, "Before:").click();
    crate::test_harness::frames(&mut h, 2);
    h.get_by_role_and_label(Role::SpinButton, "After:").click();
    crate::test_harness::frames(&mut h, 2);
    press(&mut h, "OK");
    assert!(!is_open(h.state(), "modifyStyle"));

    let st = h.state().session.doc.styles.get("FracLineSpace").unwrap();
    assert_eq!(st.para.space_before_lines, Some(0.33), "fractional space_before_lines must survive focus/blur");
    assert_eq!(st.para.space_after_lines, Some(0.17), "fractional space_after_lines must survive focus/blur");
    assert_eq!(st.para.space_before, None);
    assert_eq!(st.para.space_after, None);
}

/// #5833: opening Modify Style and clicking OK with no edits preserves the style's own properties
/// without saving unedited values, so derived styles continue inheriting updates from their base style.
#[test]
fn modify_style_ok_with_no_edits_preserves_own_properties_and_base_inheritance() {
    let mut app = app_with("Some document text.");
    app.run("styles.create", json!({"name": "BaseStyle", "basedOn": "Normal"})).unwrap();
    app.run("styles.modify", json!({"style": "BaseStyle", "chr": {"size": 18.0}, "para": {"indentLeft": 36.0, "align": "center"}})).unwrap();
    app.run("styles.create", json!({"name": "DerivedStyle", "basedOn": "BaseStyle"})).unwrap();

    // DerivedStyle initially inherits BaseStyle's properties.
    let rp_init = app.session.doc.styles.resolve_para(&wordcraft_doc::ParaProps { style: Some("DerivedStyle".into()), ..Default::default() });
    assert_eq!(rp_init.indent_left, 36.0);
    assert_eq!(rp_init.align, wordcraft_doc::Align::Center);

    let st_before = app.session.doc.styles.get("DerivedStyle").unwrap();
    assert!(st_before.para.indent_left.is_none());
    assert!(st_before.para.align.is_none());
    assert!(st_before.chr.size.is_none());

    // Open Modify Style for DerivedStyle and click OK with no edits.
    let mut h = app_harness(app);
    crate::test_harness::frames(&mut h, 2);
    open_named(&mut h, "modifyStyle", json!({"style": "DerivedStyle"}));
    press(&mut h, "OK");
    assert!(!is_open(h.state(), "modifyStyle"));

    // DerivedStyle's own properties remain unset, avoiding shadowing of base style properties.
    let st_after = h.state().session.doc.styles.get("DerivedStyle").unwrap();
    assert_eq!(st_after.para.indent_left, None, "DerivedStyle must not store own indentLeft");
    assert_eq!(st_after.para.align, None, "DerivedStyle must not store own align");
    assert_eq!(st_after.chr.size, None, "DerivedStyle must not store own size");

    // Later edits to BaseStyle still reach DerivedStyle.
    h.state_mut().run("styles.modify", json!({"style": "BaseStyle", "para": {"indentLeft": 72.0}})).unwrap();

    let rp_propagated =
        h.state().session.doc.styles.resolve_para(&wordcraft_doc::ParaProps { style: Some("DerivedStyle".into()), ..Default::default() });
    assert_eq!(rp_propagated.indent_left, 72.0, "DerivedStyle must follow BaseStyle updates");
}

// ---------------------------------------------------------------- Normal template (#4237)

type Store = std::sync::Arc<wordcraft_engine::normal_template::MemoryStore>;

/// An app on a one-paragraph document with the Normal template in memory.
fn app_with_template() -> (WordApp, Store) {
    let store = wordcraft_engine::normal_template::MemoryStore::new();
    let mut app = app_with("Lanterns");
    app.session.normal_store = Some(store.clone());
    (app, store)
}

/// The first blank document of a new session on `store`, as after a restart.
fn restarted(store: &Store) -> wordcraft_doc::Document {
    let mut s = Session::new(wordcraft_doc::Document::new());
    s.normal_store = Some(store.clone());
    s.normal_document()
}

/// The Normal style's font and size in `doc`.
fn normal_font(doc: &wordcraft_doc::Document) -> (String, f32) {
    let r = doc.styles.resolve_char(Some("Normal"), &Default::default());
    (r.font, r.size)
}

/// Opens Font with Georgia 15 typed in and presses its Set As Default, so the question is open over it.
fn ask_from_font(h: &mut egui_kittest::Harness<'_, WordApp>) {
    let id = open_named(h, "font", json!({}));
    if let Some(host) = h.state_mut().dialog_host.get_mut_by_id::<FontHost>(id) {
        host.form_mut().font = "Georgia".into();
        host.form_mut().size = Some(15.0);
    }
    h.run_steps(2);
    press(h, "Set As Default");
    assert!(is_open(h.state(), "setDefault"), "it asks");
}

/// Font's Set As Default asks first; answering "all documents" saves every field for new documents and the open one,
/// closes Font without applying direct formatting. Setting `all` as an agent does keeps the question's command.
#[test]
fn font_set_as_default_asks_then_saves_for_new_documents() {
    let (app, store) = app_with_template();
    let mut h = app_harness(app);
    h.run_steps(2);
    ask_from_font(&mut h);
    assert!(store.get().is_none(), "nothing is saved before the answer");
    set_field(&mut h, "setDefault", "all", json!(true));
    press(&mut h, "OK");
    h.run_steps(3);
    assert!(h.state().dialog_host.is_empty(), "Font closes with the question: {:?}", open_keys(h.state()));
    assert_eq!(normal_font(&h.state().session.doc), ("Georgia".into(), 15.0), "the open document changes too");
    assert_eq!(normal_font(&restarted(&store)), ("Georgia".into(), 15.0));
    assert_eq!(char_props_at_start(h.state()).font, None, "no direct formatting came with it");
}

/// "This document only" changes the open document and leaves the template alone.
#[test]
fn font_set_as_default_for_this_document_leaves_the_template() {
    let (app, store) = app_with_template();
    let mut h = app_harness(app);
    h.run_steps(2);
    ask_from_font(&mut h);
    press(&mut h, "OK");
    assert_eq!(normal_font(&h.state().session.doc), ("Georgia".into(), 15.0));
    assert!(store.get().is_none(), "not saved for new documents");
    assert!(!is_open(h.state(), "font"), "Font closes with the question: {:?}", open_keys(h.state()));
}

/// Cancel on the question goes back to Font with its edits; nothing is saved.
#[test]
fn cancelling_set_as_default_returns_to_the_dialog() {
    let (app, store) = app_with_template();
    let mut h = app_harness(app);
    h.run_steps(2);
    ask_from_font(&mut h);
    press(&mut h, "Cancel");
    assert!(is_open(h.state(), "font") && !is_open(h.state(), "setDefault"), "back in Font: {:?}", open_keys(h.state()));
    assert_eq!(fields_of(h.state(), "font")["size"], json!(15.0), "with its edits");
    assert!(store.get().is_none());
}

/// The question's × is Cancel.
#[test]
fn closing_set_as_default_returns_to_the_dialog() {
    let (app, store) = app_with_template();
    let mut h = app_harness(app);
    h.run_steps(2);
    ask_from_font(&mut h);
    let id = id_of(h.state(), "setDefault");
    cancel(&mut h, id);
    assert!(is_open(h.state(), "font") && !is_open(h.state(), "setDefault"));
    assert_eq!(fields_of(h.state(), "font")["font"], json!("Georgia"), "with its edits");
    assert!(store.get().is_none());
}

/// The Design ribbon's Set as Default opens the question; nothing is saved until its OK.
#[test]
fn design_ribbon_set_as_default_asks_first() {
    let (app, store) = app_with_template();
    let mut h = app_harness(app);
    h.state_mut().run("ui.tab", json!({"tab": "Design"})).unwrap();
    crate::test_harness::frames(&mut h, 3);
    h.get_by_role_and_label(egui::accesskit::Role::Button, "Set as Default").click();
    // Frames as the app's driver runs them: the clicked command reaches the app through the input hook.
    crate::test_harness::frames(&mut h, 3);
    assert!(is_open(h.state(), "designSetDefault"), "the question opens");
    assert!(store.get().is_none(), "and nothing is saved yet");
    press(&mut h, "OK");
    assert!(store.get().is_some(), "OK saves");
}

/// Design › Set as Default asks before saving; Cancel saves nothing and OK saves the theme.
#[test]
fn design_set_as_default_asks_first() {
    let (app, store) = app_with_template();
    let mut h = app_harness(app);
    h.state_mut().run("design.theme", json!({"name": "Studio"})).unwrap();
    open_named(&mut h, "designSetDefault", json!({}));
    press(&mut h, "Cancel");
    assert!(store.get().is_none(), "Cancel saves nothing");
    open_named(&mut h, "designSetDefault", json!({}));
    press(&mut h, "OK");
    assert_eq!(restarted(&store).settings.theme_name, "Studio");
}

/// Modify Style's "New documents based on this template" saves the style; Options › Advanced › Reset asks first.
#[test]
fn modify_style_for_new_documents_and_reset() {
    let (app, store) = app_with_template();
    let mut h = app_harness(app);
    open_named(&mut h, "modifyStyle", json!({"style": "Normal"}));
    set_field(&mut h, "modifyStyle", "italic", json!(true));
    set_field(&mut h, "modifyStyle", "newDocuments", json!(true));
    press(&mut h, "OK");
    assert_eq!(restarted(&store).styles.get("Normal").and_then(|s| s.chr.italic), Some(true));

    h.state_mut().run("ui.backstage", json!({"value": true, "page": "options"})).unwrap();
    h.state_mut().ui.options_pane = "advanced".into();
    h.run_steps(3);
    press(&mut h, "Reset…");
    assert!(is_open(h.state(), "resetDefaults"), "Reset asks first");
    press(&mut h, "Cancel");
    assert!(store.get().is_some(), "Cancel keeps it");
    press(&mut h, "Reset…");
    press(&mut h, "Reset");
    assert!(store.get().is_none(), "Reset deletes it");
}

/// A template that can't be saved changes nothing (style, undo, template) and keeps Modify Style open with the edits.
#[test]
fn modify_style_for_new_documents_with_a_read_only_template() {
    use wordcraft_engine::normal_template::NormalStore;
    struct ReadOnly;
    impl NormalStore for ReadOnly {
        fn load(&self) -> Result<Option<Vec<u8>>, String> {
            Ok(None)
        }
        fn save(&self, _: &[u8]) -> Result<(), String> {
            Err("read-only".into())
        }
        fn reset(&self) -> Result<(), String> {
            Err("read-only".into())
        }
    }
    let (mut app, _) = app_with_template();
    app.session.normal_store = Some(std::sync::Arc::new(ReadOnly));
    let mut h = app_harness(app);
    let styles = h.state().session.doc.styles.clone();
    let undo = h.state().session.undo_labels();
    open_named(&mut h, "modifyStyle", json!({"style": "Normal"}));
    set_field(&mut h, "modifyStyle", "italic", json!(true));
    set_field(&mut h, "modifyStyle", "newDocuments", json!(true));
    press(&mut h, "OK");
    assert_eq!(h.state().session.doc.styles, styles, "the style is unchanged");
    assert_eq!(h.state().session.undo_labels(), undo, "no undo step");
    assert!(is_open(h.state(), "modifyStyle"), "the dialog stays open");
    let fields = fields_of(h.state(), "modifyStyle");
    assert_eq!((&fields["italic"], &fields["newDocuments"]), (&json!(true), &json!(true)), "with the user's edits");
}

#[test]
fn special_characters_uses_the_dialog_width_for_names_and_shortcuts() {
    let mut h = app_harness(app_with("Text"));
    h.run_steps(3);
    super::open(h.state_mut(), "specialCharacters", &json!({})).unwrap();
    h.run_steps(5);
    use egui::accesskit::Role;
    let dialog = h.get_by_role_and_label(Role::Dialog, "Symbol").rect();
    let table = h.get_by_role_and_label(Role::Table, "Special Characters").rect();
    let names = h.get_by_role_and_label(Role::ColumnHeader, "Special Characters").rect();
    let shortcuts = h.get_by_role_and_label(Role::ColumnHeader, "Shortcut key:").rect();
    assert!(dialog.contains_rect(table) && table.contains_rect(shortcuts));
    assert!(names.right() <= shortcuts.left());
    let left = table.left() - dialog.left();
    let right = dialog.right() - table.right();
    assert!(right <= left * 2.0, "table {table:?} leaves unused space in {dialog:?}");
}

/// Font dialog: Word's Underline style and Underline color boxes, and Double strikethrough.
mod font_underline {
    use super::*;
    use wordcraft_doc::Rgb;
    use wordcraft_doc::props::{CharProps, Underline};

    fn char_at(app: &WordApp, i: usize) -> CharProps {
        app.session.doc.para_at(&Pos::body(0, 0)).map(|p| p.props_of_char(i).clone()).unwrap_or_default()
    }

    /// `text` with every character selected, in a harness.
    fn selected(text: &str, setup: &[Json]) -> egui_kittest::Harness<'static, WordApp> {
        let mut app = app_with(text);
        let _ = app.run("select.all", json!({}));
        for props in setup {
            let _ = app.run("format.set", json!({ "props": props }));
        }
        let mut h = app_harness(app);
        h.run_steps(2);
        h
    }

    /// Two runs with different underline styles: "Alpha " double, "beta" wave, all selected.
    fn mixed_styles() -> egui_kittest::Harness<'static, WordApp> {
        let mut app = app_with("Alpha beta");
        let _ = app.run("select.all", json!({}));
        let _ = app.run("format.set", json!({"props": {"underline": "double"}}));
        let _ = app.run("select.text", json!({"text": "beta"}));
        let _ = app.run("format.set", json!({"props": {"underline": "wave"}}));
        let _ = app.run("select.all", json!({}));
        let mut h = app_harness(app);
        h.run_steps(2);
        h
    }

    /// `format.state` names the selection's underline style, and says whether it is all double struck.
    #[test]
    fn format_state_reports_underline_style_and_double_strike() {
        let mut app = app_with("Example");
        let _ = app.run("select.all", json!({}));
        let _ = app.run("format.set", json!({"props": {"underline": "dotDash", "doubleStrike": true}}));
        let st = app.session.run("format.state", &json!({})).unwrap_or_default();
        assert_eq!(st.get("underlineStyle"), Some(&json!("dotDash")));
        assert_eq!(st.get("doubleStrike"), Some(&json!(true)));
        assert_eq!(st.get("underline"), Some(&json!(true)), "the plain flag stays");
    }

    /// The dialog opens with the text's own underline style and colour and its double strikethrough.
    #[test]
    fn font_dialog_shows_the_underline_style_colour_and_double_strike() {
        let mut h = selected("Example", &[json!({"underline": "double", "doubleStrike": true}), json!({"underlineColor": "C00000"})]);
        assert_eq!(char_at(h.state(), 0).underline_color, Some(Rgb(0xC0, 0, 0)), "setup: red underline");
        apply_font(&mut h, |f| {
            assert_eq!((f.underline.as_str(), f.underline_color.as_str(), f.double_strike), ("double", "C00000", true));
        });
    }

    /// Each entry of the Underline style box applies that style, not a single underline, in one undo step.
    #[test]
    fn font_dialog_applies_each_underline_style() {
        for (name, u) in [
            ("words", Underline::Words),
            ("double", Underline::Double),
            ("thick", Underline::Thick),
            ("dotted", Underline::Dotted),
            ("dash", Underline::Dash),
            ("dotDash", Underline::DotDash),
            ("dotDotDash", Underline::DotDotDash),
            ("wave", Underline::Wave),
            ("wavyDouble", Underline::DoubleWave),
            ("none", Underline::None),
        ] {
            let mut h = selected("Example", &[json!({"underline": "single"})]);
            let depth = h.state().session.undo_depth();
            apply_font(&mut h, |f| f.underline = name.into());
            assert_eq!(char_at(h.state(), 0).underline, Some(u), "{name}");
            assert_eq!(h.state().session.undo_depth(), depth + 1, "one undo step, {name}");
        }
    }

    /// Guard: OK after changing only the size keeps a red underline red.
    #[test]
    fn font_dialog_keeps_the_underline_colour() {
        let mut h = selected("Example", &[json!({"underline": "single"}), json!({"underlineColor": "C00000"})]);
        apply_font(&mut h, |f| f.size = Some(14.0));
        let c = char_at(h.state(), 0);
        assert_eq!((c.underline, c.underline_color, c.size), (Some(Underline::Single), Some(Rgb(0xC0, 0, 0)), Some(14.0)));
    }

    /// Automatic underline colour drops the run's own colour, in the same undo step as the rest of OK.
    #[test]
    fn font_dialog_automatic_underline_colour_drops_the_colour() {
        let mut h = selected("Example", &[json!({"underline": "single"}), json!({"underlineColor": "C00000"})]);
        let depth = h.state().session.undo_depth();
        apply_font(&mut h, |f| {
            f.underline_color = "auto".into();
            f.size = Some(13.0);
        });
        let c = char_at(h.state(), 0);
        assert_eq!((c.underline_color, c.size), (None, Some(13.0)));
        assert_eq!(h.state().session.undo_depth(), depth + 1, "one undo step");
    }

    /// Ticking Double strikethrough clears Strikethrough, as in Word, and OK applies it.
    #[test]
    fn font_dialog_double_strikethrough_replaces_strikethrough() {
        let mut h = selected("Example", &[json!({"strike": true})]);
        let id = open_named(&mut h, "font", json!({}));
        h.get_by_label("Double strikethrough").click();
        h.run_steps(3);
        confirm(&mut h, id);
        let c = char_at(h.state(), 0);
        assert_eq!(c.double_strike, Some(true));
        assert_ne!(c.strike, Some(true), "strikethrough is off");
    }

    /// Ticking one strikethrough clears the other on every run, also when only some of the selection
    /// has it and its box is therefore empty already. Left alone, both runs keep what they have.
    #[test]
    fn font_dialog_strikethrough_replaces_a_mixed_other_one() {
        for (label, set, cleared) in [("Double strikethrough", "doubleStrike", "strike"), ("Strikethrough", "strike", "doubleStrike")] {
            for ticked in [true, false] {
                let mut app = app_with("Alpha beta");
                let _ = app.run("select.text", json!({"text": "Alpha "}));
                let _ = app.run("format.set", json!({"props": {cleared: true}}));
                let _ = app.run("select.all", json!({}));
                let mut h = app_harness(app);
                h.run_steps(2);
                let id = open_named(&mut h, "font", json!({}));
                if ticked {
                    h.get_by_label(label).click();
                    h.run_steps(3);
                }
                confirm(&mut h, id);
                for i in [0, 7] {
                    let c = char_at(h.state(), i);
                    let (on, off) = if set == "strike" { (c.strike, c.double_strike) } else { (c.double_strike, c.strike) };
                    assert_eq!(on == Some(true), ticked, "{label}, ticked {ticked}: {set} on character {i}");
                    assert_eq!(off == Some(true), !ticked && i == 0, "{label}, ticked {ticked}: {cleared} on character {i}");
                }
            }
        }
    }

    /// Text without an underline whose runs kept different underline colours: an underline with Automatic picked drops
    /// them, one with the colour left alone keeps them.
    #[test]
    fn font_dialog_automatic_clears_mixed_colours_of_plain_text() {
        for pick in [true, false] {
            let mut app = app_with("Alpha beta");
            for (word, color) in [("Alpha", "C00000"), ("beta", "0000FF")] {
                let _ = app.run("select.text", json!({"text": word}));
                let _ = app.run("format.set", json!({"props": {"underline": "none", "underlineColor": color}}));
            }
            let _ = app.run("select.text", json!({"text": " "}));
            let _ = app.run("format.set", json!({"props": {"underlineColor": "00FF00"}}));
            let _ = app.run("select.all", json!({}));
            let mut h = app_harness(app);
            h.run_steps(2);
            apply_font(&mut h, |f| {
                assert_eq!((f.underline.as_str(), f.underline_color.as_str()), ("none", ""), "setup");
                f.underline = "single".into();
                if pick {
                    f.underline_color = "auto".into();
                }
            });
            for (i, color) in [(0, Rgb(0xC0, 0, 0)), (7, Rgb(0, 0, 0xFF))] {
                let c = char_at(h.state(), i);
                assert_eq!((c.underline, c.underline_color), (Some(Underline::Single), (!pick).then_some(color)), "Automatic picked: {pick}");
            }
        }
    }

    /// An underline picked with its colour left on Automatic is one command, so F4 underlines the next text too.
    #[test]
    fn font_dialog_underline_can_be_repeated() {
        let mut app = app_with("Alpha beta");
        let _ = app.run("select.text", json!({"text": "Alpha"}));
        let mut h = app_harness(app);
        h.run_steps(2);
        apply_font(&mut h, |f| f.underline = "double".into());
        assert_eq!(char_at(h.state(), 0).underline, Some(Underline::Double));
        let app = h.state_mut();
        let _ = app.run("select.text", json!({"text": "beta"}));
        app.run("edit.repeat", json!({})).expect("the underline is repeated");
        assert_eq!(char_at(app, 7).underline, Some(Underline::Double));
    }

    /// Automation that sets one field changes that field only: strikethrough on some of the text stays.
    #[test]
    fn font_dialog_field_set_by_automation_leaves_the_rest() {
        let mut app = app_with("Alpha beta");
        let _ = app.run("select.text", json!({"text": "Alpha"}));
        let _ = app.run("format.set", json!({"props": {"doubleStrike": true}}));
        let _ = app.run("select.all", json!({}));
        let mut h = app_harness(app);
        h.run_steps(2);
        let id = open_named(&mut h, "font", json!({}));
        set_field(&mut h, "font", "size", json!(15.0));
        confirm(&mut h, id);
        let (a, b) = (char_at(h.state(), 0), char_at(h.state(), 7));
        assert_eq!((a.size, a.double_strike, b.size), (Some(15.0), Some(true), Some(15.0)));
        assert_ne!(b.double_strike, Some(true));
    }

    /// Set As Default takes an underline whose colour is Automatic.
    #[test]
    fn font_set_as_default_with_an_automatic_underline() {
        let mut h = selected("Example", &[]);
        let id = open_named(&mut h, "font", json!({}));
        if let Some(host) = h.state_mut().dialog_host.get_mut_by_id::<FontHost>(id) {
            host.form_mut().underline = "single".into();
            host.form_mut().underline_color = "auto".into();
        }
        h.run_steps(2);
        press(&mut h, "Set As Default");
        press(&mut h, "OK");
        let normal = h.state().session.doc.styles.resolve_char(Some("Normal"), &Default::default());
        assert_eq!(normal.underline, Underline::Single, "open dialogs: {:?}", open_keys(h.state()));
    }

    /// Set As Default with an Automatic underline colour clears the colour the defaults had, in this document and, for
    /// all documents, in the saved template; the rest of the defaults stays.
    #[test]
    fn font_set_as_default_automatic_clears_a_coloured_default() {
        for all in [false, true] {
            let (app, store) = app_with_template();
            let mut h = app_harness(app);
            h.run_steps(2);
            let red = json!({"props": {"underline": "double", "underlineColor": "C00000", "shading": "FFFF00"}, "scope": "new"});
            h.state_mut().run("format.setDefault", red).expect("setup");
            let normal = |doc: &wordcraft_doc::Document| {
                let r = doc.styles.resolve_char(Some("Normal"), &Default::default());
                (r.underline, r.underline_color, r.shading)
            };
            let was = (Underline::Double, Some(Rgb(0xC0, 0, 0)), Some(Rgb(0xFF, 0xFF, 0)));
            assert_eq!((normal(&h.state().session.doc), normal(&restarted(&store))), (was, was), "setup");
            open_named(&mut h, "font", json!({}));
            assert_eq!(fields_of(h.state(), "font")["underlineColor"], json!("C00000"), "setup: the dialog shows the colour");
            set_field(&mut h, "font", "underlineColor", json!("auto"));
            press(&mut h, "Set As Default");
            set_field(&mut h, "setDefault", "all", json!(all));
            press(&mut h, "OK");
            let automatic = (was.0, None, was.2);
            assert_eq!(normal(&h.state().session.doc), automatic, "this document, all {all}");
            assert_eq!(normal(&restarted(&store)), if all { automatic } else { was }, "new documents, all {all}");
        }
    }

    /// Automation that switches one strikethrough on clears the other, as ticking its box does; text with both keeps
    /// both while another field is set.
    #[test]
    fn font_dialog_strike_set_by_automation_clears_the_other() {
        let both = json!({"strike": true, "doubleStrike": true});
        for (setup, field, value, want) in [
            (json!({"strike": true}), "doubleStrike", json!(true), (false, true)),
            (json!({"doubleStrike": true}), "strike", json!(true), (true, false)),
            (both.clone(), "size", json!(15.0), (true, true)),
            (both, "strike", json!(false), (false, true)),
        ] {
            let mut h = selected("Example", std::slice::from_ref(&setup));
            let id = open_named(&mut h, "font", json!({}));
            set_field(&mut h, "font", field, value);
            let shown = fields_of(h.state(), "font");
            assert_eq!((&shown["strike"], &shown["doubleStrike"]), (&json!(want.0), &json!(want.1)), "{setup}, {field} set");
            confirm(&mut h, id);
            let c = char_at(h.state(), 0);
            assert_eq!((c.strike == Some(true), c.double_strike == Some(true)), want, "{setup}, {field} set, after OK");
        }
        // Double strikethrough on some of the text shows an empty box: it is cleared there too.
        let mut app = app_with("Alpha beta");
        let _ = app.run("select.text", json!({"text": "Alpha"}));
        let _ = app.run("format.set", json!({"props": {"doubleStrike": true}}));
        let _ = app.run("select.all", json!({}));
        let mut h = app_harness(app);
        h.run_steps(2);
        let id = open_named(&mut h, "font", json!({}));
        set_field(&mut h, "font", "strike", json!(true));
        confirm(&mut h, id);
        for i in [0, 7] {
            let c = char_at(h.state(), i);
            assert_eq!((c.strike, c.double_strike == Some(true)), (Some(true), false), "character {i}");
        }
    }

    /// Guard: text whose runs have different underline styles keeps them when OK changes only the size.
    #[test]
    fn font_dialog_leaves_mixed_underline_styles_alone() {
        let mut h = mixed_styles();
        apply_font(&mut h, |f| {
            assert_eq!(f.underline, "", "setup: the style box is blank");
            f.size = Some(15.0);
        });
        assert_eq!((char_at(h.state(), 0).underline, char_at(h.state(), 0).size), (Some(Underline::Double), Some(15.0)));
        assert_eq!((char_at(h.state(), 7).underline, char_at(h.state(), 7).size), (Some(Underline::Wave), Some(15.0)));
    }

    /// Double wave with a new size: OK applies both (the style box's `w:u` name is one `format.set`
    /// reads), and the name `format.state` reports can be sent back.
    #[test]
    fn font_dialog_applies_double_wave_with_the_size() {
        let mut h = selected("Example", &[]);
        apply_font(&mut h, |f| {
            f.underline = "wavyDouble".into();
            f.size = Some(16.0);
        });
        assert_eq!((char_at(h.state(), 0).underline, char_at(h.state(), 0).size), (Some(Underline::DoubleWave), Some(16.0)));
        let app = h.state_mut();
        let st = app.session.run("format.state", &json!({})).unwrap_or_default();
        let name = st.get("underlineStyle").cloned().unwrap_or_default();
        assert_eq!(name, json!("wavyDouble"));
        let _ = app.run("format.set", json!({"props": {"underline": "single"}}));
        assert!(app.run("format.set", json!({"props": {"underline": name}})).is_ok(), "the reported name is accepted");
        assert_eq!(char_at(app, 0).underline, Some(Underline::DoubleWave));
    }

    /// Text whose runs mix underline styles: a colour picked in Underline color applies to every run,
    /// each keeping its own style.
    #[test]
    fn font_dialog_colours_mixed_underline_styles() {
        let mut h = mixed_styles();
        apply_font(&mut h, |f| f.underline_color = "FF0000".into());
        let red = Some(Rgb(0xFF, 0, 0));
        assert_eq!((char_at(h.state(), 0).underline, char_at(h.state(), 0).underline_color), (Some(Underline::Double), red));
        assert_eq!((char_at(h.state(), 7).underline, char_at(h.state(), 7).underline_color), (Some(Underline::Wave), red));
    }

    /// Guard: text that already has both Strikethrough and Double strikethrough (from a file) keeps
    /// both when OK is pressed without touching either.
    #[test]
    fn font_dialog_keeps_strike_and_double_strike_left_alone() {
        let mut h = selected("Example", &[json!({"strike": true, "doubleStrike": true})]);
        let id = open_named(&mut h, "font", json!({}));
        h.run_steps(3);
        confirm(&mut h, id);
        let c = char_at(h.state(), 0);
        assert_eq!((c.strike, c.double_strike), (Some(true), Some(true)));
    }
}
