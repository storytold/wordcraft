//! A paragraph whose first line has no room beside an earlier floating table and goes below it.
//! Word's PDFs of docxide-pdf's `connector-paragraph-anchor-*` and `empty-float-float-indent-*`
//! are the evidence.

use super::lay;
use crate::{Arc, Placed, StoryRef};
use wordcraft_doc::para::Anchor;
use wordcraft_doc::props::{HeightRule, TableFloat};
use wordcraft_doc::{Block, Document, Paragraph, Table, para_block};

const TABLE_BOTTOM: f32 = 172.0;

/// `p` after a floating table `width` wide from the top of the page's text to [`TABLE_BOTTOM`]:
/// the top of `p`'s first line.
fn line_top(width: f32, p: Paragraph) -> f32 {
    crate::test_fonts();
    let mut t = Table::new(1, 1, width);
    t.props.float = Some(TableFloat { h_rel: Anchor::Page, v_rel: Anchor::Page, x: 72.0, y: 72.0, ..Default::default() });
    t.rows[0].props.height = Some(TABLE_BOTTOM - 72.0);
    t.rows[0].props.height_rule = HeightRule::Exact;
    let mut d = Document::new();
    d.body = vec![Arc::new(Block::Table(t)), para_block(p)];
    let l = lay(&d);
    let line = l.pages[0].items.iter().find_map(|i| match i {
        Placed::Lines { story: StoryRef::Body, path, y, .. } if path.0 == [1] => Some(*y),
        _ => None,
    });
    line.unwrap()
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
        let (spaced, plain) = (line_top(width, p), line_top(width, tight));
        assert!((plain - TABLE_BOTTOM).abs() < 0.1, "{width} pt table: with no space before at {plain}");
        assert!((spaced - plain - 24.0).abs() < 0.1, "{width} pt table: with 24 pt before at {spaced}, with none at {plain}");
    }
}
