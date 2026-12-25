//! Style markers: where they stand and what they mark.

use super::super::style_markers::{Shown, page_marks};
use super::*;

const BOTH: Shown = Shown { styles: true, direct: true };

fn app() -> WordApp {
    WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), Default::default())
}

fn marks(a: &mut WordApp, shown: Shown) -> crate::canvas::style_markers::PageMarks {
    let layout = a.session.layout();
    page_marks(&a.session.doc, &layout.pages[0], shown)
}

/// Every paragraph, an empty one too, has a marker beside it that doesn't reach into its
/// neighbour's, and paragraphs of different styles have different numbers.
#[test]
fn each_paragraph_has_its_own_marker_in_the_margin() {
    let mut a = app();
    a.run("text.insert", json!({"text": "Title"})).unwrap();
    a.run("para.heading1", json!({})).unwrap();
    a.run("text.newParagraph", json!({})).unwrap();
    a.run("text.newParagraph", json!({})).unwrap();
    a.run("text.insert", json!({"text": "Some words that go on for a while. ".repeat(12)})).unwrap();
    let body = a.session.layout().pages[0].body;
    let m = marks(&mut a, BOTH);
    assert_eq!(m.paras.len(), 3);
    assert!(m.paras.iter().all(|p| p.in_margin && p.left <= body.x + 1.0 && p.bottom > p.top), "{m:?}");
    assert!(m.paras.windows(2).all(|w| w[0].bottom <= w[1].top + 0.5), "{m:?}");
    assert_ne!(m.paras[0].number, m.paras[1].number);
    assert_eq!(m.paras[1].number, m.paras[2].number);
    assert!(m.paras[2].bottom - m.paras[2].top > 2.0 * (m.paras[1].bottom - m.paras[1].top), "the bar covers every line");
    assert!(m.direct.is_empty(), "styled text has no direct formatting: {m:?}");
}

/// In a table only the first cell of a row has a marker: any other would lie over the cell before it.
#[test]
fn table_paragraphs_are_marked_in_the_first_column_only() {
    let mut a = app();
    a.run("insert.table", json!({"rows": 2, "cols": 3})).unwrap();
    let layout = a.session.layout();
    let cells: Vec<_> = layout.pages[0].items.iter().filter(|it| matches!(it, Placed::Lines { path, .. } if path.0.len() > 1)).collect();
    assert_eq!(cells.len(), 6);
    let m = marks(&mut a, BOTH);
    assert_eq!(m.paras.iter().filter(|p| !p.in_margin).count(), 2, "{m:?}");
}

/// A character style and hand formatting outline just their own text, each only while its marker is on.
#[test]
fn outlines_cover_only_the_formatted_text() {
    let mut a = app();
    a.run("text.insert", json!({"text": "plain styled bold plain"})).unwrap();
    let mut select = |from: usize, to: usize, id: &str, params| {
        a.run("select.range", json!({"anchor": Pos::body(0, from), "focus": Pos::body(0, to)})).unwrap();
        a.run(id, params).unwrap();
    };
    select(6, 12, "format.charStyle", json!({"style": "Emphasis"}));
    select(13, 17, "format.bold", json!({"value": true}));
    let layout = a.session.layout();
    let place = |from, to| layout.selection_rects(&a.session.doc, &Pos::body(0, from), &Pos::body(0, to), 0)[0].1;
    let (styled, bold) = (place(6, 12), place(13, 17));
    let m = marks(&mut a, BOTH);
    let same = |a: wordcraft_geom::Rect, b: wordcraft_geom::Rect| (a.x - b.x).abs() < 0.1 && (a.w - b.w).abs() < 0.1 && (a.y - b.y).abs() < 0.1;
    assert!(m.chars.len() == 1 && same(m.chars[0].0, styled), "{m:?} {styled:?}");
    assert!(m.direct.len() == 1 && same(m.direct[0], bold), "{m:?} {bold:?}");
    let m = marks(&mut a, Shown { styles: false, direct: true });
    assert!(m.paras.is_empty() && m.chars.is_empty() && m.direct.len() == 1);
}

/// The Styles pane's check boxes turn the markers on by keyboard, the page then names the styles it
/// shows, and the pane lists only the styles in use.
#[test]
fn the_pane_turns_markers_on_and_the_page_names_the_styles() {
    use egui_kittest::kittest::Queryable;
    let mut a = app();
    a.run("text.insert", json!({"text": "Title"})).unwrap();
    a.run("para.heading1", json!({})).unwrap();
    a.run("view.stylesPane", json!({"value": true})).unwrap();
    let mut h = crate::test_harness::builder().with_size(egui::vec2(1440.0, 900.0)).build_ui_state(
        |ui, app: &mut WordApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        a,
    );
    steps(&mut h, 6);
    assert!(h.query_by_label_contains("Style Markers: ").is_none());
    let listed = |h: &H, name| h.query_all_by_role_and_label(egui::accesskit::Role::ListItem, name).count();
    assert_eq!((listed(&h, "Heading 1"), listed(&h, "Caption")), (1, 1));
    h.get_by_role_and_label(egui::accesskit::Role::CheckBox, "Style Markers").focus();
    steps(&mut h, 2);
    h.key_press(egui::Key::Space);
    steps(&mut h, 4);
    assert!(h.state().session.view.style_markers);
    assert!(h.query_by_label_contains("Style Markers: Heading 1").is_some());
    assert_eq!((listed(&h, "Heading 1"), listed(&h, "Caption")), (1, 0), "only the styles in use are listed");
}
