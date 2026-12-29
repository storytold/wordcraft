//! Synthetic structural controls for Leaf #277. No Word-generated fixtures.
use serde_json::json;
use std::sync::Arc;
use wordcraft_doc::props::{Align, Border, Borders, Rgb, VMerge};
use wordcraft_doc::{Block, CharProps, Document, InlineObject, Paragraph, PartKind, Path, Pos, StoryRef, Table, para_block};
use wordcraft_engine::{Selection, Session, io};

fn table(rows: usize, prefix: &str) -> Table {
    let mut t = Table::new(rows, 2, 300.0);
    t.props.fixed = true;
    for (ri, row) in t.rows.iter_mut().enumerate() {
        for (ci, cell) in row.cells.iter_mut().enumerate() {
            cell.blocks = vec![para_block(Paragraph::with_text(&format!("{prefix}-{ri}-{ci}"), CharProps::default()))];
        }
    }
    t
}

fn fixture(separator: bool) -> Session {
    let mut doc = Document::new();
    doc.body = vec![Arc::new(Block::Table(table(2, "first")))];
    if separator {
        doc.body.push(para_block(Paragraph::new()));
    }
    doc.body.extend([Arc::new(Block::Table(table(2, "second"))), para_block(Paragraph::with_text("after", CharProps::default()))]);
    let mut s = Session::new(doc);
    s.sel = Selection::caret(Pos::new(StoryRef::Body, Path(vec![0, 1, 1, 0]), 3));
    s
}

fn join(s: &mut Session) {
    s.run("table.joinNext", &json!({})).unwrap();
}

fn assert_refused(s: &mut Session, reason: &str) {
    let before = s.doc.clone();
    let selection = s.sel.clone();
    let dirty = s.dirty;
    let available = s.run("table.joinNextStatus", &json!({})).unwrap();
    assert_eq!(available["available"], false);
    assert!(available["reason"].as_str().unwrap().contains(reason), "{available}");
    assert!(s.run("table.joinNext", &json!({})).is_err());
    assert_eq!(s.doc, before);
    assert_eq!(s.sel, selection);
    assert_eq!(s.dirty, dirty);
    assert!(!s.can_undo(), "refusal leaves no history");
}

#[test]
fn adjacent_tables_become_one_real_table_and_one_history_step() {
    for separator in [false, true] {
        let mut s = fixture(separator);
        let before = s.doc.clone();
        let selection = s.sel.clone();
        let available = s.run("table.joinNextStatus", &json!({})).unwrap();
        assert_eq!(available["available"], true);
        assert_eq!(s.doc, before);
        assert_eq!(s.sel, selection);
        assert!(!s.dirty);
        join(&mut s);
        assert_eq!(s.doc.body.len(), 2);
        let t = s.doc.table(StoryRef::Body, &Path::top(0)).unwrap();
        assert_eq!(t.rows.len(), 4);
        assert_eq!(&t.rows[..2], &before.table(StoryRef::Body, &Path::top(0)).unwrap().rows);
        assert_eq!(&t.rows[2..], &before.table(StoryRef::Body, &Path::top(if separator { 2 } else { 1 })).unwrap().rows);
        assert_eq!(s.sel.focus.path, Path(vec![0, 2, 0, 0]));
        let joined = s.doc.clone();
        s.run("edit.undo", &json!({})).unwrap();
        assert_eq!(s.doc, before);
        assert_eq!(s.sel, selection);
        assert!(!s.can_undo());
        s.run("edit.redo", &json!({})).unwrap();
        assert_eq!(s.doc, joined);
    }
}

#[test]
fn split_then_join_restores_content_and_does_not_make_deletion_join_tables() {
    let mut s = fixture(false);
    s.doc.body.remove(1);
    let before = s.doc.clone();
    s.run("table.splitTable", &json!({})).unwrap();
    assert_eq!(s.doc.body.len(), 4);
    s.sel = Selection::caret(Pos::new(StoryRef::Body, Path(vec![0, 0, 0, 0]), 0));
    join(&mut s);
    assert_eq!(s.doc, before);
}

#[test]
fn join_preserves_merged_cells_nested_tables_and_direct_formatting() {
    let mut s = fixture(true);
    let t = s.doc.table_mut(StoryRef::Body, &Path::top(2)).unwrap();
    t.merge(0, 0, 0, 1);
    t.rows[0].cells[0].props.shading = Some(Rgb(30, 60, 90));
    // Keep the same table start origin while testing preserved direct cell properties.
    t.rows[0].cells[0].props.borders = Some(Borders { left: Some(Border::single(0.5)), ..Default::default() });
    t.rows[0].cells[0].props.margins = Some([2.0, 3.0, 4.0, 5.0]);
    t.rows[0].cells[0].blocks.insert(0, Arc::new(Block::Table(table(1, "nested"))));
    let before = t.clone();
    join(&mut s);
    let joined = s.doc.table(StoryRef::Body, &Path::top(0)).unwrap();
    assert_eq!(&joined.rows[2..], &before.rows);
    assert_eq!(s.sel.focus.path, Path(vec![0, 2, 0, 0, 0, 0, 0]));
}

