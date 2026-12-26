//! A paragraph whose first line has no room beside an earlier floating table and goes below it.
//! Word's PDFs of docxide-pdf's `connector-paragraph-anchor-*`, `empty-float-float-indent-*` and
//! `line-anchor-follows-push` are the evidence.

use super::{lay, rect_shape, shapes};
use crate::{Arc, Placed, StoryRef};
use wordcraft_doc::para::{Anchor, Float, Wrap};
use wordcraft_doc::props::{HeightRule, TableFloat};
use wordcraft_doc::{Block, Document, Paragraph, Table, para_block};

const TABLE_BOTTOM: f32 = 172.0;

/// `p` after a floating table `width` wide from the top of the page's text to [`TABLE_BOTTOM`]:
/// the top of `p`'s first line, and of the shapes it anchors.
fn tops(width: f32, p: Paragraph) -> (f32, Vec<f32>) {
    crate::test_fonts();
    let mut t = Table::new(1, 1, width);
    t.props.float = Some(TableFloat { h_rel: Anchor::Page, v_rel: Anchor::Page, x: 72.0, y: 72.0, ..Default::default() });
    t.rows[0].props.height = Some(TABLE_BOTTOM - 72.0);
    t.rows[0].props.height_rule = HeightRule::Exact;
    let mut d = Document::new();
    d.body = vec![Arc::new(Block::Table(t)), para_block(p)];
    let l = lay(&d);
    let items = &l.pages[0].items;
    let line = items.iter().find_map(|i| match i {
        Placed::Lines { story: StoryRef::Body, path, y, .. } if path.0 == [1] => Some(*y),
        _ => None,
    });
    (line.unwrap(), shapes(items).iter().map(|r| r.y).collect())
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
