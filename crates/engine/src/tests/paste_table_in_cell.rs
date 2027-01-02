//! #6739: a copied table pasted with the caret in a table cell does what Word's Paste does (rows
//! inserted above, or cells overwritten from the caret's), and nests only when asked to.

use std::sync::Arc;

use serde_json::json;
use wordcraft_doc::edit::Fragment;
use wordcraft_doc::props::CellPicture;
use wordcraft_doc::{Block, Cell, Document, InlineObject, Paragraph, Path, Pos, StoryRef, Table, para_block};

use crate::cmd::table::cell_text;
use crate::{Selection, Session};

/// A table of `rows` x `cols` cells whose texts are `<prefix><row><col>` (from 1), 100 pt wide cells.
fn table(prefix: &str, rows: usize, cols: usize) -> Table {
    let mut t = Table::new(rows, cols, 100.0 * cols as f32);
    for (r, row) in t.rows.iter_mut().enumerate() {
        for (c, cell) in row.cells.iter_mut().enumerate() {
            cell.blocks = Cell::with_text(&format!("{prefix}{}{}", r + 1, c + 1)).blocks;
        }
    }
    t
}

/// A document of the 3 x 3 table d11..d33 and an empty paragraph, the caret in cell (`row`, `col`).
fn dest(row: usize, col: usize) -> Session {
    let mut d = Document::new();
    d.body = vec![Arc::new(Block::Table(table("d", 3, 3))), para_block(Paragraph::new())];
    let mut s = Session::new(d);
    s.sel = Selection::caret(Pos::new(StoryRef::Body, Path(vec![0, row as u32, col as u32, 0]), 0));
    s
}

fn copy(s: &mut Session, t: Table) {
    s.clipboard = Some(Fragment::new(vec![Block::Table(t)], Default::default(), Default::default()));
}

fn paste(s: &mut Session) {
    s.run("edit.paste", &json!({})).unwrap();
}

fn t0(s: &Session) -> &Table {
    s.doc.body[0].as_table().expect("the table")
}

/// The texts of the table's rows, a nested table shown as `[nested]`.
fn grid(t: &Table) -> Vec<Vec<String>> {
    t.rows
        .iter()
        .map(|r| r.cells.iter().map(|c| if c.blocks.iter().any(|b| b.as_table().is_some()) { "[nested]".into() } else { cell_text(c) }).collect())
        .collect()
}

fn rows(spec: &[&str]) -> Vec<Vec<String>> {
    spec.iter().map(|r| r.split(',').map(str::to_string).collect()).collect()
}

fn nested(t: &Table) -> bool {
    t.rows.iter().flat_map(|r| &r.cells).any(|c| c.blocks.iter().any(|b| b.as_table().is_some()))
}

#[test]
fn paste_all_keeps_tables_in_copy_order_inside_the_cell() {
    for col in [0, 1] {
        let mut s = dest(1, col);
        for prefix in ["first", "second"] {
            copy(&mut s, table(prefix, 1, 3));
            let frag = s.clipboard.as_ref().unwrap();
            s.clip_history.push(frag, &frag.clipboard_text());
        }
        s.run("edit.pasteAllClipboard", &json!({})).unwrap();
        let pasted: Vec<_> = t0(&s).rows[1].cells[col].blocks.iter().filter_map(|b| b.as_table()).map(|t| cell_text(&t.rows[0].cells[0])).collect();
        assert_eq!(pasted, ["first11", "second11"]);
    }
}

#[test]
fn a_copied_table_over_selected_cells_overwrites_from_the_top_left() {
    for (source_cols, expected) in
        [(2, rows(&["s11,s12,d13", "s21,s22,d23", "d31,d32,d33"])), (3, rows(&["s11,s12,s13", "s21,s22,s23", "d31,d32,d33"]))]
    {
        let mut s = dest(1, 1);
        crate::cmd::table::extend_selection(&mut s, Pos::new(StoryRef::Body, Path(vec![0, 0, 0, 0]), 0));
        let range = s.cell_range().unwrap();
        assert_eq!((range.rows, range.cols, range.stream), ((0, 1), (0, 1), false));
        copy(&mut s, table("s", 2, source_cols));
        paste(&mut s);
        assert_eq!(grid(t0(&s)), expected, "source width {source_cols}");
        assert_eq!(s.sel, Selection::caret(Pos::new(StoryRef::Body, Path(vec![0, 0, 0, 0]), 0)));
        assert!(s.cell_range().is_none());

        s.run("edit.undo", &json!({})).unwrap();
        assert_eq!(grid(t0(&s)), grid(&table("d", 3, 3)));
        s.run("edit.redo", &json!({})).unwrap();
        assert_eq!(grid(t0(&s)), expected);
        let reopened = wordcraft_docx::read(&wordcraft_docx::write(&s.doc).unwrap()).unwrap();
        assert_eq!(grid(reopened.body[0].as_table().unwrap()), expected);
    }
}

#[test]
fn plain_text_paste_still_replaces_a_cell_rectangle() {
    let mut s = dest(0, 0);
    crate::cmd::table::extend_selection(&mut s, Pos::new(StoryRef::Body, Path(vec![0, 1, 1, 0]), 0));
    s.run("edit.paste", &json!({"text": "replacement"})).unwrap();
    assert_eq!(grid(t0(&s)), rows(&["replacement,,d13", ",,d23", "d31,d32,d33"]));
}

#[test]
fn cells_with_an_inline_picture_overwrite_the_destination_and_adopt_its_media() {
    let mut source = Document::new();
    let picture = super::tiny_png();
    let key = source.add_media(picture.clone(), "png");
    let mut para = Paragraph::new();
    para.insert_object(
        0,
        InlineObject::Image {
            media: key.clone(),
            w: 24.0,
            h: 24.0,
            alt: "A test picture".into(),
            float: Default::default(),
            crop: [0.0; 4],
            fx: Default::default(),
            ole: None,
        },
        &Default::default(),
    )
    .unwrap();
    let mut t = table("s", 1, 2);
    t.rows[0].cells[0].blocks = vec![para_block(para)];
    source.body = vec![Arc::new(Block::Table(t)), para_block(Paragraph::new())];
    let fragment = source.copy_table_cells(StoryRef::Body, &Path::top(0), (0, 0), (0, 1)).unwrap();

    for selected in [false, true] {
        let mut s = dest(0, 1);
        if selected {
            crate::cmd::table::extend_selection(&mut s, Pos::new(StoryRef::Body, Path(vec![0, 0, 2, 0]), 0));
        }
        let conflicting_bytes = vec![1, 2, 3];
        s.doc.media.insert(key.clone(), Arc::new(conflicting_bytes.clone()));
        let original_props = t0(&s).rows[0].cells[1].props.clone();
        s.clipboard = Some(fragment.clone());

        paste(&mut s);

        let t = t0(&s);
        assert!(!nested(t));
        assert_eq!(t.rows[0].cells.len(), 3);
        assert_eq!(t.rows[0].cells[1].props, original_props);
        assert_eq!(cell_text(&t.rows[0].cells[0]), "d11");
        assert_eq!(cell_text(&t.rows[0].cells[2]), "s12");
        let image_para = t.rows[0].cells[1].blocks[0].as_para().unwrap();
        let [InlineObject::Image { media, .. }] = image_para.objects.as_slice() else {
            panic!("the first pasted cell should contain an inline picture");
        };
        assert_ne!(media, &key);
        assert_eq!(s.doc.media[media].as_slice(), picture);
        assert_eq!(s.doc.media[&key].as_slice(), conflicting_bytes);
    }
}