#[test]
fn join_rejects_incompatible_settings_and_boundary_flags_without_history() {
    for n in 0..8 {
        let mut s = fixture(false);
        let t = s.doc.table_mut(StoryRef::Body, &Path::top(1)).unwrap();
        let why = match n {
            0 => {
                t.grid[0] += 1.0;
                "column grids"
            }
            1 => {
                t.props.align = Some(Align::Right);
                "table settings"
            }
            2 => {
                t.props.fixed = false;
                "table settings"
            }
            3 => {
                t.rows[0].props.header = true;
                "repeated header"
            }
            4 => {
                t.rows[0].cells[0].props.vmerge = VMerge::Continue;
                "vertical merge"
            }
            5 => {
                t.props.caption = Some("A caption".into());
                "captions"
            }
            6 => {
                t.props.float = Some(Default::default());
                "floating"
            }
            _ => {
                t.rows[0].cells[0].props.span = 2;
                "column grid"
            }
        };
        assert_refused(&mut s, why);
    }
}

#[test]
fn join_does_not_skip_real_or_meaningful_empty_content() {
    for n in 0..7 {
        let mut s = fixture(true);
        let p = s.doc.para_mut(StoryRef::Body, &Path::top(1)).unwrap();
        match n {
            0 => {
                p.insert_text(0, "caption", &CharProps::default()).unwrap();
            }
            1 => p.props.page_break_before = Some(true),
            2 => p.section = Some(Box::default()),
            3 => p.mark.bold = Some(true),
            4 => p.props.style = Some("Heading1".into()),
            5 => {
                p.insert_object(0, InlineObject::BookmarkStart { name: "keep".into() }, &CharProps::default()).unwrap();
            }
            _ => {
                s.doc.body.insert(1, para_block(Paragraph::new()));
            }
        }
        assert_refused(&mut s, if n == 6 { "no consecutive" } else { "plain empty" });
    }
}

#[test]
fn joining_does_not_cross_a_container_or_story() {
    let mut s = fixture(false);
    let part = s.doc.add_part(PartKind::Header, vec![Arc::new(Block::Table(table(1, "header"))), para_block(Paragraph::new())]);
    s.sel = Selection::caret(Pos::new(StoryRef::Part(part), Path(vec![0, 0, 0, 0]), 0));
    assert_refused(&mut s, "no consecutive");
    s.sel = Selection::caret(Pos::new(StoryRef::Body, Path(vec![0, 0, 0, 0]), 0));
    let cell = &mut s.doc.table_mut(StoryRef::Body, &Path::top(0)).unwrap().rows[0].cells[0];
    cell.blocks.insert(0, Arc::new(Block::Table(table(1, "nested"))));
    s.sel = Selection::caret(Pos::new(StoryRef::Body, Path(vec![0, 0, 0, 0, 0, 0, 0]), 0));
    assert_refused(&mut s, "plain empty");
}

#[test]
fn protected_tracked_and_controlled_content_is_unavailable() {
    for n in 0..5 {
        let mut s = fixture(false);
        let why = match n {
            0 => {
                s.doc.settings.protection = Some("readOnly".into());
                "protected"
            }
            1 => {
                s.doc.settings.track_changes = true;
                "tracked changes"
            }
            2 => {
                s.doc.revisions.push(Default::default());
                "tracked changes"
            }
            3 => {
                s.doc.para_mut(StoryRef::Body, &Path(vec![1, 0, 0, 0])).unwrap().mark.ins = Some(0);
                "tracked formatting"
            }
            _ => {
                s.doc
                    .para_mut(StoryRef::Body, &Path(vec![1, 0, 0, 0]))
                    .unwrap()
                    .insert_object(0, InlineObject::ControlEnd, &CharProps::default())
                    .unwrap();
                "content controls"
            }
        };
        assert_refused(&mut s, why);
    }
}

#[test]
fn availability_is_fresh_when_the_document_or_selection_changes() {
    let mut s = fixture(false);
    assert_eq!(s.run("table.joinNextStatus", &json!({})).unwrap()["available"], true);
    s.doc.body.insert(1, para_block(Paragraph::with_text("new intervening text", CharProps::default())));
    assert_refused(&mut s, "plain empty");
    s.sel = Selection::caret(Pos::body(1, 0));
    assert_refused(&mut s, "isn't in a table");
}

