//! Keep with next counts the kept paragraph's own space after. The room a kept paragraph needs
//! on its page is its lines, the gap the flow then leaves before the next paragraph (its space
//! after and the next one's space before, merged as between any two paragraphs), and what of the
//! next paragraph must start there. Without the space after, a kept heading stayed alone at the
//! foot of a page whenever the room left fell inside it: its paragraph fitted by the keep check
//! but not where the flow placed it. Fixed page size and exact line heights, so no font metrics
//! are assumed. Invented text only.

use crate::*;
use std::sync::Arc;
use wordcraft_doc::props::{HeightRule, LineSpacing};
use wordcraft_doc::section::SectionProps;
use wordcraft_doc::{ParaProps, Paragraph, Table};

fn lay(doc: &Document) -> DocLayout {
    let mut c = LayoutCache::new();
    layout(doc, &mut c, &LayoutOptions::default())
}

/// A 400 x 300 pt page with 50 pt margins: 200 pt of body.
fn small_page() -> SectionProps {
    SectionProps { page_w: 400.0, page_h: 300.0, margin_top: 50.0, margin_bottom: 50.0, margin_left: 50.0, margin_right: 50.0, ..Default::default() }
}

/// One line `height` pt high, `before` and `after` pt of space, kept with the next when `keep`.
fn exact(text: &str, height: f32, (before, after): (f32, f32), keep: bool) -> Arc<wordcraft_doc::Block> {
    let mut p = Paragraph::with_text(text, Default::default());
    p.props = ParaProps {
        line_spacing: Some(LineSpacing::Exactly(height)),
        space_before: Some(before),
        space_after: Some(after),
        keep_next: keep.then_some(true),
        keep_lines: keep.then_some(true),
        ..Default::default()
    };
    wordcraft_doc::para_block(p)
}

/// `filler` exact 20 pt paragraphs with no spacing, then `rest`.
fn build(filler: usize, rest: Vec<Arc<wordcraft_doc::Block>>) -> Document {
    let mut d = Document::new();
    d.body = (0..filler).map(|i| exact(&format!("Filler line {i}"), 20.0, (0.0, 0.0), false)).collect();
    d.body.extend(rest);
    d.last_section = small_page();
    d
}

/// The page (0-based) that holds the body paragraph `block`.
fn page_of(l: &DocLayout, block: u32) -> Option<usize> {
    l.pages.iter().position(|p| p.items.iter().any(|it| matches!(it, Placed::Lines { story: StoryRef::Body, path, .. } if path.0 == [block])))
}

/// Eight 20 pt lines (160 pt), a 15 pt kept heading with `after` pt of space after, then a
/// 20 pt paragraph with `before` pt of space before. The pages of the heading and the paragraph.
fn heading_then_paragraph(after: f32, before: f32) -> (Option<usize>, Option<usize>) {
    let l = lay(&build(8, vec![exact("Kept heading", 15.0, (0.0, after), true), exact("First paragraph after it", 20.0, (before, 0.0), false)]));
    (page_of(&l, 8), page_of(&l, 9))
}

/// 160 + 15 + 20 = 195 pt fits in 200, but 10 pt of space after the heading leaves the paragraph
/// 205 pt down: it goes to the next page, and the heading with it.
#[test]
fn a_kept_heading_goes_over_when_its_space_after_leaves_no_room_for_the_next_line() {
    crate::test_fonts();
    assert_eq!(heading_then_paragraph(10.0, 0.0), (Some(1), Some(1)), "the heading stayed alone at the foot of the page");
}

#[test]
fn a_kept_heading_without_space_after_stays_with_the_line_that_fits() {
    crate::test_fonts();
    assert_eq!(heading_then_paragraph(0.0, 0.0), (Some(0), Some(0)));
}

/// The heading's 4 pt after and the paragraph's 4 pt before merge into one 4 pt gap (the larger,
/// not their sum), so 160 + 15 + 4 + 20 = 199 pt fits and both stay.
#[test]
fn the_gap_after_a_kept_heading_merges_as_between_any_two_paragraphs() {
    crate::test_fonts();
    assert_eq!(heading_then_paragraph(4.0, 4.0), (Some(0), Some(0)), "the keep check added both spaces");
}

