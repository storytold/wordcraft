use super::*;
use serde_json::json;
use wordcraft_doc::props::Align;

fn table_session(rows: usize, cols: usize) -> Session {
    let mut s = Session::new(Document::new());
    s.run("insert.table", &json!({"rows": rows, "cols": cols})).unwrap();
    s
}

fn table_path(s: &Session) -> Path {
    Path(vec![s.doc.body.iter().position(|b| b.as_table().is_some()).unwrap() as u32])
}

fn first_table(s: &Session) -> Table {
    s.doc.body.iter().find_map(|b| b.as_table()).cloned().unwrap()
}

fn cell_pos(s: &Session, r: usize, c: usize) -> Pos {
    let mut path = table_path(s).0;
    path.extend([r as u32, c as u32, 0]);
    Pos { story: StoryRef::Body, path: Path(path), off: 0 }
}

/// Type "r{row}c{cell}" into every cell.
fn fill(s: &mut Session) {
    let t = first_table(s);
    for (r, row) in t.rows.iter().enumerate() {
        for c in 0..row.cells.len() {
            s.sel = Selection::caret(cell_pos(s, r, c));
            s.run("text.insert", &json!({"text": format!("r{r}c{c}")})).unwrap();
        }
    }
}

fn para(s: &Session, r: usize, c: usize) -> wordcraft_doc::Paragraph {
    s.doc.para(StoryRef::Body, &cell_pos(s, r, c).path).cloned().unwrap()
}

fn bold(s: &Session, r: usize, c: usize) -> bool {
    let p = para(s, r, c);
    if p.is_empty() { p.mark.bold == Some(true) } else { p.run_ranges().all(|(_, ch)| ch.bold == Some(true)) }
}

fn cell_rect(s: &mut Session, row: usize, cell: usize) -> Rect {
    s.layout().pages[0]
        .items
        .iter()
        .find_map(|it| match it {
            Placed::Cell { rect, row: r, cell: c, .. } if *r == row && *c == cell => Some(*rect),
            _ => None,
        })
        .unwrap()
}

fn spot_at(s: &mut Session, x: f32, y: f32) -> Option<Spot> {
    let l = s.layout();
    target_at(&l, &s.doc, StoryRef::Body, 0, x, y, REACH).map(|t| t.spot)
}

fn mid_y(r: Rect) -> f32 {
    r.y + r.h / 2.0
}

/// The areas around and in a table: column, row and cell selection areas, the insert buttons
/// and the move handle; borders stay the resize module's, the text the caret's.
#[test]
fn the_areas_of_a_table_are_found() {
    let mut s = table_session(3, 3);
    let (a, b) = (cell_rect(&mut s, 0, 0), cell_rect(&mut s, 0, 1));
    let (left, top) = (a.x, a.y);
    assert_eq!(spot_at(&mut s, b.x + b.w / 2.0, top - 3.0), Some(Spot::Column(1)));
    assert_eq!(spot_at(&mut s, b.x + b.w / 2.0, top + 1.0), Some(Spot::Column(1)));
    let r1 = cell_rect(&mut s, 1, 0);
    assert_eq!(spot_at(&mut s, left - 10.0, mid_y(r1)), Some(Spot::Row(1)));
    let c = cell_rect(&mut s, 1, 2);
    assert_eq!(spot_at(&mut s, c.x + 4.5, mid_y(c)), Some(Spot::Cell(1, 2)));
    assert_eq!(spot_at(&mut s, r1.x + 2.0, mid_y(r1)), Some(Spot::Cell(1, 0)), "the first column's edge has no resize border");
    assert_eq!(spot_at(&mut s, c.x + 20.0, mid_y(c)), None, "the text is the caret's");
    assert_eq!(spot_at(&mut s, b.x, mid_y(a)), None, "a column border resizes");
    assert_eq!(spot_at(&mut s, b.x, top - 8.0), Some(Spot::InsertColumn(1)));
    assert_eq!(spot_at(&mut s, left - 10.0, a.bottom()), Some(Spot::InsertRow(1)));
    assert_eq!(spot_at(&mut s, left - 10.0, top), Some(Spot::InsertRow(0)));
    let h = handle(&table_resize::tables_on(&s.layout(), &s.doc, 0)[0]);
    assert_eq!(spot_at(&mut s, h.x + h.w / 2.0, h.y + h.h / 2.0), Some(Spot::Handle));
    // Another story's tables aren't in reach.
    let l = s.layout();
    assert!(target_at(&l, &s.doc, StoryRef::Part(7), 0, b.x + b.w / 2.0, top - 3.0, REACH).is_none());
}

/// A selected column's text is its own cells', so the status bar and Word Count count only
/// them, not the cells between its ends in the text.
#[test]
fn a_selected_columns_text_is_its_cells() {
    let mut s = table_session(3, 3);
    fill(&mut s);
    let b = cell_rect(&mut s, 0, 1);
    s.run("table.selectAt", &json!({"page": 0, "x": b.x + b.w / 2.0, "y": b.y - 3.0})).unwrap();
    assert_eq!(s.selected_text(), "r0c1\nr1c1\nr2c1");
    assert_eq!(s.run("review.wordCount", &json!({})).unwrap()["words"], 3);
}

/// A click above a column selects just its cells: formatting, alignment and Delete leave the
/// cells between its ends alone, each one undo step; table commands take the column.
#[test]
fn a_selected_column_is_edited_cell_by_cell() {
    let mut s = table_session(3, 3);
    fill(&mut s);
    let b = cell_rect(&mut s, 0, 1);
    s.run("table.selectAt", &json!({"page": 0, "x": b.x + b.w / 2.0, "y": b.y - 3.0})).unwrap();
    let range = s.cell_range().cloned().unwrap();
    assert_eq!((range.rows, range.cols, range.stream), ((0, 2), (1, 1), false));
    assert_eq!(s.column_segments().unwrap().len(), 3);
    s.run("format.bold", &json!({})).unwrap();
    for r in 0..3 {
        assert!(bold(&s, r, 1), "row {r} of the column is bold");
        assert!(!bold(&s, r, 0) && !bold(&s, r, 2), "row {r}'s other cells aren't");
    }
    s.run("para.alignCenter", &json!({})).unwrap();
    assert_eq!(para(&s, 1, 1).props.align, Some(Align::Center));
    assert_eq!(para(&s, 0, 2).props.align, None, "the cells between the corners keep theirs");
    assert!(s.cell_range().is_some(), "formatting keeps the selection");
    s.run("table.shading", &json!({"color": "FF0000"})).unwrap();
    let t = first_table(&s);
    assert!(t.rows.iter().all(|row| row.cells[1].props.shading.is_some() && row.cells[0].props.shading.is_none()));
    let depth = s.undo_depth();
    s.run("text.delete", &json!({})).unwrap();
    assert_eq!(s.undo_depth(), depth + 1);
    for r in 0..3 {
        assert!(para(&s, r, 1).is_empty());
        assert_eq!(para(&s, r, 0).plain_text(), format!("r{r}c0"));
        assert_eq!(para(&s, r, 2).plain_text(), format!("r{r}c2"));
    }
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!(para(&s, 2, 1).plain_text(), "r2c1");
    assert_eq!(s.cell_range().map(|r| r.cols), Some((1, 1)), "undo brings the column selection back");
}

/// Toggling a format on a selected table column follows the first character in document order (#8589).
#[test]
fn toggle_on_a_selected_table_column_follows_first_character() {
    let toggled = |bold_row: usize| -> Vec<bool> {
        let mut s = table_session(3, 3);
        fill(&mut s);
        let p = cell_pos(&s, bold_row, 1);
        s.sel = Selection { anchor: p.clone(), focus: Pos { off: 4, ..p } };
        s.run("format.bold", &json!({"value": true})).unwrap();
        // Start from the bottom row so the caret is not on row 0.
        s.sel = Selection::caret(cell_pos(&s, 2, 1));
        s.run("table.selectColumn", &json!({})).unwrap();
        s.run("format.bold", &json!({})).unwrap();
        for r in 0..3 {
            assert!(!bold(&s, r, 0) && !bold(&s, r, 2), "row {r}'s other cells stay plain");
        }
        (0..3).map(|r| bold(&s, r, 1)).collect()
    };
    // First row bold, later rows plain: Bold turns off across the column.
    assert_eq!(toggled(0), vec![false, false, false]);
    // First row plain, middle row bold: Bold turns on across the column.
    assert_eq!(toggled(1), vec![true, true, true]);
}

/// Numbering a column numbers its cells as one list, like Word.
#[test]
fn numbering_a_column_makes_one_list() {
    let mut s = table_session(3, 2);
    fill(&mut s);
    s.sel = Selection::caret(cell_pos(&s, 1, 0));
    s.run("table.selectColumn", &json!({})).unwrap();
    s.run("para.numbering", &json!({})).unwrap();
    let nums: Vec<_> = (0..3).map(|r| para(&s, r, 0).props.numbering.map(|n| n.num)).collect();
    assert!(nums[0].is_some_and(|n| n != 0) && nums.iter().all(|n| *n == nums[0]), "{nums:?}");
    assert!((0..3).all(|r| para(&s, r, 1).props.numbering.is_none()));
}

