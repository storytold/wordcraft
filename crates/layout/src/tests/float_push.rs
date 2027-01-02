//! A paragraph whose first line has no room beside an earlier floating table and goes below it.
//! Word's PDFs of docxide-pdf's `connector-paragraph-anchor-*`, `empty-float-float-indent-*` and
//! `line-anchor-follows-push` are the evidence.

use super::{lay, rect_shape, shapes};
use crate::{Arc, DocLayout, Placed, StoryRef};
use wordcraft_doc::para::{Anchor, Float, Wrap};
use wordcraft_doc::props::{HeightRule, NumRef, TableFloat};
use wordcraft_doc::{Block, Document, ListKind, Paragraph, Pos, Table, para_block};

const TABLE_BOTTOM: f32 = 172.0;

/// `p` after a floating table `width` wide from the top of the page's text to [`TABLE_BOTTOM`]:
/// the top of `p`'s first line, and of the shapes it anchors.
fn tops(width: f32, p: Paragraph) -> (f32, Vec<f32>) {
    tops_in(None, width, p)
}

fn tops_in(compat_mode: Option<u32>, width: f32, p: Paragraph) -> (f32, Vec<f32>) {
    let l = beside(compat_mode, (72.0, width), p);
    let items = &l.pages[0].items;
    let line = items.iter().find_map(|i| match i {
        Placed::Lines { story: StoryRef::Body, path, y, .. } if path.0 == [1] => Some(*y),
        _ => None,
    });
    (line.unwrap(), shapes(items).iter().map(|r| r.y).collect())
}

/// `p` after the floating table, `width` wide from `x` on the page.
fn beside(compat_mode: Option<u32>, (x, width): (f32, f32), mut p: Paragraph) -> DocLayout {
    crate::test_fonts();
    let mut t = Table::new(1, 1, width);
    t.props.float = Some(TableFloat { h_rel: Anchor::Page, v_rel: Anchor::Page, x, y: 72.0, ..Default::default() });
    t.rows[0].props.height = Some(TABLE_BOTTOM - 72.0);
    t.rows[0].props.height_rule = HeightRule::Exact;
    let mut d = Document::new();
    d.settings.compat_mode = compat_mode;
    let num = Arc::make_mut(&mut d.numbering).add_list(ListKind::Numbered);
    p.props.numbering = p.props.numbering.map(|n| NumRef { num, ..n });
    d.body = vec![Arc::new(Block::Table(t)), para_block(p)];
    lay(&d)
}

fn para(text: &str, before: f32) -> Paragraph {
    let mut p = Paragraph::with_text(text, Default::default());
    p.props.space_before = Some(before);
    p
}

#[test]
fn a_first_line_moved_below_a_float_keeps_its_space_before_there() {
    // No room beside the table; a strip too narrow for the word; an indent past the strip.
    let mut indented = para("Text", 24.0);
    indented.props.indent_left = Some(230.0);
    indented.props.indent_right = Some(230.0);
    for (width, p) in [(468.0, para("Text", 24.0)), (430.0, para("Extraordinarily", 24.0)), (300.0, indented)] {
        let mut tight = p.clone();
        tight.props.space_before = Some(0.0);
        let (spaced, plain) = (tops(width, p).0, tops(width, tight).0);
        assert!((plain - TABLE_BOTTOM).abs() < 0.1, "{width} pt table: with no space before at {plain}");
        assert!((spaced - plain - 24.0).abs() < 0.1, "{width} pt table: with 24 pt before at {spaced}, with none at {plain}");
    }
}

#[test]
fn only_an_object_placed_from_the_line_goes_down_with_it() {
    let shape_top = |width, wrap, v_rel, y| {
        let mut p = para("Text", 0.0);
        let float = Float { wrap, h_rel: Anchor::Column, v_rel, y, ..Default::default() };
        p.insert_object(0, rect_shape(40.0, 10.0, float), &Default::default()).unwrap();
        let (line, shapes) = tops(width, p);
        (line, shapes[0])
    };
    for wrap in [Wrap::InFrontOfText, Wrap::Square, Wrap::TopAndBottom] {
        for y in [-20.0, 0.0, 20.0] {
            let (line, top) = shape_top(468.0, wrap, Anchor::Line, y);
            // The object's own room can move the line on, below it.
            assert!((TABLE_BOTTOM..TABLE_BOTTOM + 11.0).contains(&line), "the table moves the line down: {line}");
            assert!((top - (TABLE_BOTTOM + y)).abs() < 0.1, "{wrap:?} from the line, offset {y}: {top}");
            let (_, top) = shape_top(468.0, wrap, Anchor::Paragraph, y);
            assert!((top - (72.0 + y)).abs() < 0.1, "{wrap:?} from the paragraph, offset {y}: {top}");
        }
    }
    // Nothing but the object itself moves the line: it stays.
    let (line, top) = shape_top(100.0, Wrap::TopAndBottom, Anchor::Line, 0.0);
    assert!((top - 72.0).abs() < 0.1 && line >= 82.0, "{top}, the line at {line}");
}

