use egui_kittest::kittest::{NodeT, Queryable};
use serde_json::json;

use super::*;
use crate::WordApp;
use crate::dialogs::host::{FormHost, open_form, testing};

fn app() -> WordApp {
    WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::from_text("one\ntwo")), Default::default())
}

fn drop_cap_form(a: &mut WordApp) -> Option<DropCapForm> {
    let id = crate::dialogs::open(a, "dropCap", &json!({}))?;
    a.dialog_host.get_by_id::<FormHost<DropCapForm>>(id).map(|h| h.form().clone())
}

/// #2601: Drop Cap Options… opens on the paragraph's drop cap (the defaults without one:
/// 3 lines, distance 0, the text's font), and OK runs `insert.dropCap` with the chosen values; it
/// reopens showing them. Choosing the text's own font sends none.
#[test]
fn drop_cap_dialog_prefills_and_applies() {
    let mut a = app();
    let mut f = drop_cap_form(&mut a).expect("the dialog");
    assert_eq!((f.position.as_str(), f.lines, f.distance), ("none", 3, 0.0));
    assert_eq!(f.font, f.text_font, "the text's font");
    assert!(!f.font.is_empty());
    assert_eq!(f.params(), json!({"position": "none"}));
    f.position = "margin".into();
    f.lines = 4;
    f.distance = wordcraft_geom::PT_PER_CM;
    a.run("insert.dropCap", f.params()).unwrap();
    let props = |a: &WordApp| a.session.doc.body.first().and_then(|b| b.as_para()).map(|p| p.props.clone()).unwrap_or_default();
    let p = props(&a);
    assert_eq!((p.drop_cap, p.drop_cap_margin, p.drop_cap_font.as_deref()), (Some(4), Some(true), None));
    assert!((p.drop_cap_distance.unwrap_or_default() - wordcraft_geom::PT_PER_CM).abs() < 0.01, "1 cm: {:?}", p.drop_cap_distance);
    let mut f = drop_cap_form(&mut a).expect("the dialog");
    assert_eq!((f.position.as_str(), f.lines), ("margin", 4));
    assert!((f.distance - wordcraft_geom::PT_PER_CM).abs() < 0.01, "{} pt", f.distance);
    f.position = "dropped".into();
    f.font = "Liberation Mono".into();
    a.run("insert.dropCap", f.params()).unwrap();
    let p = props(&a);
    assert_eq!((p.drop_cap, p.drop_cap_margin, p.drop_cap_font.as_deref()), (Some(4), None, Some("Liberation Mono")));
    assert_eq!(drop_cap_form(&mut a).map(|f| f.font), Some("Liberation Mono".to_string()));
    assert_eq!(wordcraft_engine::cmd::insert::drop_cap_state(&a.session).position, "dropped", "the menu checks Dropped");

    // Where Word greys Drop Cap out, there is no dialog.
    a.run("caret.docEnd", json!({})).unwrap();
    a.run("text.newParagraph", json!({})).unwrap();
    assert!(drop_cap_form(&mut a).is_none(), "an empty paragraph");
}

/// More Columns: two unequal columns apply as one undo step through the dialog's held OK, with the
/// section's separator kept, and the dialog reopens unequal.
#[test]
fn columns_dialog_applies_unequal_columns_in_one_step() {
    use craft::text::ui::columns::TextColumnsDialog;
    let mut a = app();
    a.run("layout.columns", json!({"count": 1, "separator": true})).unwrap();
    let mut h = testing::harness(a);
    let id = crate::dialogs::open(h.state_mut(), "columns", &json!({})).expect("the dialog");
    h.run_steps(2);
    {
        let k = h.state_mut().dialog_host.get_mut_by_id::<crate::dialogs::host::Keyed<TextColumnsDialog>>(id).expect("columns dialog");
        let d = k.inner_mut();
        d.set_count(2);
        // Equal widths give a width change to the spacing, so the columns are made unequal first, as the
        // Left preset or unticking Equal column width does.
        d.apply_preset(craft::text::ui::columns::ColumnsPreset::Left);
        d.set_width(0, 300.0);
    }
    let undo_before = h.state().session.undo_depth();
    testing::confirm(&mut h, id);
    let a = h.state();
    let c = wordcraft_engine::cmd::page::sect(&a.session).columns;
    assert_eq!((c.count, c.widths.len(), c.separator), (2, 2, true));
    assert_eq!(a.session.undo_depth(), undo_before + 1, "one undo step");
    assert!(a.dialog_host.get_dyn(id).is_none(), "the accepted dialog closed");
    let (again, _, _, _) = columns::read(a);
    assert_eq!((again.equal_width, again.widths.len()), (Some(false), 2), "the dialog reopens unequal");
    let a = h.state_mut();
    a.run("edit.undo", json!({})).unwrap();
    assert_eq!(wordcraft_engine::cmd::page::sect(&a.session).columns.count, 1);
}

