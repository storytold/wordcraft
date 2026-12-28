//! Where a table nested in a cell sits in an older-mode document (compatibility mode below 15).
//! The docxide-pdf `nested-autofit-padding-*` fixtures (Word's PDFs) put each nested level's
//! text one left cell margin further in; only the outer table moves out by its margin.

use crate::{Arc, Block, Document, LayoutCache, LayoutOptions, Placed, StoryRef, layout};
use wordcraft_doc::para::{Anchor, InlineObject, ShapeKind};
use wordcraft_doc::props::{Border, Borders, LineSpacing, TableFloat, TextFrame};
use wordcraft_doc::{Paragraph, PartKind, Pos, Table, para_block};

const MARGIN: f32 = 10.8;

fn table(width: f32, margin: f32, blocks: Vec<Arc<Block>>) -> Table {
    let mut t = Table::new(1, 1, width);
    t.props.style = None;
    t.props.width = Some(width);
    t.props.fixed = true;
    t.props.cell_margins = Some([0.0, margin, 0.0, margin]);
    t.rows[0].cells[0].blocks = blocks;
    t
}

/// How far right of the text after the table the innermost cell's text starts, in `story`.
fn inset_in(d: &Document, story: StoryRef) -> f32 {
    let l = layout(d, &mut LayoutCache::new(), &LayoutOptions::default());
    let lines: Vec<(usize, f32)> = l
        .pages
        .iter()
        .flat_map(|p| p.items.iter().chain(&p.header))
        .filter_map(|it| match it {
            Placed::Lines { story: s, path, x, .. } if *s == story => Some((path.0.len(), *x)),
            _ => None,
        })
        .collect();
    let body = lines.iter().find(|(depth, _)| *depth == 1).unwrap().1;
    let inner = lines.iter().max_by_key(|(depth, _)| *depth).unwrap().1;
    inner - body
}

fn inset(d: &Document) -> f32 {
    inset_in(d, StoryRef::Body)
}

fn document(levels: usize) -> Document {
    let mut d = Document::new();
    d.settings.compat_mode = Some(12);
    let mut blocks = vec![wordcraft_doc::para_block(Paragraph::with_text("Inner", Default::default()))];
    for _ in 0..levels {
        let nested = table(300.0, MARGIN, blocks);
        blocks = vec![Arc::new(Block::Table(nested)), wordcraft_doc::para_block(Paragraph::with_text("", Default::default()))];
    }
    d.body = vec![Arc::new(Block::Table(table(400.0, 0.0, blocks))), wordcraft_doc::para_block(Paragraph::with_text("Body", Default::default()))];
    d
}

/// A paragraph in a frame anchored to the text, `x` across.
fn framed(text: &str, x: f32) -> Paragraph {
    let mut p = Paragraph::with_text(text, Default::default());
    p.props.frame =
        Some(TextFrame { h_anchor: "text".into(), v_anchor: "text".into(), wrap: "around".into(), h_space: 9.0, x, y: 0.05, ..Default::default() });
    p.props.line_spacing = Some(LineSpacing::Exactly(14.0));
    p
}

/// The items of `paragraphs` in the nested cell of a floating table.
fn in_nested_cell(paragraphs: Vec<Paragraph>) -> Vec<Placed> {
    let mut d = document(1);
    nested(&mut d).rows[0].cells[0].blocks = paragraphs.into_iter().map(para_block).collect();
    let Block::Table(outer) = Arc::make_mut(&mut d.body[0]) else { panic!("outer table") };
    outer.props.float = Some(TableFloat { h_rel: Anchor::Margin, v_rel: Anchor::Paragraph, ..Default::default() });
    let mut l = layout(&d, &mut LayoutCache::new(), &LayoutOptions::default());
    std::mem::take(&mut l.pages[0].items)
}

/// Where the text of the nested cell's paragraph `i` is: its left, top, bottom and line count.
/// It is placed once.
fn nested_text(items: &[Placed], i: u32) -> (f32, f32, f32, usize) {
    let placed: Vec<_> = items
        .iter()
        .filter_map(|it| match it {
            Placed::Lines { path, x, y, para, l0, l1, .. } if path.0 == [0, 0, 0, 0, 0, 0, i] => Some((*x, *y, *y + para.height, l1 - l0)),
            _ => None,
        })
        .collect();
    assert_eq!(placed.len(), 1, "paragraph {i} is placed once");
    placed[0]
}

