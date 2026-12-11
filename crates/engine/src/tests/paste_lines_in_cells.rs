//! Several lines of text pasted in a table cell go one line per cell down the column, adding the
//! rows they need (#6397).

use std::sync::Arc;

use serde_json::json;
use wordcraft_doc::{Block, Cell, Document, Paragraph, Path, Pos, StoryRef, Table, para_block};

use crate::cmd::table::cell_text;
use crate::{Selection, Session};

fn dest(rows: usize, cols: usize, row: usize, col: usize) -> Session {
    let mut t = Table::new(rows, cols, 200.0);
    for (r, rw) in t.rows.iter_mut().enumerate() {
        for (c, cell) in rw.cells.iter_mut().enumerate() {
            cell.blocks = Cell::with_text(&format!("d{}{}", r + 1, c + 1)).blocks;
        }
    }
    let mut d = Document::new();
    d.body = vec![Arc::new(Block::Table(t)), para_block(Paragraph::new())];
    let mut s = Session::new(d);
    s.sel = Selection::caret(Pos::new(StoryRef::Body, Path(vec![0, row as u32, col as u32, 0]), 0));
    s
}

fn grid(s: &Session) -> Vec<Vec<String>> {
    let t = s.doc.body[0].as_table().unwrap();
    t.rows.iter().map(|r| r.cells.iter().map(cell_text).collect()).collect()
}

#[test]
fn lines_fill_cells_down_and_add_rows() {
    let mut s = dest(3, 2, 1, 1);
    s.run("edit.paste", &json!({"text": "one\r\ntwo\r\nthree\r\n", "privateClipboard": false})).unwrap();
    assert_eq!(grid(&s), vec![vec!["d11", "d12"], vec!["d21", "one"], vec!["d31", "two"], vec!["", "three"]]);
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!(grid(&s).len(), 3);
}

#[test]
fn lines_in_the_first_column_of_a_one_column_table_overwrite_and_do_not_insert_rows() {
    let mut s = dest(2, 1, 0, 0);
    s.run("edit.paste", &json!({"text": "a\nb\nc", "privateClipboard": false})).unwrap();
    assert_eq!(grid(&s), vec![vec!["a"], vec!["b"], vec!["c"]]);
}

#[test]
fn lines_over_selected_cells_fill_from_their_top_left() {
    let mut s = dest(3, 2, 1, 1);
    crate::cmd::table::extend_selection(&mut s, Pos::new(StoryRef::Body, Path(vec![0, 2, 1, 0]), 0));
    assert!(s.cell_range().is_some());
    s.run("edit.paste", &json!({"text": "x\ny", "privateClipboard": false})).unwrap();
    assert_eq!(grid(&s), vec![vec!["d11", "d12"], vec!["d21", "x"], vec!["d31", "y"]]);
}

#[test]
fn one_line_stays_in_the_cell() {
    let mut s = dest(3, 2, 0, 0);
    s.run("edit.paste", &json!({"text": "x\n", "privateClipboard": false})).unwrap();
    let g = grid(&s);
    assert_eq!(g.len(), 3);
    assert_eq!(g[0][0], "x\nd11");
    assert_eq!(g[1][0], "d21");
}

#[test]
fn keep_text_only_puts_all_lines_in_one_cell() {
    let mut s = dest(3, 2, 0, 0);
    s.run("edit.pasteText", &json!({"text": "a\nb"})).unwrap();
    let g = grid(&s);
    assert_eq!(g.len(), 3);
    assert_eq!(g[0][0], "a\nbd11");
    assert_eq!(g[1][0], "d21");
}

#[test]
fn lines_outside_a_table_stay_paragraphs() {
    let mut s = dest(1, 1, 0, 0);
    s.sel = Selection::caret(Pos::new(StoryRef::Body, Path(vec![1]), 0));
    s.run("edit.paste", &json!({"text": "a\nb", "privateClipboard": false})).unwrap();
    assert_eq!(grid(&s).len(), 1);
    assert!(s.doc.body.len() > 2);
}

#[test]
fn cr_lf_crlf_and_paragraph_separators_all_end_a_line() {
    let mut s = dest(4, 1, 0, 0);
    s.run("edit.paste", &json!({"text": "a\rb\nc\r\nd", "privateClipboard": false})).unwrap();
    assert_eq!(grid(&s), vec![vec!["a"], vec!["b"], vec!["c"], vec!["d"]]);
    let mut s = dest(2, 1, 0, 0);
    s.run("edit.paste", &json!({"text": "x\u{2029}y", "privateClipboard": false})).unwrap();
    assert_eq!(grid(&s), vec![vec!["x"], vec!["y"]]);
}

#[test]
fn only_the_final_line_break_is_dropped_blank_lines_before_it_stay_rows() {
    let mut s = dest(3, 1, 0, 0);
    s.run("edit.paste", &json!({"text": "a\nb\n\n", "privateClipboard": false})).unwrap();
    assert_eq!(grid(&s), vec![vec!["a"], vec!["b"], vec![""]]);
}

#[test]
fn right_to_left_lines_make_right_to_left_paragraphs() {
    let mut s = dest(2, 1, 0, 0);
    s.run("edit.paste", &json!({"text": "שלום\nمرحبا", "privateClipboard": false})).unwrap();
    let t = s.doc.body[0].as_table().unwrap();
    for row in &t.rows {
        let Block::Para(p) = &*row.cells[0].blocks[0] else { panic!("a paragraph") };
        assert_eq!(p.props.bidi, Some(true));
    }
}