/// With text selected, More Columns applies to the selected text by default, as in Word
/// (#2024): the other paragraphs keep one column.
#[test]
fn columns_dialog_applies_to_the_selected_text() {
    use craft::text::ui::columns::ColumnsApply;
    let mut a = app();
    assert!(!columns::read(&a).1.contains(&ColumnsApply::Selection), "no selection, no Selected text");
    a.run("select.paragraph", json!({})).unwrap();
    let (mut cols, choices, current, _) = columns::read(&a);
    assert!(choices.contains(&ColumnsApply::Selection));
    assert_eq!(current, ColumnsApply::Selection);
    cols.count = Some(2);
    a.run("layout.columns", columns::columns_params(&cols, current)).unwrap();
    let counts: Vec<u32> = a.session.doc.sections().iter().map(|(_, x)| x.columns.count).collect();
    assert_eq!(counts, vec![2, 1]);
}

/// The Symbol dialog inserts in the chosen font and remembers the symbol.
#[test]
fn symbol_dialog_inserts_with_its_font() {
    let mut a = app();
    let mut f = SymbolForm::new(&a, 0);
    f.font = "DejaVu Sans".into();
    f.selected = Some('\u{2665}');
    let p = f.params().unwrap();
    assert_eq!(p, json!({"char": "\u{2665}", "font": "DejaVu Sans"}));
    a.run("insert.symbol", p).unwrap();
    remember_symbol(&mut a, "\u{2665}", "DejaVu Sans");
    assert!(a.session.doc.plain_text(wordcraft_doc::StoryRef::Body).starts_with('\u{2665}'));
    assert_eq!(a.ui.recent_symbols.first().map(|r| r.font.as_str()), Some("DejaVu Sans"));
    assert_eq!(subset_of('\u{2665}'), Some("Miscellaneous Symbols"));
    // (normal text) inserts without a font.
    f.font.clear();
    assert_eq!(f.params().unwrap(), json!({"char": "\u{2665}"}));
}

// These tests need full window passes: the host's modeless flag alone cannot tell which layer took the input.
fn symbol_beside_page(mut a: WordApp) -> (egui_kittest::Harness<'static, WordApp>, DialogId) {
    a.run("view.zoom", json!({"value": 150})).unwrap(); // Leave the text to the left of the dialog.
    let mut h = testing::harness(a);
    h.run_steps(3);
    let id = crate::dialogs::open(h.state_mut(), "symbol", &json!({})).unwrap();
    h.run_steps(4);
    (h, id)
}

fn click_after_two(h: &mut egui_kittest::Harness<'_, WordApp>) {
    use egui::{Event, Modifiers, PointerButton, accesskit::Role};

    let target = wordcraft_doc::Pos::body(1, 3);
    assert_ne!(h.state().session.sel.focus, target);
    let c = h.state_mut().session.layout().caret(&target).unwrap();
    let pos = crate::canvas::page_to_screen(h.state_mut(), c.page, c.x, c.top + c.height / 2.0).unwrap();
    assert!(pos.x < h.get_by_role_and_label(Role::Dialog, "Symbol").rect().left());
    assert_eq!(crate::canvas::pos_from_screen(h.state_mut(), pos), Some(target.clone()));
    h.event(Event::PointerMoved(pos));
    h.step();
    for pressed in [true, false] {
        h.event(Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE });
        h.step();
    }
    h.run_steps(2);
    assert_eq!(h.state().session.sel.focus, target, "the page took the click beside Symbol");
    assert!(h.state().canvas.focused(&h.ctx));
}

fn click_insert(h: &mut egui_kittest::Harness<'_, WordApp>) {
    h.get_all_by_role_and_label(egui::accesskit::Role::Button, "Insert").last().expect("the dialog's Insert button").click();
    h.run_steps(4);
}

/// #4076: type and insert at the new caret, then return to the page with one Escape.
#[test]
fn symbol_inserts_at_the_caret_moved_by_a_page_click() {
    use egui::accesskit::Role;

    let (mut h, id) = symbol_beside_page(app());
    h.get_by_role_and_label(Role::ListItem, "?").click();
    h.run_steps(2);
    assert!(h.get_by_role_and_label(Role::ListItem, "?").is_focused());
    click_after_two(&mut h);
    h.event(egui::Event::Text("s".into()));
    h.run_steps(2);
    click_insert(&mut h);
    assert_eq!(h.state().session.doc.plain_text(wordcraft_doc::StoryRef::Body), "one\ntwos?");
    assert!(h.state().dialog_host.get_dyn(id).is_some(), "Insert keeps Symbol open");
    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    assert!(h.state().dialog_host.get_dyn(id).is_none(), "one Escape closes Symbol after Insert");
    assert!(h.state().canvas.focused(&h.ctx));
}

#[test]
fn symbol_keeps_the_pick_when_the_new_caret_font_lacks_it() {
    use egui::accesskit::Role;

    let mut a = app();
    a.run("select.text", json!({"text": "two"})).unwrap();
    a.run("format.set", json!({"props": {"font": "Source Serif 4"}})).unwrap();
    a.run("caret.set", json!({"pos": {"block": 0, "off": 3}})).unwrap();
    let (mut h, _) = symbol_beside_page(a);
    h.get_by_role_and_label(Role::TextInput, "Character code:").click();
    h.run_steps(2);
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    h.run_steps(2);
    h.event(egui::Event::Text("2605".into())); // ★ in Inter, absent from Source Serif 4.
    h.run_steps(3);
    click_after_two(&mut h);
    assert_eq!(h.get_by_role_and_label(Role::ComboBox, "Font:").value().as_deref(), Some("Source Serif 4"));
    assert_eq!(h.get_by_role_and_label(Role::TextInput, "Character code:").value().as_deref(), Some("2605"));
    click_insert(&mut h);
    assert_eq!(h.state().session.doc.plain_text(wordcraft_doc::StoryRef::Body), "one\ntwo★");
}