/// #7723: identical text-anchored frames in a nested cell form one stack, not several
/// paragraphs painted at the same offset. A different frame still starts at its own anchor.
#[test]
fn a_nested_cell_holds_all_the_paragraphs_of_a_shared_frame() {
    let items = in_nested_cell(vec![framed("Name", 0.0), framed("Postal address", 0.0), framed("Town", 0.0), framed("Code", 180.0)]);
    let line = |i| nested_text(&items, i);
    let cell = items
        .iter()
        .find_map(|it| match it {
            Placed::Cell { table, rect, .. } if table.0 == [0, 0, 0, 0] => Some(rect),
            _ => None,
        })
        .unwrap();
    assert!(line(1).1 >= line(0).2 - 0.01 && line(2).1 >= line(1).2 - 0.01, "the shared frame's paragraphs must not overlap");
    for i in 0..3 {
        assert!((line(i).0 - line(0).0).abs() < 0.01 && line(i).3 == 1, "the frame is as wide as its widest paragraph");
    }
    assert!(cell.bottom() >= line(2).2 - 0.01, "the row must hold the whole frame");
    assert!((line(3).1 - line(0).1).abs() < 0.01, "the other frame starts beside the first");
}

/// Borders in a shared frame take room between its paragraphs, and those alike are one box.
#[test]
fn a_shared_frames_borders_stay_clear_of_its_text() {
    let boxed = |text, space| {
        let mut p = framed(text, 0.0);
        p.props.borders = Some(Borders::all(Border { space, ..Border::single(1.5) }));
        p
    };
    let items = in_nested_cell(vec![boxed("Name", 3.0), boxed("Town", 3.0), boxed("Code", 4.0)]);
    let rules: Vec<f32> = items
        .iter()
        .filter_map(|it| match it {
            Placed::Rule { y0, y1, border, .. } if border.space > 0.0 && y0 == y1 => Some(*y0),
            _ => None,
        })
        .collect();
    assert_eq!(rules.len(), 4, "a box around the two alike and one around the third");
    for i in 0..3 {
        let (_, top, bottom, _) = nested_text(&items, i);
        assert!(rules.iter().all(|y| *y <= top + 0.01 || *y >= bottom - 0.01), "a border crosses paragraph {i}");
    }
}

/// A frame with an exact height too short for its paragraphs still has the row hold their text.
#[test]
fn a_nested_cell_holds_a_shared_frames_text_past_its_exact_height() {
    let short = |text| {
        let mut p = framed(text, 0.0);
        if let Some(fr) = p.props.frame.as_mut() {
            fr.h = Some(5.0);
            fr.h_exact = true;
        }
        p
    };
    let items = in_nested_cell(vec![short("Name"), short("Town"), short("Code")]);
    let cell = items
        .iter()
        .find_map(|it| match it {
            Placed::Cell { table, rect, .. } if table.0 == [0, 0, 0, 0] => Some(rect),
            _ => None,
        })
        .unwrap();
    let (_, _, bottom, _) = nested_text(&items, 2);
    assert!(bottom > 5.0 && cell.bottom() >= bottom - 0.01, "the row ends at {} above the frame's text at {bottom}", cell.bottom());
}

/// Paragraphs with the same borders and the same indent in characters, but in paragraph marks of
/// other font sizes, are indented by other widths: they stand in boxes of their own.
#[test]
fn borders_join_only_paragraphs_indented_alike_as_laid_out() {
    let rules = |size: Option<f32>| {
        let boxed = |text, size| {
            let mut p = framed(text, 0.0);
            p.props.borders = Some(Borders::all(Border { space: 3.0, ..Border::single(1.5) }));
            p.props.indent_left_chars = Some(2.0);
            p.mark.size = size;
            p
        };
        let items = in_nested_cell(vec![boxed("Name", None), boxed("Town", size)]);
        items.iter().filter(|it| matches!(it, Placed::Rule { border, y0, y1, .. } if border.space > 0.0 && y0 == y1)).count()
    };
    assert_eq!(rules(None), 2, "alike: one box");
    assert_eq!(rules(Some(20.0)), 4, "unlike: a box each");
}

#[test]
fn a_nested_table_keeps_its_edge_at_its_cells_text() {
    for levels in 1..=3 {
        let inset = inset(&document(levels));
        assert!((inset - MARGIN * levels as f32).abs() < 0.01, "{levels} levels: inner text {inset}pt in");
    }
}