#[test]
fn a_whole_table_with_the_caret_in_the_first_column_inserts_its_rows_above() {
    for (row, want) in [
        (1, rows(&["d11,d12,d13", "s11,s12,s13", "s21,s22,s23", "s31,s32,s33", "d21,d22,d23", "d31,d32,d33"])),
        (0, rows(&["s11,s12,s13", "s21,s22,s23", "s31,s32,s33", "d11,d12,d13", "d21,d22,d23", "d31,d32,d33"])),
    ] {
        let mut s = dest(row, 0);
        copy(&mut s, table("s", 3, 3));
        paste(&mut s);
        assert_eq!(grid(t0(&s)), want, "caret in row {row}");
        assert!(!nested(t0(&s)));
        assert_eq!(s.doc.body.iter().filter(|b| b.as_table().is_some()).count(), 1);
    }
}

#[test]
fn a_whole_table_with_the_caret_further_right_overwrites_cells_and_grows_the_table() {
    let mut s = dest(1, 2);
    copy(&mut s, table("s", 3, 3));
    paste(&mut s);
    let want = rows(&["d11,d12,d13,,", "d21,d22,s11,s12,s13", "d31,d32,s21,s22,s23", ",,s31,s32,s33"]);
    assert_eq!(grid(t0(&s)), want);
    assert_eq!(t0(&s).grid.len(), 5);
    assert!(t0(&s).rows.iter().all(|r| r.cells.len() == 5));
    // The last cell of the last row: the table grows two columns and two rows.
    let mut s = dest(2, 2);
    copy(&mut s, table("s", 3, 3));
    paste(&mut s);
    let want = rows(&["d11,d12,d13,,", "d21,d22,d23,,", "d31,d32,s11,s12,s13", ",,s21,s22,s23", ",,s31,s32,s33"]);
    assert_eq!(grid(t0(&s)), want);
}

#[test]
fn cells_copied_from_part_of_a_table_overwrite_from_the_caret_in_any_column() {
    // Two cells of one column (Word: s12, s22 into the cells below the caret).
    let mut s = dest(1, 0);
    copy(&mut s, table("s", 2, 1));
    paste(&mut s);
    assert_eq!(grid(t0(&s)), rows(&["d11,d12,d13", "s11,d22,d23", "s21,d32,d33"]));
    // At the last row a row is added.
    let mut s = dest(2, 0);
    copy(&mut s, table("s", 2, 1));
    paste(&mut s);
    assert_eq!(grid(t0(&s)), rows(&["d11,d12,d13", "d21,d22,d23", "s11,d32,d33", "s21,,"]));
    // Two columns wide, from the middle column: it fits the table.
    let mut s = dest(0, 1);
    copy(&mut s, table("s", 2, 2));
    paste(&mut s);
    assert_eq!(grid(t0(&s)), rows(&["d11,s11,s12", "d21,s21,s22", "d31,d32,d33"]));
}

#[test]
fn one_copied_cell_replaces_the_cell_it_is_pasted_in() {
    for (r, c) in [(0, 0), (1, 2), (2, 2)] {
        let mut s = dest(r, c);
        copy(&mut s, table("s", 1, 1));
        paste(&mut s);
        let mut want = grid(&table("d", 3, 3));
        want[r][c] = "s11".into();
        assert_eq!(grid(t0(&s)), want, "cell ({r}, {c})");
    }
}

#[test]
fn the_caret_goes_to_the_first_pasted_cell() {
    let mut s = dest(1, 0);
    copy(&mut s, table("s", 3, 3));
    paste(&mut s);
    assert_eq!(s.sel.focus.path, Path(vec![0, 1, 0, 0]));
    assert!(s.sel.is_collapsed());
}

#[test]
fn paste_as_nested_table_nests_the_table_in_the_cell() {
    let mut s = dest(1, 0);
    copy(&mut s, table("s", 3, 3));
    s.run("edit.pasteNestedTable", &json!({})).unwrap();
    let t = t0(&s);
    assert_eq!(t.rows.len(), 3, "no rows inserted");
    assert!(t.rows[1].cells[0].blocks.iter().any(|b| b.as_table().is_some()), "a table nests in the cell");
    assert_eq!(cell_text(&t.rows[1].cells[1]), "d22");
}

#[test]
fn pasting_a_wrapped_table_keeps_its_source_controls() {
    use wordcraft_doc::{ContentControl, ControlKind};

    for on_row in [false, true] {
        // A same-width copy can insert rows at column zero or overwrite cells further right.
        for col in [0, 1] {
            let mut s = dest(1, col);
            let mut source = table("s", 2, 3);
            let controls = if on_row { &mut source.rows[0].controls } else { &mut source.controls };
            let mut wrapper = ContentControl::new(ControlKind::RichText);
            wrapper.tag = "source wrapper".into();
            controls.open.push(wrapper);
            controls.close = 1;
            let expected = controls.clone();

            copy(&mut s, source);
            paste(&mut s);

            let pasted = t0(&s).rows[1].cells[col]
                .blocks
                .iter()
                .find_map(|b| b.as_table())
                .unwrap_or_else(|| panic!("the wrapped source should nest (row wrapper: {on_row}, column: {col})"));
            let controls = if on_row { &pasted.rows[0].controls } else { &pasted.controls };
            assert_eq!(controls, &expected, "row wrapper: {on_row}, column: {col}");
        }
    }
}