#[test]
fn an_empty_pasted_line_keeps_the_destination_formatting_for_typing() {
    let mut s = dest(3, 1, 0, 0);
    s.run("format.size", &json!({"size": 24})).unwrap();
    let want = s.typing_props().size;
    assert!(want.is_some());
    s.run("edit.paste", &json!({"text": "a\n\nb", "privateClipboard": false})).unwrap();
    let t = s.doc.body[0].as_table().unwrap();
    let Block::Para(p) = &*t.rows[1].cells[0].blocks[0] else { panic!("a paragraph") };
    assert!(p.text.is_empty());
    assert_eq!(p.mark.size, want);
}

#[test]
fn a_copied_paragraph_with_the_start_of_the_next_stays_in_the_cell() {
    use crate::cmd::paste::{Pasted, lines_as_cells};
    use wordcraft_doc::edit::Fragment;
    let mut s = dest(3, 1, 0, 0);
    let one = Fragment::new(
        vec![Block::Para(Paragraph::with_text("a", Default::default())), Block::Para(Paragraph::new())],
        Default::default(),
        Default::default(),
    );
    assert!(lines_as_cells(&mut s, &Pasted::Fragment(one)).is_none());
    let two = Fragment::new(
        vec![Block::Para(Paragraph::with_text("a", Default::default())), Block::Para(Paragraph::new()), Block::Para(Paragraph::new())],
        Default::default(),
        Default::default(),
    );
    let t = lines_as_cells(&mut s, &Pasted::Fragment(two)).expect("two rows");
    let Block::Table(t) = &t.blocks[0] else { panic!("a table") };
    assert_eq!(t.rows.len(), 2);
}

#[test]
fn lines_pasted_over_a_block_selection_in_a_cell_replace_only_that_text() {
    let mut s = dest(2, 1, 0, 0);
    let mut t = s.doc.body[0].as_table().unwrap().clone();
    t.rows[0].cells[0].blocks = Cell::with_text("prefix KEEP suffix").blocks;
    s.doc.body[0] = Arc::new(Block::Table(t));
    let at = |off| Pos::new(StoryRef::Body, Path(vec![0, 0, 0, 0]), off);
    s.run("select.column", &json!({"anchor": at(7), "focus": at(11)})).unwrap();
    s.run("edit.paste", &json!({"text": "a\nb", "privateClipboard": false})).unwrap();
    let g = grid(&s);
    assert_eq!(g.len(), 2);
    assert_eq!(g[0][0], "prefix a\nb suffix");
    assert_eq!(g[1][0], "d21");
}

#[test]
fn a_clipboard_item_pasted_over_a_block_selection_in_a_cell_replaces_only_that_text() {
    for id in ["edit.pasteClipboardItem", "edit.pasteAllClipboard"] {
        let mut s = dest(2, 1, 0, 0);
        let mut t = s.doc.body[0].as_table().unwrap().clone();
        t.rows[0].cells[0].blocks = Cell::with_text("prefix KEEP suffix").blocks;
        s.doc.body[0] = Arc::new(Block::Table(t));
        let item = wordcraft_doc::edit::Fragment::new(
            vec![Block::Para(Paragraph::with_text("a", Default::default())), Block::Para(Paragraph::with_text("b", Default::default()))],
            Default::default(),
            Default::default(),
        );
        s.clip_history.push(&item, "a\nb");
        let at = |off| Pos::new(StoryRef::Body, Path(vec![0, 0, 0, 0]), off);
        s.run("select.column", &json!({"anchor": at(7), "focus": at(11)})).unwrap();
        s.run(id, &json!({"index": 0})).unwrap();
        let g = grid(&s);
        assert_eq!(g[0][0], "prefix a\nb suffix", "{id}");
        assert_eq!(g[1][0], "d21", "{id}");
    }
}

#[test]
fn a_clipboard_item_of_lines_over_selected_cells_fills_them() {
    for id in ["edit.pasteClipboardItem", "edit.pasteAllClipboard"] {
        let mut s = dest(2, 2, 0, 0);
        crate::cmd::table::extend_selection(&mut s, Pos::new(StoryRef::Body, Path(vec![0, 1, 0, 0]), 0));
        assert!(s.cell_range().is_some());
        let item = wordcraft_doc::edit::Fragment::new(
            vec![Block::Para(Paragraph::with_text("a", Default::default())), Block::Para(Paragraph::with_text("b", Default::default()))],
            Default::default(),
            Default::default(),
        );
        s.clip_history.push(&item, "a\nb");
        s.run(id, &json!({"index": 0})).unwrap();
        assert_eq!(grid(&s), vec![vec!["a", "d12"], vec!["b", "d22"]], "{id}");
    }
}

#[test]
fn lines_up_to_the_row_limit_become_cells_and_one_more_does_not() {
    use crate::cmd::paste::{Pasted, lines_as_cells};
    use wordcraft_doc::table::MAX_ROWS;
    let rows = |f: Option<wordcraft_doc::edit::Fragment>| f.map(|f| f.blocks[0].as_table().map_or(0, |t| t.rows.len()));
    let mut s = dest(1, 1, 0, 0);
    let at_limit = vec!["x"; MAX_ROWS].join("\n");
    assert_eq!(rows(lines_as_cells(&mut s, &Pasted::Text(at_limit.clone()))), Some(MAX_ROWS));
    assert_eq!(rows(lines_as_cells(&mut s, &Pasted::Text(format!("{at_limit}\n")))), Some(MAX_ROWS));
    let over = format!("{at_limit}\nx");
    assert!(lines_as_cells(&mut s, &Pasted::Text(over.clone())).is_none());
    assert!(lines_as_cells(&mut s, &Pasted::Text(format!("{over}\n"))).is_none());
}