/// An empty column's cells take character formatting in their marks; Tab moves on without
/// clearing a selected column; a click in place ends a selected empty cell.
#[test]
fn empty_cells_tab_and_clicks() {
    let mut s = table_session(2, 2);
    s.sel = Selection::caret(cell_pos(&s, 0, 0));
    s.run("table.selectColumn", &json!({})).unwrap();
    s.run("format.bold", &json!({})).unwrap();
    assert!(bold(&s, 0, 0) && bold(&s, 1, 0) && !bold(&s, 0, 1) && !bold(&s, 1, 1));
    fill(&mut s);
    s.sel = Selection::caret(cell_pos(&s, 0, 1));
    s.run("table.selectColumn", &json!({})).unwrap();
    s.run("text.tab", &json!({})).unwrap();
    assert_eq!(para(&s, 0, 1).plain_text(), "r0c1");
    assert_eq!(para(&s, 1, 1).plain_text(), "r1c1");
    // A selected empty cell's corners are one place; clicking there ends the selection.
    let mut s = table_session(2, 2);
    let c = cell_rect(&mut s, 1, 1);
    s.run("table.selectAt", &json!({"page": 0, "x": c.x + 4.5, "y": mid_y(c)})).unwrap();
    assert!(s.cell_range().is_some() && s.sel.is_collapsed());
    let at = serde_json::to_value(s.sel.focus.clone()).unwrap();
    s.run("caret.set", &json!({"pos": at})).unwrap();
    assert!(s.cell_range().is_none());
}

/// Rows, cells and drags: whole rows and cells of one row are an ordinary stream selection;
/// a drag over cells of several rows selects their rectangle only.
#[test]
fn rows_cells_and_drags_select_rectangles() {
    let mut s = table_session(3, 3);
    fill(&mut s);
    let r1 = cell_rect(&mut s, 1, 0);
    s.run("table.selectAt", &json!({"page": 0, "x": r1.x - 10.0, "y": mid_y(r1)})).unwrap();
    let range = s.cell_range().cloned().unwrap();
    assert_eq!((range.rows, range.cols, range.stream), ((1, 1), (0, 2), true));
    assert!(s.column_segments().is_none(), "a row is one run of the text");
    let r2 = cell_rect(&mut s, 2, 0);
    s.run("table.selectAt", &json!({"page": 0, "x": r1.x - 10.0, "y": mid_y(r1), "toX": r1.x - 10.0, "toY": mid_y(r2) + 50.0})).unwrap();
    assert_eq!(s.cell_range().map(|r| r.rows), Some((1, 2)));
    // From cell (0, 0) to cell (1, 1): four cells, not the row between.
    let (a, d) = (cell_rect(&mut s, 0, 0), cell_rect(&mut s, 1, 1));
    s.run("table.selectAt", &json!({"page": 0, "x": a.x + 2.0, "y": mid_y(a), "toX": d.x + d.w / 2.0, "toY": mid_y(d)})).unwrap();
    let range = s.cell_range().cloned().unwrap();
    assert_eq!((range.rows, range.cols, range.stream), ((0, 1), (0, 1), false));
    s.run("format.italic", &json!({})).unwrap();
    let italic = |s: &Session, r, c| para(s, r, c).run_ranges().all(|(_, ch)| ch.italic == Some(true));
    assert!(italic(&s, 0, 0) && italic(&s, 1, 1) && !italic(&s, 0, 2) && !italic(&s, 1, 2));
    // Dragging across columns: from the first to the last is every column, all rows.
    let (c0, c2) = (cell_rect(&mut s, 0, 0), cell_rect(&mut s, 0, 2));
    s.run("table.selectAt", &json!({"page": 0, "x": c0.x + 20.0, "y": c0.y - 3.0, "toX": c2.right() + 30.0, "toY": c0.y})).unwrap();
    let range = s.cell_range().cloned().unwrap();
    assert_eq!((range.rows, range.cols, range.stream), ((0, 2), (0, 2), true));
    // The move handle selects the table.
    let h = handle(&table_resize::tables_on(&s.layout(), &s.doc, 0)[0]);
    s.run("table.selectAt", &json!({"page": 0, "x": h.x + 4.0, "y": h.y + 4.0})).unwrap();
    assert_eq!(s.cell_range().map(|r| (r.rows, r.cols)), Some(((0, 2), (0, 2))));
    // The ribbon's Select Row is the same whole-cell selection.
    s.sel = Selection::caret(cell_pos(&s, 2, 1));
    s.run("table.selectRow", &json!({})).unwrap();
    assert_eq!(s.cell_range().map(|r| (r.rows, r.cols, r.stream)), Some(((2, 2), (0, 2), true)));
}

/// The page margin beside a table is a row selection area too, as far as the selection bar
/// reaches (Word): left of a left-to-right table, right of a right-to-left one.
#[test]
fn the_margin_beside_a_row_selects_it() {
    let mut s = table_session(3, 3);
    let r1 = cell_rect(&mut s, 1, 0);
    let body_x = s.layout().pages[0].body.x;
    assert!(r1.x - 40.0 > 0.0 && r1.x - body_x < 24.0);
    // Far past the 24pt of the plain row area, still in the margin: the row.
    assert_eq!(spot_at(&mut s, 10.0, mid_y(r1)), Some(Spot::Row(1)));
    assert_eq!(spot_at(&mut s, body_x - 35.0, mid_y(r1)), Some(Spot::Row(1)));
    // The right margin is not a row bar of a left-to-right table.
    let right = s.layout().pages[0].body.right();
    assert_eq!(spot_at(&mut s, right + 20.0, mid_y(r1)), None);
    // A right-to-left table has its bars on the right.
    let tp = table_path(&s);
    s.doc.table_mut(StoryRef::Body, &tp).unwrap().props.bidi_visual = true;
    s.touch();
    let r1 = cell_rect(&mut s, 1, 0);
    let (page_w, right) = (s.layout().pages[0].w, s.layout().pages[0].body.right());
    assert_eq!(spot_at(&mut s, right + 30.0, mid_y(r1)), Some(Spot::Row(1)));
    assert_eq!(spot_at(&mut s, page_w - 5.0, mid_y(r1)), Some(Spot::Row(1)));
    assert_eq!(spot_at(&mut s, 10.0, mid_y(r1)), None);
    // Shift+click in the bar extends the selected rows from the anchor row.
    s.run("table.selectAt", &json!({"page": 0, "x": right + 30.0, "y": mid_y(r1)})).unwrap();
    let r2 = cell_rect(&mut s, 2, 0);
    s.run("table.selectAt", &json!({"page": 0, "x": right + 30.0, "y": mid_y(r2), "extend": true})).unwrap();
    assert_eq!(s.cell_range().map(|r| r.rows), Some((1, 2)));
    let r0 = cell_rect(&mut s, 0, 0);
    s.run("table.selectAt", &json!({"page": 0, "x": right + 30.0, "y": mid_y(r0), "extend": true})).unwrap();
    assert_eq!(s.cell_range().map(|r| r.rows), Some((0, 2)), "the far edge of the old rows stays");
}

/// `anchorRow` fixes the row a Shift+click extends from, whatever is selected (a drag after
/// an upward Shift+click keeps its rows); out of range it's the last row.
#[test]
fn an_anchor_row_param_fixes_the_extend_anchor() {
    let mut s = table_session(3, 3);
    let (r0, r2) = (cell_rect(&mut s, 0, 0), cell_rect(&mut s, 2, 0));
    let x = r0.x - 10.0;
    s.run("table.selectAt", &json!({"page": 0, "x": x, "y": mid_y(r2)})).unwrap();
    s.run("table.selectAt", &json!({"page": 0, "x": x, "y": mid_y(r0), "extend": true})).unwrap();
    assert_eq!(s.cell_range().map(|r| r.rows), Some((0, 2)));
    // Without it, the next frame of the drag would re-read the anchor as row 0.
    s.run("table.selectAt", &json!({"page": 0, "x": x, "y": mid_y(r0), "toX": x, "toY": mid_y(r0) + 1.0, "extend": true, "anchorRow": 2})).unwrap();
    assert_eq!(s.cell_range().map(|r| r.rows), Some((0, 2)), "the press's anchor stays");
    s.run("table.selectAt", &json!({"page": 0, "x": x, "y": mid_y(r0), "extend": true, "anchorRow": 99999999999u64})).unwrap();
    assert_eq!(s.cell_range().map(|r| r.rows), Some((0, 2)), "clamped to the last row");
    s.run("table.selectAt", &json!({"page": 0, "x": x, "y": mid_y(r0), "extend": true, "anchorRow": 1})).unwrap();
    assert_eq!(s.cell_range().map(|r| r.rows), Some((0, 1)));
}