#[test]
fn what_cannot_be_laid_over_the_cells_nests_as_before() {
    let nests = |s: &mut Session| {
        paste(s);
        assert!(nested(t0(s)), "nested");
        assert_eq!(t0(s).rows.len(), 3);
    };
    // Merged cells in the copy, with the caret where cells would be overwritten (rows are inserted
    // from the first column: see `merged_rows_are_inserted_with_their_merges`).
    let mut merged = table("s", 2, 3);
    merged.rows[0].cells[0].props.span = 2;
    merged.rows[0].cells.remove(1);
    let mut s = dest(1, 1);
    copy(&mut s, merged);
    nests(&mut s);
    // Ragged rows in the copy.
    let mut ragged = table("s", 2, 3);
    ragged.rows[1].cells.pop();
    let mut s = dest(1, 0);
    copy(&mut s, ragged);
    nests(&mut s);
    // More columns than a table may have.
    let mut s = dest(1, 2);
    copy(&mut s, table("s", 1, 62));
    nests(&mut s);
    // A table inside a copied cell.
    let mut inner = table("s", 1, 1);
    inner.rows[0].cells[0].blocks = vec![Arc::new(Block::Table(table("n", 1, 1)))];
    let mut s = dest(1, 0);
    copy(&mut s, inner);
    nests(&mut s);
    // Merged cells in the destination.
    let mut s = dest(1, 0);
    if let Some(Block::Table(t)) = s.doc.body.get_mut(0).map(Arc::make_mut) {
        t.rows[1].cells[0].props.span = 2;
        t.rows[1].cells.remove(1);
    }
    copy(&mut s, table("s", 1, 1));
    nests(&mut s);
    // A copied cell without any block (hostile fragment): nothing to lay over the cell.
    let mut hollow = table("s", 1, 1);
    hollow.rows[0].cells[0].blocks.clear();
    let mut s = dest(1, 0);
    copy(&mut s, hollow);
    let _ = s.run("edit.paste", &json!({}));
    assert_eq!(t0(&s).rows.len(), 3, "nothing laid over the cells");
    // A wider copy into a one-column table (a layout wrapper) nests instead of widening it.
    let mut s = dest(1, 0);
    s.doc.body[0] = Arc::new(Block::Table(table("w", 3, 1)));
    copy(&mut s, table("s", 2, 3));
    paste(&mut s);
    assert!(nested(t0(&s)));
    assert_eq!(t0(&s).grid.len(), 1);
    // A content control in a cell the copy would overwrite.
    let mut s = dest(1, 0);
    if let Some(Block::Table(t)) = s.doc.body.get_mut(0).map(Arc::make_mut) {
        t.rows[2].cells[0].controls.close = 1;
    }
    copy(&mut s, table("s", 3, 1));
    nests(&mut s);
    // Row exceptions on the destination.
    let mut s = dest(1, 0);
    if let Some(Block::Table(t)) = s.doc.body.get_mut(0).map(Arc::make_mut) {
        t.rows[0].props.exceptions = Some(Default::default());
    }
    copy(&mut s, table("s", 1, 1));
    nests(&mut s);
    // Track Changes on.
    let mut s = dest(1, 0);
    s.doc.settings.track_changes = true;
    copy(&mut s, table("s", 3, 3));
    nests(&mut s);
}

#[test]
fn hostile_shapes_never_panic() {
    // An empty table, a table with empty rows, 30,000 columns and 30,000 rows in a copy.
    let mut wide = table("s", 1, 1);
    wide.grid = vec![1.0; 30_000];
    wide.rows[0].cells = (0..30_000).map(|_| Cell::empty()).collect();
    let mut tall = table("s", 1, 2);
    tall.rows = (0..30_000).map(|_| tall.rows[0].clone()).collect();
    let mut no_rows = table("s", 1, 1);
    no_rows.rows.clear();
    let mut no_cells = table("s", 1, 1);
    no_cells.rows[0].cells.clear();
    // 30,000 columns and empty tables can't be laid over the cells: they nest (the old path).
    for t in [wide, no_rows, no_cells] {
        for (r, c) in [(0, 0), (2, 2)] {
            let mut s = dest(r, c);
            copy(&mut s, t.clone());
            let _ = s.run("edit.paste", &json!({}));
            assert_eq!((t0(&s).rows.len(), t0(&s).grid.len()), (3, 3), "unchanged table");
        }
    }
    // 30,000 rows are laid over the cells: rows are added up to the limit, never past it.
    for (r, c) in [(0, 0), (2, 1)] {
        let mut s = dest(r, c);
        copy(&mut s, tall.clone());
        s.run("edit.paste", &json!({})).unwrap();
        assert_eq!(t0(&s).rows.len(), r + 30_000);
        assert!(t0(&s).rows.iter().all(|row| row.cells.len() == t0(&s).grid.len()));
    }
    // More rows than a table may have nest instead.
    let mut huge = table("s", 1, 2);
    huge.rows = (0..wordcraft_doc::table::MAX_ROWS).map(|_| huge.rows[0].clone()).collect();
    let mut s = dest(1, 1);
    copy(&mut s, huge);
    let _ = s.run("edit.paste", &json!({}));
    assert_eq!(t0(&s).rows.len(), 3);
    // A caret path that is not a cell of the table.
    let mut s = dest(0, 0);
    s.sel = Selection::caret(Pos::new(StoryRef::Body, Path(vec![0, 9, 9, 0]), 0));
    copy(&mut s, table("s", 1, 1));
    let _ = s.run("edit.paste", &json!({}));
    assert_eq!(t0(&s).rows.len(), 3);
}

#[test]
fn a_copied_table_with_empty_paragraphs_around_it_is_laid_over_the_cells_too() {
    let mut s = dest(1, 0);
    s.clipboard = Some(Fragment::new(
        vec![Block::Para(Paragraph::new()), Block::Table(table("s", 1, 3)), Block::Para(Paragraph::new())],
        Default::default(),
        Default::default(),
    ));
    paste(&mut s);
    assert_eq!(grid(t0(&s)), rows(&["d11,d12,d13", "s11,s12,s13", "d21,d22,d23", "d31,d32,d33"]));
}

#[test]
fn undo_takes_the_paste_back_in_one_step_and_redo_does_it_again() {
    for (row, col) in [(1, 0), (1, 2)] {
        let mut s = dest(row, col);
        let before = t0(&s).clone();
        copy(&mut s, table("s", 3, 3));
        paste(&mut s);
        let after = t0(&s).clone();
        assert_ne!(after, before);
        s.run("edit.undo", &json!({})).unwrap();
        assert_eq!(t0(&s), &before, "one undo restores the table ({row}, {col})");
        s.run("edit.redo", &json!({})).unwrap();
        assert_eq!(t0(&s), &after);
    }
}

#[test]
fn the_pasted_rows_survive_saving_and_reopening_as_docx() {
    let mut s = dest(1, 0);
    copy(&mut s, table("s", 3, 3));
    paste(&mut s);
    let bytes = crate::io::save_bytes("t.docx", &s.doc).unwrap();
    let back = crate::io::open_bytes("t.docx", &bytes).unwrap();
    let t = back.body.iter().find_map(|b| b.as_table()).expect("a table");
    assert_eq!(grid(t), grid(t0(&s)));
    let mut s = dest(1, 2);
    copy(&mut s, table("s", 3, 3));
    paste(&mut s);
    let back = crate::io::open_bytes("t.docx", &crate::io::save_bytes("t.docx", &s.doc).unwrap()).unwrap();
    let t = back.body.iter().find_map(|b| b.as_table()).expect("a table");
    assert_eq!((t.rows.len(), t.grid.len()), (4, 5));
    assert_eq!(grid(t), grid(t0(&s)));
}

#[test]
fn a_paste_into_a_cell_of_a_table_inside_a_cell_works_on_that_table() {
    let mut inner_host = table("o", 1, 1);
    inner_host.rows[0].cells[0].blocks = vec![Arc::new(Block::Table(table("d", 3, 3))), para_block(Paragraph::new())];
    let mut d = Document::new();
    d.body = vec![Arc::new(Block::Table(inner_host)), para_block(Paragraph::new())];
    let mut s = Session::new(d);
    // Body table 0, row 0, cell 0, its block 0 (the inner table), row 1, cell 0, block 0.
    s.sel = Selection::caret(Pos::new(StoryRef::Body, Path(vec![0, 0, 0, 0, 1, 0, 0]), 0));
    copy(&mut s, table("s", 3, 3));
    paste(&mut s);
    let inner = t0(&s).rows[0].cells[0].blocks[0].as_table().expect("the inner table").clone();
    assert_eq!(grid(&inner).len(), 6);
    assert!(!nested(&inner));
}