#[test]
fn escape_closes_symbol_after_a_refused_insert() {
    let (mut h, id) = symbol_beside_page(app());
    h.state_mut().run("review.restrict", json!({"mode": "readOnly"})).unwrap();
    h.run_steps(2);
    click_after_two(&mut h);
    click_insert(&mut h);
    assert!(matches!(h.state().dialog_host.held_state(id), Some(craft::ui::dialog::HeldOk::Refused(_))));
    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    assert!(h.state().dialog_host.get_dyn(id).is_none(), "one Escape closes Symbol after a refusal");
    assert!(h.state().canvas.focused(&h.ctx));
}

#[test]
fn escape_discards_the_character_code_and_closes_symbol() {
    use egui::accesskit::Role;

    let (mut h, id) = symbol_beside_page(app());
    click_after_two(&mut h);
    h.get_by_role_and_label(Role::TextInput, "Character code:").click();
    h.run_steps(2);
    assert!(h.get_by_role_and_label(Role::TextInput, "Character code:").is_focused());
    h.event(egui::Event::Text("0".into()));
    h.run_steps(2);
    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    assert!(h.state().dialog_host.get_dyn(id).is_none(), "one Escape discards the draft and closes Symbol");
    assert_eq!(h.state().session.doc.plain_text(wordcraft_doc::StoryRef::Body), "one\ntwo");
}

/// #7326: Recently used symbols and Symbols map use compact tile sizing so the dialog
/// fits comfortably within default window bounds without vertical overflow.
#[test]
fn symbol_dialog_uses_compact_tile_grids() {
    let mut a = app();
    remember_symbol(&mut a, "©", "DejaVu Sans");
    let mut h = testing::harness(a);
    let id = crate::dialogs::open(h.state_mut(), "symbol", &json!({})).expect("symbol dialog opens");
    h.run_steps(3);
    assert!(h.state().dialog_host.get_dyn(id).is_some(), "the symbol dialog is open");
    let dialog = h.get_by_role_and_label(egui::accesskit::Role::Dialog, "Symbol").rect();
    assert!(dialog.height() <= 900.0, "complete dialog should fit within default desktop viewport: {}", dialog.height());
    assert!(dialog.max.y <= 900.0, "complete dialog should not overflow viewport bottom: {}", dialog.max.y);
    let symbols = h.get_by_role_and_label(egui::accesskit::Role::ListBox, "Symbols").rect();
    assert!(symbols.height() < 500.0, "symbols grid should be compact: {}", symbols.height());
    let recent = h.get_by_role_and_label(egui::accesskit::Role::ListBox, "Recently used symbols:").rect();
    assert!(recent.height() < 80.0, "recently used symbols row should be compact: {}", recent.height());
}

/// #7999: the Symbol dialog's recent symbols get an explicit tip naming the character and font.
#[test]
fn symbol_dialog_tiles_name_the_character() {
    use egui::accesskit::Role;

    let mut a = app();
    remember_symbol(&mut a, "©", "DejaVu Sans");
    let mut h = testing::harness(a);
    crate::dialogs::open(h.state_mut(), "symbol", &json!({})).expect("symbol dialog opens");
    h.run_steps(3);

    let recent_at = {
        let recent = h.get_by_role_and_label(Role::ListBox, "Recently used symbols:").rect();
        h.query_all_by_label("©").find(|n| recent.contains(n.rect().center())).expect("the recent © tile").rect().center()
    };
    h.hover_at(recent_at);
    h.run_steps(40);

    assert!(h.query_by_label_contains("COPYRIGHT SIGN").is_some(), "the tip names the recent symbol");
    let desc = {
        let recent = h.get_by_role_and_label(Role::ListBox, "Recently used symbols:").rect();
        let tile = h.query_all_by_label("©").find(|n| recent.contains(n.rect().center())).expect("the recent © tile");
        tile.accesskit_node().description().map(|d| d.to_string()).unwrap_or_default()
    };
    assert!(
        desc.contains("COPYRIGHT SIGN") && desc.contains("U+00A9") && desc.contains("DejaVu Sans"),
        "the description names the character and font: {desc:?}"
    );
}

fn h_recent(a: &mut WordApp) {
    remember_symbol(a, "©", "DejaVu Sans");
}

/// #7972: the Symbols map shows rows of characters (not one strip), with the Recently used heading
/// and the note that the code is Unicode hex.
#[test]
fn symbol_dialog_shows_the_map_in_rows() {
    use egui::accesskit::Role;
    let mut a = app();
    h_recent(&mut a);
    let mut h = testing::harness(a);
    crate::dialogs::open(h.state_mut(), "symbol", &json!({})).expect("symbol dialog opens");
    h.run_steps(3);
    assert_eq!(h.query_all_by_label("Recently used symbols:").count(), 1, "the heading is the row's one name");
    h.get_by_role_and_label(Role::ListBox, "Recently used symbols:");
    let map = h.get_by_role_and_label(Role::ListBox, "Symbols").rect();
    let tile = h.query_all_by_label("A").map(|n| n.rect()).find(|r| map.contains_rect(*r)).expect("a tile in the map");
    assert!(map.height() > 3.0 * tile.height(), "the map is several rows tall: {} vs a tile {}", map.height(), tile.height());
    h.get_by_label("from Unicode (hex)");
}

