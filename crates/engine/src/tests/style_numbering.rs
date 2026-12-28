//! Styles that take their list from the selection (#12364).

use super::{para_style, run, s};
use crate::Session;
use serde_json::json;
use wordcraft_doc::Pos;
use wordcraft_doc::props::NumRef;

/// "one" and "two" in a decimal list, "two" a level deeper, then "plain" in Normal.
fn list_then_plain() -> Session {
    let mut s = s();
    run(&mut s, "document.setText", json!({"text": "one\ntwo\nplain"}));
    select(&mut s, 0, 1);
    run(&mut s, "para.numbering", json!({}));
    select(&mut s, 1, 1);
    run(&mut s, "para.indent", json!({}));
    s
}

fn select(s: &mut Session, from: usize, to: usize) {
    let end = s.doc.para_at(&Pos::body(to, 0)).unwrap().len();
    run(s, "select.range", json!({"anchor": Pos::body(from, 0), "focus": Pos::body(to, end)}));
}

fn direct(s: &Session, block: usize) -> Option<NumRef> {
    s.doc.para_at(&Pos::body(block, 0)).unwrap().props.numbering
}

fn effective(s: &Session, block: usize) -> Option<NumRef> {
    s.doc.styles.resolve_para(&s.doc.para_at(&Pos::body(block, 0)).unwrap().props).numbering
}

#[test]
fn update_to_match_gives_the_style_the_selections_list() {
    let mut s = list_then_plain();
    let item = direct(&s, 1).expect("a list item");
    assert_eq!(item.level, 1);
    select(&mut s, 1, 1);
    run(&mut s, "styles.updateToMatch", json!({"style": "Heading2"}));
    let h2 = s.doc.styles.get("Heading2").unwrap();
    assert_eq!(h2.para.numbering, Some(item));
    assert_eq!((h2.para.indent_left, h2.para.indent_first), (None, None), "the list level gives the indents, not List Paragraph");
    assert_eq!((direct(&s, 1), effective(&s, 1)), (None, Some(item)), "the item now follows the style");

    select(&mut s, 2, 2);
    run(&mut s, "styles.apply", json!({"style": "Heading2"}));
    assert_eq!(effective(&s, 2), Some(item), "applying the style numbers a plain paragraph");

    run(&mut s, "edit.undo", json!({}));
    run(&mut s, "edit.undo", json!({}));
    assert_eq!(s.doc.styles.get("Heading2").unwrap().para.numbering, None);
    assert_eq!(direct(&s, 1), Some(item));
}

#[test]
fn update_to_match_keeps_other_levels_and_direct_indents() {
    let mut s = list_then_plain();
    let (first, second) = (direct(&s, 0), direct(&s, 1));
    select(&mut s, 0, 1);
    // The same indent List Paragraph has: it must still win over the list level's.
    let left = s.doc.styles.get("ListParagraph").unwrap().para.indent_left.unwrap();
    run(&mut s, "para.set", json!({"props": {"indentLeft": left}}));
    run(&mut s, "styles.updateToMatch", json!({"style": "ListParagraph"}));
    let style = s.doc.styles.get("ListParagraph").unwrap();
    assert_eq!((style.para.numbering, style.para.indent_left), (first, Some(left)));
    assert_eq!((direct(&s, 0), direct(&s, 1)), (None, second), "the deeper item keeps its level");
    assert_eq!(s.doc.para_at(&Pos::body(1, 0)).unwrap().props.indent_left, Some(left), "and its indent");
}

#[test]
fn update_to_match_an_unnumbered_selection_keeps_the_styles_list() {
    let mut s = list_then_plain();
    let item = direct(&s, 0);
    select(&mut s, 0, 0);
    run(&mut s, "styles.updateToMatch", json!({"style": "Heading1"}));
    select(&mut s, 2, 2);
    run(&mut s, "styles.updateToMatch", json!({"style": "Heading1"}));
    assert_eq!(s.doc.styles.get("Heading1").unwrap().para.numbering, item);
}

#[test]
fn update_normal_to_match_a_list_item_does_not_number_every_style() {
    let mut s = list_then_plain();
    let item = direct(&s, 0);
    select(&mut s, 0, 0);
    run(&mut s, "styles.updateToMatch", json!({"style": "Normal"}));
    assert_eq!(s.doc.styles.get("Normal").unwrap().para.numbering, None);
    assert_eq!((direct(&s, 0), effective(&s, 2)), (item, None));
}

#[test]
fn a_style_updated_from_another_numbered_style_takes_its_list_and_indent() {
    let mut s = list_then_plain();
    let item = direct(&s, 0);
    select(&mut s, 0, 0);
    run(&mut s, "para.set", json!({"props": {"indentLeft": 50.0}}));
    run(&mut s, "styles.updateToMatch", json!({"style": "Heading1"}));
    run(&mut s, "styles.updateToMatch", json!({"style": "Heading3"}));
    let h3 = s.doc.styles.get("Heading3").unwrap();
    assert_eq!((h3.para.numbering, h3.para.indent_left), (item, Some(50.0)));
}