/// A locked control in a table nested in a cell the copy would overwrite is not deleted: the
/// paste nests instead (#6739 review).
#[test]
fn a_locked_control_in_a_nested_table_of_an_overwritten_cell_is_kept() {
    use wordcraft_doc::{ContentControl, ControlKind, ControlLock};
    let mut s = dest(0, 0);
    let mut inner = table("n", 1, 1);
    let mut ctl = ContentControl::new(ControlKind::RichText);
    ctl.lock = ControlLock::SdtContentLocked;
    inner.rows[0].cells[0].controls.open.push(ctl);
    inner.rows[0].cells[0].controls.close = 1;
    if let Some(Block::Table(t)) = s.doc.body.get_mut(0).map(Arc::make_mut) {
        t.rows[1].cells[0].blocks = vec![Arc::new(Block::Table(inner)), para_block(Paragraph::new())];
    }
    let before = t0(&s).rows[1].cells[0].clone();
    // Copy one cell, caret above the cell with the nested table: it would be overwritten.
    copy(&mut s, table("s", 2, 1));
    paste(&mut s);
    let kept = |t: &Table| t.rows.iter().flat_map(|r| &r.cells).any(|c| c.blocks == before.blocks);
    assert!(kept(t0(&s)), "the cell with the locked control survives");
}

/// A caret in a control that shows its placeholder: no rows are inserted above the caret's row;
/// the table nests in the cell as the ordinary paste does (#6739 review).
#[test]
fn a_control_showing_its_placeholder_gets_the_ordinary_paste_not_inserted_rows() {
    let mut s = dest(1, 0);
    s.run("developer.plainText", &json!({})).unwrap();
    let before = s.doc.body[0].as_table().map(|t| t.rows.len());
    copy(&mut s, table("s", 3, 3));
    paste(&mut s);
    assert_eq!(t0(&s).rows.len(), before.unwrap_or(0), "no rows inserted above the caret's row");
    assert!(nested(t0(&s)), "the table nests in the cell");
}

#[test]
fn paste_from_before_a_block_control_replaces_its_placeholder() {
    let mut s = dest(1, 0);
    let start = s.sel.focus.clone();
    s.run("developer.plainText", &json!({})).unwrap();
    let range = s.doc.control_at(&s.sel.focus).unwrap();
    assert_eq!(range.start, start);
    assert!(range.control.showing_placeholder);
    let placeholder = s.doc.para_at(&start).unwrap().text[range.content_start().off..range.end.off].to_owned();
    assert!(!placeholder.is_empty());
    s.doc.control_mut(&start).unwrap().block = true;
    s.sel = Selection::caret(start);
    copy(&mut s, table("s", 1, 3));
    paste(&mut s);
    assert_eq!(t0(&s).rows.len(), 3);
    assert!(nested(t0(&s)));
    assert!(!cell_text(&t0(&s).rows[1].cells[0]).contains(&placeholder));
}

/// A locked control in a text box anchored in a cell the copy would overwrite is not lost: the
/// paste nests instead (#6739 review).
#[test]
fn a_locked_control_in_a_text_box_of_an_overwritten_cell_is_kept() {
    use wordcraft_doc::para::ShapeKind;
    use wordcraft_doc::{ContentControl, ControlKind, ControlLock, InlineObject, PartKind};
    let mut s = dest(0, 0);
    let mut ctl = ContentControl::new(ControlKind::RichText);
    ctl.lock = ControlLock::SdtContentLocked;
    let mut inner = Paragraph::with_text("Locked", Default::default());
    inner.insert_object(0, InlineObject::ControlStart { control: Box::new(ctl) }, &Default::default()).unwrap();
    let end = inner.text.chars().count();
    inner.insert_object(end, InlineObject::ControlEnd, &Default::default()).unwrap();
    let id = s.doc.add_part(PartKind::TextBox, vec![para_block(inner)]);
    let shape = InlineObject::Shape {
        kind: ShapeKind::TextBox,
        w: 72.0,
        h: 36.0,
        fill: None,
        stroke: None,
        stroke_width: 0.75,
        float: Default::default(),
        story: Some(id),
        freeform: None,
        effects: Default::default(),
        extra: Default::default(),
    };
    let mut anchor = Paragraph::with_text("Box", Default::default());
    anchor.insert_object(0, shape, &Default::default()).unwrap();
    if let Some(Block::Table(t)) = s.doc.body.get_mut(0).map(Arc::make_mut) {
        t.rows[1].cells[0].blocks = vec![para_block(anchor)];
    }
    let before = t0(&s).rows[1].cells[0].blocks.clone();
    // One column of two cells from the caret in the top cell: the cell with the box is overwritten.
    copy(&mut s, table("s", 2, 1));
    paste(&mut s);
    let kept = |t: &Table| t.rows.iter().flat_map(|r| &r.cells).any(|c| c.blocks == before);
    assert!(kept(t0(&s)), "the cell anchoring the text box survives");
    assert!(nested(t0(&s)), "the table nests in the cell instead");
}

/// A row-level content control on a row the copy would overwrite is not bypassed: the paste nests
/// instead (#6739 review).
#[test]
fn a_row_level_control_on_an_overwritten_row_declines_the_overwrite() {
    use wordcraft_doc::{ContentControl, ControlKind, ControlLock};
    let mut s = dest(0, 0);
    let mut ctl = ContentControl::new(ControlKind::RichText);
    ctl.lock = ControlLock::SdtContentLocked;
    if let Some(Block::Table(t)) = s.doc.body.get_mut(0).map(Arc::make_mut) {
        t.rows[1].controls.open.push(ctl);
        t.rows[1].controls.close = 1;
    }
    let before = grid(t0(&s));
    copy(&mut s, table("s", 2, 1));
    paste(&mut s);
    assert_eq!(grid(t0(&s))[1], before[1], "the row under the control is not overwritten");
    assert!(nested(t0(&s)), "the table nests in the cell instead");
}

#[test]
fn an_overwrite_inside_a_spanning_row_control_preserves_the_row() {
    use wordcraft_doc::{ContentControl, ControlKind, ControlLock};

    let mut s = dest(1, 1);
    let mut control = ContentControl::new(ControlKind::RichText);
    control.lock = ControlLock::SdtContentLocked;
    let destination = s.doc.table_mut(StoryRef::Body, &Path(vec![0])).unwrap();
    destination.rows[0].controls.open.push(control);
    destination.rows[2].controls.close = 1;
    copy(&mut s, table("s", 1, 1));
    paste(&mut s);

    let table = t0(&s);
    let cell = &table.rows[1].cells[1];
    assert!(cell_text(cell).lines().any(|line| line == "d22"));
    assert!(cell.blocks.iter().any(|block| block.as_table().is_some()));
    assert_eq!(table.rows[0].controls.open[0].lock, ControlLock::SdtContentLocked);
    assert_eq!(table.rows[2].controls.close, 1);
}

