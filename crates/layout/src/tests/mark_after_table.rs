//! The empty mark closing a section before a continuous one, right after a table. Word's PDFs of
//! docxide-pdf's `empty-margin-frame-14/15-no-frame`, `section-mark-after-table-*`,
//! `section-mark-*-float`, `case208` and `case209` are the evidence.

use super::lay;
use crate::Arc;
use wordcraft_doc::para::Anchor;
use wordcraft_doc::props::{HeightRule, LineSpacing, TableFloat};
use wordcraft_doc::section::{SectionProps, SectionStart};
use wordcraft_doc::{Block, Document, Paragraph, Pos, Table, para_block};

const LINE: f32 = 20.0;

/// `table`, the empty `mark` closing its section, and `next` in a continuous one: where `next` is.
fn next_at(mode: u32, table: Table, mut mark: Paragraph, next: Paragraph) -> crate::hit::Caret {
    mark.section.get_or_insert_default();
    let mut d = Document::new();
    d.settings.compat_mode = Some(mode);
    d.last_section.start = SectionStart::Continuous;
    d.body = vec![Arc::new(Block::Table(table)), para_block(mark), para_block(next)];
    lay(&d).caret(&Pos::body(2, 0)).unwrap()
}

/// The top of a continuous section after a table (`width` wide, `floating` or in the text) and a
/// [`LINE`] high mark, the mark's section with line numbers or not (`numbered`).
fn next_top(mode: u32, width: f32, floating: bool, numbered: bool) -> f32 {
    crate::test_fonts();
    let mut t = Table::new(1, 1, width);
    t.rows[0].props.height = Some(LINE / 2.0);
    t.rows[0].props.height_rule = HeightRule::Exact;
    t.props.float = floating.then(|| TableFloat { h_rel: Anchor::Margin, v_rel: Anchor::Paragraph, ..Default::default() });
    let mut mark = Paragraph::new();
    mark.props.space_after = Some(0.0);
    mark.props.line_spacing = Some(LineSpacing::Exactly(LINE));
    mark.section = Some(Box::new(SectionProps { line_numbers: numbered.then(Default::default), ..Default::default() }));
    let next = next_at(mode, t, mark, Paragraph::with_text("Next", Default::default()));
    assert_eq!(next.page, 0);
    next.top
}

#[test]
fn a_closing_mark_after_a_table_takes_its_line_from_word_2013_layout() {
    for numbered in [false, true] {
        let mark_room = |width, floating| next_top(15, width, floating, numbered) - next_top(14, width, floating, numbered);
        let (inline, beside, below) = (mark_room(200.0, false), mark_room(200.0, true), mark_room(468.0, true));
        assert!((inline - LINE).abs() < 0.1, "after a table in the text: {inline}");
        assert!((beside - LINE).abs() < 0.1, "beside a floating table: {beside}");
        assert!(below.abs() < 0.1, "a floating table leaves no room beside it (line numbers: {numbered}): {below}");
    }
}

/// Not measured in Word: a mark with no room for its line at the page's bottom takes none, as before.
#[test]
fn a_closing_mark_after_a_table_takes_its_line_only_where_it_fits() {
    crate::test_fonts();
    // The page of small text after a table that ends `room` above the page's bottom.
    let page = |mode, room: f32| {
        let s = SectionProps::default();
        let mut t = Table::new(1, 1, 200.0);
        t.rows[0].props.height = Some(s.page_h - s.margin_top - s.margin_bottom - room);
        t.rows[0].props.height_rule = HeightRule::Exact;
        let mut mark = Paragraph::new();
        mark.props.line_spacing = Some(LineSpacing::Exactly(LINE));
        mark.props.space_after = Some(LINE);
        let mut next = Paragraph::with_text("Next", Default::default());
        next.props.line_spacing = Some(LineSpacing::Exactly(LINE / 2.0));
        next_at(mode, t, mark, next).page
    };
    assert_eq!((page(14, LINE - 5.0), page(15, LINE - 5.0)), (0, 0), "no room for the mark's line");
    // Its space after can run past the bottom.
    assert_eq!((page(14, LINE + 5.0), page(15, LINE + 5.0)), (0, 1), "room for the mark's line");
}