/// #7973: Insert Diagram offers every layout in its grid, not the first row of three.
#[test]
fn insert_diagram_dialog_shows_every_layout() {
    use egui::accesskit::Role;
    let mut h = testing::harness(app());
    crate::dialogs::open(h.state_mut(), "insertSmartArt", &json!({})).expect("the dialog opens");
    // The tiles' heights settle over a few passes.
    h.run_steps(10);
    let grid = h.get_by_role_and_label(Role::ListBox, "Layouts").rect();
    for layout in wordcraft_doc::smart_art::SmartArtLayout::ALL {
        let shown = h.query_all_by_label(layout.label()).any(|n| grid.contains(n.rect().center()));
        assert!(shown, "{} is shown in the grid", layout.label());
    }
}

fn symbol_double_click_harness(a: WordApp) -> egui_kittest::Harness<'static, WordApp> {
    // Its own harness rather than `testing::harness`: a double click needs `with_step_dt` to keep the
    // two clicks inside egui's double-click window, and `testing::harness` steps the default 0.1 s.
    crate::test_harness::builder().with_size(egui::vec2(1440.0, 900.0)).with_step_dt(1.0 / 60.0).build_eframe(|_| a)
}

fn recent_tile_center(h: &mut egui_kittest::Harness<'static, WordApp>, ch: &str) -> egui::Pos2 {
    use egui::accesskit::Role;

    let recent_rect = h.get_by_role_and_label(Role::ListBox, "Recently used symbols:").rect();
    h.query_all_by_label(ch).map(|n| n.rect()).find(|r| recent_rect.contains_rect(*r)).expect("recent symbol tile").center()
}

fn double_click_recent_symbol(h: &mut egui_kittest::Harness<'static, WordApp>, ch: &str) {
    use egui::{Event, Modifiers, PointerButton};

    let at = recent_tile_center(h, ch);
    h.event(Event::PointerMoved(at));
    for _ in 0..2 {
        h.event(Event::PointerButton { pos: at, button: PointerButton::Primary, pressed: true, modifiers: Modifiers::NONE });
        h.step();
        h.event(Event::PointerButton { pos: at, button: PointerButton::Primary, pressed: false, modifiers: Modifiers::NONE });
        h.step();
    }
    h.run_steps(3);
}

/// Double-clicking a recently used symbol in the Symbol dialog inserts it and keeps the dialog open.
#[test]
fn double_clicking_a_recent_symbol_inserts_it() {
    let mut a = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), Default::default());
    // Put © second in the recent list so the dialog opens on Ω instead, proving activation picks and inserts ©.
    remember_symbol(&mut a, "©", "DejaVu Sans");
    remember_symbol(&mut a, "Ω", "DejaVu Sans");
    let mut h = symbol_double_click_harness(a);
    let id = crate::dialogs::open(h.state_mut(), "symbol", &json!({})).expect("symbol dialog opens");
    h.run_steps(3);

    double_click_recent_symbol(&mut h, "©");

    let text = h.state().session.doc.plain_text(wordcraft_doc::StoryRef::Body);
    assert!(text.starts_with('©'), "double-clicking a recent symbol inserts it: {text:?}");
    assert!(h.state().dialog_host.get_dyn(id).is_some(), "insert mode keeps the Symbol dialog open");
}

/// Double-clicking a recent symbol whose saved font differs from the dialog's current font and
/// lacks that glyph still inserts the clicked symbol (not the reloaded font's first character).
#[test]
fn cross_font_recent_symbol_inserts_clicked_character() {
    let mut a = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), Default::default());
    // Use a PUA code point absent from the resolved fallback font so `form.load()` swaps `selected`
    // to the font's first glyph unless `recent_row` restores it after loading.
    remember_symbol(&mut a, "\u{E999}", "Missing Recent Font");
    remember_symbol(&mut a, "Ω", "Source Sans 3");
    let mut h = symbol_double_click_harness(a);
    let id = crate::dialogs::open(h.state_mut(), "symbol", &json!({})).expect("symbol dialog opens");
    h.run_steps(3);

    double_click_recent_symbol(&mut h, "\u{E999}");

    let text = h.state().session.doc.plain_text(wordcraft_doc::StoryRef::Body);
    assert!(text.starts_with('\u{E999}'), "cross-font recent symbol must insert U+E999 rather than a fallback glyph: {text:?}");
    let para = h.state().session.doc.body.first().and_then(|b| b.as_para()).unwrap();
    assert_eq!(para.props_of_char(0).font.as_deref(), Some("Missing Recent Font"));
    assert!(h.state().dialog_host.get_dyn(id).is_some(), "insert mode keeps the Symbol dialog open");
}