/// #10266: pasted cells keep the copied cells' formatting (shading, borders, margins, vertical
/// alignment, text direction), as Word's default Paste does, and the destination's widths.
#[test]
fn pasted_cells_keep_the_copied_cells_formatting_and_the_destinations_widths() {
    use wordcraft_doc::props::{Border, BorderStyle, Borders, CellProps, Rgb, TextDirection, VAlign};

    let format = |p: &CellProps| (p.shading, p.borders, p.valign, p.margins, p.text_direction);
    let mut source = table("s", 3, 3);
    for (r, row) in source.rows.iter_mut().enumerate() {
        for (c, cell) in row.cells.iter_mut().enumerate() {
            cell.props.shading = Some(Rgb(200, 10 * r as u8, 10 * c as u8));
            cell.props.borders = Some(Borders::all(Border { style: BorderStyle::Double, width: 1.5, color: Some(Rgb(0, 0, 255)), space: 0.0 }));
            cell.props.valign = Some(VAlign::Bottom);
            cell.props.margins = Some([3.0, 9.0, 3.0, 9.0]);
            cell.props.text_direction = TextDirection::Down;
            cell.props.width = Some(40.0);
        }
    }
    // Caret in the first column: rows inserted; further right: cells overwritten (and added);
    // with selected cells: overwritten from their top-left.
    for (row, col, selected, first_row) in [(1, 0, false, 1), (1, 1, false, 1), (0, 1, true, 0)] {
        let mut s = dest(row, col);
        let mut d = table("d", 3, 3);
        for cell in d.rows.iter_mut().flat_map(|r| &mut r.cells) {
            cell.props.shading = Some(Rgb(0, 128, 0));
            cell.props.valign = Some(VAlign::Center);
        }
        s.doc.body[0] = Arc::new(Block::Table(d));
        let dest_width = t0(&s).rows[0].cells[0].props.width;
        if selected {
            crate::cmd::table::extend_selection(&mut s, Pos::new(StoryRef::Body, Path(vec![0, 1, 2, 0]), 0));
        }
        copy(&mut s, source.clone());
        paste(&mut s);
        let t = t0(&s);
        assert!(!nested(t), "caret ({row}, {col}), selected {selected}");
        for (r, src_row) in source.rows.iter().enumerate() {
            for (c, src_cell) in src_row.cells.iter().enumerate() {
                let pasted = &t.rows[first_row + r].cells[col + c];
                assert_eq!(cell_text(pasted), cell_text(src_cell));
                assert_eq!(format(&pasted.props), format(&src_cell.props), "cell ({r}, {c}) keeps the copied formatting");
                assert_ne!(pasted.props.shading, Some(Rgb(0, 128, 0)), "not the destination's shading");
                assert_eq!(pasted.props.width, dest_width, "the cell fits the destination's column");
                assert_ne!(pasted.props.width, src_cell.props.width);
            }
        }
        // A destination cell the paste did not reach keeps its own formatting.
        let untouched = &t.rows[0].cells[0];
        assert_eq!((untouched.props.shading, untouched.props.valign), (Some(Rgb(0, 128, 0)), Some(VAlign::Center)));
        assert_ne!(untouched.props.shading, source.rows[0].cells[0].props.shading);
    }
}

#[test]
fn merge_formatting_keeps_destination_cell_formatting_when_overwriting_or_inserting_rows() {
    use wordcraft_doc::CharProps;
    use wordcraft_doc::props::{Align, Border, BorderStyle, Borders, CellProps, Rgb, VAlign};

    let formatting = |p: &CellProps| (p.shading, p.borders, p.valign, p.margins);
    for (col, source_cols) in [(0, 3), (1, 2)] {
        let mut source = table("s", 2, source_cols);
        for cell in source.rows.iter_mut().flat_map(|r| &mut r.cells) {
            cell.props.shading = Some(Rgb(200, 30, 30));
            cell.props.borders = Some(Borders::all(Border { style: BorderStyle::Double, width: 1.5, color: None, space: 0.0 }));
            cell.props.valign = Some(VAlign::Bottom);
            cell.props.margins = Some([3.0, 9.0, 3.0, 9.0]);
            cell.props.width = Some(40.0);
            let mut para = Paragraph::with_text(&cell_text(cell), CharProps { bold: Some(true), ..Default::default() });
            para.props.align = Some(Align::Right);
            cell.blocks = vec![para_block(para)];
        }
        let mut destination = table("d", 3, 3);
        for (r, row) in destination.rows.iter_mut().enumerate() {
            for (c, cell) in row.cells.iter_mut().enumerate() {
                cell.props.shading = Some(Rgb(10 * r as u8, 128, 10 * c as u8));
                cell.props.borders = Some(Borders::all(Border { style: BorderStyle::Single, width: 1.0, color: None, space: 0.0 }));
                cell.props.valign = Some(VAlign::Center);
                cell.props.margins = Some([2.0, 5.0, 2.0, 5.0]);
                let mut para = Paragraph::with_text(&cell_text(cell), CharProps::default());
                para.props.align = Some(Align::Center);
                cell.blocks = vec![para_block(para)];
            }
        }
        for command in ["edit.pasteMerge", "edit.paste"] {
            let merge = command == "edit.pasteMerge";
            let mut s = dest(1, col);
            s.doc.body[0] = Arc::new(Block::Table(destination.clone()));
            copy(&mut s, source.clone());
            s.run(command, &json!({})).unwrap();

            let t = t0(&s);
            assert_eq!(t.rows.len(), if col == 0 { 5 } else { 3 });
            for (r, row) in source.rows.iter().enumerate() {
                for (c, source_cell) in row.cells.iter().enumerate() {
                    let pasted = &t.rows[1 + r].cells[col + c];
                    let template = &destination.rows[if col == 0 { 1 } else { 1 + r }].cells[col + c];
                    let expected_format = if merge { &template.props } else { &source_cell.props };
                    assert_eq!(cell_text(pasted), cell_text(source_cell));
                    assert_eq!(formatting(&pasted.props), formatting(expected_format), "{command}, column {col}, cell ({r}, {c})");
                    assert_eq!(pasted.props.width, template.props.width);
                    let para = pasted.blocks[0].as_para().unwrap();
                    assert_eq!(para.props.align, Some(if merge { Align::Center } else { Align::Right }));
                    assert_eq!(para.runs[0].props.bold, Some(true), "pasted emphasis survives");
                }
            }
            assert_eq!(t.rows[0], destination.rows[0]);
            s.run("edit.undo", &json!({})).unwrap();
            assert_eq!(t0(&s), &destination, "one Undo restores the table after {command}");
        }
    }
}

/// A `rows` x `cols` copy whose first row is one cell spanning every column.
fn merged_header(rows: usize, cols: usize) -> Table {
    let mut t = table("s", rows, cols);
    t.rows[0].cells.truncate(1);
    t.rows[0].cells[0].props.span = cols as u32;
    t
}

