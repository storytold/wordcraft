use super::{run, s};
use crate::Session;
use serde_json::json;
use wordcraft_doc::props::{Align, ParaProps};
use wordcraft_doc::{Paragraph, Pos};

const FIRST: &str = "Quartz orbit";
const SECOND: &str = "Harbor signal";
const THIRD: &str = "Meadow relay";

fn select(session: &mut Session, anchor: Pos, focus: Pos) {
    run(session, "select.range", json!({"anchor": anchor, "focus": focus}));
}

fn para(session: &Session, block: usize) -> &Paragraph {
    session.doc.para_at(&Pos::body(block, 0)).unwrap()
}

fn styled_paragraphs(second: &str) -> Session {
    let mut session = s();
    run(&mut session, "document.setText", json!({"text": format!("{FIRST}\n{second}\n{THIRD}")}));
    for (block, text, align) in [(0, FIRST, "right"), (1, second, "center"), (2, THIRD, "justify")] {
        select(&mut session, Pos::body(block, 0), Pos::body(block, text.len()));
        run(&mut session, "para.align", json!({"value": align}));
        run(&mut session, "para.indents", json!({"left": 18.0}));
        run(&mut session, "format.bold", json!({"value": true}));
    }
    session
}

#[test]
fn clear_formatting_keeps_paragraph_properties_for_partial_text() {
    let mut session = styled_paragraphs(SECOND);
    let before = para(&session, 0).props.clone();
    select(&mut session, Pos::body(0, 1), Pos::body(0, 5));
    run(&mut session, "format.clear", json!({}));
    assert_eq!(para(&session, 0).props.align, Some(Align::Right));
    assert_eq!(para(&session, 0).props, before);
    assert_eq!(para(&session, 0).props_of_char(0).bold, Some(true));
    assert_eq!(para(&session, 0).props_of_char(1).bold, None);
    assert_eq!(para(&session, 0).props_of_char(4).bold, None);
    assert_eq!(para(&session, 0).props_of_char(5).bold, Some(true));

    run(&mut session, "edit.undo", json!({}));
    assert_eq!(para(&session, 0).props_of_char(1).bold, Some(true));
    run(&mut session, "edit.redo", json!({}));
    assert_eq!(para(&session, 0).props_of_char(1).bold, None);
    assert_eq!(para(&session, 0).props, before);
}

#[test]
fn clear_formatting_keeps_paragraph_properties_when_selecting_the_first_word() {
    let mut session = styled_paragraphs(SECOND);
    let before = para(&session, 0).props.clone();
    let end = FIRST.find(' ').unwrap();
    select(&mut session, Pos::body(0, 0), Pos::body(0, end));
    run(&mut session, "format.clear", json!({}));
    assert_eq!(para(&session, 0).props, before);
    assert_eq!(para(&session, 0).props_of_char(0).bold, None);
    assert_eq!(para(&session, 0).props_of_char(end).bold, Some(true));
}

#[test]
fn clear_formatting_keeps_paragraph_properties_for_partial_text_with_its_break() {
    let mut session = styled_paragraphs(SECOND);
    let before = para(&session, 0).props.clone();
    let neighbor = para(&session, 1).clone();
    let start = FIRST.find("orbit").unwrap();
    select(&mut session, Pos::body(1, 0), Pos::body(0, start));
    run(&mut session, "format.clear", json!({}));
    assert_eq!(para(&session, 0).props, before);
    assert_eq!(para(&session, 0).props_of_char(start - 1).bold, Some(true));
    assert_eq!(para(&session, 0).props_of_char(start).bold, None);
    assert_eq!(para(&session, 1), &neighbor);
}

#[test]
fn clear_formatting_leaves_an_unselected_empty_paragraph_mark_styled() {
    let mut session = styled_paragraphs("");
    assert_eq!(para(&session, 1).mark.bold, Some(true));
    select(&mut session, Pos::body(0, FIRST.find("orbit").unwrap()), Pos::body(1, 0));
    run(&mut session, "format.clear", json!({}));
    assert_eq!(para(&session, 1).mark.bold, Some(true));
    assert_eq!(para(&session, 1).props.align, Some(Align::Center));
}

#[test]
fn clear_formatting_resets_paragraph_properties_for_full_text_or_caret() {
    let at_word = FIRST.find("orbit").unwrap() + 2;
    for (start, end) in [(0, Pos::body(0, FIRST.len())), (0, Pos::body(1, 0)), (at_word, Pos::body(0, at_word))] {
        let mut session = styled_paragraphs(SECOND);
        let neighbor = para(&session, 1).clone();
        select(&mut session, Pos::body(0, start), end);
        run(&mut session, "format.clear", json!({}));
        assert_eq!(para(&session, 0).props, ParaProps::default());
        assert_eq!(para(&session, 0).props_of_char(at_word).bold, None);
        assert_eq!(para(&session, 1), &neighbor);
    }
}

#[test]
fn clear_formatting_resets_paragraph_properties_across_selected_text() {
    let mut session = styled_paragraphs(SECOND);
    let unselected = para(&session, 2).clone();
    select(&mut session, Pos::body(0, 2), Pos::body(1, 3));
    run(&mut session, "format.clear", json!({}));
    assert_eq!(para(&session, 0).props, ParaProps::default());
    assert_eq!(para(&session, 1).props, ParaProps::default());
    assert_eq!(para(&session, 0).props_of_char(1).bold, Some(true));
    assert_eq!(para(&session, 0).props_of_char(2).bold, None);
    assert_eq!(para(&session, 1).props_of_char(2).bold, None);
    assert_eq!(para(&session, 1).props_of_char(3).bold, Some(true));
    assert_eq!(para(&session, 2), &unselected);
}

#[test]
fn clear_formatting_resets_paragraph_properties_across_column_rows() {
    let mut session = styled_paragraphs("Quartz comet");
    for block in [0, 1] {
        select(&mut session, Pos::body(block, 0), Pos::body(block, 0));
        run(&mut session, "para.align", json!({"value": "left"}));
    }
    let rows = run(&mut session, "select.column", json!({"anchor": Pos::body(0, 1), "focus": Pos::body(1, 4)}));
    assert_eq!(rows["rows"], json!(["uar", "uar"]));
    run(&mut session, "format.clear", json!({}));
    for block in [0, 1] {
        assert_eq!(para(&session, block).props, ParaProps::default());
        assert_eq!(para(&session, block).props_of_char(0).bold, Some(true));
        assert_eq!(para(&session, block).props_of_char(1).bold, None);
    }
}