#[test]
fn a_style_created_from_a_list_item_numbers_text_and_survives_docx() {
    let mut s = list_then_plain();
    let (first, second) = (direct(&s, 0), direct(&s, 1));
    // The focus, on "one", gives the style its formatting.
    run(&mut s, "select.range", json!({"anchor": Pos::body(1, 3), "focus": Pos::body(0, 0)}));
    let id = run(&mut s, "styles.create", json!({"name": "Clause"}))["id"].as_str().unwrap().to_string();
    assert_eq!(s.doc.styles.get(&id).unwrap().para.numbering, first);
    assert_eq!((direct(&s, 0), direct(&s, 1)), (None, second), "the deeper item keeps its level");
    select(&mut s, 2, 2);
    run(&mut s, "styles.apply", json!({"style": "Clause"}));
    assert_eq!(para_style(&s, 2), Some(id.clone()));
    assert_eq!(effective(&s, 2), first);

    let back = wordcraft_docx::read(&wordcraft_docx::write(&s.doc).unwrap()).unwrap();
    let list = back.styles.get(&id).unwrap().para.numbering.expect("the saved style keeps its list");
    assert_eq!(list.level, 0);
    assert!(back.numbering.level(list.num, 0).is_some());
}

#[test]
fn update_to_match_leaves_a_paragraph_the_selection_only_touches_at_its_start() {
    let mut s = s();
    run(&mut s, "document.setText", json!({"text": "one\ntwo"}));
    select(&mut s, 0, 1);
    run(&mut s, "para.numbering", json!({}));
    let item = direct(&s, 0).expect("a list item");
    assert_eq!(direct(&s, 1), Some(item));
    run(&mut s, "select.range", json!({"anchor": Pos::body(0, 0), "focus": Pos::body(1, 0)}));
    run(&mut s, "styles.updateToMatch", json!({"style": "Heading2"}));
    assert_eq!(s.doc.styles.get("Heading2").unwrap().para.numbering, Some(item));
    assert_eq!(direct(&s, 0), None, "the selected item follows the style");
    assert_eq!(direct(&s, 1), Some(item), "the item the selection ends before keeps its own number");
    assert_eq!(s.doc.para_at(&Pos::body(1, 0)).unwrap().props.style.as_deref(), Some("ListParagraph"), "and its style");
}

#[test]
fn rejecting_a_tracked_update_gives_the_style_back_its_inherited_list() {
    let mut s = list_then_plain();
    let item = direct(&s, 0).expect("a list item");
    let other = NumRef { num: item.num + 100, level: 0 };
    {
        let sheet = std::sync::Arc::make_mut(&mut s.doc.styles);
        sheet.get_mut("Heading1").unwrap().para.numbering = Some(other);
        sheet.get_mut("Heading1").unwrap().numbering_from_base = false;
        let h2 = sheet.get_mut("Heading2").unwrap();
        h2.based_on = Some("Heading1".into());
        h2.para.numbering = Some(NumRef { num: other.num, level: 1 });
        h2.numbering_from_base = true;
    }
    run(&mut s, "review.trackChanges", json!({"value": true}));
    select(&mut s, 0, 0);
    run(&mut s, "styles.updateToMatch", json!({"style": "Heading2"}));
    let h2 = s.doc.styles.get("Heading2").unwrap();
    assert_eq!((h2.para.numbering, h2.numbering_from_base), (Some(item), false));
    assert!(h2.para_change.is_some() && h2.old_numbering_from_base);

    run(&mut s, "review.rejectAll", json!({}));
    let h2 = s.doc.styles.get("Heading2").unwrap();
    assert_eq!(h2.para.numbering, Some(NumRef { num: other.num, level: 1 }));
    assert!(h2.numbering_from_base && !h2.old_numbering_from_base, "the style follows its base's list again");
    let next = NumRef { num: other.num + 1, level: 0 };
    run(&mut s, "review.trackChanges", json!({"value": false}));
    run(&mut s, "styles.modify", json!({"style": "Heading1", "para": {"numbering": next}}));
    assert_eq!(s.doc.styles.get("Heading2").unwrap().para.numbering, Some(NumRef { num: next.num, level: 1 }));
}

/// Heading1 gives list `other`; "two" (block 1) is in it through that style, the rest as set up by
/// `list_then_plain`.
fn with_heading_item(s: &mut Session) -> NumRef {
    let other = NumRef { num: direct(s, 0).unwrap().num + 100, level: 0 };
    std::sync::Arc::make_mut(&mut s.doc.styles).get_mut("Heading1").unwrap().para.numbering = Some(other);
    s.doc.para_mut(Pos::body(0, 0).story, &Pos::body(2, 0).path).unwrap().props.style = Some("Heading1".into());
    other
}