#[test]
fn a_nested_tables_indent_adds_to_its_cells_text_edge() {
    const INDENT: f32 = 15.0;
    let mut d = document(1);
    nested(&mut d).props.indent = Some(INDENT);
    let inset = inset(&d);
    assert!((inset - (MARGIN + INDENT)).abs() < 0.01, "inner text {inset}pt in");
}

#[test]
fn an_outer_table_still_moves_out_by_its_margin() {
    let mut d = document(0);
    let Some(Block::Table(t)) = d.body.first_mut().map(Arc::make_mut) else { panic!("table") };
    t.props.cell_margins = Some([0.0, MARGIN, 0.0, MARGIN]);
    // An older-mode table moves out only with an explicit indent (#3407).
    t.props.indent = Some(0.0);
    assert!(inset(&d).abs() < 0.01);
}

#[test]
fn a_table_at_the_top_of_a_text_box_still_moves_out_by_its_margin() {
    let mut d = Document::new();
    d.settings.compat_mode = Some(12);
    let inner = vec![para_block(Paragraph::with_text("Inner", Default::default()))];
    let mut t = table(200.0, MARGIN, inner);
    // An older-mode table moves out only with an explicit indent (#3407).
    t.props.indent = Some(0.0);
    let story = vec![Arc::new(Block::Table(t)), para_block(Paragraph::with_text("After", Default::default()))];
    let id = d.add_part(PartKind::TextBox, story);
    let shape = InlineObject::Shape {
        kind: ShapeKind::TextBox,
        w: 300.0,
        h: 200.0,
        fill: None,
        stroke: None,
        stroke_width: 1.0,
        float: Default::default(),
        story: Some(id),
        effects: Default::default(),
        freeform: None,
        extra: Default::default(),
    };
    d.insert_object(&Pos::body(0, 0), shape, &Default::default()).unwrap();
    assert!(inset_in(&d, StoryRef::Part(id)).abs() < 0.01);
}

/// The table nested in the outer table's cell of [`document`]`(1)`.
fn nested(d: &mut Document) -> &mut Table {
    let Some(Block::Table(outer)) = d.body.first_mut().map(Arc::make_mut) else { panic!("outer table") };
    let Some(Block::Table(nested)) = outer.rows[0].cells[0].blocks.first_mut().map(Arc::make_mut) else { panic!("nested table") };
    nested
}

/// Characterization, unverified in Word: a floating table nested in a cell (`w:tblpPr`, no
/// horizontal alignment) still moves out by its first cell's margin before mode 15.
#[test]
fn a_floating_nested_table_still_moves_out_by_its_margin() {
    let mut d = document(1);
    nested(&mut d).props.float = Some(TableFloat { h_rel: Anchor::Column, v_rel: Anchor::Paragraph, ..Default::default() });
    let inset = inset(&d);
    assert!(inset.abs() < 0.01, "inner text {inset}pt in");
}

/// The reading view fits a floating nested table to its cell by the old outdent too: with a 20 pt
/// indent and a 10.8 pt margin it gives up 9.2 pt of a 300 pt cell, not the whole indent.
#[test]
fn the_reading_view_fits_a_floating_nested_table_by_its_old_outdent() {
    let mut d = Document::new();
    d.settings.compat_mode = Some(14);
    let mut inner = table(300.0, MARGIN, vec![para_block(Paragraph::with_text("Inner", Default::default()))]);
    inner.props.indent = Some(20.0);
    inner.props.float = Some(TableFloat { h_rel: Anchor::Column, v_rel: Anchor::Paragraph, ..Default::default() });
    let blocks = vec![Arc::new(Block::Table(inner)), para_block(Paragraph::with_text("", Default::default()))];
    d.body = vec![Arc::new(Block::Table(table(300.0, 0.0, blocks))), para_block(Paragraph::with_text("Body", Default::default()))];
    let opts = LayoutOptions { view: crate::ViewMode::Read, web_width: 360.0, read_height: 600.0, ..Default::default() };
    let l = layout(&d, &mut LayoutCache::new(), &opts);
    let widths: Vec<f32> =
        l.pages.iter().flat_map(|p| &p.items).filter_map(|i| if let Placed::Cell { rect, .. } = i { Some(rect.w) } else { None }).collect();
    let nested = widths.iter().copied().fold(f32::MAX, f32::min);
    assert!(widths.len() >= 2 && (nested - (300.0 - (20.0 - MARGIN))).abs() < 0.01, "cell widths {widths:?}");
}