/// The margin is the row bar only where the table is what's beside it: not at a column-2
/// table's height beside column 1's lines (the selection bar's lines), nor beside text
/// wrapped round a floating table.
#[test]
fn the_row_bar_needs_the_table_beside_the_margin() {
    // A two-column section: 36 short lines fill column 1 and start column 2, then a table.
    let mut s = Session::new(Document::new());
    s.run("layout.columns", &json!({"count": 2})).unwrap();
    let lines: Vec<String> = (0..36).map(|i| format!("Line {i}")).collect();
    s.run("text.insert", &json!({"text": format!("{}\r", lines.join("\r"))})).unwrap();
    s.run("insert.table", &json!({"rows": 2, "cols": 2})).unwrap();
    let r0 = cell_rect(&mut s, 0, 0);
    let body = s.layout().pages[0].body;
    assert!(r0.x > body.x + body.w / 2.0, "the table is in column 2: {r0:?}");
    assert_eq!(spot_at(&mut s, 10.0, mid_y(r0)), None, "column 1's line is the selection bar's");
    // A floating table with text wrapped to its left.
    let mut d = Document::from_text(&"Words that wrap round the floating table beside them. ".repeat(40));
    let mut t = Table::new(3, 1, 150.0);
    t.props.float = Some(wordcraft_doc::props::TableFloat {
        h_rel: wordcraft_doc::para::Anchor::Margin,
        v_rel: wordcraft_doc::para::Anchor::Paragraph,
        x: 300.0,
        overlap: false,
        ..Default::default()
    });
    d.insert_block(StoryRef::Body, &Path(vec![0]), wordcraft_doc::Block::Table(t)).unwrap();
    let mut s = Session::new(d);
    let r0 = cell_rect(&mut s, 0, 0);
    assert!(r0.x > 300.0, "the table floats at the right: {r0:?}");
    assert_eq!(spot_at(&mut s, 10.0, mid_y(r0)), None, "the text wrapped beside it has the line bar");
}

/// A paragraph right above the table (no space after) doesn't hide the first row's bar.
#[test]
fn a_paragraph_flush_above_the_table_keeps_the_row_bar() {
    let mut d = Document::from_text("Above");
    d.para_mut(StoryRef::Body, &Path::top(0)).unwrap().props.space_after = Some(0.0);
    d.insert_block(StoryRef::Body, &Path::top(1), wordcraft_doc::Block::Table(Table::new(2, 2, 400.0))).unwrap();
    let mut s = Session::new(d);
    let r0 = cell_rect(&mut s, 0, 0);
    assert_eq!(spot_at(&mut s, 10.0, mid_y(r0)), Some(Spot::Row(0)));
    assert_eq!(spot_at(&mut s, 10.0, r0.y + 0.3), Some(Spot::Row(0)), "even at the very top of the row");
}

/// The insert buttons add a row or column at their border, one undo step, and select it (as
/// Word does); typing then goes into its first cell.
#[test]
fn the_insert_buttons_add_rows_and_columns() {
    let mut s = table_session(2, 3);
    fill(&mut s);
    let a = cell_rect(&mut s, 0, 0);
    s.run("table.insertAt", &json!({"page": 0, "x": a.x - 10.0, "y": a.bottom()})).unwrap();
    let t = first_table(&s);
    assert_eq!(t.rows.len(), 3);
    assert!(para(&s, 1, 0).is_empty() && para(&s, 2, 0).plain_text() == "r1c0", "the new row is the second");
    assert_eq!(s.cell_range().map(|r| (r.rows, r.cols)), Some(((1, 1), (0, 2))), "it's selected");
    s.run("text.insert", &json!({"text": "x"})).unwrap();
    assert_eq!(para(&s, 1, 0).plain_text(), "x");
    assert_eq!((first_table(&s).rows.len(), para(&s, 2, 0).plain_text()), (3, "r1c0".to_string()));
    s.run("edit.undo", &json!({})).unwrap();
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!(first_table(&s).rows.len(), 2);
    // Above the first row.
    s.run("table.insertAt", &json!({"page": 0, "x": a.x - 10.0, "y": a.y})).unwrap();
    assert!(para(&s, 0, 0).is_empty() && para(&s, 1, 0).plain_text() == "r0c0");
    assert_eq!(s.cell_range().map(|r| r.rows), Some((0, 0)));
    s.run("edit.undo", &json!({})).unwrap();
    // A column at the border between the first two, the table keeping its width.
    let width: f32 = first_table(&s).grid.iter().sum();
    let b = cell_rect(&mut s, 0, 1);
    s.run("table.insertAt", &json!({"page": 0, "x": b.x, "y": a.y - 8.0})).unwrap();
    let t = first_table(&s);
    assert_eq!(t.cols(), 4);
    assert!(para(&s, 0, 1).is_empty() && para(&s, 0, 2).plain_text() == "r0c1");
    assert!((t.grid.iter().sum::<f32>() - width).abs() < 0.5);
    assert_eq!(s.cell_range().map(|r| (r.rows, r.cols)), Some(((0, 1), (1, 1))), "it's selected");
    // And at the right edge.
    let e = cell_rect(&mut s, 0, 3);
    s.run("table.insertAt", &json!({"page": 0, "x": e.right(), "y": a.y - 8.0})).unwrap();
    assert_eq!(first_table(&s).cols(), 5);
    assert!(para(&s, 0, 4).is_empty() && para(&s, 0, 3).plain_text() == "r0c2");
    assert_eq!(s.cell_range().map(|r| r.cols), Some((4, 4)));
}

/// Dragging the move handle floats the table where it's dropped; one undo puts it back; a
/// click on the handle moves nothing.
#[test]
fn dragging_the_handle_moves_the_table() {
    let mut s = table_session(2, 2);
    let a = cell_rect(&mut s, 0, 0);
    let h = handle(&table_resize::tables_on(&s.layout(), &s.doc, 0)[0]);
    let (hx, hy) = (h.x + h.w / 2.0, h.y + h.h / 2.0);
    s.run("table.moveDrag", &json!({"page": 0, "x": hx, "y": hy, "toX": hx, "toY": hy})).unwrap();
    assert!(first_table(&s).props.float.is_none(), "a click doesn't move it");
    s.run("table.moveDrag", &json!({"page": 0, "x": hx, "y": hy, "toX": hx + 50.0, "toY": hy + 30.0})).unwrap();
    let f = first_table(&s).props.float.unwrap();
    assert_eq!((f.h_rel, f.v_rel, f.overlap), (Anchor::Column, Anchor::Paragraph, true));
    let moved = cell_rect(&mut s, 0, 0);
    assert!((moved.x - (a.x + 50.0)).abs() < 0.5 && (moved.y - (a.y + 30.0)).abs() < 0.5, "{a:?} → {moved:?}");
    // Moving it again starts from where it floats.
    let h = handle(&table_resize::tables_on(&s.layout(), &s.doc, 0)[0]);
    let (hx, hy) = (h.x + h.w / 2.0, h.y + h.h / 2.0);
    s.run("table.moveDrag", &json!({"page": 0, "x": hx, "y": hy, "toX": hx - 20.0, "toY": hy + 10.0})).unwrap();
    let again = cell_rect(&mut s, 0, 0);
    assert!((again.x - (moved.x - 20.0)).abs() < 0.5 && (again.y - (moved.y + 10.0)).abs() < 0.5, "{moved:?} → {again:?}");
    s.run("edit.undo", &json!({})).unwrap();
    s.run("edit.undo", &json!({})).unwrap();
    assert!(first_table(&s).props.float.is_none());
    assert_eq!(cell_rect(&mut s, 0, 0), a);
    // Nested tables and tables outside the main text stay where they are.
    let mut nested = table_resize::tables_on(&s.layout(), &s.doc, 0)[0].clone();
    assert!(movable(&nested));
    nested.table = Path(vec![0, 0, 0, 1]);
    assert!(!movable(&nested));
}

fn rtl_table_session(rows: usize, cols: usize) -> Session {
    let mut s = table_session(rows, cols);
    s.run("table.rtl", &json!({"value": true})).unwrap();
    s
}

/// #6438: a right-to-left table's first column is drawn at the right, and its move handle sits
/// past its top-right corner, not by the first cell's left edge in the middle of the table. The
/// pointer finds the table's edges where they are drawn; the handle selects it.
#[test]
fn a_right_to_left_tables_move_handle_is_past_its_top_right_corner() {
    let mut s = rtl_table_session(3, 4);
    let (first, last) = (cell_rect(&mut s, 0, 0), cell_rect(&mut s, 0, 3));
    assert!(first.x > last.right(), "the first column is drawn at the right: {first:?} {last:?}");
    let g = table_resize::tables_on(&s.layout(), &s.doc, 0)[0].clone();
    assert_eq!((g.left(), g.right()), (last.x, first.right()), "the table's drawn edges");
    let h = handle(&g);
    assert!(h.x > first.right() && h.bottom() < first.y, "past the top-right corner: {h:?}, {first:?}");
    assert_eq!(spot_at(&mut s, h.x + h.w / 2.0, h.y + h.h / 2.0), Some(Spot::Handle));
    assert_ne!(spot_at(&mut s, first.x - 6.0, first.y - 6.0), Some(Spot::Handle), "not by the first cell's left edge");
    // The caret's table shows it there, and the pointer finds it on its way there.
    let l = s.layout();
    assert_eq!(caret_handles(&l, &s.doc, StoryRef::Body, &table_path(&s), 0).0, Some(h));
    assert_eq!(handle_table(&l, &s.doc, StoryRef::Body, 0, h.right(), h.bottom(), REACH).map(|g| g.table), Some(table_path(&s)));
    s.run("table.selectAt", &json!({"page": 0, "x": h.x + 4.0, "y": h.y + 4.0})).unwrap();
    assert_eq!(s.cell_range().map(|r| (r.rows, r.cols)), Some(((0, 2), (0, 3))));
}