#[test]
fn docx_and_odt_reopen_as_one_table_with_kept_cell_content() {
    for name in ["joined.docx", "joined.odt"] {
        let mut s = fixture(true);
        join(&mut s);
        let bytes = io::save_bytes(name, &s.doc).unwrap();
        let reopened = io::open_bytes(name, &bytes).unwrap();
        let tables: Vec<_> = reopened.body.iter().filter_map(|b| b.as_table()).collect();
        assert_eq!(tables.len(), 1, "{name}");
        assert_eq!(tables[0].rows.len(), 4, "{name}");
        for (ri, row) in tables[0].rows.iter().enumerate() {
            for (ci, cell) in row.cells.iter().enumerate() {
                assert_eq!(cell.blocks[0].as_para().unwrap().text, format!("{}-{}-{ci}", if ri < 2 { "first" } else { "second" }, ri % 2), "{name}");
            }
        }
    }
}

fn autofit_fixture() -> Session {
    let mut s = fixture(false);
    for i in [0, 1] {
        s.doc.table_mut(StoryRef::Body, &Path::top(i)).unwrap().props.fixed = false;
    }
    s
}

/// The left edge and width of every cell of the body's `n`th block, in points.
fn cell_edges(s: &mut Session, n: u32) -> Vec<(f32, f32)> {
    let pages = s.layout().pages.clone();
    pages
        .iter()
        .flat_map(|p| p.items.iter())
        .filter_map(|i| match i {
            wordcraft_layout::Placed::Cell { table, rect, .. } if table.0 == [n] => Some((rect.x, rect.w)),
            _ => None,
        })
        .collect()
}

#[test]
fn automatic_sizing_joins_while_the_columns_hold_their_contents() {
    let mut s = autofit_fixture();
    let (first, second) = (cell_edges(&mut s, 0), cell_edges(&mut s, 1));
    assert_eq!(first.len(), 4);
    join(&mut s);
    assert_eq!(cell_edges(&mut s, 0), [first, second].concat(), "no column moves");
    assert!(!s.doc.table(StoryRef::Body, &Path::top(0)).unwrap().props.fixed);
}

#[test]
fn automatic_sizing_is_not_silently_frozen_or_redistributed() {
    let mut s = autofit_fixture();
    let long = Paragraph::with_text(&"unbreakable".repeat(6), CharProps::default());
    s.doc.table_mut(StoryRef::Body, &Path::top(1)).unwrap().rows[0].cells[0].blocks = vec![para_block(long)];
    assert_refused(&mut s, "automatic");

    let mut s = autofit_fixture();
    for i in [0, 1] {
        for cell in s.doc.table_mut(StoryRef::Body, &Path::top(i)).unwrap().rows.iter_mut().flat_map(|r| &mut r.cells) {
            cell.props.width = None;
        }
    }
    assert_refused(&mut s, "automatic");

    let mut s = autofit_fixture();
    for i in [0, 1] {
        s.doc.table_mut(StoryRef::Body, &Path::top(i)).unwrap().props.width_pct = Some(100.0);
    }
    assert_refused(&mut s, "automatic");
}

/// OpenDocument tables are read with fixed columns and the whole page's width.
#[test]
fn fixed_tables_with_a_share_of_the_page_join_without_moving_a_column() {
    let mut s = fixture(true);
    for i in [0, 2] {
        let props = &mut s.doc.table_mut(StoryRef::Body, &Path::top(i)).unwrap().props;
        (props.fixed, props.width, props.width_pct) = (true, None, Some(60.0));
    }
    let edges = cell_edges(&mut s, 0);
    join(&mut s);
    let joined = cell_edges(&mut s, 0);
    assert!(joined.len() > edges.len() && joined.starts_with(&edges), "{edges:?} {joined:?}");
}

#[test]
fn an_inserted_table_joins_again_after_splitting_it() {
    let mut s = Session::new(Document::new());
    s.run("insert.table", &json!({"rows":4,"cols":3})).unwrap();
    let whole = s.doc.table(StoryRef::Body, &Path::top(0)).unwrap().clone();
    s.sel = Selection::caret(Pos::new(StoryRef::Body, Path(vec![0, 2, 0, 0]), 0));
    s.run("table.splitTable", &json!({})).unwrap();
    s.sel = Selection::caret(Pos::new(StoryRef::Body, Path(vec![0, 1, 0, 0]), 0));
    join(&mut s);
    assert_eq!(s.doc.table(StoryRef::Body, &Path::top(0)).unwrap(), &whole);
}

#[test]
fn preferred_cell_widths_must_not_replace_an_identical_declared_grid() {
    let mut s = fixture(false);
    for row in &mut s.doc.table_mut(StoryRef::Body, &Path::top(0)).unwrap().rows {
        row.cells[0].props.width = Some(100.0);
        row.cells[1].props.width = Some(200.0);
    }
    assert_refused(&mut s, "preferred cell widths");
}