/// #9004: Pressing Enter twice on a focused recent symbol tile inserts the same symbol (and its
/// font) both times even after `remember_symbol` moves it to the front of the row.
#[test]
fn enter_twice_on_recent_symbol_tile_inserts_same_symbol_and_font() {
    use egui::{Event, Key, Modifiers, PointerButton};

    let mut a = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), Default::default());
    // Put © with Source Sans 3 at index 1 behind © with DejaVu Sans at index 0 so both character
    // identity and font identity are tested when the second tile moves to the front.
    remember_symbol(&mut a, "©", "Source Sans 3");
    remember_symbol(&mut a, "©", "DejaVu Sans");
    let mut h = testing::harness(a);
    let id = crate::dialogs::open(h.state_mut(), "symbol", &json!({})).expect("symbol dialog opens");
    h.run_steps(3);

    // Click the second recent tile (index 1: © in Source Sans 3) to focus it without activating.
    let recent_rect = h.get_by_role_and_label(egui::accesskit::Role::ListBox, "Recently used symbols:").rect();
    let mut tiles: Vec<egui::Rect> = h.query_all_by_label("©").map(|n| n.rect()).filter(|r| recent_rect.contains_rect(*r)).collect();
    tiles.sort_by(|a, b| a.min.x.total_cmp(&b.min.x));
    assert_eq!(tiles.len(), 2, "both recent tiles render");
    let second = tiles[1].center();
    h.event(Event::PointerMoved(second));
    h.event(Event::PointerButton { pos: second, button: PointerButton::Primary, pressed: true, modifiers: Modifiers::NONE });
    h.step();
    h.event(Event::PointerButton { pos: second, button: PointerButton::Primary, pressed: false, modifiers: Modifiers::NONE });
    h.run_steps(3);

    for press in 1..=2 {
        h.event(Event::Key { key: Key::Enter, physical_key: Some(Key::Enter), pressed: true, repeat: false, modifiers: Modifiers::NONE });
        h.step();
        h.event(Event::Key { key: Key::Enter, physical_key: Some(Key::Enter), pressed: false, repeat: false, modifiers: Modifiers::NONE });
        h.run_steps(3);
        let text = h.state().session.doc.plain_text(wordcraft_doc::StoryRef::Body);
        assert_eq!(text.chars().count(), press, "Enter #{press} inserts one symbol: {text:?}");
    }

    let text = h.state().session.doc.plain_text(wordcraft_doc::StoryRef::Body);
    assert!(text.starts_with("©©"), "both Enters insert ©: {text:?}");
    let para = h.state().session.doc.body.first().and_then(|b| b.as_para()).unwrap();
    assert_eq!(para.props_of_char(0).font.as_deref(), Some("Source Sans 3"), "first insert uses Source Sans 3");
    assert_eq!(para.props_of_char("©".len()).font.as_deref(), Some("Source Sans 3"), "second insert keeps focus on Source Sans 3 tile");
    assert!(h.state().dialog_host.get_dyn(id).is_some(), "insert mode keeps the Symbol dialog open");
}