/// #6438: dragging a right-to-left table's move handle moves the whole table as far as the
/// pointer went, as with any table, instead of putting its left edge where its first cell's was
/// (past the right margin, all but one column off the page). Dragged far right, it stays on the
/// page.
#[test]
fn dragging_a_right_to_left_tables_handle_moves_the_whole_table() {
    let mut s = rtl_table_session(3, 4);
    let row = |s: &mut Session| (0..4).map(|c| cell_rect(s, 0, c)).collect::<Vec<_>>();
    let before = row(&mut s);
    let h = handle(&table_resize::tables_on(&s.layout(), &s.doc, 0)[0]);
    let (hx, hy) = (h.x + h.w / 2.0, h.y + h.h / 2.0);
    s.run("table.moveDrag", &json!({"page": 0, "x": hx, "y": hy, "toX": hx - 40.0, "toY": hy + 30.0})).unwrap();
    assert!(first_table(&s).props.float.is_some());
    for (a, b) in before.iter().zip(row(&mut s)) {
        assert!((b.x - (a.x - 40.0)).abs() < 0.5 && (b.y - (a.y + 30.0)).abs() < 0.5 && (b.w - a.w).abs() < 0.5, "{a:?} → {b:?}");
    }
    let h = handle(&table_resize::tables_on(&s.layout(), &s.doc, 0)[0]);
    let (hx, hy) = (h.x + h.w / 2.0, h.y + h.h / 2.0);
    s.run("table.moveDrag", &json!({"page": 0, "x": hx, "y": hy, "toX": hx + 1000.0, "toY": hy})).unwrap();
    let (moved, page_w) = (row(&mut s), s.layout().pages[0].w);
    assert!(moved[0].right() <= page_w + 0.5 && moved[0].right() > page_w - 1.0, "at the page's right edge: {moved:?}");
    assert!((moved[0].right() - moved[3].x - (before[0].right() - before[3].x)).abs() < 0.5, "the whole table: {moved:?}");
}

/// A right-to-left table's columns are found where they are drawn: the area above its right
/// column selects the first, above its left one the last; the insert button on the border left
/// of the first cell adds the second column.
#[test]
fn a_right_to_left_tables_columns_are_found_where_they_are_drawn() {
    let mut s = rtl_table_session(2, 3);
    fill(&mut s);
    let (c0, c1, c2) = (cell_rect(&mut s, 0, 0), cell_rect(&mut s, 0, 1), cell_rect(&mut s, 0, 2));
    assert_eq!(spot_at(&mut s, c0.x + c0.w / 2.0, c0.y - 3.0), Some(Spot::Column(0)));
    assert_eq!(spot_at(&mut s, c2.x + c2.w / 2.0, c2.y - 3.0), Some(Spot::Column(2)));
    s.run("table.selectAt", &json!({"page": 0, "x": c2.x + c2.w / 2.0, "y": c2.y - 3.0})).unwrap();
    assert_eq!(s.selected_text(), "r0c2\nr1c2");
    s.run("table.selectAt", &json!({"page": 0, "x": c0.x + 20.0, "y": c0.y - 3.0, "toX": c1.x + 20.0, "toY": c1.y - 3.0})).unwrap();
    assert_eq!(s.cell_range().map(|r| r.cols), Some((0, 1)), "a drag from the first column to the second");
    assert_eq!(spot_at(&mut s, c0.x, c0.y - 8.0), Some(Spot::InsertColumn(1)));
    s.run("table.insertAt", &json!({"page": 0, "x": c0.x, "y": c0.y - 8.0})).unwrap();
    assert_eq!(first_table(&s).cols(), 4);
    assert!(para(&s, 0, 0).plain_text() == "r0c0" && para(&s, 0, 1).is_empty() && para(&s, 0, 2).plain_text() == "r0c1");
    assert_eq!(s.cell_range().map(|r| r.cols), Some((1, 1)), "it's selected");
}

/// A double-click on a column border fits the column left of it to its text; as in Word, the
/// columns right of it keep their widths and move along, so the table narrows. The right
/// edge's column fits the same way.
#[test]
fn a_double_click_on_a_border_fits_the_column() {
    let mut s = table_session(1, 3);
    s.sel = Selection::caret(cell_pos(&s, 0, 0));
    s.run("text.insert", &json!({"text": "ab"})).unwrap();
    let (a, b, c) = (cell_rect(&mut s, 0, 0), cell_rect(&mut s, 0, 1), cell_rect(&mut s, 0, 2));
    let fit = wordcraft_layout::measure_table_columns(&s.doc, &first_table(&s));
    s.run("table.fitColumn", &json!({"page": 0, "x": a.right(), "y": mid_y(a)})).unwrap();
    let (a1, b1, c1) = (cell_rect(&mut s, 0, 0), cell_rect(&mut s, 0, 1), cell_rect(&mut s, 0, 2));
    assert!((a1.w - fit[0].1).abs() < 0.5 && a1.w < a.w - 50.0, "{a:?} → {a1:?}, {fit:?}");
    assert!((b1.w - b.w).abs() < 0.5 && (c1.w - c.w).abs() < 0.5, "the columns right of it keep their widths");
    assert!((b1.x - b.x - (a1.w - a.w)).abs() < 0.5 && (c1.right() - c.right() - (a1.w - a.w)).abs() < 0.5, "and move along");
    s.run("table.fitColumn", &json!({"page": 0, "x": c1.right(), "y": mid_y(c1)})).unwrap();
    let c2 = cell_rect(&mut s, 0, 2);
    assert!((c2.w - fit[2].1).abs() < 0.5 && c2.w < c.w, "{c:?} → {c2:?}");
}

/// A nested table's column fits within the cell around the table: the table widens only to
/// the right edge of that cell's text, not to the page's right margin, and the table around
/// it keeps its columns.
#[test]
fn a_nested_tables_column_fits_within_its_cell() {
    let mut s = table_session(1, 2);
    s.sel = Selection::caret(cell_pos(&s, 0, 0));
    s.run("insert.table", &json!({"rows": 1, "cols": 2})).unwrap();
    let (inner, _, _) = s.sel.focus.path.cell().unwrap();
    let rect = |s: &mut Session, table: &Path, cell: usize| {
        s.layout().pages[0]
            .items
            .iter()
            .find_map(|it| match it {
                Placed::Cell { rect, table: t, row: 0, cell: c, .. } if t == table && *c == cell => Some(*rect),
                _ => None,
            })
            .unwrap()
    };
    // Its empty columns narrow first, leaving room right of it in its cell.
    for col in [1, 0] {
        let r = rect(&mut s, &inner, col);
        s.run("table.fitColumn", &json!({"page": 0, "x": r.right(), "y": mid_y(r)})).unwrap();
    }
    s.run("text.insert", &json!({"text": "word ".repeat(40)})).unwrap();
    let outer = table_path(&s);
    let host = rect(&mut s, &outer, 0);
    let (a, b) = (rect(&mut s, &inner, 0), rect(&mut s, &inner, 1));
    assert!(b.right() < host.right() - 40.0, "{b:?} in {host:?}");
    s.run("table.fitColumn", &json!({"page": 0, "x": a.right(), "y": mid_y(a)})).unwrap();
    let (a1, b1) = (rect(&mut s, &inner, 0), rect(&mut s, &inner, 1));
    let text_right = host.right() - wordcraft_layout::cell_margins(&s.doc, &first_table(&s), 0, 0)[3];
    assert!(a1.w > a.w + 40.0 && (b1.w - b.w).abs() < 0.5, "{a:?} {b:?} → {a1:?} {b1:?}");
    assert!((b1.right() - text_right).abs() < 0.5, "the table fills its cell's text: {b1:?}, {text_right}");
    let host1 = rect(&mut s, &outer, 0);
    assert_eq!((host1.x, host1.w), (host.x, host.w), "the table around it keeps its columns");
}

/// #8441: a right-to-left table keeps its cells' right margins on their right (#6941), so a
/// nested table in such a cell fits up to that cell's right margin, not its left one, when the
/// two differ.
#[test]
fn a_nested_tables_column_fits_within_a_right_to_left_cell() {
    let mut s = rtl_table_session(1, 2);
    s.sel = Selection::caret(cell_pos(&s, 0, 0));
    s.run("insert.table", &json!({"rows": 1, "cols": 2})).unwrap();
    let (inner, _, _) = s.sel.focus.path.cell().unwrap();
    let outer = table_path(&s);
    // A left margin of 20 pt and a right one of 2 pt; the nested table itself left to right.
    s.doc.table_mut(StoryRef::Body, &outer).unwrap().rows[0].cells[0].props.margins = Some([0.0, 20.0, 0.0, 2.0]);
    s.doc.table_mut(StoryRef::Body, &inner).unwrap().props.bidi_visual = false;
    s.touch();
    let rect = |s: &mut Session, table: &Path, cell: usize| {
        s.layout().pages[0]
            .items
            .iter()
            .find_map(|it| match it {
                Placed::Cell { rect, table: t, row: 0, cell: c, .. } if t == table && *c == cell => Some(*rect),
                _ => None,
            })
            .unwrap()
    };
    for col in [1, 0] {
        let r = rect(&mut s, &inner, col);
        s.run("table.fitColumn", &json!({"page": 0, "x": r.right(), "y": mid_y(r)})).unwrap();
    }
    s.run("text.insert", &json!({"text": "word ".repeat(40)})).unwrap();
    let host = rect(&mut s, &outer, 0);
    let (a, b) = (rect(&mut s, &inner, 0), rect(&mut s, &inner, 1));
    assert!(b.right() < host.right() - 40.0, "{b:?} in {host:?}");
    s.run("table.fitColumn", &json!({"page": 0, "x": a.right(), "y": mid_y(a)})).unwrap();
    let b1 = rect(&mut s, &inner, 1);
    let text_right = host.right() - 2.0;
    assert!((b1.right() - text_right).abs() < 0.5, "the table fills its cell's text up to its right margin: {b1:?}, {text_right}");
    let host1 = rect(&mut s, &outer, 0);
    assert_eq!((host1.x, host1.w), (host.x, host.w), "the table around it keeps its columns");
}