/// Sets every cell of the table at `block` to `widths`, one per column.
/// Every paragraph of a table counts: a long word far down, a list label, turned text.
#[test]
fn automatic_sizing_looks_at_all_of_both_tables() {
    let mut s = autofit_fixture();
    let short = para_block(Paragraph::with_text("a", CharProps::default()));
    let mut blocks = vec![short; 4000];
    blocks.push(para_block(Paragraph::with_text(&"unbreakable".repeat(6), CharProps::default())));
    s.doc.table_mut(StoryRef::Body, &Path::top(1)).unwrap().rows[1].cells[1].blocks = blocks;
    assert_refused(&mut s, "automatic");

    let mut s = autofit_fixture();
    let cell = &mut s.doc.table_mut(StoryRef::Body, &Path::top(1)).unwrap().rows[0].cells[0];
    cell.props.text_direction = wordcraft_doc::props::TextDirection::Down;
    cell.blocks = vec![para_block(Paragraph::with_text(&"unbreakable".repeat(6), CharProps::default()))];
    let moved = cell_edges(&mut s, 0) != cell_edges(&mut s, 1);
    assert_eq!(s.run("table.joinNextStatus", &json!({})).unwrap()["available"], !moved, "as layout sizes turned text");
}

#[test]
fn cells_wider_than_their_table_are_not_joined_when_the_columns_would_move() {
    let autofit_fixture = || {
        let mut s = autofit_fixture();
        for i in [0, 1] {
            s.doc.table_mut(StoryRef::Body, &Path::top(i)).unwrap().props.width = Some(300.0);
        }
        s
    };
    // Alone, the tables are laid out as [250, 100] and [100, 250]; together, as [250, 250].
    let mut s = autofit_fixture();
    cell_widths(&mut s, 0, [250.0, 100.0]);
    cell_widths(&mut s, 1, [100.0, 250.0]);
    assert_refused(&mut s, "automatic");
    // Neither gives every column a width, but the two together do.
    let mut s = autofit_fixture();
    for (block, column) in [(0, 0), (1, 1)] {
        for row in &mut s.doc.table_mut(StoryRef::Body, &Path::top(block)).unwrap().rows {
            for (ci, cell) in row.cells.iter_mut().enumerate() {
                cell.props.width = (ci == column).then_some(200.0);
            }
        }
    }
    assert_refused(&mut s, "automatic");
}

#[test]
fn the_rounding_allowance_is_for_the_columns_as_laid_out() {
    // A grid in other units than the table's width: a tenth of a unit is thirty points here.
    let mut s = fixture(false);
    for i in [0, 1] {
        let t = s.doc.table_mut(StoryRef::Body, &Path::top(i)).unwrap();
        t.grid = vec![1.0, 1.0];
        t.props.width = Some(600.0);
    }
    cell_widths(&mut s, 0, [1.1, 0.9]);
    cell_widths(&mut s, 1, [1.0, 1.0]);
    assert_refused(&mut s, "widths");
    // As a share of the page too.
    for i in [0, 1] {
        let props = &mut s.doc.table_mut(StoryRef::Body, &Path::top(i)).unwrap().props;
        (props.fixed, props.width, props.width_pct) = (true, None, Some(100.0));
    }
    assert_refused(&mut s, "widths");
}

#[test]
fn the_status_does_not_apply_an_open_markdown_draft() {
    let mut s = fixture(false);
    s.path = Some("notes.md".into());
    s.run("view.markdownSource", &json!({"value": true})).unwrap();
    s.run("view.markdownSourceText", &json!({"text": "Draft\n"})).unwrap();
    let before = s.doc.clone();
    let status = s.run("table.joinNextStatus", &json!({})).unwrap();
    assert_eq!(status["available"], false);
    assert!(status["reason"].as_str().unwrap().contains("Markdown Source"), "{status}");
    assert_eq!(s.doc, before);
}

fn cell_widths(s: &mut Session, block: usize, widths: [f32; 2]) {
    for row in &mut s.doc.table_mut(StoryRef::Body, &Path::top(block)).unwrap().rows {
        for (cell, w) in row.cells.iter_mut().zip(widths) {
            cell.props.width = Some(w);
        }
    }
}

#[test]
fn cell_widths_rounded_apart_from_the_grid_join_without_moving_a_column() {
    // Word processors round cells and columns to twips separately. The first pair comes from
    // the document in Leaf #277: a 4535 twip cell in a 4536 twip column.
    for (first, second) in [([149.95, 150.0], [149.95, 150.0]), ([149.95, 150.05], [150.0, 150.0]), ([150.0, 150.0], [150.05, 150.0])] {
        for fixed in [true, false] {
            let mut s = fixture(false);
            cell_widths(&mut s, 0, first);
            cell_widths(&mut s, 1, second);
            for i in [0, 1] {
                s.doc.table_mut(StoryRef::Body, &Path::top(i)).unwrap().props.fixed = fixed;
            }
            let before = [cell_edges(&mut s, 0), cell_edges(&mut s, 1)].concat();
            assert_eq!(before.len(), 8);
            join(&mut s);
            let after = cell_edges(&mut s, 0);
            assert_eq!(after.len(), 8);
            assert!(before.iter().zip(&after).all(|(a, b)| (a.0 - b.0).abs() <= 0.11 && (a.1 - b.1).abs() <= 0.11), "{before:?} {after:?}");
        }
    }
}