/// A Top-and-Bottom object at the line's start, a full-width table above it or not: the space before
/// goes below the object, and an object in front of the text, also placed from the line, goes along.
#[test]
fn an_object_wrapped_at_its_line_moves_only_for_the_table_and_pushes_the_line() {
    for (width, start) in [(100.0, 72.0), (468.0, TABLE_BOTTOM)] {
        for before in [0.0, 24.0] {
            for wraps in [&[Wrap::TopAndBottom][..], &[Wrap::TopAndBottom, Wrap::InFrontOfText], &[Wrap::InFrontOfText, Wrap::TopAndBottom]] {
                let mut p = para("Text", before);
                for wrap in wraps {
                    let float = Float { wrap: *wrap, h_rel: Anchor::Column, v_rel: Anchor::Line, ..Default::default() };
                    p.insert_object(0, rect_shape(40.0, 10.0, float), &Default::default()).unwrap();
                }
                let (line, mut shapes) = tops(width, p);
                shapes.sort_by(f32::total_cmp);
                let case = format!("{width} pt table, {before} pt before, {wraps:?}: line at {line}, objects at {shapes:?}");
                assert!((line - (start + 10.0 + before)).abs() < 0.1, "{case}");
                assert!((shapes[0] - start).abs() < 0.1, "{case}");
                assert!(shapes.get(1).is_none_or(|front| (front - (line - before)).abs() < 0.1), "{case}");
            }
        }
    }
}

/// The paragraph's own Top-and-Bottom object ending in the space before moves the line, and an
/// object above the line with it, but not itself.
#[test]
fn an_own_object_in_the_space_before_takes_the_ones_above_the_line_along() {
    let laid = |objects: &[(Wrap, f32, f32)]| {
        let mut p = para("Text", 24.0);
        for &(wrap, y, h) in objects {
            let float = Float { wrap, h_rel: Anchor::Column, v_rel: Anchor::Paragraph, y, ..Default::default() };
            p.insert_object(0, rect_shape(40.0, h, float), &Default::default()).unwrap();
        }
        let (line, mut shapes) = tops(100.0, p);
        shapes.sort_by(f32::total_cmp);
        (line, shapes)
    };
    let (line, shapes) = laid(&[(Wrap::TopAndBottom, 5.0, 5.0), (Wrap::InFrontOfText, -20.0, 10.0)]);
    assert!((line - 106.0).abs() < 0.1 && (shapes[0] - 62.0).abs() < 0.1 && (shapes[1] - 77.0).abs() < 0.1, "{line}, {shapes:?}");
    let (line, shapes) = laid(&[(Wrap::TopAndBottom, -1.0, 10.0)]);
    assert!((line - 105.0).abs() < 0.1 && (shapes[0] - 71.0).abs() < 0.1, "{line}, {shapes:?}");
}

/// `empty-float-float-indent-*-inline-14` and their compatibility mode 15 pairs.
#[test]
fn indents_move_an_empty_paragraph_below_a_float_only_from_word_2013_layout() {
    let top_of = |mode, (left, right), listed: bool| {
        let mut p = para("", 0.0);
        p.props.numbering = listed.then_some(NumRef { num: 0, level: 0 });
        p.props.indent_left = Some(left);
        p.props.indent_right = Some(right);
        tops_in(Some(mode), 300.0, p).0
    };
    let top = |mode, indents| top_of(mode, indents, false);
    let plain = top(14, (0.0, 0.0));
    assert!(plain < TABLE_BOTTOM, "{plain}");
    // The gap ends in the right indent, or the left one passes the column's end.
    for indents in [(0.0, 180.0), (850.0, 425.0)] {
        let (current, legacy) = (top(15, indents), top(14, indents));
        assert!(current >= TABLE_BOTTOM, "{indents:?}: {current}");
        assert!((legacy - plain).abs() < 0.1, "{indents:?}: {legacy}, with no indent {plain}");
        // A list number is drawn at the indent, so it needs the room there.
        let listed = top_of(14, indents, true);
        assert!(listed >= TABLE_BOTTOM, "{indents:?}: an empty list item at {listed}");
    }
}

/// Before Word 2013 layout. Where in the gap Word puts it is not visible in its PDFs.
#[test]
fn an_empty_paragraph_beside_a_float_is_in_a_gap() {
    let mark_x = |mode, table, (left, right)| {
        let mut p = para("", 0.0);
        p.props.indent_left = Some(left);
        p.props.indent_right = Some(right);
        beside(Some(mode), table, p).caret(&Pos::body(1, 0)).unwrap().x
    };
    // (The table's text lines up with the column: its left edge is a cell margin further left.)
    // The only gap, right of the table: the indent is past it, off the page.
    let x = mark_x(14, (72.0, 300.0), (850.0, 425.0));
    assert!((360.0..540.0).contains(&x), "past the gap: {x}");
    // The only gap, left of the table: the indent is over the table.
    let x = mark_x(14, (172.0, 368.0), (300.0, 0.0));
    assert!((72.0..160.0).contains(&x), "over the table: {x}");
    // Gaps on both sides: the one the indent is in.
    let x = mark_x(14, (200.0, 100.0), (300.0, 0.0));
    assert!((x - 372.0).abs() < 0.1, "in the second gap: {x}");
    // No table in the way: the indents alone say where, crossed or not.
    let [current, legacy] = [15, 14].map(|mode| mark_x(mode, (700.0, 50.0), (300.0, 300.0)));
    assert!((current - legacy).abs() < 0.1, "{legacy}, from Word 2013 layout {current}");
}
