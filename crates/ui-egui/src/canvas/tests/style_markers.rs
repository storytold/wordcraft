//! Style markers: where they stand and what they mark.

use super::super::style_markers::{COLORS, Shown, page_marks, places, shades};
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
    assert!(m.chars.len() == 1 && same(m.chars[0].area.rect, styled), "{m:?} {styled:?}");
    assert!(m.direct.len() == 1 && same(m.direct[0].rect, bold), "{m:?} {bold:?}");
    let m = marks(&mut a, Shown { styles: false, direct: true });
    assert!(m.paras.is_empty() && m.chars.is_empty() && m.direct.len() == 1);
}

/// Formatting of an empty paragraph is on its mark, which is marked like text.
#[test]
fn an_empty_paragraphs_formatting_is_outlined() {
    let mut a = app();
    a.run("select.all", json!({})).unwrap();
    a.run("format.charStyle", json!({"style": "Emphasis"})).unwrap();
    a.run("format.size", json!({"size": 40})).unwrap();
    let m = marks(&mut a, BOTH);
    assert!(m.chars.len() == 1 && m.direct.len() == 1, "{m:?}");
    assert!(m.direct[0].rect.w > 0.0 && m.direct[0].rect.h > 0.0, "{m:?}");
}

/// A row of exact height cuts its text off, and the marks of that text with it.
#[test]
fn marks_end_where_an_exact_row_cuts_its_text() {
    let mut a = app();
    a.run("insert.table", json!({"rows": 1, "cols": 2})).unwrap();
    a.run("text.insert", json!({"text": "words that wrap in the cell ".repeat(12)})).unwrap();
    a.run("table.selectCell", json!({})).unwrap();
    a.run("format.charStyle", json!({"style": "Emphasis"})).unwrap();
    a.run("format.bold", json!({"value": true})).unwrap();
    a.run("para.alignCenter", json!({})).unwrap();
    let whole = marks(&mut a, BOTH);
    a.run("table.rowHeight", json!({"height": 30, "rule": "exact"})).unwrap();
    let cut = marks(&mut a, BOTH);
    let layout = a.session.layout();
    let cell = layout.pages[0].items.iter().find_map(|it| if let Placed::Cell { rect, clip: true, .. } = it { Some(*rect) } else { None }).unwrap();
    let inside = |top: f32, bottom: f32| top >= cell.y - 0.1 && bottom <= cell.bottom() + 0.1;
    assert!(cut.paras.iter().filter(|p| !p.in_margin).all(|p| inside(p.top, p.bottom)), "{cut:?}");
    assert!(cut.chars.iter().map(|m| m.area).chain(cut.direct.iter().copied()).all(|m| inside(m.rect.y, m.rect.bottom())), "{cut:?}");
    assert!(!cut.chars.is_empty() && cut.chars.len() < whole.chars.len(), "the lines that don't show have no marks");
}

/// The marks of a turned text box's text turn with the box, about its centre; the text round it stays.
#[test]
fn marks_turn_with_their_text_box() {
    let mut a = app();
    a.run("insert.textBox", json!({"text": "Side note", "width": 200, "height": 60})).unwrap();
    let (story, object) = {
        let layout = a.session.layout();
        let found = layout.pages[0].items.iter().find_map(|it| match it {
            Placed::Object { story, path, off, text_box: Some(id), .. } => {
                Some((wordcraft_doc::StoryRef::Part(*id), Pos { story: *story, path: path.clone(), off: *off }))
            }
            _ => None,
        });
        found.unwrap()
    };
    a.run("select.range", json!({"anchor": object, "focus": Pos { off: object.off + '\u{FFFC}'.len_utf8(), ..object.clone() }})).unwrap();
    a.run("arrange.rotation", json!({"degrees": 90})).unwrap();
    let m = marks(&mut a, BOTH);
    let layout = a.session.layout();
    let frame = layout.pages[0].items.iter().find_map(|it| if let Placed::Object { rect, .. } = it { Some(*rect) } else { None }).unwrap();
    let (boxed, body): (Vec<_>, Vec<_>) = m.paras.iter().partition(|p| p.story == story);
    let (x, y, spin) = boxed[0].spin.expect("the box is turned");
    assert!((x - frame.x - frame.w / 2.0).abs() < 0.1 && (y - frame.y - frame.h / 2.0).abs() < 0.1 && !spin.is_identity(), "{boxed:?}");
    assert!(!body.is_empty() && body.iter().all(|p| p.spin.is_none()), "{body:?}");
}