/// A right-to-left table's resize handle sits past its bottom-left corner, by the insert button
/// below its last row: the button keeps its height there, and the handle the rest of its square.
#[test]
fn a_right_to_left_tables_handle_leaves_the_last_rows_insert_button() {
    let mut s = rtl_table_session(2, 3);
    let g = table_resize::tables_on(&s.layout(), &s.doc, 0)[0].clone();
    let (x, y) = (g.left() - BUTTON_OUT, g.bottom());
    assert_eq!(spot_at(&mut s, x, y), Some(Spot::InsertRow(2)));
    s.run("table.insertAt", &json!({"page": 0, "x": x, "y": y})).unwrap();
    assert_eq!(first_table(&s).rows.len(), 3, "a row is added");
    let g = table_resize::tables_on(&s.layout(), &s.doc, 0)[0].clone();
    let h = g.handle();
    let hit = table_resize::resize_target(&s.layout(), &s.doc, 0, h.x + h.w / 2.0, h.bottom() - 1.0, REACH);
    assert_eq!(hit.map(|t| t.edge), Some(Edge::Corner), "the handle still resizes");
}

/// A right-to-left table floating at an offset keeps its right edge, where it starts, when a
/// column fits to its text, though the offset places its left edge: the columns after it move
/// along, as with a border drag.
#[test]
fn fitting_a_floating_right_to_left_tables_column_keeps_its_right_edge() {
    let mut s = rtl_table_session(1, 3);
    let tp = table_path(&s);
    s.doc.table_mut(StoryRef::Body, &tp).unwrap().props.float = Some(wordcraft_doc::props::TableFloat {
        h_rel: wordcraft_doc::para::Anchor::Margin,
        v_rel: wordcraft_doc::para::Anchor::Paragraph,
        x: 20.0,
        ..Default::default()
    });
    s.touch();
    let (a, c) = (cell_rect(&mut s, 0, 0), cell_rect(&mut s, 0, 2));
    s.run("table.fitColumn", &json!({"page": 0, "x": a.x, "y": mid_y(a)})).unwrap();
    let (a1, c1) = (cell_rect(&mut s, 0, 0), cell_rect(&mut s, 0, 2));
    assert!(a1.w < a.w - 30.0, "the empty column narrows: {a:?} → {a1:?}");
    assert!((a1.right() - a.right()).abs() < 0.5, "its right edge stays: {a:?} → {a1:?}");
    assert!((c1.x - (c.x + a.w - a1.w)).abs() < 0.5 && (c1.w - c.w).abs() < 0.5, "the columns after it move along: {c:?} → {c1:?}");
}

/// Pasting formatting onto a selected column leaves its text (it used to clear it).
#[test]
fn the_format_painter_keeps_a_selected_columns_text() {
    let mut s = table_session(2, 2);
    fill(&mut s);
    s.sel = Selection::caret(cell_pos(&s, 0, 0));
    s.run("edit.formatPainter", &json!({})).unwrap();
    s.sel = Selection::caret(cell_pos(&s, 0, 1));
    s.run("table.selectColumn", &json!({})).unwrap();
    s.run("edit.pasteFormat", &json!({})).unwrap();
    assert_eq!(para(&s, 0, 1).plain_text(), "r0c1");
    assert_eq!(para(&s, 1, 1).plain_text(), "r1c1");
}

/// Where the app extends the selection while dragging (`caret.set` with `extend`).
fn drag_to(s: &mut Session, to: Pos) {
    s.run("caret.set", &json!({"pos": to, "extend": true})).unwrap();
}

/// An ordinary drag from one cell into another selects the rectangle of whole cells between
/// them, so bold takes just those, as in Word; back in the first cell it's text again, from
/// where the drag started. Out of a nested table, the cells are the table's around it.
#[test]
fn a_drag_across_cells_selects_their_rectangle() {
    let mut s = table_session(3, 3);
    fill(&mut s);
    let start = Pos { off: 1, ..cell_pos(&s, 0, 1) };
    s.run("caret.set", &json!({"pos": start})).unwrap();
    let down = Pos { off: 2, ..cell_pos(&s, 2, 1) };
    drag_to(&mut s, down);
    let range = s.cell_range().cloned().unwrap();
    assert_eq!((range.rows, range.cols, range.stream), ((0, 2), (1, 1), false));
    s.run("format.bold", &json!({})).unwrap();
    for r in 0..3 {
        assert!(bold(&s, r, 1) && !bold(&s, r, 0) && !bold(&s, r, 2), "row {r}: just the dragged column");
    }
    // On to the left: the rectangle still runs from the cell the drag started in.
    let left = cell_pos(&s, 1, 0);
    drag_to(&mut s, left);
    assert_eq!(s.cell_range().map(|r| (r.rows, r.cols)), Some(((0, 1), (0, 1))));
    // Back in that cell: its text, from where the drag started.
    let back = Pos { off: 3, ..cell_pos(&s, 0, 1) };
    drag_to(&mut s, back.clone());
    assert!(s.cell_range().is_none());
    assert_eq!(s.sel, Selection { anchor: start, focus: back });
    // From a nested table's cell into another cell of the table around it.
    let mut s = table_session(2, 2);
    s.sel = Selection::caret(cell_pos(&s, 0, 0));
    s.run("insert.table", &json!({"rows": 2, "cols": 2})).unwrap();
    assert_eq!(s.sel.focus.path.0.len(), 7, "the caret is in the nested table");
    let to = cell_pos(&s, 1, 1);
    drag_to(&mut s, to);
    let range = s.cell_range().cloned().unwrap();
    assert_eq!((range.table, range.rows, range.cols), (table_path(&s), (0, 1), (0, 1)));
}

/// Shift+Down from a cell takes it and the cell below, whole; on past the table, the anchor's
/// row and every row after it, then the text; Shift+Up comes back to the cells, then into the
/// first cell's text. Shift+click goes on from where the selection started, and from text
/// before the table a drag into a cell takes the rows down to it, whole.
#[test]
fn shift_arrows_and_clicks_select_cells_then_rows() {
    let mut s = Session::new(Document::new());
    s.run("text.insert", &json!({"text": "Intro"})).unwrap();
    s.run("text.newParagraph", &json!({})).unwrap();
    s.run("insert.table", &json!({"rows": 3, "cols": 3})).unwrap();
    fill(&mut s);
    let after = table_path(&s).last() + 1;
    let shift = |s: &mut Session, id: &str| {
        s.run(id, &json!({"extend": true})).unwrap();
    };
    s.sel = Selection::caret(cell_pos(&s, 1, 1));
    shift(&mut s, "caret.down");
    assert_eq!(s.cell_range().map(|r| (r.rows, r.cols)), Some(((1, 2), (1, 1))));
    shift(&mut s, "caret.down");
    assert!(s.cell_range().is_none());
    assert_eq!(s.sel.anchor, cell_pos(&s, 1, 0), "from the start of the anchor's row");
    assert_eq!(s.sel.focus.path, Path::top(after));
    s.run("format.italic", &json!({})).unwrap();
    let italic = |s: &Session, r, c| para(s, r, c).run_ranges().all(|(_, ch)| ch.italic == Some(true));
    assert!(italic(&s, 1, 0) && italic(&s, 2, 2) && !italic(&s, 0, 1), "whole rows from the anchor's");
    shift(&mut s, "caret.up");
    assert_eq!(s.cell_range().map(|r| (r.rows, r.cols)), Some(((1, 2), (1, 1))));
    shift(&mut s, "caret.up");
    assert!(s.cell_range().is_none());
    assert_eq!(s.sel.anchor, cell_pos(&s, 1, 1));
    assert_eq!(s.sel.focus.path, cell_pos(&s, 1, 1).path);
    // Shift+click: the rectangle from the anchor's cell.
    let corner = cell_pos(&s, 0, 0);
    s.run("caret.set", &json!({"pos": corner, "extend": true})).unwrap();
    assert_eq!(s.cell_range().map(|r| (r.rows, r.cols)), Some(((0, 1), (0, 1))));
    // From the text before the table into a cell: the rows down to that cell's, whole.
    s.sel = Selection::caret(Pos::body(0, 2));
    let into = cell_pos(&s, 1, 1);
    drag_to(&mut s, into);
    assert!(s.cell_range().is_none());
    assert_eq!(s.sel, Selection { anchor: Pos::body(0, 2), focus: Pos { off: 4, ..cell_pos(&s, 1, 2) } });
}