fn edit_table(s: &mut Session, f: impl FnOnce(&mut Table)) {
    if let Some(Block::Table(t)) = s.doc.body.get_mut(0).map(Arc::make_mut) {
        f(t);
    }
}

#[test]
fn merged_rows_are_inserted_with_their_merges() {
    use wordcraft_doc::props::VMerge;

    // A header row merged across the table, copied and pasted with the caret in column 1.
    for command in ["edit.paste", "edit.pasteMerge"] {
        let mut s = dest(1, 0);
        copy(&mut s, merged_header(2, 3));
        s.run(command, &json!({})).unwrap();
        let t = t0(&s);
        assert!(!nested(t), "{command}");
        assert_eq!(t.rows.len(), 5, "{command}");
        assert_eq!(grid(t)[1], ["s11"], "{command}");
        assert_eq!(t.rows[1].cells[0].span(), 3, "{command}: the merge is kept");
        assert_eq!(t.rows[2].cells.len(), 3);
        assert_eq!(grid(t)[3], ["d21", "d22", "d23"]);
        assert_eq!(t.rows[1].cells[0].props.width, Some(300.0), "the merged cell is as wide as the columns it spans");
        s.run("edit.undo", &json!({})).unwrap();
        assert_eq!(t0(&s).rows.len(), 3);
    }

    // A vertical merge in the middle column is kept as a restart and its continuation.
    let mut source = table("s", 3, 3);
    source.rows[0].cells[1].props.vmerge = VMerge::Restart;
    source.rows[1].cells[1].props.vmerge = VMerge::Continue;
    let mut s = dest(1, 0);
    copy(&mut s, source);
    paste(&mut s);
    let t = t0(&s);
    assert!(!nested(t));
    assert_eq!(t.rows.len(), 6);
    assert_eq!(t.rows[1].cells[1].props.vmerge, VMerge::Restart);
    assert_eq!(t.rows[2].cells[1].props.vmerge, VMerge::Continue);
    assert_eq!(t.rows[3].cells[1].props.vmerge, VMerge::None);
    assert_eq!(t.rows[4].cells[1].props.vmerge, VMerge::None, "the destination's row is untouched");

    // A copy whose first row continues a merge has nothing to continue: it nests.
    let mut dangling = table("s", 2, 3);
    dangling.rows[0].cells[1].props.vmerge = VMerge::Continue;
    let mut s = dest(1, 0);
    copy(&mut s, dangling);
    paste(&mut s);
    assert!(nested(t0(&s)));
    assert_eq!(t0(&s).rows.len(), 3);
}

#[test]
fn rows_are_inserted_into_a_destination_with_merged_cells_unless_that_splits_a_vertical_merge() {
    use wordcraft_doc::props::VMerge;

    // A horizontal merge in another row of the destination.
    let mut s = dest(0, 0);
    edit_table(&mut s, |t| {
        t.rows[2].cells[0].props.span = 2;
        t.rows[2].cells.remove(1);
    });
    copy(&mut s, table("s", 2, 3));
    paste(&mut s);
    let t = t0(&s);
    assert!(!nested(t));
    assert_eq!(t.rows.len(), 5);
    assert_eq!(t.rows[4].cells[0].span(), 2, "the destination's merge is untouched");

    // The merge is in the caret's row: a merged copy goes in with widths from the destination.
    let mut s = dest(1, 0);
    edit_table(&mut s, |t| {
        t.rows[1].cells[0].props.span = 2;
        t.rows[1].cells.remove(1);
    });
    copy(&mut s, table("s", 1, 3));
    paste(&mut s);
    assert!(!nested(t0(&s)));
    assert_eq!(t0(&s).rows[1].cells.len(), 3);
    assert_eq!(t0(&s).rows[2].cells[0].span(), 2);

    // The caret's row continues a vertical merge: inserting above it would split the merge.
    let mut s = dest(1, 0);
    edit_table(&mut s, |t| {
        t.rows[0].cells[1].props.vmerge = VMerge::Restart;
        t.rows[1].cells[1].props.vmerge = VMerge::Continue;
    });
    copy(&mut s, table("s", 2, 3));
    paste(&mut s);
    assert!(nested(t0(&s)));
    assert_eq!(t0(&s).rows.len(), 3);

    // Above the row that starts the merge it is fine.
    let mut s = dest(0, 0);
    edit_table(&mut s, |t| {
        t.rows[0].cells[1].props.vmerge = VMerge::Restart;
        t.rows[1].cells[1].props.vmerge = VMerge::Continue;
    });
    copy(&mut s, table("s", 2, 3));
    paste(&mut s);
    assert!(!nested(t0(&s)));
    assert_eq!(t0(&s).rows[2].cells[1].props.vmerge, VMerge::Restart);
}

#[test]
fn inserted_rows_clear_template_fmt_and_merge_changes() {
    use wordcraft_doc::props::{CellMergeChange, CellProps, MergeMark, PropChange};

    let template_changes = |t: &mut Table, row: usize| {
        for cell in &mut t.rows[row].cells {
            cell.props.fmt_change = PropChange::boxed(0, CellProps { width: Some(42.0), ..Default::default() });
            cell.props.merge_change = Some(CellMergeChange { rev: 0, v_merge: Some(MergeMark::Restart), v_merge_orig: None });
        }
    };

    // Merged-header copy inserted above a destination row with tracked cell changes.
    let mut s = dest(1, 0);
    edit_table(&mut s, |t| template_changes(t, 1));
    copy(&mut s, merged_header(2, 3));
    paste(&mut s);
    let t = t0(&s);
    assert!(t.rows[1].cells[0].props.fmt_change.is_none());
    assert!(t.rows[1].cells[0].props.merge_change.is_none());
    assert!(t.rows[2].cells.iter().all(|c| c.props.fmt_change.is_none() && c.props.merge_change.is_none()));
    assert!(t.rows[3].cells.iter().all(|c| c.props.fmt_change.is_some() && c.props.merge_change.is_some()));

    // Plain copy inserted above a merged destination template row with tracked cell changes.
    let mut s = dest(1, 0);
    edit_table(&mut s, |t| {
        t.rows[1].cells[0].props.span = 2;
        t.rows[1].cells.remove(1);
        template_changes(t, 1);
    });
    copy(&mut s, table("s", 1, 3));
    paste(&mut s);
    let t = t0(&s);
    assert_eq!(t.rows[1].cells.len(), 3);
    assert!(t.rows[1].cells.iter().all(|c| c.props.fmt_change.is_none() && c.props.merge_change.is_none()));
    assert!(t.rows[2].cells.iter().all(|c| c.props.fmt_change.is_some() && c.props.merge_change.is_some()));
}