#[test]
fn cell_widths_that_both_tables_use_instead_of_the_grid_are_kept() {
    let mut s = fixture(false);
    cell_widths(&mut s, 0, [100.0, 200.0]);
    cell_widths(&mut s, 1, [100.0, 200.0]);
    let before = [cell_edges(&mut s, 0), cell_edges(&mut s, 1)].concat();
    assert_eq!(before.len(), 8);
    join(&mut s);
    assert_eq!(cell_edges(&mut s, 0), before);
}

#[test]
fn first_cell_properties_must_not_move_the_joined_table_origin() {
    let mut s = fixture(false);
    s.doc.table_mut(StoryRef::Body, &Path::top(1)).unwrap().rows[0].cells[0].props.borders =
        Some(Borders { left: Some(Border::single(4.0)), ..Default::default() });
    assert_refused(&mut s, "origins");
    let mut s = fixture(false);
    s.doc.settings.compat_mode = Some(14);
    s.doc.table_mut(StoryRef::Body, &Path::top(1)).unwrap().rows[0].cells[0].props.margins = Some([0.0, 20.0, 0.0, 5.0]);
    assert_refused(&mut s, "origins");
    // A right-to-left table also starts by its first row's last cell's border.
    let mut s = fixture(false);
    s.doc.settings.compat_mode = Some(15);
    for i in [0, 1] {
        let t = s.doc.table_mut(StoryRef::Body, &Path::top(i)).unwrap();
        t.props.bidi_visual = true;
        t.props.style = None;
    }
    s.doc.table_mut(StoryRef::Body, &Path::top(1)).unwrap().rows[0].cells[1].props.borders =
        Some(Borders { left: Some(Border::single(4.0)), ..Default::default() });
    assert_refused(&mut s, "origins");
    // A nested table starts by its border in every mode.
    let mut s = nested_fixture();
    s.doc.settings.compat_mode = Some(14);
    s.doc.table_mut(StoryRef::Body, &Path(vec![0, 0, 0, 2])).unwrap().rows[0].cells[0].props.borders =
        Some(Borders { left: Some(Border::single(4.0)), ..Default::default() });
    assert_refused(&mut s, "origins");
}

#[test]
fn boundary_borders_are_not_silently_changed() {
    let mut s = fixture(false);
    s.doc.table_mut(StoryRef::Body, &Path::top(1)).unwrap().rows[0].cells[0].props.borders =
        Some(Borders { top: Some(Border::single(2.0)), ..Default::default() });
    assert_refused(&mut s, "boundary differ");
    let mut s = fixture(false);
    for i in [0, 1] {
        s.doc.table_mut(StoryRef::Body, &Path::top(i)).unwrap().props.borders =
            Some(Borders { top: Some(Border::single(2.0)), ..Default::default() });
    }
    assert_refused(&mut s, "horizontal table borders");
}

#[test]
fn repeated_headers_and_vertical_merges_have_valid_joined_boundaries() {
    let mut s = fixture(false);
    for i in [0, 1] {
        s.doc.table_mut(StoryRef::Body, &Path::top(i)).unwrap().merge(0, 1, 0, 0);
    }
    s.doc.table_mut(StoryRef::Body, &Path::top(0)).unwrap().rows[0].props.header = true;
    let before = s.doc.clone();
    join(&mut s);
    let t = s.doc.table(StoryRef::Body, &Path::top(0)).unwrap();
    assert_eq!(t.vertical_extent(0, 0), Some((0, 2)));
    assert_eq!(t.vertical_extent(2, 0), Some((2, 2)), "the second merge does not continue the first");
    assert_eq!(t.rows.iter().map(|r| r.props.header).collect::<Vec<_>>(), vec![true, false, false, false]);
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!(s.doc, before);
}

fn push(p: &mut Paragraph, o: InlineObject) {
    p.insert_object(p.len(), o, &CharProps::default()).unwrap();
}