/// A drag from the text before a table into it takes whole rows, and they shade every cell
/// of them (an empty one too), not just their letters; the rows it doesn't take and a table
/// both ends are in shade their text.
#[test]
fn a_selection_into_a_table_shades_its_rows_whole_cells() {
    let mut s = Session::new(Document::new());
    s.run("text.insert", &json!({"text": "Intro"})).unwrap();
    s.run("text.newParagraph", &json!({})).unwrap();
    s.run("insert.table", &json!({"rows": 3, "cols": 2})).unwrap();
    fill(&mut s);
    let emptied = cell_pos(&s, 0, 1);
    s.sel = Selection { anchor: emptied.clone(), focus: Pos { off: 4, ..emptied } };
    s.run("text.delete", &json!({})).unwrap();
    assert!(para(&s, 0, 1).is_empty());
    s.sel = Selection::caret(Pos::body(0, 2));
    let into = cell_pos(&s, 1, 0);
    drag_to(&mut s, into);
    let (a, b) = s.sel.ordered();
    let l = s.layout();
    let shaded = selection_rects(&l, &s.doc, &a, &b, 0);
    for r in 0..3 {
        for c in 0..2 {
            let cell = cell_rect(&mut s, r, c);
            assert_eq!(shaded.iter().filter(|(_, x)| *x == cell).count(), usize::from(r < 2), "cell {r},{c}");
        }
    }
    let first = cell_rect(&mut s, 0, 0);
    let on = |x: &Rect| first.contains(Point::new(x.x + x.w / 2.0, x.y + x.h / 2.0));
    assert_eq!(shaded.iter().filter(|(_, x)| on(x)).count(), 1, "the cell, its letters not again");
    assert!(shaded.iter().any(|(_, x)| x.bottom() <= first.y), "and the text before the table");
    // Both ends in the table (here a whole row of it): its text.
    let (start, end) = table::row_ends(&s.doc, StoryRef::Body, &table_path(&s), 2).unwrap();
    assert_eq!(selection_rects(&l, &s.doc, &start, &end, 0), l.selection_rects(&s.doc, &start, &end, 0));
}

/// Clicks away from the areas, and hostile numbers: an error and no change, never a panic.
#[test]
fn misses_and_hostile_params_change_nothing() {
    let mut s = table_session(2, 2);
    let start = first_table(&s);
    let c = cell_rect(&mut s, 1, 1);
    let mid = json!({"page": 0, "x": c.x + c.w / 2.0, "y": mid_y(c), "toX": 1, "toY": 1});
    for id in ["table.selectAt", "table.insertAt", "table.moveDrag", "table.fitColumn"] {
        assert!(s.run(id, &mid).is_err(), "{id}");
        assert!(s.run(id, &json!({"page": 99, "x": 1, "y": 1, "toX": 1, "toY": 1})).is_err(), "{id}");
        assert!(s.run(id, &json!({"page": 0, "x": 1e30, "y": -1e30, "toX": 1e30, "toY": 1e30, "reach": 1e30})).is_err(), "{id}");
        assert!(s.run(id, &json!({})).is_err(), "{id}");
    }
    // An insert button isn't a selection area, nor a selection area a button.
    let a = cell_rect(&mut s, 0, 0);
    assert!(s.run("table.selectAt", &json!({"page": 0, "x": a.x - 10.0, "y": a.bottom()})).is_err());
    assert!(s.run("table.insertAt", &json!({"page": 0, "x": a.x - 10.0, "y": mid_y(a)})).is_err());
    assert_eq!(first_table(&s), start);
    // A drag to the ends of the earth keeps the table on its page.
    let h = handle(&table_resize::tables_on(&s.layout(), &s.doc, 0)[0]);
    s.run("table.moveDrag", &json!({"page": 0, "x": h.x + 4.0, "y": h.y + 4.0, "toX": 3e38, "toY": -3e38})).unwrap();
    let f = first_table(&s).props.float.unwrap();
    assert!(f.x.is_finite() && f.y.is_finite());
    let moved = cell_rect(&mut s, 0, 0);
    assert!(moved.x >= -0.5 && moved.right() <= 612.5 && moved.y >= -0.5, "{moved:?}");
}

/// #2038: a table dragged to the right floats and the empty paragraph after it moves up beside
/// it. As in Word, a click anywhere below the table then goes to that paragraph, not to a cell of the last row; a click in a cell still lands there.
#[test]
fn a_click_below_a_floating_table_goes_to_the_text_not_its_cells() {
    let mut s = table_session(3, 3);
    let h = handle(&table_resize::tables_on(&s.layout(), &s.doc, 0)[0]);
    let (hx, hy) = (h.x + h.w / 2.0, h.y + h.h / 2.0);
    s.run("table.moveDrag", &json!({"page": 0, "x": hx, "y": hy, "toX": hx + 60.0, "toY": hy + 10.0})).unwrap();
    assert!(first_table(&s).props.float.is_some());
    let after = Path(vec![table_path(&s).0[0] + 1]);
    assert!(s.doc.block(StoryRef::Body, &after).is_some_and(|b| b.as_table().is_none()), "a paragraph follows the table");
    let (first, last) = (cell_rect(&mut s, 0, 0), cell_rect(&mut s, 2, 2));
    let (mid, bottom, margin) = ((first.x + last.right()) / 2.0, last.bottom(), s.layout().pages[0].body.x + 5.0);
    let at = |s: &mut Session, x: f32, y: f32| {
        s.run("caret.set", &json!({"page": 0, "x": x, "y": y})).unwrap();
        s.sel.focus.path.clone()
    };
    for (name, x, y) in [
        ("just below the middle", mid, bottom + 12.0),
        ("far below the middle", mid, bottom + 200.0),
        ("below, at the margin", margin, bottom + 12.0),
    ] {
        assert_eq!(at(&mut s, x, y), after, "a click {name}");
    }
    let b2 = cell_rect(&mut s, 1, 1);
    assert_eq!(at(&mut s, b2.x + b2.w / 2.0, mid_y(b2)), cell_pos(&s, 1, 1).path, "in B2");
    assert_eq!(at(&mut s, last.x + last.w / 2.0, last.bottom() - 1.0), cell_pos(&s, 2, 2).path, "low in C3");
    s.run("caret.docEnd", &json!({})).unwrap();
    assert_eq!(s.sel.focus.path, after, "Ctrl+End");
}
/// A body table and separate header/footer tables share the same block path.
fn header_table_session() -> (Session, StoryRef, StoryRef) {
    use wordcraft_doc::{Block, Paragraph, PartKind, para_block};
    let mut doc = Document::from_text("Body");
    doc.insert_block(StoryRef::Body, &Path::top(0), Block::Table(Table::new(2, 2, 200.0))).unwrap();
    let header = doc.add_part(
        PartKind::Header,
        vec![Block::Table(Table::new(2, 2, 200.0)).into(), para_block(Paragraph::with_text("Header end", Default::default()))],
    );
    let footer = doc.add_part(
        PartKind::Footer,
        vec![Block::Table(Table::new(2, 2, 200.0)).into(), para_block(Paragraph::with_text("Footer end", Default::default()))],
    );
    doc.last_section.headers.default = Some(header);
    doc.last_section.footers.default = Some(footer);
    (Session::new(doc), StoryRef::Part(header), StoryRef::Part(footer))
}

fn story_cell(s: &mut Session, story: StoryRef, row: usize, cell: usize) -> Rect {
    table_resize::story_cell_boxes(&s.layout(), 0, story).into_iter().find(|b| b.row == row && b.cell == cell).unwrap().rect
}

#[test]
fn header_and_footer_table_pointer_controls_edit_their_own_story() {
    let (mut s, header, footer) = header_table_session();
    let path = Path::top(0);
    let body = s.doc.table(StoryRef::Body, &path).unwrap().clone();
    for story in [header, footer] {
        s.sel = Selection::caret(s.doc.start_of(story));
        let l = s.layout();
        let reach = Reach::of(&l, &s.doc, story, 0);
        assert_eq!(reach, Reach::HeaderFooter);
        let (a, b) = (story_cell(&mut s, story, 0, 0), story_cell(&mut s, story, 0, 1));
        let (x, y) = (b.x, mid_y(a));
        let hit = table_resize::resize_target_in(&l, &s.doc, 0, x, y, REACH, reach).unwrap();
        assert_eq!(hit.story, story);
        assert_eq!(hit.edge, Edge::Column(1));
        assert!(table_resize::resize_target_in(&l, &s.doc, 0, x, y, REACH, Reach::Body).is_none_or(|t| t.story != story));
        assert!(
            target_at(&l, &s.doc, story, 0, b.x + b.w / 2.0, b.y - 3.0, REACH).is_some_and(|t| t.geom.story == story && t.spot == Spot::Column(1))
        );
        assert!(target_at(&l, &s.doc, story, 0, b.x, b.y - 8.0, REACH).is_some_and(|t| t.geom.story == story && t.spot == Spot::InsertColumn(1)));
        let h = handle(&hit);
        assert_eq!(handle_table(&l, &s.doc, story, 0, h.x + h.w / 2.0, h.y + h.h / 2.0, REACH).unwrap().story, story);
        let (m, z) = caret_handles(&l, &s.doc, story, &path, 0);
        assert!(m.is_some() && z.is_some());
        assert!(
            cell_rects(&l, &s.doc, &CellRange { story, table: path.clone(), rows: (0, 0), cols: (0, 0), stream: true })
                .iter()
                .any(|(_, r)| r.x == a.x && r.y == a.y)
        );
        s.run("table.selectAt", &json!({"page": 0, "x": b.x + b.w / 2.0, "y": b.y - 3.0})).unwrap();
        assert_eq!(s.sel.focus.story, story);
        s.run("table.resizeDrag", &json!({"page": 0, "x": x, "y": y, "toX": x + 12.0, "toY": y, "story": story})).unwrap();
        assert_eq!(s.doc.table(StoryRef::Body, &path).unwrap(), &body);
        let b = story_cell(&mut s, story, 0, 1);
        assert!(b.x > x + 1.0, "the targeted story's border moved: {x} -> {}", b.x);
        s.run("table.insertAt", &json!({"page": 0, "x": b.x, "y": b.y - 8.0})).unwrap();
        assert_eq!(s.doc.table(story, &path).unwrap().cols(), 3);
    }
}