/// Mode 15 never moved a table out, nested or not: each level's margin insets its text.
#[test]
fn in_mode_15_a_nested_tables_text_is_inset_by_its_margin() {
    for levels in 1..=3 {
        let mut d = document(levels);
        d.settings.compat_mode = Some(15);
        let inset = inset(&d);
        assert!((inset - MARGIN * levels as f32).abs() < 0.01, "{levels} levels: inner text {inset}pt in");
    }
}

/// A right-to-left nested table (`w:bidiVisual`) mirrors: its edge sits at the cell's text on
/// the right, so its 300pt column starts 100pt into the 400pt cell, plus its end margin.
#[test]
fn a_right_to_left_nested_table_keeps_its_edge_at_its_cells_text_on_the_right() {
    let mut d = document(1);
    nested(&mut d).props.bidi_visual = true;
    let inset = inset(&d);
    assert!((inset - (100.0 + MARGIN)).abs() < 0.01, "inner text {inset}pt in");
}

#[test]
fn a_table_at_the_top_of_a_header_still_moves_out_by_its_margin() {
    let mut d = document(0);
    let inner = vec![para_block(Paragraph::with_text("Inner", Default::default()))];
    let mut t = table(200.0, MARGIN, inner);
    // An older-mode table moves out only with an explicit indent (#3407).
    t.props.indent = Some(0.0);
    let header = vec![Arc::new(Block::Table(t)), para_block(Paragraph::with_text("After", Default::default()))];
    let id = d.add_part(PartKind::Header, header);
    d.last_section.headers.default = Some(id);
    assert!(inset_in(&d, StoryRef::Part(id)).abs() < 0.01);
}

/// Where the leftmost vertical line sits right of the body text: in [`document`]`(1)` the outer
/// table has no margin and no lines, so that is the nested table's left line from its cell's text.
fn line_in(d: &Document) -> f32 {
    let l = layout(d, &mut LayoutCache::new(), &LayoutOptions::default());
    let items = || l.pages.iter().flat_map(|p| &p.items);
    let body = items().find_map(|it| match it {
        Placed::Lines { path, x, .. } if path.0.len() == 1 => Some(*x),
        _ => None,
    });
    let line = items()
        .filter_map(|it| match it {
            Placed::Rule { x0, x1, .. } if (x0 - x1).abs() < 0.01 => Some(*x0),
            _ => None,
        })
        .reduce(f32::min);
    line.unwrap() - body.unwrap()
}

/// [`document`]`(1)` in `mode`, its nested table with a 1.5pt left line.
fn lined(mode: u32) -> Document {
    let mut d = document(1);
    d.settings.compat_mode = Some(mode);
    nested(&mut d).props.borders = Some(Borders { left: Some(Border::single(1.5)), ..Default::default() });
    d
}

/// Word for Windows, Nov 2026 (mode 14, then mode 15): cell text at 72.02pt, the nested
/// table's 1.5pt left line at 72.75pt; text at 76.58pt, line at 77.31pt.
#[test]
fn a_nested_tables_left_line_sits_half_its_width_in_from_its_cells_text() {
    for mode in [12, 14, 15] {
        let line = line_in(&lined(mode));
        assert!((line - 0.75).abs() < 0.01, "mode {mode}: line {line}pt in");
    }
}

/// Word for Windows, Nov 2026 (mode 14): `w:tblInd` 240 puts the line at 84.75pt, 12.75pt in.
#[test]
fn a_nested_tables_indent_adds_to_its_left_lines_half_width() {
    let mut d = lined(14);
    nested(&mut d).props.indent = Some(12.0);
    let line = line_in(&d);
    assert!((line - 12.75).abs() < 0.01, "line {line}pt in");
}

/// Word for Windows, Nov 2026 (mode 14): the nested table's own margins (10pt) or its first
/// cell's own left margin (15pt) leave its line at 72.75pt.
#[test]
fn a_nested_tables_own_margins_leave_its_edge() {
    let mut d = lined(14);
    let t = nested(&mut d);
    t.props.cell_margins = Some([0.0, 10.0, 0.0, 10.0]);
    t.rows[0].cells[0].props.margins = Some([0.0, 15.0, 0.0, 15.0]);
    let line = line_in(&d);
    assert!((line - 0.75).abs() < 0.01, "line {line}pt in");
}
