//! Keep with next on the paragraph that closes a section (#6834). When the next section starts
//! on a new page, the paragraph after it is not on this page, so Keep with next has nothing to
//! keep it with: it stays at the bottom of its page. Moving it over for want of the next
//! section's first line left a page holding only that section's paragraph. Only a next-page
//! break was measured in Word; odd-page and even-page breaks follow by analogy (not measured).
//! Fixed page size and exact line heights, so no font metrics are assumed. Invented text only.

use crate::*;
use wordcraft_doc::props::LineSpacing;
use wordcraft_doc::section::{SectionProps, SectionStart};
use wordcraft_doc::{ParaProps, Paragraph};

fn lay(doc: &Document) -> DocLayout {
    let mut c = LayoutCache::new();
    layout(doc, &mut c, &LayoutOptions::default())
}

/// A 400 x 300 pt page with 50 pt margins: 200 pt of body, ten 20 pt lines.
fn small_page(start: SectionStart) -> SectionProps {
    SectionProps {
        start,
        page_w: 400.0,
        page_h: 300.0,
        margin_top: 50.0,
        margin_bottom: 50.0,
        margin_left: 50.0,
        margin_right: 50.0,
        ..Default::default()
    }
}

fn exact(text: &str, height: f32, keep: bool) -> Paragraph {
    let mut p = Paragraph::with_text(text, Default::default());
    p.props = ParaProps {
        line_spacing: Some(LineSpacing::Exactly(height)),
        space_before: Some(0.0),
        space_after: Some(0.0),
        keep_next: keep.then_some(true),
        ..Default::default()
    };
    p
}

/// `filler` exact 20 pt paragraphs, then the closing paragraph (15 pt, block index `filler`,
/// kept with the next when `keep`), then one 20 pt paragraph. When `closes`, the closing
/// paragraph ends section one and the second section starts as `start`; otherwise the second
/// paragraph is in the same section.
fn build(filler: usize, keep: bool, start: SectionStart, closes: bool, empty: bool) -> Document {
    let mut d = Document::new();
    d.body.clear();
    for i in 0..filler {
        d.body.push(wordcraft_doc::para_block(exact(&format!("Filler line {i}"), 20.0, false)));
    }
    let mut last = exact(if empty { "" } else { "Closing paragraph of the first part" }, 15.0, keep);
    if closes {
        last.section = Some(Box::new(small_page(SectionStart::NextPage)));
    }
    d.body.push(wordcraft_doc::para_block(last));
    d.body.push(wordcraft_doc::para_block(exact("First paragraph of the second part", 20.0, false)));
    d.last_section = small_page(if closes { start } else { SectionStart::NextPage });
    d
}

/// The page (0-based) that holds the body paragraph `block`.
fn page_of(l: &DocLayout, block: u32) -> Option<usize> {
    l.pages.iter().position(|p| p.items.iter().any(|it| matches!(it, Placed::Lines { story: StoryRef::Body, path, .. } if path.0 == [block])))
}

const NEXT_BREAKS: [SectionStart; 3] = [SectionStart::NextPage, SectionStart::OddPage, SectionStart::EvenPage];

/// The issue's case: nine 20 pt lines, an empty 15 pt kept closing paragraph that fits at the
/// bottom (195 of 200 pt) while the next section's first line (20 pt) would not, then one
/// paragraph of the next section. Two pages, none empty.
#[test]
fn an_empty_kept_closing_paragraph_leaves_no_empty_page() {
    crate::test_fonts();
    let l = lay(&build(9, true, SectionStart::NextPage, true, true));
    assert_eq!(l.pages.len(), 2);
    assert_eq!(page_of(&l, 9), Some(0), "the closing paragraph moved to the next page");
    assert_eq!(page_of(&l, 10), Some(1));
}

#[test]
fn a_kept_closing_paragraph_stays_on_its_page_and_adds_no_page() {
    crate::test_fonts();
    for start in NEXT_BREAKS {
        for empty in [true, false] {
            for n in 0..25 {
                let kept = lay(&build(n, true, start, true, empty));
                let plain = lay(&build(n, false, start, true, empty));
                assert_eq!(kept.pages.len(), plain.pages.len(), "{start:?}, {n} filler paragraphs, empty {empty}: keep with next added a page");
                assert_eq!(page_of(&kept, n as u32), page_of(&plain, n as u32), "{start:?}, {n} filler paragraphs, empty {empty}");
            }
        }
    }
}

#[test]
fn keep_with_next_still_moves_an_ordinary_paragraph_with_its_next_line() {
    crate::test_fonts();
    // No section ends here: the 15 pt paragraph fits (195 of 200 pt) but the 20 pt one after it
    // does not, so the pair goes to page 2 together.
    let kept = lay(&build(9, true, SectionStart::NextPage, false, false));
    let plain = lay(&build(9, false, SectionStart::NextPage, false, false));
    assert_eq!(page_of(&plain, 9), Some(0));
    assert_eq!(page_of(&kept, 9), Some(1));
}