#[test]
fn update_to_match_keeps_a_selected_items_number_from_another_style() {
    let mut s = list_then_plain();
    let other = with_heading_item(&mut s);
    let item = direct(&s, 0).unwrap();
    assert_eq!(effective(&s, 2), Some(other));
    run(&mut s, "select.range", json!({"anchor": Pos::body(0, 0), "focus": Pos::body(2, 5)}));
    run(&mut s, "styles.updateToMatch", json!({"style": "Heading2"}));
    assert_eq!(s.doc.styles.get("Heading2").unwrap().para.numbering, Some(item));
    assert_eq!(effective(&s, 2), Some(other), "the item in another list keeps its number");
    assert_eq!(para_style(&s, 2), Some("Heading2".into()));
}

#[test]
fn a_new_style_keeps_a_selected_items_number_from_another_style_and_a_numbering_switched_off() {
    let mut s = list_then_plain();
    let other = with_heading_item(&mut s);
    let off = NumRef { num: 0, level: 0 };
    s.doc.para_mut(Pos::body(0, 0).story, &Pos::body(1, 0).path).unwrap().props.numbering = Some(off);
    run(&mut s, "select.range", json!({"anchor": Pos::body(2, 5), "focus": Pos::body(0, 0)}));
    run(&mut s, "styles.create", json!({"name": "Clause"}));
    assert_eq!(effective(&s, 2), Some(other), "the number from its old style stays");
    assert_eq!(direct(&s, 1), Some(off), "numbering switched off stays off");
}

fn heading_inheriting(s: &mut Session, list: NumRef) {
    let sheet = std::sync::Arc::make_mut(&mut s.doc.styles);
    sheet.get_mut("Heading1").unwrap().para.numbering = Some(NumRef { num: list.num, level: 0 });
    sheet.get_mut("Heading1").unwrap().numbering_from_base = false;
    let h2 = sheet.get_mut("Heading2").unwrap();
    h2.based_on = Some("Heading1".into());
    h2.para.numbering = Some(list);
    h2.numbering_from_base = true;
}

#[test]
fn updating_a_style_to_the_list_it_inherits_keeps_it_inheriting() {
    let mut s = list_then_plain();
    let item = direct(&s, 0).unwrap();
    heading_inheriting(&mut s, NumRef { num: item.num, level: 0 });
    run(&mut s, "review.trackChanges", json!({"value": true}));
    select(&mut s, 0, 0);
    run(&mut s, "styles.updateToMatch", json!({"style": "Heading2"}));
    assert!(s.doc.styles.get("Heading2").unwrap().numbering_from_base);
}

#[test]
fn putting_a_tracked_styles_inherited_list_back_makes_it_inherit_again() {
    let mut s = list_then_plain();
    let item = direct(&s, 0).unwrap();
    let inherited = NumRef { num: item.num + 100, level: 1 };
    heading_inheriting(&mut s, inherited);
    run(&mut s, "review.trackChanges", json!({"value": true}));
    run(&mut s, "styles.modify", json!({"style": "Heading2", "para": {"numbering": item}}));
    let h2 = s.doc.styles.get("Heading2").unwrap();
    assert!(!h2.numbering_from_base && h2.old_numbering_from_base && h2.para_change.is_some());
    // The recorded start is the style's list again: there is no change left to reject.
    run(&mut s, "styles.modify", json!({"style": "Heading2", "para": {"numbering": inherited}}));
    let h2 = s.doc.styles.get("Heading2").unwrap();
    assert_eq!(h2.para.numbering, Some(inherited));
    assert!(h2.para_change.is_none(), "{:?}", h2.para_change);
    assert!(h2.numbering_from_base && !h2.old_numbering_from_base);
}

#[test]
fn an_item_keeping_its_number_from_another_style_keeps_that_styles_indents() {
    for create in [false, true] {
        let mut s = list_then_plain();
        let other = with_heading_item(&mut s);
        std::sync::Arc::make_mut(&mut s.doc.styles).get_mut("Heading1").unwrap().para.indent_left = Some(72.0);
        let at = |s: &Session| {
            let p = s.doc.para_at(&Pos::body(2, 0)).unwrap();
            (p.props.numbering, p.props.indent_left)
        };
        assert_eq!(effective(&s, 2), Some(other));
        if create {
            run(&mut s, "select.range", json!({"anchor": Pos::body(2, 5), "focus": Pos::body(0, 0)}));
            run(&mut s, "styles.create", json!({"name": "Clause"}));
        } else {
            run(&mut s, "select.range", json!({"anchor": Pos::body(0, 0), "focus": Pos::body(2, 5)}));
            run(&mut s, "styles.updateToMatch", json!({"style": "Heading2"}));
        }
        assert_eq!(at(&s), (Some(other), Some(72.0)), "create: {create}");
    }
}