#[test]
fn header_and_footer_pen_and_eraser_reach_the_edited_table() {
    use super::super::table_draw;
    let (mut s, header, footer) = header_table_session();
    let path = Path::top(0);
    let body = s.doc.table(StoryRef::Body, &path).unwrap().clone();
    for (story, other) in [(header, footer), (footer, header)] {
        let opposite = s.doc.table(other, &path).unwrap().clone();
        s.sel = Selection::caret(s.doc.start_of(story));
        let a = story_cell(&mut s, story, 0, 0);
        let x = a.x + a.w / 2.0;
        let l = s.layout();
        let reach = Reach::of(&l, &s.doc, story, 0);
        assert!(matches!(table_draw::stroke_in(&l, 0, reach, x, a.y + 1.0, x, a.bottom() - 1.0), Some(table_draw::Stroke::Vertical { .. })));
        s.run("table.draw", &json!({"page": 0, "x0": x, "y0": a.y + 1.0, "x1": x, "y1": a.bottom() - 1.0, "story": story})).unwrap();
        let l = s.layout();
        let a = story_cell(&mut s, story, 0, 0);
        assert!(table_draw::erase_target_in(&l, 0, reach, a.right(), mid_y(a)).is_some());
        assert_eq!(s.doc.table(story, &path).unwrap().rows[0].cells.len(), 3);
        s.run("table.eraser", &json!({"page": 0, "x": a.right(), "y": mid_y(a), "story": story})).unwrap();
        assert_eq!(s.doc.table(story, &path).unwrap().rows[0].cells.len(), 2);
        assert_eq!(s.doc.table(other, &path).unwrap(), &opposite);
        assert_eq!(s.doc.table(StoryRef::Body, &path).unwrap(), &body);
    }
}

#[test]
fn copied_body_table_pastes_as_a_table_in_headers_and_footers() {
    let (mut s, header, footer) = header_table_session();
    s.sel = Selection::caret(s.doc.start_of(StoryRef::Body));
    let l = s.layout();
    let g = table_resize::tables_on(&l, &s.doc, 0).into_iter().find(|g| g.story == StoryRef::Body).unwrap();
    let h = handle(&g);
    s.run("table.selectAt", &json!({"page": 0, "x": h.x + h.w / 2.0, "y": h.y + h.h / 2.0})).unwrap();
    s.run("edit.copy", &json!({})).unwrap();
    let parts: Vec<_> = [header, footer]
        .into_iter()
        .filter_map(|story| match story {
            StoryRef::Part(id) => Some(id),
            StoryRef::Body => None,
        })
        .collect();
    assert_eq!(parts.len(), 2, "the fixture has both header and footer parts");
    for id in parts {
        let story = StoryRef::Part(id);
        s.sel = Selection::caret(Pos { story, path: Path::top(1), off: 0 });
        s.run("edit.paste", &json!({})).unwrap();
        let tables: Vec<_> = s.doc.parts[&id].blocks.iter().filter_map(|b| b.as_table()).collect();
        assert_eq!(tables.len(), 2);
        assert!(tables.iter().all(|t| t.rows.len() == 2 && t.cols() == 2));
    }
}

#[test]
fn grouped_text_boxes_follow_their_header_footer_or_body_host() {
    use wordcraft_doc::PartKind;
    use wordcraft_layout::{DocLayout, Page};
    let mut doc = Document::new();
    let header = doc.add_part(PartKind::Header, vec![]);
    let footer = doc.add_part(PartKind::Footer, vec![]);
    let boxes: Vec<_> = (0..3).map(|_| doc.add_part(PartKind::TextBox, vec![wordcraft_doc::Block::Table(Table::new(1, 2, 100.0)).into()])).collect();
    let footnote = doc.add_part(PartKind::Footnote, vec![]);
    let endnote = doc.add_part(PartKind::Endnote, vec![]);
    let group = |story, part| Placed::Object {
        rect: Rect::new(0.0, 0.0, 100.0, 60.0),
        spin: Default::default(),
        story,
        path: Path::top(0),
        off: 0,
        text_box: None,
        wrap: Default::default(),
        origin: Default::default(),
        group_boxes: vec![(Rect::new(0.0, 0.0, 100.0, 60.0), part)],
    };
    let cells = |part, y| {
        (0..2).map(move |cell| Placed::Cell {
            rect: Rect::new(10.0 + cell as f32 * 50.0, y, 50.0, 20.0),
            covered: false,
            table: Path::top(0),
            row: 0,
            cell,
            story: StoryRef::Part(part),
            clip: false,
        })
    };
    let mut page = Page {
        header: vec![group(StoryRef::Part(header), boxes[0])],
        footer: vec![group(StoryRef::Part(footer), boxes[1])],
        items: vec![group(StoryRef::Body, boxes[2])],
        ..Default::default()
    };
    page.header.extend(cells(boxes[0], 10.0));
    page.footer.extend(cells(boxes[1], 110.0));
    page.items.extend(cells(boxes[2], 210.0));
    let layout = DocLayout { pages: vec![page], ..Default::default() };
    for (id, reach) in [
        (header, Reach::HeaderFooter),
        (footer, Reach::HeaderFooter),
        (boxes[0], Reach::HeaderFooter),
        (boxes[1], Reach::HeaderFooter),
        (boxes[2], Reach::Body),
        (footnote, Reach::Body),
        (endnote, Reach::Body),
    ] {
        assert_eq!(Reach::of(&layout, &doc, StoryRef::Part(id), 0), reach);
    }
    assert_eq!(Reach::of(&layout, &doc, StoryRef::Body, 0), Reach::Body);
    for (id, y, reach) in [(boxes[0], 20.0, Reach::HeaderFooter), (boxes[1], 120.0, Reach::HeaderFooter), (boxes[2], 220.0, Reach::Body)] {
        let hit = table_resize::resize_target_in(&layout, &doc, 0, 60.0, y, REACH, reach).unwrap();
        assert_eq!(hit.story, StoryRef::Part(id));
    }
}

#[test]
fn repeated_header_footer_tables_have_handles_on_each_page() {
    let (mut s, header, footer) = header_table_session();
    s.run("caret.docEnd", &json!({})).unwrap();
    s.run("layout.break", &json!({"kind": "nextPage"})).unwrap();
    s.run("text.insert", &json!({"text": "Second page"})).unwrap();
    let l = s.layout();
    assert!(l.pages.len() >= 2);
    for story in [header, footer] {
        for page in 0..2 {
            let (m, z) = caret_handles(&l, &s.doc, story, &Path::top(0), page);
            assert!(m.is_some() && z.is_some(), "{story:?} on page {page}");
        }
    }
}

#[test]
fn switching_repeated_footer_on_another_page_uses_its_own_row_anchor() {
    let (mut s, header, footer) = header_table_session();
    s.run("caret.docEnd", &json!({})).unwrap();
    s.run("layout.break", &json!({"kind": "nextPage"})).unwrap();
    s.run("text.insert", &json!({"text": "Second page"})).unwrap();
    s.sel = Selection::caret(s.doc.start_of(header));
    s.set_page_hint(0);
    let l = s.layout();
    let cells = table_resize::story_cell_boxes(&l, 1, footer);
    let a = cells.iter().find(|b| b.row == 0 && b.cell == 0).unwrap().rect;
    let b = cells.iter().find(|b| b.row == 1 && b.cell == 0).unwrap().rect;
    s.run("table.selectAt", &json!({"page": 1, "x": b.x - 10.0, "y": mid_y(b), "extend": true, "anchorRow": 0})).unwrap();
    assert_eq!(s.sel.focus.story, footer);
    assert_eq!(s.page_hint, 1);
    assert_eq!(s.cell_range().unwrap().rows, (1, 1), "the header's anchor is ignored");
    s.run("table.selectAt", &json!({"page": 1, "x": a.x - 10.0, "y": mid_y(a), "extend": true})).unwrap();
    assert_eq!(s.cell_range().unwrap().rows, (0, 1), "same-story shift selection still extends");
}