#[test]
fn keep_with_next_before_a_continuous_section_still_keeps_with_its_next_line() {
    crate::test_fonts();
    // The next section continues on this page, so its first line is what the paragraph keeps
    // with (not measured in Word; the earlier behaviour stays).
    let kept = lay(&build(9, true, SectionStart::Continuous, true, false));
    let plain = lay(&build(9, false, SectionStart::Continuous, true, false));
    assert_eq!(page_of(&plain, 9), Some(0));
    assert_eq!(page_of(&kept, 9), Some(1));
}

/// A kept heading on the last line of a page, then the empty kept paragraph closing the section
/// (#3934, measured in Word for a next-page break): that paragraph stays at the bottom of a full
/// page anyway, so the heading has room and stays with it. Two pages, none empty. A closing
/// paragraph with text, or one that keeps its lines together (which moves it), still takes the
/// heading over with it.
#[test]
fn a_kept_heading_stays_before_an_empty_closing_paragraph() {
    crate::test_fonts();
    for start in NEXT_BREAKS {
        for (empty, lines) in [(true, false), (false, false), (true, true)] {
            let mut d = build(9, true, start, true, empty);
            if let Some(Block::Para(last)) = d.body.get_mut(9).map(Arc::make_mut) {
                last.props.keep_lines = lines.then_some(true);
            }
            d.body.insert(9, wordcraft_doc::para_block(exact("Heading", 20.0, true)));
            let l = lay(&d);
            let page = if empty && !lines { 0 } else { 1 };
            assert_eq!(page_of(&l, 9), Some(page), "{start:?}, empty {empty}, keep lines {lines}: the heading");
            assert_eq!(page_of(&l, 10), Some(page), "{start:?}, empty {empty}, keep lines {lines}: the closing paragraph");
            if start == SectionStart::NextPage && page == 0 {
                assert_eq!(l.pages.len(), 2);
            }
        }
    }

    // An empty closing paragraph that draws (shading, borders, list label) or has space_before
    // must move with the kept heading to the next page instead of rendering in the bottom margin.
    #[derive(Clone, Copy, Debug)]
    enum Variant {
        SpaceBefore,
        Shading,
        Borders,
        Label,
    }
    for variant in [Variant::SpaceBefore, Variant::Shading, Variant::Borders, Variant::Label] {
        let mut d = build(9, true, SectionStart::NextPage, true, true);
        let list =
            if matches!(variant, Variant::Label) { Some(Arc::make_mut(&mut d.numbering).add_list(wordcraft_doc::ListKind::Numbered)) } else { None };
        if let Some(Block::Para(last)) = d.body.get_mut(9).map(Arc::make_mut) {
            match variant {
                Variant::SpaceBefore => last.props.space_before = Some(24.0),
                Variant::Shading => last.props.shading = Some(wordcraft_doc::props::Rgb(0xEE, 0xEE, 0xEE)),
                Variant::Borders => {
                    last.props.borders =
                        Some(wordcraft_doc::props::Borders { bottom: Some(wordcraft_doc::props::Border::single(1.0)), ..Default::default() });
                }
                Variant::Label => last.props.numbering = list.map(|num| wordcraft_doc::props::NumRef { num, level: 0 }),
            }
        }
        d.body.insert(9, wordcraft_doc::para_block(exact("Heading", 20.0, true)));
        let l = lay(&d);
        assert_eq!(page_of(&l, 9), Some(1), "{variant:?}: heading moves to page 1");
        assert_eq!(page_of(&l, 10), Some(1), "{variant:?}: closing paragraph moves to page 1");
    }
}

/// A double-spaced empty kept closing paragraph after a kept heading: wherever the heading ends,
/// the closing paragraph is not moved away from it for its leading. Keep with next doesn't move a
/// paragraph closing a section before a new page, even when its text fits and its leading doesn't
/// (#3934).
#[test]
fn a_kept_heading_is_not_left_behind_by_a_double_spaced_closing_paragraph() {
    crate::test_fonts();
    for tenths in 1..=200 {
        let mut d = build(9, true, SectionStart::NextPage, true, true);
        if let Some(Block::Para(last)) = d.body.get_mut(9).map(Arc::make_mut) {
            last.props.line_spacing = Some(LineSpacing::Multiple(2.0));
        }
        d.body.insert(9, wordcraft_doc::para_block(exact("Heading", tenths as f32 / 10.0, true)));
        let l = lay(&d);
        assert_eq!(page_of(&l, 9), page_of(&l, 10), "a {} pt heading", tenths as f32 / 10.0);
    }
}