/// A chain: seven 20 pt lines (140 pt), a 15 pt kept heading with 12 pt after, a 15 pt kept
/// paragraph, then a 20 pt one. 140 + 15 + 15 + 20 = 190 pt, but with the space after the last
/// one ends at 202: the chain goes over together.
#[test]
fn a_kept_chain_counts_the_space_after_its_first_paragraph() {
    crate::test_fonts();
    let chain = |after: f32| {
        let l = lay(&build(
            7,
            vec![
                exact("Kept heading", 15.0, (0.0, after), true),
                exact("Kept subheading", 15.0, (0.0, 0.0), true),
                exact("Body text", 20.0, (0.0, 0.0), false),
            ],
        ));
        [page_of(&l, 7), page_of(&l, 8), page_of(&l, 9)]
    };
    assert_eq!(chain(12.0), [Some(1), Some(1), Some(1)], "the chain stayed at the foot of the page");
    assert_eq!(chain(0.0), [Some(0), Some(0), Some(0)]);
}

/// A kept paragraph before a table: its space after comes before the table's first row too.
/// 160 + 15 + 10 pt, then a 20 pt row, does not fit; without the space after it does.
#[test]
fn a_kept_paragraph_before_a_table_counts_its_space_after() {
    crate::test_fonts();
    let kept_page = |after: f32| {
        let mut t = Table::new(1, 1, 300.0);
        t.rows[0].props.height_rule = HeightRule::Exact;
        t.rows[0].props.height = Some(20.0);
        let l = lay(&build(8, vec![exact("Kept caption", 15.0, (0.0, after), true), Arc::new(wordcraft_doc::Block::Table(t))]));
        page_of(&l, 8)
    };
    assert_eq!(kept_page(10.0), Some(1), "the kept paragraph stayed alone at the foot of the page");
    assert_eq!(kept_page(0.0), Some(0));
}

/// A kept paragraph ending in a page break leaves no space after (the flow adds none before the
/// break), so the keep check counts none: seven 20 pt lines (140 pt), then a 15 pt line and its
/// 15 pt page-break mark with 15 pt of space after. 140 + 30 + 20 = 190 pt fits; counting the
/// space after (205 pt) moved the paragraph off the page it fits on.
#[test]
fn a_kept_paragraph_ending_in_a_page_break_counts_no_space_after() {
    crate::test_fonts();
    let text = format!("Kept before the break{}", wordcraft_doc::para::PAGE_BREAK);
    let l = lay(&build(7, vec![exact(&text, 15.0, (0.0, 15.0), true), exact("After the break", 20.0, (0.0, 0.0), false)]));
    assert_eq!(page_of(&l, 7), Some(0), "the paragraph moved off the page it fits on");
}

/// When a paragraph and what it keeps with can't fit even an empty page, keep lines together
/// still holds on its own: nine 20 pt lines (180 pt), then a two-line 30 pt paragraph kept
/// together and with the next, 180 pt of space after it, and a 20 pt line. The chain needs
/// 230 pt of a 200 pt page, so it can't move as one; the paragraph still moves whole rather
/// than splitting across the pages (widow control off, so nothing else keeps it whole).
#[test]
fn keep_lines_holds_when_the_kept_chain_cannot_fit_a_page() {
    crate::test_fonts();
    let text = format!("First kept line{}Second kept line", wordcraft_doc::para::LINE_BREAK);
    let kept = exact(&text, 15.0, (0.0, 180.0), true);
    let mut kept = wordcraft_doc::Block::clone(&kept);
    if let wordcraft_doc::Block::Para(p) = &mut kept {
        p.props.widow_control = Some(false);
    }
    let l = lay(&build(9, vec![Arc::new(kept), exact("Next line", 20.0, (0.0, 0.0), false)]));
    let on = |page: usize| {
        l.pages.get(page).is_some_and(|p| p.items.iter().any(|it| matches!(it, Placed::Lines { story: StoryRef::Body, path, .. } if path.0 == [9])))
    };
    assert!(!on(0) && on(1), "the paragraph split across the pages");
}

/// In a kept chain too, a paragraph ending in a page break leaves no space after: six 20 pt
/// lines (120 pt), a 20 pt kept heading, a kept 15 pt line and its 15 pt page-break mark with
/// 15 pt of space after, then a 20 pt line. 120 + 20 + 30 + 20 = 190 pt fits; counting the
/// space after (205 pt) moved the heading off the page it fits on.
#[test]
fn a_kept_chain_through_a_page_break_counts_no_space_after() {
    crate::test_fonts();
    let text = format!("Kept before the break{}", wordcraft_doc::para::PAGE_BREAK);
    let l = lay(&build(
        6,
        vec![exact("Kept heading", 20.0, (0.0, 0.0), true), exact(&text, 15.0, (0.0, 15.0), true), exact("After the break", 20.0, (0.0, 0.0), false)],
    ));
    assert_eq!((page_of(&l, 6), page_of(&l, 7)), (Some(0), Some(0)), "the chain moved off the page it fits on");
}