/// Beside a paragraph in a later column only the gap between the columns is free for its marker.
#[test]
fn a_later_columns_markers_have_only_the_gap() {
    let gap = |space: f32| {
        let mut a = app();
        a.run("text.insert", json!({"text": "Some words that go on for a while. ".repeat(20)})).unwrap();
        a.run("para.justify", json!({})).unwrap();
        a.run("text.newParagraph", json!({})).unwrap();
        a.run("layout.break", json!({"kind": "column"})).unwrap();
        a.run("text.insert", json!({"text": "Next column"})).unwrap();
        a.run("layout.columns", json!({"count": 2, "space": space})).unwrap();
        let m = marks(&mut a, BOTH);
        assert!(m.paras[0].room.is_none(), "nothing lies left of the first column: {m:?}");
        let last = m.paras.iter().max_by(|p, q| p.left.total_cmp(&q.left)).unwrap();
        assert!(last.left > m.paras[0].left + 50.0, "{m:?}");
        last.left - last.room.expect("the first column's text")
    };
    let (none, wide) = (gap(0.0), gap(36.0));
    assert!(none < 2.0 && wide > 20.0, "{none} {wide}");
}

/// The Styles pane's check boxes turn the markers on by keyboard, the page then names the styles it
/// shows, and the pane lists only the styles in use.
#[test]
fn the_pane_turns_markers_on_and_the_page_names_the_styles() {
    use egui_kittest::kittest::Queryable;
    let mut a = app();
    a.run("text.insert", json!({"text": "Title"})).unwrap();
    a.run("para.heading1", json!({})).unwrap();
    a.run("select.all", json!({})).unwrap();
    a.run("format.charStyle", json!({"style": "Emphasis"})).unwrap();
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
    assert!(h.query_by_label_contains("Style Markers: Heading 1, Emphasis").is_some());
    assert_eq!((listed(&h, "Heading 1"), listed(&h, "Caption")), (1, 0), "only the styles in use are listed");
}

/// The pane names the caret's style, then what was formatted by hand on top of it, and only that.
#[test]
fn the_current_style_lists_the_formatting_applied_by_hand() {
    use egui_kittest::kittest::Queryable;
    let mut a = app();
    a.run("text.insert", json!({"text": "Report"})).unwrap();
    a.run("para.style", json!({"style": "Subtitle"})).unwrap();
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
    assert!(h.query_by_label("Current style: Subtitle").is_some());
    h.state_mut().run("select.all", json!({})).unwrap();
    h.state_mut().run("format.bold", json!({"value": true})).unwrap();
    h.state_mut().run("para.alignCenter", json!({})).unwrap();
    steps(&mut h, 4);
    for applied in ["Centered", "Bold"] {
        assert!(h.query_all_by_label_contains("Current style: Subtitle + ").any(|n| format!("{n:?}").contains(applied)), "{applied}");
    }
}

/// Up to as many styles as there are colours, no two share one; past that every style still has one.
#[test]
fn styles_in_use_have_their_own_colours() {
    let distinct = |numbers: Vec<usize>| places(numbers).into_values().collect::<std::collections::HashSet<_>>().len();
    assert_eq!(distinct(vec![1, 1 + COLORS, 2, 2 + COLORS]), 4);
    assert_eq!(distinct((5..5 + COLORS).collect()), COLORS);
    assert_eq!(places((1..=COLORS + 3).collect()).len(), COLORS + 3);
}

/// In light and dark mode, on the paper and on the pane, every colour shows and no two look the same.
#[test]
fn colours_show_on_paper_and_pane_and_differ() {
    use craft::theme::{Appearance, Contrast, Mode, Rgba, Size, TextSize, contrast_ratio, non_text_contrast_min, resolve};
    let themes = craft::theme::builtins();
    let theme = themes.iter().find(|theme| theme.id.as_str() == craft::theme::SUITE_DEFAULT).unwrap();
    for mode in [Mode::Light, Mode::Dark] {
        let appearance =
            Appearance { mode, contrast: Contrast::Standard, size: Size::Compact, text_size: TextSize::default(), reduced_motion: false };
        let colors = resolve(theme, appearance, None).tokens.color;
        // On a page of any color, dark and mid-tone ones too, every colour shows.
        for ground in [Rgba::rgb(0x10, 0x20, 0x40), Rgba::rgb(0x80, 0x80, 0x80), Rgba::rgb(0xC0, 0x40, 0x40), Rgba::rgb(0xFF, 0xF2, 0xCC)] {
            for (at, color) in shades(&colors.data.series, ground).iter().enumerate() {
                let ratio = contrast_ratio(*color, ground);
                assert!(ratio >= non_text_contrast_min(Contrast::Standard), "{mode:?} {ground:?} {at}: {ratio}");
            }
        }
        for ground in [Rgba::WHITE, colors.surface.panel] {
            let all = shades(&colors.data.series, ground);
            for (at, a) in all.iter().enumerate() {
                let ratio = contrast_ratio(*a, ground);
                assert!(ratio >= non_text_contrast_min(Contrast::Standard), "{mode:?} {ground:?} {at}: {ratio}");
                for (other, b) in all.iter().enumerate().skip(at + 1) {
                    let (p, q) = (a.to_oklab(), b.to_oklab());
                    let apart = ((p.l - q.l).powi(2) + (p.a - q.a).powi(2) + (p.b - q.b).powi(2)).sqrt();
                    // About 0.02 is the least difference the eye sees in OKLab.
                    assert!(apart > 0.02, "{mode:?} {ground:?} {at} {other}: {apart}");
                }
            }
        }
    }
}