#[test]
fn paste_special_dialog_open_and_cancel_leave_selected_cells_and_text_column_unchanged() {
    // 1. Table column selection (non-stream cell block): opening Paste Special with no `as`
    // (empty clipboard or populated clipboard, normal or tracked) must be a complete no-op.
    for track in [false, true] {
        let mut s = dest(0, 0);
        s.doc.settings.track_changes = track;
        s.run("table.selectColumn", &json!({})).unwrap();
        assert!(s.cell_range().is_some() && s.column_segments().is_some());
        s.dirty = false;
        let before = (s.doc.clone(), s.sel.clone(), s.column.clone(), s.column_mode, s.dirty, s.rev(), s.undo_depth());

        let r = s.run("edit.pasteSpecial", &json!({})).unwrap();
        assert_eq!(r["formats"], json!([]));
        assert_eq!(s.ui_requests.last().and_then(|u| u["open"].as_str()), Some("pasteSpecial"));
        assert_eq!((s.doc.clone(), s.sel.clone(), s.column.clone(), s.column_mode, s.dirty, s.rev(), s.undo_depth()), before, "track={track}");
        assert_eq!(grid(t0(&s)), rows(&["d11,d12,d13", "d21,d22,d23", "d31,d32,d33"]), "track={track}");

        // Cancelling the dialog sends no follow-up command; state remains identical.
        s.ui_requests.clear();
        assert_eq!((s.doc.clone(), s.sel.clone(), s.column.clone(), s.column_mode, s.dirty, s.rev(), s.undo_depth()), before, "cancel track={track}");
    }

    // 2. Ordinary text column selection (`select.column`, with `column_mode` on): opening Paste
    // Special leaves text, block selection, column mode, dirty flag and undo untouched.
    let mut s = Session::new(Document::from_text("alpha\nbeta\ngamma"));
    s.run("select.column", &json!({"anchor": {"block": 0, "off": 1}, "focus": {"block": 2, "off": 3}})).unwrap();
    s.column_mode = true;
    s.dirty = false;
    let before = (s.doc.clone(), s.sel.clone(), s.column.clone(), s.column_mode, s.dirty, s.rev(), s.undo_depth());

    let r = s.run("edit.pasteSpecial", &json!({"text": "ZZ"})).unwrap();
    assert!(r["formats"].as_array().is_some_and(|a| !a.is_empty()));
    assert_eq!(s.ui_requests.last().and_then(|u| u["open"].as_str()), Some("pasteSpecial"));
    assert_eq!((s.doc.clone(), s.sel.clone(), s.column.clone(), s.column_mode, s.dirty, s.rev(), s.undo_depth()), before);
}

#[test]
fn paste_special_with_format_and_failures_over_selected_cells_and_text_column() {
    // 1. Confirming Paste Special `as: "formatted"` with a copied 3x1 table over a selected column
    // overwrites the column flatly in one Undo step.
    let mut s = dest(0, 0);
    let original = t0(&s).clone();
    copy(&mut s, table("s", 3, 1));
    s.run("table.selectColumn", &json!({})).unwrap();
    s.run("edit.pasteSpecial", &json!({})).unwrap();
    let r = s.run("edit.pasteSpecial", &json!({"as": "formatted"})).unwrap();
    assert_eq!(r["pastedAs"], "formatted");
    assert!(!nested(t0(&s)));
    assert_eq!(grid(t0(&s)), rows(&["s11,d12,d13", "s21,d22,d23", "s31,d32,d33"]));
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!(t0(&s), &original, "one Undo restores the table");

    // 2. Confirming Paste Special `as: "html"` with a 2x2 table over a selected table overwrites
    // flatly without nesting, in one Undo step.
    let mut s = dest(0, 0);
    s.doc.body[0] = Arc::new(Block::Table(table("d", 2, 2)));
    let original = t0(&s).clone();
    s.run("table.selectTable", &json!({})).unwrap();
    let html = "<table><tr><td>h11</td><td>h12</td></tr><tr><td>h21</td><td>h22</td></tr></table>";
    let r = s.run("edit.pasteSpecial", &json!({"as": "html", "html": html})).unwrap();
    assert_eq!(r["pastedAs"], "html");
    assert!(!nested(t0(&s)));
    assert_eq!(grid(t0(&s)), rows(&["h11,h12", "h21,h22"]));
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!(t0(&s), &original);

    // 3. Confirming Paste Special `as: "text"` over a selected column replaces the selected column
    // cells and leaves other columns intact, in one Undo step.
    let mut s = dest(0, 0);
    let original = t0(&s).clone();
    s.run("table.selectColumn", &json!({})).unwrap();
    let r = s.run("edit.pasteSpecial", &json!({"as": "text", "text": "Hello"})).unwrap();
    assert_eq!(r["pastedAs"], "text");
    assert_eq!(grid(t0(&s)), rows(&["Hello,d12,d13", ",d22,d23", ",d32,d33"]));
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!(t0(&s), &original);

    // 4. Failed pastes (empty clipboard, unavailable format, bad picture) must not lose selected cells.
    let mut s = dest(0, 0);
    s.run("table.selectColumn", &json!({})).unwrap();
    s.dirty = false;
    let before = (s.doc.clone(), s.sel.clone(), s.column.clone(), s.dirty, s.undo_depth());
    assert!(s.run("edit.pasteSpecial", &json!({"as": "formatted"})).is_err());
    assert!(s.run("edit.pasteSpecial", &json!({"as": "rtf", "text": "plain"})).is_err());
    assert!(s.run("edit.pasteSpecial", &json!({"as": "picture", "picture": "%%%"})).is_err());
    assert!(s.run("edit.pasteMerge", &json!({})).is_err());
    assert!(s.run("edit.pasteMerge", &json!({"rtf": "not rtf"})).is_err());
    assert_eq!((s.doc.clone(), s.sel.clone(), s.column.clone(), s.dirty, s.undo_depth()), before);

    // 5. Ordinary text column selection keeps replacing the selected block on confirmed Paste Special
    // (same result as `edit.paste`) and keeps the block intact when a format fails.
    let mut expected = Session::new(Document::from_text("alpha\nbeta\ngamma"));
    expected.run("select.column", &json!({"anchor": {"block": 0, "off": 1}, "focus": {"block": 2, "off": 3}})).unwrap();
    expected.run("edit.paste", &json!({"text": "X"})).unwrap();

    let mut s = Session::new(Document::from_text("alpha\nbeta\ngamma"));
    s.run("select.column", &json!({"anchor": {"block": 0, "off": 1}, "focus": {"block": 2, "off": 3}})).unwrap();
    let before = (s.doc.clone(), s.sel.clone(), s.column.clone());
    assert!(s.run("edit.pasteSpecial", &json!({"as": "rtf", "text": "plain"})).is_err());
    assert_eq!((s.doc.clone(), s.sel.clone(), s.column.clone()), before);

    s.run("edit.pasteSpecial", &json!({"as": "text", "text": "X"})).unwrap();
    assert_ne!(s.doc.plain_text(StoryRef::Body), "alpha\nbeta\ngamma");
    assert_eq!(s.doc.plain_text(StoryRef::Body), expected.doc.plain_text(StoryRef::Body));
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!(s.doc.plain_text(StoryRef::Body), "alpha\nbeta\ngamma");
}