#[test]
fn relationships_embedded_media_and_reference_fields_follow_the_moved_rows() {
    let mut s = fixture(false);
    let comment_part = s.doc.add_part(PartKind::Comment, vec![para_block(Paragraph::with_text("Review", CharProps::default()))]);
    s.doc.comments.insert(7, wordcraft_doc::Comment { part: comment_part, author: "Synthetic Reviewer".into(), ..Default::default() });
    let note = s.doc.add_part(PartKind::Footnote, vec![para_block(Paragraph::with_text("Synthetic note", CharProps::default()))]);
    let im = image::RgbaImage::from_pixel(2, 2, image::Rgba([40, 80, 120, 255]));
    let mut bytes = std::io::Cursor::new(Vec::new());
    im.write_to(&mut bytes, image::ImageFormat::Png).unwrap();
    let key = s.doc.add_media(bytes.into_inner(), "png");
    let p = s.doc.para_mut(StoryRef::Body, &Path(vec![1, 0, 0, 0])).unwrap();
    p.insert_object(0, InlineObject::BookmarkStart { name: "MovedBookmark".into() }, &CharProps::default()).unwrap();
    push(p, InlineObject::BookmarkEnd { name: "MovedBookmark".into() });
    push(p, InlineObject::CommentStart { id: 7 });
    push(p, InlineObject::CommentEnd { id: 7 });
    push(p, InlineObject::NoteRef { kind: wordcraft_doc::para::NoteKind::Footnote, id: note, custom: String::new() });
    push(p, serde_json::from_value(json!({"type":"image","media":key,"w":12,"h":12,"alt":"Synthetic image"})).unwrap());
    let f = serde_json::from_value(json!({"type":"field","instr":"REF MovedBookmark","result":"cached"})).unwrap();
    push(s.doc.para_mut(StoryRef::Body, &Path::top(2)).unwrap(), f);
    let before = s.doc.clone();
    join(&mut s);
    assert_eq!(s.doc.parts, before.parts);
    assert_eq!(s.doc.comments, before.comments);
    assert_eq!(s.doc.media, before.media);
    assert_eq!(s.doc.para(StoryRef::Body, &Path(vec![0, 2, 0, 0])), before.para(StoryRef::Body, &Path(vec![1, 0, 0, 0])));
    s.run("references.updateFields", &json!({})).unwrap();
    let tail = s.doc.para(StoryRef::Body, &Path::top(1)).unwrap();
    assert!(tail.objects.iter().any(|o| matches!(o,InlineObject::Field{result,..} if result=="second-0-0")));
    let reopened = io::open_bytes("attached.docx", &io::save_bytes("attached.docx", &s.doc).unwrap()).unwrap();
    assert!(reopened.comments.contains_key(&7));
    let p = reopened.para(StoryRef::Body, &Path(vec![0, 2, 0, 0])).unwrap();
    assert!(p.objects.iter().any(|o| matches!(o,InlineObject::BookmarkStart{name} if name=="MovedBookmark")));
    assert!(p.objects.iter().any(|o| matches!(o, InlineObject::NoteRef { .. })));
    assert!(p.objects.iter().any(|o| matches!(o, InlineObject::Image { .. })));
}

#[test]
fn caption_formulas_and_imported_opaque_markup_are_declined() {
    let mut s = fixture(false);
    s.doc.body.insert(0, para_block(Paragraph::with_text("Table 1", CharProps::default()).styled("Caption")));
    s.sel = Selection::caret(Pos::new(StoryRef::Body, Path(vec![1, 0, 0, 0]), 0));
    assert_refused(&mut s, "captions");
    let mut s = fixture(false);
    let field = serde_json::from_value(json!({"type":"field","instr":"=SUM(ABOVE)","result":"0"})).unwrap();
    push(s.doc.para_mut(StoryRef::Body, &Path(vec![1, 0, 0, 0])).unwrap(), field);
    assert_refused(&mut s, "table formulas");
    let mut s = fixture(false);
    let mut kept = wordcraft_doc::kept::KeptXml::default();
    kept.keep_pending_table(1, "<table:table/>".into());
    s.doc.kept = wordcraft_doc::kept::Kept::new(kept);
    s.doc.seal_kept();
    assert_refused(&mut s, "preserved");
}

#[test]
fn multipage_join_keeps_headers_and_exports_one_parent_table() {
    let mut d = Document::new();
    let mut a = table(5, "first");
    a.rows[0].props.header = true;
    let mut b = table(70, "second");
    for row in &mut b.rows {
        for cell in &mut row.cells {
            cell.blocks[0] = para_block(Paragraph::with_text("Body words on several lines. ".repeat(4).as_str(), CharProps::default()));
        }
    }
    d.body = vec![Arc::new(Block::Table(a)), para_block(Paragraph::new()), Arc::new(Block::Table(b)), para_block(Paragraph::new())];
    let mut s = Session::new(d);
    s.sel = Selection::caret(Pos::new(StoryRef::Body, Path(vec![0, 0, 0, 0]), 0));
    join(&mut s);
    let pages = s.layout().pages.clone();
    assert!(pages.len() > 2);
    let count =
        pages.iter().filter(|p| p.items.iter().any(|i| matches!(i,wordcraft_layout::Placed::Lines{path,..} if path.0.starts_with(&[0,0])))).count();
    assert!(count > 1, "the first table's header repeats after the joined boundary");
    assert!(io::save_bytes("joined.pdf", &s.doc).unwrap().starts_with(b"%PDF-"));
    let d = io::open_bytes("joined.docx", &io::save_bytes("joined.docx", &s.doc).unwrap()).unwrap();
    assert_eq!(d.body.iter().filter(|b| b.as_table().is_some()).count(), 1);
    assert_eq!(d.table(StoryRef::Body, &Path::top(0)).unwrap().rows.len(), 75);
    if let Ok(dir) = std::env::var("WORDCRAFT_PROOF_DIR") {
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(format!("{dir}/joined-tables.pdf"), io::save_bytes("joined.pdf", &s.doc).unwrap()).unwrap();
    }
}

