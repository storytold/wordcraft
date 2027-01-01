//! #2428: `table.borders` with `sides` sets each line around and between the selected cells or the table's on its
//! own, as Borders and Shading does for Apply to: Cell and Table.

use std::sync::Arc;

use serde_json::{Value, json};
use wordcraft_doc::props::{Border, BorderStyle, Rgb};
use wordcraft_doc::{Block, Document, Paragraph, Path, Pos, StoryRef, Table, para_block};

use crate::cmd::table::block_lines;
use crate::{CmdError, Selection, Session};

/// A 3 x 3 table whose style, if given, is `style`; the caret is in the middle cell.
fn doc(style: Option<&str>) -> Session {
    let mut t = Table::new(3, 3, 300.0);
    t.props.style = style.map(str::to_owned);
    let mut d = Document::new();
    d.body = vec![Arc::new(Block::Table(t)), para_block(Paragraph::new())];
    let mut s = Session::new(d);
    s.sel = Selection::caret(Pos::new(StoryRef::Body, Path(vec![0, 1, 1, 0]), 0));
    s
}

fn table(s: &Session) -> &Table {
    s.doc.body.iter().find_map(|b| b.as_table()).unwrap()
}

/// The lines drawn on the top, left, bottom and right of cell (`r`, `c`).
fn drawn(s: &Session, r: usize, c: usize) -> [Option<Border>; 4] {
    let b = wordcraft_layout::cell_borders(&s.doc, table(s), r, c);
    [b.top, b.left, b.bottom, b.right].map(|x| x.filter(Border::is_visible))
}

fn on(s: &Session, r: usize, c: usize) -> [bool; 4] {
    drawn(s, r, c).map(|x| x.is_some())
}

fn set(s: &mut Session, apply: &str, sides: &Value) {
    s.run("table.borders", &json!({"applyTo": apply, "sides": sides})).unwrap();
}

#[test]
fn sides_go_around_and_between_the_selected_cells_only() {
    let mut s = doc(None);
    set(&mut s, "table", &json!({}));
    crate::cmd::table::select_range(&mut s, StoryRef::Body, &Path(vec![0]), (0, 1), (0, 1)).unwrap();
    set(&mut s, "cells", &json!({"bottom": {"style": "double", "width": 1.5, "color": "1F4E79"}, "insideV": {}}));
    assert_eq!(on(&s, 0, 0), [false, false, false, true]);
    assert_eq!(on(&s, 0, 1), [false, true, false, false]);
    assert_eq!(on(&s, 1, 0), [false, false, true, true]);
    assert_eq!(on(&s, 1, 1), [false, true, true, false]);
    let bottom = drawn(&s, 1, 0)[2].unwrap();
    assert_eq!((bottom.style, bottom.color), (BorderStyle::Double, Rgb::parse("1F4E79")));
    assert_eq!(drawn(&s, 2, 0)[0].map(|x| x.style), Some(BorderStyle::Double), "the cell below draws the same line on its top");
    assert_eq!([on(&s, 0, 2), on(&s, 2, 2)], [[false; 4]; 2], "cells away from the block keep theirs");
}

/// The grid style draws every line, and the banded one adds lines to its header row that win over the table's.
#[test]
fn a_tables_sides_win_over_its_style() {
    for style in ["TableGrid", "GridTable4AccentBlue"] {
        let mut s = doc(Some(style));
        set(&mut s, "table", &json!({"top": {"width": 3.0}}));
        for (r, c) in (0..3).flat_map(|r| (0..3).map(move |c| (r, c))) {
            assert_eq!(on(&s, r, c), [r == 0, false, false, false], "{style}: cell {r}, {c}");
        }
    }
}

#[test]
fn a_kept_line_stays_as_it_was_along_every_cell() {
    let mut s = doc(None);
    set(&mut s, "table", &json!({}));
    crate::cmd::table::select_range(&mut s, StoryRef::Body, &Path(vec![0]), (0, 0), (0, 2)).unwrap();
    set(&mut s, "cells", &json!({"bottom": {"style": "double"}}));
    let lines = block_lines(&s, true).unwrap();
    assert!(lines.partly[4] && lines.lines.between.is_none(), "a rule under one row is only a part of the inside lines: {lines:?}");
    set(&mut s, "table", &json!({"top": {}, "insideH": "keep"}));
    for c in 0..3 {
        assert_eq!([on(&s, 0, c), on(&s, 2, c)], [[true, false, true, false], [false; 4]], "column {c}");
        assert_eq!(drawn(&s, 0, c)[2].map(|x| x.style), Some(BorderStyle::Double));
    }
}

#[test]
fn the_lines_read_back_are_the_lines_set() {
    for apply in ["cells", "table"] {
        let mut s = doc(Some("TableGrid"));
        crate::cmd::table::select_range(&mut s, StoryRef::Body, &Path(vec![0]), (1, 2), (0, 1)).unwrap();
        set(&mut s, apply, &json!({"left": {"style": "dashed", "width": 2.25}, "insideH": {"color": "C00000"}}));
        let read = block_lines(&s, apply == "table").unwrap();
        assert_eq!((read.partly, read.inside), ([false; 6], [true, true]), "{apply}");
        let l = read.lines;
        assert_eq!(l.left.map(|x| x.style), Some(BorderStyle::Dashed), "{apply}");
        assert_eq!(l.between.map(|x| x.color), Some(Rgb::parse("C00000")), "{apply}");
        assert!([l.top, l.bottom, l.right, l.inside_v].iter().all(Option::is_none), "{apply}: {l:?}");
    }
}