/// The Field dialog builds the field code from its options.
#[test]
fn field_dialog_builds_the_instruction() {
    let a = app();
    let mut f = FieldForm::new(&a);
    assert_eq!(f.instruction(), r"DATE \* MERGEFORMAT");
    f.date_format = "yyyy-MM-dd".into();
    f.preserve = false;
    assert_eq!(f.instruction(), r#"DATE \@ "yyyy-MM-dd""#);
    f.select("PAGE");
    f.number_format = "roman".into();
    assert_eq!(f.instruction(), r"PAGE \* roman");
    f.select("SEQ");
    f.target = "Table".into();
    assert_eq!(f.instruction(), r"SEQ Table");
    f.select("REF");
    f.target = "intro".into();
    assert_eq!(f.instruction(), r"REF intro \h");
    f.select("STYLEREF");
    assert_eq!(f.target, "Heading 1");
    f.style_switches = "pl".into();
    assert_eq!(f.instruction(), r#"STYLEREF "Heading 1" \l \p"#);
    f.select("MERGEFIELD");
    f.target = "First Name".into();
    assert_eq!(f.params().unwrap(), json!({"instr": r#"MERGEFIELD "First Name""#, "result": "«First Name»"}));
    // Field Codes: the typed code wins.
    f.codes = true;
    f.code = "NUMPAGES \\* Arabic".into();
    assert_eq!(f.final_code(), "NUMPAGES \\* Arabic");
    f.code = "  ".into();
    assert!(f.params().is_none());
}

#[test]
fn field_dialog_date_and_time_defaults_follow_the_field_language_on_update() {
    use crate::dialogs::host::WordForm;
    use wordcraft_doc::InlineObject;
    use wordcraft_engine::cmd::{insert::format_date_at_in, local_offset_secs, now_unix};

    let locales = [
        ("de-DE", "HH:mm", "dd.MM.yyyy", "dd.MM.yyyy", "04.12.2026"),
        ("en-US", "h:mm am/pm", "M/d/yyyy", "M/d/yy h:mm:ss am/pm", "12/4/26 12:00:00 AM"),
    ];
    for (lang, time, date, timestamp, created) in locales {
        let mut a = app();
        a.session.doc.core.created = "2026-12-04".into();
        a.session.run("review.language", &json!({"lang": lang, "default": true})).unwrap();
        let mut form = FieldForm::new(&a);
        let mut expected = Vec::new();
        let start = now_unix();
        for name in ["TIME", "DATE", "CREATEDATE", "SAVEDATE", "PRINTDATE"] {
            let picture = match name {
                "TIME" => time,
                "CREATEDATE" | "SAVEDATE" => timestamp,
                _ => date,
            };
            a.run("insert.field", json!({"instr": name})).unwrap();
            expected.push((name.to_string(), picture));

            form.select(name);
            assert!(form.date_format.is_empty(), "{name} starts from the field-language default");
            let instruction = format!(r"{name} \* MERGEFORMAT");
            assert_eq!(form.final_code(), instruction);
            let (command, params) = form.commands().pop().expect("the dialog inserts a field");
            a.run(&command, params).unwrap();
            expected.push((instruction, picture));
        }

        for (name, picture) in [("TIME", "HH:mm:ss"), ("DATE", "yyyy-MM-dd")] {
            form.select(name);
            form.date_format = picture.into();
            let (command, params) = form.commands().pop().unwrap();
            a.run(&command, params).unwrap();
            expected.push((format!(r#"{name} \@ "{picture}" \* MERGEFORMAT"#), picture));
        }

        let check = |a: &WordApp, from, to| {
            let p = a.session.doc.body.first().and_then(|b| b.as_para()).unwrap();
            assert_eq!(p.objects.len(), expected.len());
            for (object, (instruction, picture)) in p.objects.iter().zip(&expected) {
                let InlineObject::Field { instr, result, .. } = object else { panic!("expected {instruction}") };
                assert_eq!(instr, instruction);
                if instr.starts_with("CREATEDATE") {
                    assert_eq!(result, created);
                } else {
                    // The clock can roll over while the command is running.
                    assert!(
                        (from..=to).any(|t| *result == format_date_at_in(picture, Some(lang), t, local_offset_secs(t))),
                        "{lang}: {instr} showed {result:?}, expected {picture}"
                    );
                }
            }
        };
        check(&a, start, now_unix());

        let p = a.session.doc.para_mut(wordcraft_doc::StoryRef::Body, &wordcraft_doc::Path::top(0)).unwrap();
        for o in &mut p.objects {
            if let InlineObject::Field { result, .. } = o {
                *result = "stale".into();
            }
        }
        let start = now_unix();
        a.run("references.updateFields", json!({"all": true})).unwrap();
        check(&a, start, now_unix());
    }
}

/// Text fields take a capitalization Format: each choice writes its `\*` switch before
/// `\* MERGEFORMAT`, after the field's own arguments and switches, and (none) writes none.
#[test]
fn field_dialog_text_format_writes_its_switch() {
    let a = app();
    let mut f = FieldForm::new(&a);
    f.select("AUTHOR");
    assert_eq!(f.text_format, "");
    assert_eq!(f.instruction(), r"AUTHOR \* MERGEFORMAT");
    for v in ["Upper", "Lower", "FirstCap", "Caps"] {
        f.text_format = v.into();
        assert_eq!(f.instruction(), format!(r"AUTHOR \* {v} \* MERGEFORMAT"));
    }
    let labels: Vec<&str> = field::TEXT_FORMATS.iter().map(|(_, l)| *l).collect();
    assert_eq!(labels, ["(none)", "Uppercase", "Lowercase", "First capital", "Title case"]);
    f.select("REF");
    f.target = "intro".into();
    f.text_format = "Upper".into();
    assert_eq!(f.instruction(), r"REF intro \h \* Upper \* MERGEFORMAT");
    f.select("STYLEREF");
    f.style_switches = "l".into();
    f.text_format = "Caps".into();
    f.preserve = false;
    assert_eq!(f.instruction(), r#"STYLEREF "Heading 1" \l \* Caps"#);
    f.select("MERGEFIELD");
    f.target = "City".into();
    f.text_format = "Lower".into();
    assert_eq!(f.params().unwrap(), json!({"instr": r"MERGEFIELD City \* Lower", "result": "«City»"}));
    // Choosing another field starts from (none).
    f.select("TITLE");
    assert_eq!((f.text_format.as_str(), f.instruction().as_str()), ("", "TITLE"));
}

/// The list is offered for the text fields only; date, number, PAGEREF, SEQ and TOC keep their
/// own options and never take a capitalization switch from it.
#[test]
fn field_dialog_text_format_is_for_text_fields_only() {
    for name in ["AUTHOR", "COMMENTS", "FILENAME", "KEYWORDS", "LASTSAVEDBY", "SUBJECT", "TITLE", "REF", "STYLEREF", "MERGEFIELD"] {
        assert!(field::takes_text_format(name), "{name}");
    }
    let a = app();
    let mut f = FieldForm::new(&a);
    for name in ["DATE", "PAGE", "NUMPAGES", "PAGEREF", "SEQ", "TOC"] {
        assert!(!field::takes_text_format(name), "{name}");
        f.select(name);
        let before = f.instruction();
        f.text_format = "Upper".into();
        assert_eq!(f.instruction(), before, "{name}");
    }
}

/// Hide Codes sets the Format list from the typed code's last capitalization switch outside
/// quotes, and to (none) when the code has none.
#[test]
fn field_dialog_text_format_follows_the_typed_code() {
    assert_eq!(field::text_formats(r#"AUTHOR "a \* Lower" \* upper \* Caps \* MERGEFORMAT"#), ["Upper", "Caps"]);
    assert!(field::text_formats(r#"MERGEFIELD "x \* FirstCap""#).is_empty());
    assert!(field::text_formats(r"PAGE \* roman").is_empty());
    let a = app();
    let mut f = FieldForm::new(&a);
    f.select("SUBJECT");
    f.toggle_codes();
    assert_eq!(f.code, r"SUBJECT \* MERGEFORMAT");
    f.code = r"SUBJECT \* FIRSTCAP \* MERGEFORMAT".into();
    f.toggle_codes();
    assert!(!f.codes);
    assert_eq!(f.instruction(), r"SUBJECT \* FirstCap \* MERGEFORMAT");
    f.toggle_codes();
    f.code = "SUBJECT".into();
    f.toggle_codes();
    assert_eq!(f.text_format, "");
    // A code for another field leaves the list as it was.
    f.text_format = "Lower".into();
    f.toggle_codes();
    f.code = r"TITLE \* Upper".into();
    f.toggle_codes();
    assert_eq!(f.text_format, "Lower");
}

/// Hide Codes keeps every capitalization switch of the typed code, in order, so the inserted field
/// shows what the typed code shows; choosing another Format writes that one switch only.
#[test]
fn field_dialog_text_format_keeps_every_typed_case_switch() {
    use wordcraft_layout::fields::apply_case_switch;
    let a = app();
    let mut f = FieldForm::new(&a);
    f.select("SUBJECT");
    f.toggle_codes();
    f.code = r"SUBJECT \* Lower \* Caps".into();
    let typed = apply_case_switch(&f.code, "WEEKLY REPORT".into());
    assert_eq!(typed, "Weekly Report");
    f.toggle_codes();
    assert_eq!(f.text_format, "Caps");
    assert_eq!(f.final_code(), r"SUBJECT \* Lower \* Caps \* MERGEFORMAT");
    assert_eq!(apply_case_switch(&f.final_code(), "WEEKLY REPORT".into()), typed);
    // Field Codes shows the same switches again.
    f.toggle_codes();
    assert_eq!(f.code, r"SUBJECT \* Lower \* Caps \* MERGEFORMAT");
    f.toggle_codes();
    // A Format the user chooses replaces the typed switches, and choosing Title case again
    // does not bring them back.
    f.choose_text_format("Upper");
    assert_eq!(f.final_code(), r"SUBJECT \* Upper \* MERGEFORMAT");
    f.choose_text_format("Caps");
    assert_eq!(f.final_code(), r"SUBJECT \* Caps \* MERGEFORMAT");
    f.choose_text_format("");
    assert_eq!(f.final_code(), r"SUBJECT \* MERGEFORMAT");
    // Choosing another field forgets them.
    f.toggle_codes();
    f.code = r"SUBJECT \* Lower \* Caps".into();
    f.toggle_codes();
    f.select("SUBJECT");
    f.text_format = "Caps".into();
    assert_eq!(f.final_code(), r"SUBJECT \* Caps \* MERGEFORMAT");
}

/// A typed `MERGEFIELD` code's type ends at a quote as well as a space, as mail merge reads it.
#[test]
fn field_dialog_reads_a_typed_merge_field_with_no_space_before_its_quote() {
    let a = app();
    let mut f = FieldForm::new(&a);
    f.select("MERGEFIELD");
    f.toggle_codes();
    f.code = r#"MERGEFIELD"City" \* Lower"#.into();
    assert_eq!(f.params().unwrap()["result"], "«City»");
    f.toggle_codes();
    assert_eq!(f.text_format, "Lower");
    // Another field whose name only starts the same way is not this one.
    f.choose_text_format("");
    f.toggle_codes();
    f.code = r"MERGEFIELDX \* Lower".into();
    f.toggle_codes();
    assert_eq!(f.text_format, "");
}

/// The Date & Time dialog uses the saved pt-BR editing language when present in UI preferences.
#[test]
fn date_time_dialog_uses_saved_pt_br_language() {
    let mut a = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), Default::default());
    a.ui.date_time_language = "pt-BR".into();
    let mut f = DateTimeForm::new(&a);
    assert_eq!(f.format, "dd/MM/yyyy");
    assert_eq!(f.params()["language"], "pt-BR");
    assert!(!f.update);
    f.update = false;
    assert_eq!(f.params()["update"], false);
}

/// Language tags with primary subtag `pt` (such as `pt_BR` or `pt-PT`) are normalized to `pt-BR`.
#[test]
fn date_time_dialog_normalizes_portuguese_language_tags() {
    let mut a = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), Default::default());
    a.ui.date_time_language = "pt_BR".into();
    let f = DateTimeForm::new(&a);
    assert_eq!(f.language, "pt-BR");
    assert_eq!(f.format, "dd/MM/yyyy");

    a.ui.date_time_language = "pt-PT".into();
    let f = DateTimeForm::new(&a);
    assert_eq!(f.language, "pt-BR");
}

/// One table form to `insert.dateTime`: pt-BR fixed text carries its language on the run; `update`
/// inserts a refreshable field.
#[test]
fn date_time_dialog_controls_insert_portuguese_fixed_text() {
    let picture = "d 'de' MMMM 'de' yyyy";
    for (language, update) in [("pt-BR", false), ("en-US", true)] {
        let a = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), Default::default());
        let form = DateTimeForm { format: if language == "pt-BR" { picture.into() } else { "M/d/yyyy".into() }, language: language.into(), update };
        let mut h = testing::harness(a);
        let id = open_form(h.state_mut(), None, form);
        h.run_steps(2);
        testing::confirm(&mut h, id);
        let doc = &h.state().session.doc;
        let para = doc.para_at(&doc.start_of(wordcraft_doc::StoryRef::Body)).expect("inserted paragraph");
        let has_field = para.objects.iter().any(|o| matches!(o, wordcraft_doc::para::InlineObject::Field { .. }));
        assert_eq!(has_field, update, "{language}: update gives a field");
        if !update {
            let sample = wordcraft_engine::cmd::insert::format_date_in(picture, Some("pt-BR"));
            assert_eq!(doc.plain_text(wordcraft_doc::StoryRef::Body), sample);
            assert_eq!(para.props_of_char(0).lang.as_deref(), Some("pt-BR"));
        }
    }
}

#[test]
fn date_time_open_restores_custom_default_and_inserts_the_picture() {
    let picture = "'Saved custom date'";
    let mut a = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), Default::default());
    a.ui.date_time_format = picture.into();
    let mut h = testing::harness(a);
    let id = crate::dialogs::open(h.state_mut(), "dateTime", &json!({})).expect("Date & Time dialog");
    h.run_steps(2);
    let host = h.state().dialog_host.get_by_id::<FormHost<DateTimeForm>>(id).expect("form host");
    assert_eq!(host.form().format, picture, "the ordinary open path restores a valid saved picture");
    testing::confirm(&mut h, id);
    assert_eq!(h.state().session.doc.plain_text(wordcraft_doc::StoryRef::Body), "Saved custom date");
}

/// An invalid picture is refused with the engine's message: the dialog stays open and the document
/// is unchanged.
#[test]
fn date_time_dialog_keeps_open_and_displays_invalid_picture_error() {
    let a = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), Default::default());
    let form = DateTimeForm { format: "invalid\\picture".into(), language: "en-US".into(), update: false };
    let mut h = testing::harness(a);
    let id = open_form(h.state_mut(), None, form);
    h.run_steps(2);
    testing::confirm(&mut h, id);
    let a = h.state();
    match a.dialog_host.held_state(id) {
        Some(craft::ui::dialog::HeldOk::Refused(message)) => assert!(message.as_str().contains("invalid date picture"), "{message:?}"),
        other => panic!("expected a refusal, got {other:?}"),
    }
    assert!(a.dialog_host.get_dyn(id).is_some(), "the dialog stays open");
    assert_eq!(a.session.doc.plain_text(wordcraft_doc::StoryRef::Body), "");
}

/// #4832: Document Information fields are offered and format instructions match the chosen
/// format.
#[test]
fn field_dialog_lists_the_document_information_fields() {
    let listed: Vec<&str> = FIELDS.iter().filter(|(_, cat, _)| *cat == "Document Information").map(|(n, _, _)| *n).collect();
    for name in ["COMMENTS", "KEYWORDS", "LASTSAVEDBY", "NUMCHARS", "REVNUM", "SUBJECT"] {
        assert!(listed.contains(&name), "{name} in {listed:?}");
    }
    let a = app();
    let mut f = FieldForm::new(&a);
    f.select("REVNUM");
    f.number_format = "ROMAN".into();
    f.preserve = false;
    assert_eq!(f.instruction(), r"REVNUM \* ROMAN");
    f.select("SUBJECT");
    assert_eq!(f.instruction(), "SUBJECT");
}

/// #10389: a style row under an expanded family in Drop Cap Options' font box (Inter › Medium)
/// sets that face, not the family's regular one.
#[test]
fn drop_cap_font_box_style_row_sets_the_picked_face() {
    let catalog = crate::test_harness::fixed_catalog();
    let mut a = app();
    a.font_catalog = Some(std::sync::Arc::clone(&catalog));
    let mut h = testing::harness(a);
    let id = crate::dialogs::open(h.state_mut(), "dropCap", &json!({})).expect("the dialog");
    h.run_steps(3);
    // The font box is greyed out until a position other than None is chosen.
    h.get_by_label("Dropped").click();
    h.run_steps(3);

    crate::test_harness::pick_font_style(&mut h, "Font:", "Inter", "Medium");

    let font = h.state().dialog_host.get_by_id::<FormHost<DropCapForm>>(id).map(|f| f.form().font.clone()).expect("the dialog is open");
    crate::test_harness::assert_names_face(&catalog, &font, "Inter", "Medium");
}

/// #10389: a style row under an expanded family in the Symbol dialog's font box (Inter › Medium)
/// shows and inserts from that face, not the family's regular one.
#[test]
fn symbol_font_box_style_row_sets_the_picked_face() {
    use craft::ui::dialog::StackDialog;
    let catalog = crate::test_harness::fixed_catalog();
    let mut a = app();
    a.font_catalog = Some(std::sync::Arc::clone(&catalog));
    let mut h = testing::harness(a);
    let id = crate::dialogs::open(h.state_mut(), "symbol", &json!({})).expect("symbol dialog opens");
    h.run_steps(3);

    crate::test_harness::pick_font_style(&mut h, "Font:", "Inter", "Medium");

    let fields = h.state().dialog_host.get_by_id::<symbol::SymbolDialog>(id).and_then(|d| d.json_fields()).expect("the dialog is open");
    // An empty font is (normal text): the text's own font is shown and inserted.
    let font = ["font", "textFont"].iter().filter_map(|k| fields.get(*k).and_then(serde_json::Value::as_str)).find(|f| !f.is_empty());
    crate::test_harness::assert_names_face(&catalog, font.unwrap_or_default(), "Inter", "Medium");
}