#[test]
fn repeated_headers_and_multipage_reflow_match_a_fresh_layout() {
    let mut s = fixture(false);
    let first = s.doc.table_mut(StoryRef::Body, &Path::top(0)).unwrap();
    first.rows[0].props.header = true;
    first.rows[0].props.height = Some(22.0);
    let second = s.doc.table_mut(StoryRef::Body, &Path::top(1)).unwrap();
    second.rows = table(70, "long").rows;
    for row in &mut second.rows {
        row.props.height = Some(25.0);
    }
    let _warm = s.layout();
    join(&mut s);
    let joined = s.doc.clone();
    let warm = s.layout();
    let cold = Session::new(joined.clone()).layout();
    assert!(warm.pages.len() > 1);
    assert_eq!(warm.pages.len(), cold.pages.len());
    assert_eq!(warm.index, cold.index);
    let header_pages: std::collections::BTreeSet<_> =
        warm.index.get(&(StoryRef::Body, Path(vec![0, 0, 0, 0]))).unwrap().iter().map(|(page, _)| *page).collect();
    assert_eq!(header_pages.len(), warm.pages.len(), "the first table's header repeats on each page");
    for (a, b) in warm.pages.iter().zip(&cold.pages) {
        assert_eq!(format!("{:?}", a.items), format!("{:?}", b.items));
    }
    // A PDF is validated independently of DOCX/ODT reopening.
    let pdf = io::save_bytes("joined.pdf", &joined).unwrap();
    assert!(pdf.starts_with(b"%PDF-"));
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!(s.doc.body.len(), 3);
    s.run("edit.redo", &json!({})).unwrap();
    assert_eq!(s.doc, joined);
    assert_eq!(s.layout().pages.len(), warm.pages.len());
}

#[test]
fn row_dependent_styles_are_rejected_instead_of_silently_restyled() {
    let mut s = fixture(false);
    for i in [0, 1] {
        s.doc.table_mut(StoryRef::Body, &Path::top(i)).unwrap().props.style = Some("PlainTable1".into());
    }
    assert_refused(&mut s, "row-dependent");
}

/// Two tables in the first cell of the first table, the caret in the first of them.
fn nested_fixture() -> Session {
    let mut s = fixture(false);
    let cell = &mut s.doc.table_mut(StoryRef::Body, &Path::top(0)).unwrap().rows[0].cells[0];
    cell.blocks = vec![
        Arc::new(Block::Table(table(1, "nested-a"))),
        para_block(Paragraph::new()),
        Arc::new(Block::Table(table(1, "nested-b"))),
        para_block(Paragraph::new()),
    ];
    s.sel = Selection::caret(Pos::new(StoryRef::Body, Path(vec![0, 0, 0, 0, 0, 0, 0]), 0));
    s
}

#[test]
fn two_nested_tables_join_only_inside_their_shared_cell() {
    let mut s = nested_fixture();
    let outside = s.doc.body[1].clone();
    join(&mut s);
    assert_eq!(s.doc.body[1], outside);
    let joined = s.doc.table(StoryRef::Body, &Path(vec![0, 0, 0, 0])).unwrap();
    assert_eq!(joined.rows.len(), 2);
    assert_eq!(s.sel.focus.path, Path(vec![0, 0, 0, 0, 1, 0, 0]));
}

#[test]
fn refused_join_preserves_existing_history_and_redo() {
    let mut s = fixture(false);
    s.run("format.bold", &json!({})).unwrap();
    s.run("edit.undo", &json!({})).unwrap();
    assert!(s.can_redo());
    s.doc.table_mut(StoryRef::Body, &Path::top(1)).unwrap().grid[0] += 1.0;
    let before = (s.doc.clone(), s.sel.clone(), s.undo_labels(), s.redo_label().map(str::to_string), s.dirty);
    assert!(s.run("table.joinNext", &json!({})).is_err());
    assert_eq!((s.doc.clone(), s.sel.clone(), s.undo_labels(), s.redo_label().map(str::to_string), s.dirty), before);
}

#[test]
fn an_inherited_page_break_does_not_make_a_removable_empty_separator() {
    let mut s = fixture(true);
    Arc::make_mut(&mut s.doc.styles).get_mut("Normal").unwrap().para.page_break_before = Some(true);
    assert_refused(&mut s, "plain empty");
}