#[test]
fn a_line_over_half_of_a_merged_cell_reads_as_partial() {
    let mut s = doc(None);
    set(&mut s, "table", &json!({}));
    crate::cmd::table::select_range(&mut s, StoryRef::Body, &Path(vec![0]), (1, 1), (0, 1)).unwrap();
    s.run("table.merge", &json!({})).unwrap();
    // Only the first of the two cells above the merged one draws a line there.
    let Some(Block::Table(t)) = s.doc.body.get_mut(0).map(Arc::make_mut) else { panic!("the table") };
    let line = Border { style: BorderStyle::Single, width: 1.0, color: None, space: 0.0 };
    t.rows[0].cells[0].props.borders.get_or_insert_default().bottom = Some(line);
    s.sel = Selection::caret(Pos::new(StoryRef::Body, Path(vec![0, 1, 0, 0]), 0));
    let read = block_lines(&s, false).unwrap();
    assert!(read.partly[0] && read.lines.top.is_none(), "{read:?}");
}

/// The row above skips the first of the merged cell's two columns (`w:gridBefore`), so its line covers only the second.
#[test]
fn a_line_beside_skipped_columns_reads_as_partial() {
    let mut s = doc(None);
    set(&mut s, "table", &json!({}));
    crate::cmd::table::select_range(&mut s, StoryRef::Body, &Path(vec![0]), (1, 1), (0, 1)).unwrap();
    s.run("table.merge", &json!({})).unwrap();
    let Some(Block::Table(t)) = s.doc.body.get_mut(0).map(Arc::make_mut) else { panic!("the table") };
    t.rows[0].cells.remove(0);
    t.rows[0].props.grid_before = 1;
    let line = Border { style: BorderStyle::Single, width: 1.0, color: None, space: 0.0 };
    t.rows[0].cells[0].props.borders.get_or_insert_default().bottom = Some(line);
    s.sel = Selection::caret(Pos::new(StoryRef::Body, Path(vec![0, 1, 0, 0]), 0));
    let read = block_lines(&s, false).unwrap();
    assert!(read.partly[0] && read.lines.top.is_none(), "{read:?}");
}

#[test]
fn a_wider_cells_line_shows_on_the_cells_below_it() {
    let mut s = doc(None);
    set(&mut s, "table", &json!({}));
    crate::cmd::table::select_range(&mut s, StoryRef::Body, &Path(vec![0]), (0, 0), (0, 1)).unwrap();
    s.run("table.merge", &json!({})).unwrap();
    let Some(Block::Table(t)) = s.doc.body.get_mut(0).map(Arc::make_mut) else { panic!("the table") };
    let line = Border { style: BorderStyle::Single, width: 1.0, color: None, space: 0.0 };
    t.rows[0].cells[0].props.borders.get_or_insert_default().bottom = Some(line);
    s.sel = Selection::caret(Pos::new(StoryRef::Body, Path(vec![0, 1, 0, 0]), 0));
    assert!(block_lines(&s, false).unwrap().lines.top.is_some());
}

#[test]
fn a_merged_cell_has_no_line_between_its_rows() {
    let mut s = doc(Some("TableGrid"));
    crate::cmd::table::select_range(&mut s, StoryRef::Body, &Path(vec![0]), (0, 1), (0, 0)).unwrap();
    s.run("table.merge", &json!({})).unwrap();
    s.sel = Selection::caret(Pos::new(StoryRef::Body, Path(vec![0, 0, 0, 0]), 0));
    let read = block_lines(&s, false).unwrap();
    assert_eq!((read.inside, read.lines.between), ([false; 2], None));
}

#[test]
fn table_shading_fills_the_whole_table_when_told_to() {
    let fills = |s: &Session| table(s).rows.iter().flat_map(|r| &r.cells).filter(|c| c.props.shading.is_some()).count();
    let mut s = doc(None);
    s.run("table.shading", &json!({"color": "DDEEFF"})).unwrap();
    assert_eq!(fills(&s), 1, "the caret's cell");
    s.run("table.shading", &json!({"color": "DDEEFF", "applyTo": "table"})).unwrap();
    assert_eq!(fills(&s), 9);
}

#[test]
fn sides_and_apply_to_it_cannot_read_are_refused() {
    let mut s = doc(None);
    set(&mut s, "table", &json!({"top": {}, "insideH": {}}));
    let before = s.doc.body.clone();
    for (id, params) in [
        ("table.borders", json!({"sides": 5})),
        ("table.borders", json!({"sides": null})),
        ("table.borders", json!({"sides": {"top": "kepe"}})),
        ("table.borders", json!({"sides": {"top": null}, "applyTo": "table"})),
        ("table.borders", json!({"sides": {"top": {}, "botom": "keep"}, "applyTo": "table"})),
        ("table.borders", json!({"sides": {"top": {"widht": 3}}})),
        ("table.borders", json!({"sides": {"top": {"style": "duoble"}}})),
        ("table.borders", json!({"sides": {"top": {"width": "3"}}})),
        ("table.borders", json!({"sides": {"top": {"width": 1e100}}})),
        ("table.borders", json!({"sides": {"top": {"color": "red"}}})),
        ("table.borders", json!({"sides": {"top": {}}, "applyTo": "row"})),
        ("table.borders", json!({"kind": "all", "applyTo": "row"})),
        ("table.borders", json!({"kind": "all", "applyTo": "cells"})),
        ("table.shading", json!({"color": "DDEEFF", "applyTo": 1})),
    ] {
        assert!(matches!(s.run(id, &params), Err(CmdError::Params(_))), "{id} {params}");
    }
    assert_eq!(s.doc.body, before);
    // Naming no side is how the lines are cleared, so it isn't one of them.
    set(&mut s, "table", &json!({}));
    assert_eq!(on(&s, 0, 0), [false; 4]);
}
