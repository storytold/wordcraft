//! Enter at the very start of the first cell of a table that is the first block of the document
//! puts an empty paragraph above the table and the caret in it, as in Word (#8143); anywhere else
//! Enter breaks the cell's paragraph as before.

use serde_json::{Value, json};
use wordcraft_doc::Block;

use crate::Session;

fn run(s: &mut Session, id: &str, v: Value) -> Value {
    s.run(id, &v).unwrap_or_else(|e| panic!("{id}: {e}"))
}

/// The body as one string per block: a paragraph's text, or `T[..]` listing each row's
/// first-cell paragraphs joined by `/`.
fn shape(s: &Session) -> Vec<String> {
    s.doc
        .body
        .iter()
        .map(|b| match &**b {
            Block::Para(p) => p.text.clone(),
            Block::Table(t) => {
                let rows: Vec<String> = t
                    .rows
                    .iter()
                    .map(|r| r.cells[0].blocks.iter().filter_map(|b| b.as_para()).map(|p| p.text.clone()).collect::<Vec<_>>().join("/"))
                    .collect();
                format!("T[{}]", rows.join(","))
            }
        })
        .collect()
}

/// A two-row table (cell 1 = A1/A2, cell 2 = x), with `before` paragraphs above it.
fn doc(before: &[&str]) -> (Session, usize) {
    let mut text = String::new();
    for b in before {
        text.push_str(b);
        text.push('\n');
    }
    text.push_str("A1\tx\nA2\tx\n");
    let mut s = Session::new(wordcraft_doc::Document::from_text(&text));
    let t = before.len();
    let anchor = json!({"story": "body", "path": [t], "off": 0});
    let focus = json!({"story": "body", "path": [t + 1], "off": 2});
    run(&mut s, "select.range", json!({"anchor": anchor, "focus": focus}));
    run(&mut s, "table.fromText", json!({}));
    (s, t)
}

fn caret(s: &mut Session, t: usize, row: usize, col: usize, off: usize) {
    run(s, "caret.set", json!({"pos": {"story": "body", "path": [t, row, col, 0], "off": off}}));
}

fn v(xs: &[&str]) -> Vec<String> {
    xs.iter().map(|x| x.to_string()).collect()
}

#[test]
fn setup_puts_the_table_first() {
    let (s, t) = doc(&[]);
    assert_eq!(t, 0);
    assert_eq!(shape(&s), v(&["T[A1,A2]", ""]));
    let (s, t) = doc(&["before"]);
    assert_eq!(t, 1);
    assert_eq!(shape(&s), v(&["before", "T[A1,A2]", ""]));
}

#[test]
fn e1_enter_at_the_start_of_the_first_cell_adds_a_paragraph_above_the_table() {
    let (mut s, t) = doc(&[]);
    caret(&mut s, t, 0, 0, 0);
    run(&mut s, "text.newParagraph", json!({}));
    assert_eq!(shape(&s), v(&["", "T[A1,A2]", ""]));
    assert_eq!(s.sel.focus.path.0, vec![0], "caret in the new paragraph above the table");
    assert_eq!(s.sel.focus.off, 0);
    assert_eq!(s.sel.anchor, s.sel.focus);
    run(&mut s, "edit.undo", json!({}));
    assert_eq!(shape(&s), v(&["T[A1,A2]", ""]));
}

#[test]
fn e2_a_table_after_a_paragraph_breaks_the_cell_as_before() {
    let (mut s, t) = doc(&["before"]);
    caret(&mut s, t, 0, 0, 0);
    run(&mut s, "text.newParagraph", json!({}));
    assert_eq!(shape(&s), v(&["before", "T[/A1,A2]", ""]));
}

#[test]
fn e3_inside_the_first_cell_text_breaks_the_cell_as_before() {
    let (mut s, t) = doc(&[]);
    caret(&mut s, t, 0, 0, 1);
    run(&mut s, "text.newParagraph", json!({}));
    assert_eq!(shape(&s), v(&["T[A/1,A2]", ""]));
}

#[test]
fn e4_the_start_of_a_later_row_breaks_the_cell_as_before() {
    let (mut s, t) = doc(&[]);
    caret(&mut s, t, 1, 0, 0);
    run(&mut s, "text.newParagraph", json!({}));
    assert_eq!(shape(&s), v(&["T[A1,/A2]", ""]));
}

#[test]
fn e5_the_start_of_the_second_cell_breaks_that_cell_as_before() {
    let (mut s, t) = doc(&[]);
    caret(&mut s, t, 0, 1, 0);
    run(&mut s, "text.newParagraph", json!({}));
    assert_eq!(shape(&s), v(&["T[A1,A2]", ""]));
    let Block::Table(tb) = &*s.doc.body[0] else { panic!("table first") };
    assert_eq!(tb.rows[0].cells[1].blocks.len(), 2, "the second cell got the paragraph break");
}