#[test]
fn inherited_separator_decoration_is_not_removed() {
    for defaults in [false, true] {
        for side in 0..5 {
            let mut s = fixture(true);
            let sheet = Arc::make_mut(&mut s.doc.styles);
            let props = if defaults { &mut sheet.default_para } else { &mut sheet.get_mut("Normal").unwrap().para };
            if side == 0 {
                props.shading = Some(Rgb(30, 60, 90));
            } else {
                let mut borders = Borders::default();
                match side {
                    1 => borders.top = Some(Border::single(1.0)),
                    2 => borders.left = Some(Border::single(1.0)),
                    3 => borders.bottom = Some(Border::single(1.0)),
                    _ => borders.right = Some(Border::single(1.0)),
                }
                props.borders = Some(borders);
            }
            assert_refused(&mut s, "plain empty");
        }
    }
}

#[test]
fn vertical_continuations_require_matching_start_columns() {
    for malformed in [0, 1] {
        let mut s = fixture(false);
        for i in [0, 1] {
            let t = s.doc.table_mut(StoryRef::Body, &Path::top(i)).unwrap();
            *t = Table::new(2, 3, 300.0);
            t.props.fixed = true;
        }
        let t = s.doc.table_mut(StoryRef::Body, &Path::top(malformed)).unwrap();
        t.rows[0].cells[0].props.span = 2;
        t.rows[0].cells[0].props.vmerge = VMerge::Restart;
        t.rows[0].cells.remove(1);
        t.rows[1].cells[1].props.span = 2;
        t.rows[1].cells[1].props.vmerge = VMerge::Continue;
        t.rows[1].cells.pop();
        assert_eq!(t.cell_at_grid(0, 1), Some(0));
        assert_eq!(t.grid_col(0, 0), 0);
        assert_eq!(t.grid_col(1, 1), 1);
        s.sel = Selection::caret(Pos::new(StoryRef::Body, Path(vec![0, 0, 0, 0]), 0));
        assert_refused(&mut s, "vertical merge");
    }
}

#[test]
fn automatic_sizing_refuses_what_layout_may_size_otherwise() {
    let word = |hidden: bool| {
        let chr = CharProps { hidden: Some(hidden), ..Default::default() };
        para_block(Paragraph::with_text(&"unbreakable".repeat(6), chr))
    };
    // Hidden text sizes the columns while it is shown.
    let mut s = autofit_fixture();
    s.doc.table_mut(StoryRef::Body, &Path::top(1)).unwrap().rows[0].cells[0].blocks = vec![word(true)];
    assert_refused(&mut s, "automatic");
    // So does a field's code. A page total is known only once the document is laid out.
    for instr in [format!("REF {}", "a".repeat(100)), r"NUMPAGES \* CardText".to_string()] {
        let mut s = autofit_fixture();
        let mut p = Paragraph::new();
        let field = InlineObject::Field { instr, result: "one".into(), locked: false, dirty: false, code: false, form: String::new() };
        p.insert_object(0, field, &CharProps::default()).unwrap();
        s.doc.table_mut(StoryRef::Body, &Path::top(1)).unwrap().rows[0].cells[0].blocks = vec![para_block(p)];
        assert_refused(&mut s, "automatic");
    }
    // A table without a width much wider than its column is shrunk to it.
    let mut s = autofit_fixture();
    for i in [0, 1] {
        s.doc.table_mut(StoryRef::Body, &Path::top(i)).unwrap().grid = vec![400.0, 400.0];
        cell_widths(&mut s, i, [400.0, 400.0]);
    }
    assert_refused(&mut s, "automatic");
}

#[test]
fn columns_a_little_short_together_are_not_joined() {
    // Sixty-two columns, each less than a hundredth of a point too narrow in one of the tables.
    let n = 63;
    let mut s = autofit_fixture();
    for i in [0, 1] {
        let mut t = Table::new(1, n, 600.0);
        t.props.width = Some(600.0);
        t.grid = vec![8.0; n];
        t.grid[n - 1] = 104.0;
        for (c, cell) in t.rows[0].cells.iter_mut().enumerate() {
            cell.props.width = Some(t.grid[c]);
            let short = c < n - 1 && (c < 31) == (i == 0);
            cell.props.margins = Some([0.0, 0.0, 0.0, if short { 8.009 } else { 0.0 }]);
        }
        t.rows[0].cells[n - 1].blocks = vec![para_block(Paragraph::with_text("a", CharProps::default()))];
        *s.doc.table_mut(StoryRef::Body, &Path::top(i)).unwrap() = t;
    }
    s.sel = Selection::caret(Pos::new(StoryRef::Body, Path(vec![0, 0, 0, 0]), 0));
    assert_refused(&mut s, "automatic");
}