#[test]
fn rtl_pen_and_eraser_follow_logical_grid_from_the_right() {
    let mut s = table_session(2, 2);
    let tp = table_path(&s);
    s.doc.table_mut(StoryRef::Body, &tp).unwrap().props.bidi_visual = true;
    s.touch();
    let before = first_table(&s);
    let a = cell_rect(&mut s, 0, 0);
    let b = cell_rect(&mut s, 0, 1);
    assert!((a.x - b.right()).abs() < 1.0, "logical cell zero is on the right");
    let x = a.x + a.w * 0.25;
    s.run("table.draw", &json!({"page": 0, "x0": x, "y0": a.y + 1.0, "x1": x, "y1": a.bottom() - 1.0})).unwrap();
    let split = first_table(&s);
    assert_eq!(split.grid.len(), 3);
    assert!((split.grid[0] - before.grid[0] * 0.75).abs() < 1.0, "{:?}", split.grid);
    assert!((split.grid[1] - before.grid[0] * 0.25).abs() < 1.0, "{:?}", split.grid);
    let first = cell_rect(&mut s, 0, 0);
    s.run("table.eraser", &json!({"page": 0, "x": first.x, "y": mid_y(first)})).unwrap();
    let merged = first_table(&s);
    assert_eq!(merged.rows[0].cells.len(), 2, "the mirrored adjacent cells merge");
    assert_eq!(merged.rows[0].cells[0].span(), 2);
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!(first_table(&s), split);
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!(first_table(&s), before);
}

#[test]
fn repeated_footer_split_and_erase_restore_the_clicked_page() {
    let (mut s, _, footer) = header_table_session();
    s.run("caret.docEnd", &json!({})).unwrap();
    s.run("layout.break", &json!({"kind": "nextPage"})).unwrap();
    s.run("text.insert", &json!({"text": "Second page"})).unwrap();
    let rect = |s: &mut Session, cell| {
        table_resize::story_cell_boxes(&s.layout(), 1, footer).into_iter().find(|b| b.row == 0 && b.cell == cell).unwrap().rect
    };
    s.sel = Selection::caret(s.doc.start_of(footer));
    s.set_page_hint(0);
    s.hf_section = None;
    let section = s.layout().pages[1].section;
    let a = rect(&mut s, 0);
    let x = a.x + a.w / 2.0;
    s.run("table.draw", &json!({"page": 1, "x0": x, "y0": a.y + 1.0, "x1": x, "y1": a.bottom() - 1.0, "story": footer})).unwrap();
    assert_eq!(s.page_hint, 1);
    assert_eq!(s.hf_section, Some(section));
    s.set_page_hint(0);
    s.hf_section = None;
    let first = rect(&mut s, 0);
    s.run("table.eraser", &json!({"page": 1, "x": first.right(), "y": mid_y(first), "story": footer})).unwrap();
    assert_eq!(s.page_hint, 1);
    assert_eq!(s.hf_section, Some(section));
    assert_eq!(s.doc.table(footer, &Path::top(0)).unwrap().rows[0].cells.len(), 2);
}

#[test]
fn unscoped_coordinate_commands_still_target_body_with_header_caret() {
    let (mut s, header, _) = header_table_session();
    let tp = Path::top(0);
    let original_header = s.doc.table(header, &tp).unwrap().clone();
    s.sel = Selection::caret(s.doc.start_of(header));
    let body_cell = |s: &mut Session, cell| {
        table_resize::story_cell_boxes(&s.layout(), 0, StoryRef::Body).into_iter().find(|b| b.row == 0 && b.cell == cell).unwrap().rect
    };
    let a = body_cell(&mut s, 0);
    let original_body = s.doc.table(StoryRef::Body, &tp).unwrap().clone();
    let missing = StoryRef::Part(u32::MAX);
    for (id, params) in [
        ("table.resizeDrag", json!({"page": 0, "x": a.right(), "y": mid_y(a), "toX": a.right() + 10.0, "toY": mid_y(a), "story": missing})),
        ("table.fitColumn", json!({"page": 0, "x": a.right(), "y": mid_y(a), "story": missing})),
        ("table.eraser", json!({"page": 0, "x": a.right(), "y": mid_y(a), "story": missing})),
        ("table.draw", json!({"page": 0, "x0": a.x + a.w / 2.0, "y0": a.y + 1.0, "x1": a.x + a.w / 2.0, "y1": a.bottom() - 1.0, "story": missing})),
    ] {
        assert!(s.run(id, &params).is_err(), "{id} rejects an unknown story");
        assert_eq!(s.doc.table(StoryRef::Body, &tp).unwrap(), &original_body);
        assert_eq!(s.doc.table(header, &tp).unwrap(), &original_header);
    }
    s.run("table.resizeDrag", &json!({"page": 0, "x": a.right(), "y": mid_y(a), "toX": a.right() + 10.0, "toY": mid_y(a)})).unwrap();
    assert!(body_cell(&mut s, 0).right() > a.right() + 1.0);
    assert_eq!(s.doc.table(header, &tp).unwrap(), &original_header);
    s.sel = Selection::caret(s.doc.start_of(header));
    let a = body_cell(&mut s, 0);
    s.run("table.fitColumn", &json!({"page": 0, "x": a.right(), "y": mid_y(a)})).unwrap();
    assert_eq!(s.doc.table(header, &tp).unwrap(), &original_header);
    let a = body_cell(&mut s, 0);
    s.run("table.eraser", &json!({"page": 0, "x": a.right(), "y": mid_y(a)})).unwrap();
    assert_eq!(s.doc.table(StoryRef::Body, &tp).unwrap().rows[0].cells.len(), 1);
    assert_eq!(s.doc.table(header, &tp).unwrap(), &original_header);
}

#[test]
fn whole_story_selection_after_opposite_footer_row_click_uses_footer() {
    let (mut s, header, footer) = header_table_session();
    s.sel = Selection::caret(s.doc.start_of(header));
    let row = story_cell(&mut s, footer, 1, 0);
    // The canvas establishes the clicked row's story before Ctrl/triple-click selects it all.
    s.run("table.selectAt", &json!({"page": 0, "x": row.x - 10.0, "y": mid_y(row)})).unwrap();
    s.run("select.all", &json!({"whole": true})).unwrap();
    assert_eq!(s.sel.anchor, s.doc.start_of(footer));
    assert_eq!(s.sel.focus, s.doc.end_of(footer));
}

#[test]
fn rectangle_without_story_places_table_in_caret_header() {
    use wordcraft_doc::{Paragraph, PartKind, para_block};
    let mut doc = Document::from_text("Body text");
    let header = doc.add_part(PartKind::Header, vec![para_block(Paragraph::with_text("Header text", Default::default()))]);
    doc.last_section.headers.default = Some(header);
    let mut s = Session::new(doc);
    let story = StoryRef::Part(header);
    s.sel = Selection::caret(s.doc.start_of(story));
    let l = s.layout();
    let caret = l.caret_on(&s.sel.focus, 0).expect("header paragraph is laid out");
    let (x, y) = (caret.x + 1.0, caret.top + caret.height * 0.5);
    let body = s.doc.body.clone();
    s.run("table.draw", &json!({"page": 0, "x0": x, "y0": y, "x1": x + 100.0, "y1": y + 25.0})).unwrap();
    assert_eq!(s.sel.focus.story, story);
    assert_eq!(s.doc.body, body);
    let tables = s.doc.parts[&header].blocks.iter().filter(|b| b.as_table().is_some()).count();
    assert_eq!(tables, 1);
}

#[test]
fn undo_and_redo_restore_shared_footer_page_routing() {
    let (mut s, _, footer) = header_table_session();
    s.run("caret.docEnd", &json!({})).unwrap();
    s.run("layout.break", &json!({"kind": "nextPage"})).unwrap();
    s.run("text.insert", &json!({"text": "Second section body"})).unwrap();
    let sections = s.doc.sections();
    assert_eq!(sections.len(), 2);
    let footer_id = [footer]
        .into_iter()
        .filter_map(|story| match story {
            StoryRef::Part(id) => Some(id),
            StoryRef::Body => None,
        })
        .next()
        .expect("the fixture provides a footer part");
    assert_eq!(sections[0].1.footers.default, Some(footer_id));
    assert_eq!(sections[1].1.footers.default, Some(footer_id));
    s.sel = Selection::caret(s.doc.start_of(footer));
    let layout = s.layout();
    let page = layout.pages.iter().position(|page| page.section == 1).expect("the second section has a laid out page");
    s.set_page_hint(0);
    let old_section = s.hf_section;
    assert_eq!(old_section, Some(0));
    let cell = table_resize::story_cell_boxes(&layout, page, footer).into_iter().find(|b| b.row == 0 && b.cell == 0).unwrap().rect;
    let x = cell.x + cell.w / 2.0;
    s.run("table.draw", &json!({"page": page, "x0": x, "y0": cell.y + 1.0, "x1": x, "y1": cell.bottom() - 1.0, "story": footer})).unwrap();
    assert_eq!(s.page_hint, page);
    assert_eq!(s.hf_section, Some(1));
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!(s.page_hint, 0);
    assert_eq!(s.hf_section, old_section);
    assert_eq!(s.doc.table(footer, &Path::top(0)).unwrap().cols(), 2);
    s.run("edit.redo", &json!({})).unwrap();
    assert_eq!(s.page_hint, page);
    assert_eq!(s.hf_section, Some(1));
    assert_eq!(s.doc.table(footer, &Path::top(0)).unwrap().cols(), 3);
}