#[test]
fn paste_merge_and_clipboard_item_over_selected_table_cells() {
    use wordcraft_doc::CharProps;
    use wordcraft_doc::props::{Align, Border, BorderStyle, Borders, CellProps, Rgb, VAlign};

    let formatting = |p: &CellProps| (p.shading, p.borders, p.valign, p.margins);
    let mut source = table("s", 2, 2);
    for cell in source.rows.iter_mut().flat_map(|r| &mut r.cells) {
        cell.props.shading = Some(Rgb(200, 30, 30));
        cell.props.borders = Some(Borders::all(Border { style: BorderStyle::Double, width: 1.5, color: None, space: 0.0 }));
        cell.props.valign = Some(VAlign::Bottom);
        cell.props.margins = Some([3.0, 9.0, 3.0, 9.0]);
        let mut para = Paragraph::with_text(&cell_text(cell), CharProps { bold: Some(true), ..Default::default() });
        para.props.align = Some(Align::Right);
        cell.blocks = vec![para_block(para)];
    }

    let mut destination = table("d", 2, 2);
    for (r, row) in destination.rows.iter_mut().enumerate() {
        for (c, cell) in row.cells.iter_mut().enumerate() {
            cell.props.shading = Some(Rgb(10 * r as u8, 128, 10 * c as u8));
            cell.props.borders = Some(Borders::all(Border { style: BorderStyle::Single, width: 1.0, color: None, space: 0.0 }));
            cell.props.valign = Some(VAlign::Center);
            cell.props.margins = Some([2.0, 5.0, 2.0, 5.0]);
            let mut para = Paragraph::with_text(&cell_text(cell), CharProps::default());
            para.props.align = Some(Align::Center);
            cell.blocks = vec![para_block(para)];
        }
    }

    // 1. `edit.pasteMerge` 2x2 over selected 2x2 table (`table.selectTable`, stream selection)
    // and over a 2x2 non-stream cell block in a 3x3 table overwrites flatly with destination formatting.
    for whole_table in [true, false] {
        let mut s = dest(0, 0);
        if whole_table {
            s.doc.body[0] = Arc::new(Block::Table(destination.clone()));
            s.run("table.selectTable", &json!({})).unwrap();
        } else {
            let mut dest3 = table("d", 3, 3);
            for r in 0..2 {
                for c in 0..2 {
                    dest3.rows[r].cells[c] = destination.rows[r].cells[c].clone();
                }
            }
            s.doc.body[0] = Arc::new(Block::Table(dest3));
            crate::cmd::table::extend_selection(&mut s, Pos::new(StoryRef::Body, Path(vec![0, 1, 1, 0]), 0));
            assert!(s.column_segments().is_some());
        }
        let before = t0(&s).clone();
        copy(&mut s, source.clone());
        s.run("edit.pasteMerge", &json!({})).unwrap();

        let t = t0(&s);
        assert!(!nested(t), "whole_table={whole_table}");
        for r in 0..2 {
            for c in 0..2 {
                let pasted = &t.rows[r].cells[c];
                let dest_cell = &destination.rows[r].cells[c];
                assert_eq!(cell_text(pasted), cell_text(&source.rows[r].cells[c]), "whole_table={whole_table} ({r},{c})");
                assert_eq!(formatting(&pasted.props), formatting(&dest_cell.props), "destination cell formatting kept ({r},{c})");
                let para = pasted.blocks[0].as_para().unwrap();
                assert_eq!(para.props.align, Some(Align::Center), "destination paragraph alignment kept");
                assert_eq!(para.runs[0].props.bold, Some(true), "source emphasis kept");
            }
        }
        s.run("edit.undo", &json!({})).unwrap();
        assert_eq!(t0(&s), &before, "one Undo restores whole_table={whole_table}");
    }

    // 2. `edit.pasteClipboardItem` over a selected 2x2 cell block overwrites flatly (same as `edit.paste`),
    // and an invalid index leaves the selected cells untouched.
    let mut s = dest(0, 0);
    let original = t0(&s).clone();
    let frag = Fragment::new(vec![Block::Table(table("s", 2, 2))], Default::default(), Default::default());
    s.clip_history.push(&frag, &frag.clipboard_text());
    crate::cmd::table::extend_selection(&mut s, Pos::new(StoryRef::Body, Path(vec![0, 1, 1, 0]), 0));
    assert!(s.column_segments().is_some());

    let before_err = (s.doc.clone(), s.sel.clone(), s.column.clone());
    assert!(s.run("edit.pasteClipboardItem", &json!({"index": 99})).is_err());
    assert_eq!((s.doc.clone(), s.sel.clone(), s.column.clone()), before_err);

    s.run("edit.pasteClipboardItem", &json!({"index": 0})).unwrap();
    assert!(!nested(t0(&s)));
    assert_eq!(grid(t0(&s)), rows(&["s11,s12,d13", "s21,s22,d23", "d31,d32,d33"]));
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!(t0(&s), &original, "one Undo restores after pasteClipboardItem");
}

#[test]
fn paste_special_and_merge_over_selected_cells_with_track_changes() {
    for (cmd, params) in [("edit.pasteSpecial", json!({"as": "text", "text": "New"})), ("edit.pasteMerge", json!({"text": "New"}))] {
        let mut s = dest(0, 0);
        let original = t0(&s).clone();
        s.doc.settings.track_changes = true;
        s.run("table.selectColumn", &json!({})).unwrap();
        let depth = s.undo_depth();
        s.run(cmd, &params).unwrap();
        assert_eq!(s.undo_depth(), depth + 1, "one Undo step for {cmd}");
        assert!(!s.doc.revisions.is_empty(), "tracked revisions recorded for {cmd}");
        s.run("review.rejectAll", &json!({})).unwrap();
        assert_eq!(grid(t0(&s)), rows(&["d11,d12,d13", "d21,d22,d23", "d31,d32,d33"]), "rejectAll restores cells for {cmd}");
        s.run("edit.undo", &json!({})).unwrap();
        s.run("edit.undo", &json!({})).unwrap();
        assert_eq!(t0(&s), &original, "undo restores original table for {cmd}");
    }
}

#[test]
fn copied_cell_background_reaches_another_document() {
    for select in ["table.selectTable", "table.selectCell"] {
        let mut s = dest(0, 0);
        s.doc.media.insert("image1.png".into(), Arc::new(b"original".to_vec()));
        let picture = CellPicture { media: "image1.png".into(), ..Default::default() };
        s.doc.table_mut(StoryRef::Body, &Path::top(0)).unwrap().rows[0].cells[0].props.picture = Some(Box::new(picture));
        s.run(select, &json!({})).unwrap();
        s.run("edit.copy", &json!({})).unwrap();
        s.run("file.new", &json!({})).unwrap();
        s.doc.media.insert("image1.png".into(), Arc::new(b"another".to_vec()));
        paste(&mut s);
        let pasted = s.doc.body.iter().find_map(|b| b.as_table()).expect("the pasted table");
        let key = &pasted.rows[0].cells[0].props.picture.as_ref().expect("its background").media;
        assert_eq!(s.doc.media[key].as_slice(), b"original", "{select}");
    }
}
