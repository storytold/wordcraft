//! Page geometry: mirrored margins, headers and footers taller than their margin (also when
//! linked to the previous section), endnotes continuing over pages, and the caret in a footnote
//! continued on the next page.
use crate::*;
use wordcraft_doc::para::{InlineObject, NoteKind};
use wordcraft_doc::{PartKind, Pos, para_block};

fn lay(doc: &Document) -> DocLayout {
    let mut c = LayoutCache::new();
    layout(doc, &mut c, &LayoutOptions::default())
}

fn paras(text: &str, n: usize) -> Vec<Arc<Block>> {
    (1..=n).map(|i| para_block(Paragraph::with_text(&format!("{text} {i}"), Default::default()))).collect()
}

/// Top and bottom of the lines of `story` among `items`.
fn extent(items: &[Placed], story: StoryRef) -> Option<(f32, f32)> {
    items
        .iter()
        .filter_map(|it| match it {
            Placed::Lines { story: s, y, para, l0, l1, .. } if *s == story => Some((*y, item_bottom(*y, para, *l0, *l1)?)),
            _ => None,
        })
        .reduce(|a, b| (a.0.min(b.0), a.1.max(b.1)))
}

/// The left edge of the body text on each page.
fn body_left(l: &DocLayout) -> Vec<f32> {
    l.pages
        .iter()
        .map(|p| p.items.iter().find_map(|it| if let Placed::Lines { story: StoryRef::Body, x, .. } = it { Some(*x) } else { None }).unwrap())
        .collect()
}

#[test]
fn mirrored_margins_put_the_inside_margin_toward_the_binding() {
    crate::test_fonts();
    // #452: inside 108 (plus a 10pt gutter), outside 36. Odd pages: inside on the left; even
    // pages: on the right.
    let mut d = Document::from_text(&"Body line\n".repeat(90));
    d.last_section.margin_left = 108.0;
    d.last_section.margin_right = 36.0;
    d.last_section.gutter = 10.0;
    let plain = body_left(&lay(&d));
    assert!(plain.len() >= 2 && plain.iter().all(|x| (x - 118.0).abs() < 0.01), "not mirrored: {plain:?}");
    d.settings.mirror_margins = true;
    let l = lay(&d);
    let lefts = body_left(&l);
    for (i, (x, p)) in lefts.iter().zip(&l.pages).enumerate() {
        let want = if p.number % 2 == 1 { 118.0 } else { 36.0 };
        assert!((x - want).abs() < 0.01, "page {i} (number {}): text at {x}, want {want}", p.number);
        assert!((p.body.x - want).abs() < 0.01 && (p.body.w - d.last_section.text_width()).abs() < 0.01, "page {i}: {:?}", p.body);
    }
}

#[test]
fn inside_and_outside_floats_swap_sides_on_even_pages() {
    crate::test_fonts();
    // #1181: shapes Word places in the outside margin of a book (mirrored margins) all came out
    // in the right margin. Inside 108 plus a 10pt gutter, outside 36; the paragraph on page 2
    // carries the same six shapes as page 1's, told apart by their widths.
    use super::{rect_shape, shapes};
    use wordcraft_doc::para::{Anchor, Float, FloatAlign, Wrap};
    let mut d = Document::from_text("Odd page\nEven page");
    d.last_section.margin_left = 108.0;
    d.last_section.margin_right = 36.0;
    d.last_section.gutter = 10.0;
    d.settings.mirror_margins = true;
    if let Some(Block::Para(p)) = d.body.get_mut(1).map(Arc::make_mut) {
        p.props.page_break_before = Some(true);
    }
    let floats = [
        (Anchor::Margin, Some(FloatAlign::Outside), 0.0),
        (Anchor::OutsideMargin, Some(FloatAlign::Center), 0.0),
        (Anchor::InsideMargin, Some(FloatAlign::Center), 0.0),
        (Anchor::Page, Some(FloatAlign::Inside), 0.0),
        (Anchor::Page, None, 10.0),
        (Anchor::LeftMargin, Some(FloatAlign::End), 0.0),
    ];
    for block in 0..2 {
        for (i, (h_rel, h_align, x)) in floats.iter().enumerate() {
            let f = Float { wrap: Wrap::InFrontOfText, h_rel: *h_rel, h_align: *h_align, x: *x, ..Default::default() };
            d.insert_object(&Pos::body(block, 0), rect_shape(20.0 + 2.0 * i as f32, 10.0, f), &Default::default()).unwrap();
        }
    }
    // Left edge of shape `i` on an odd and on an even page (page coordinates).
    let want = |i: usize, even: bool| {
        let w = 20.0 + 2.0 * i as f32;
        match (i, even) {
            (0, false) => 576.0 - w,
            (0, true) => 36.0,
            (1, false) => 576.0 + (36.0 - w) / 2.0,
            (1, true) => (36.0 - w) / 2.0,
            (2, false) => (118.0 - w) / 2.0,
            (2, true) => 494.0 + (118.0 - w) / 2.0,
            (3, false) => 0.0,
            (3, true) => 612.0 - w,
            (4, _) => 10.0,
            (5, false) => 118.0 - w,
            _ => 36.0 - w,
        }
    };
    let l = lay(&d);
    assert_eq!(l.pages.len(), 2);
    for (pi, page) in l.pages.iter().enumerate() {
        let r = shapes(&page.items);
        assert_eq!(r.len(), floats.len(), "page {pi}: {r:?}");
        for (i, f) in floats.iter().enumerate() {
            let w = 20.0 + 2.0 * i as f32;
            let got = r.iter().find(|r| (r.w - w).abs() < 0.01).unwrap();
            let x = want(i, page.number % 2 == 0);
            assert!((got.x - x).abs() < 0.01, "page {} shape {i} ({:?}): at {}, want {x}", page.number, f, got.x);
        }
    }
    // Without mirrored margins the margins stay put, but inside and outside still follow the
    // page (ECMA-376 §20.4.3.4): the inside of an even page is its right side.
    d.settings.mirror_margins = false;
    let l = lay(&d);
    let r = shapes(&l.pages[1].items);
    let at = |w: f32| r.iter().find(|r| (r.w - w).abs() < 0.01).unwrap().x;
    assert!((at(20.0) - 118.0).abs() < 0.01, "outside of the margins on page 2: {}", at(20.0));
    assert!((at(26.0) - (612.0 - 26.0)).abs() < 0.01, "inside of page 2: {}", at(26.0));
    assert!((at(28.0) - 10.0).abs() < 0.01, "{}", at(28.0));
}

#[test]
fn outside_floating_tables_swap_sides_on_even_pages() {
    crate::test_fonts();
    // #1181, for a floating table (`w:tblpXSpec="outside"`): on page 2 of a book the outside is
    // the left. One positioned from the page edge stays there on both pages.
    use wordcraft_doc::para::{Anchor, FloatAlign};
    use wordcraft_doc::props::TableFloat;
    let table_x = |page_two: bool, float: TableFloat| {
        let mut d = Document::from_text("First\nSecond\nAfter");
        d.last_section.margin_left = 108.0;
        d.last_section.margin_right = 36.0;
        d.last_section.gutter = 10.0;
        d.settings.mirror_margins = true;
        if let Some(Block::Para(p)) = d.body.get_mut(1).map(Arc::make_mut) {
            p.props.page_break_before = Some(page_two);
        }
        let mut t = wordcraft_doc::Table::new(1, 1, 100.0);
        t.props.float = Some(float);
        d.insert_block(StoryRef::Body, &Path::top(2), Block::Table(t)).unwrap();
        let l = lay(&d);
        let page = &l.pages[page_two as usize];
        let x = page.items.iter().find_map(|it| match it {
            Placed::Lines { story: StoryRef::Body, path, x, .. } if path.0.len() > 1 => Some(*x),
            _ => None,
        });
        x.unwrap()
    };
    let outside = TableFloat { h_rel: Anchor::Margin, v_rel: Anchor::Paragraph, h_align: Some(FloatAlign::Outside), ..Default::default() };
    let (odd, even) = (table_x(false, outside), table_x(true, outside));
    assert!(odd > 576.0 - 100.0 - 0.01 && odd < 576.0, "odd page: at the right margin, text at {odd}");
    assert!(even > 36.0 - 0.01 && even < 36.0 + 20.0, "even page: at the left margin, text at {even}");
    let from_page = TableFloat { h_rel: Anchor::Page, v_rel: Anchor::Paragraph, x: 200.0, ..Default::default() };
    let (odd, even) = (table_x(false, from_page), table_x(true, from_page));
    assert!((odd - even).abs() < 0.01, "same place from the page edge: {odd} and {even}");
}

#[test]
fn a_tall_footer_pushes_the_body_up() {
    crate::test_fonts();
    // #453: an eight-line footer reaches far above the 72pt bottom margin.
    let mut d = Document::from_text(&"Body line\n".repeat(60));
    let id = d.add_part(PartKind::Footer, paras("Footer line", 8));
    d.last_section.footers.default = Some(id);
    let l = lay(&d);
    assert!(l.pages.len() >= 2);
    let foot_top = extent(&l.pages[0].footer, StoryRef::Part(id)).unwrap().0;
    assert!(foot_top < 792.0 - 72.0, "the footer is taller than the margin: {foot_top}");
    for (i, p) in l.pages.iter().enumerate() {
        let (_, body_bottom) = extent(&p.items, StoryRef::Body).unwrap();
        let (top, _) = extent(&p.footer, StoryRef::Part(id)).unwrap();
        assert!(body_bottom <= top + 0.01, "page {i}: body ends at {body_bottom}, footer starts at {top}");
        assert!(p.body.bottom() <= top + 0.01, "page {i}: {:?}", p.body);
    }
    // Every body paragraph is still there, once.
    let placed: usize = l.pages.iter().flat_map(|p| &p.items).filter(|it| matches!(it, Placed::Lines { story: StoryRef::Body, l0: 0, .. })).count();
    assert_eq!(placed, d.body.len());
    // A one-line footer fits in the margin: the body keeps its full height.
    d.parts.insert(id, wordcraft_doc::Part { kind: PartKind::Footer, blocks: paras("Footer", 1), body: Default::default() });
    let l = lay(&d);
    assert!((l.pages[0].body.bottom() - (792.0 - 72.0)).abs() < 0.01, "{:?}", l.pages[0].body);
}

/// With a different first page, the first page's leading hangs by its own footer: into the
/// bottom margin below a short one when the other pages' is tall.
#[test]
fn line_spacing_leading_hangs_by_the_first_pages_own_footer() {
    use wordcraft_doc::props::LineSpacing;
    let doc = |shift: usize, first: usize, default: Option<usize>| {
        let mut d = Document::from_text(&"Body line\n".repeat(40));
        let end = Pos::body(d.body.len() - 1, 0);
        d.format_paragraphs(&Pos::body(0, 0), &end, &|p| {
            p.line_spacing = Some(LineSpacing::Multiple(2.0));
            p.space_after = Some(0.0);
        })
        .unwrap();
        d.format_paragraphs(&Pos::body(0, 0), &Pos::body(0, 0), &|p| p.space_before = Some(shift as f32)).unwrap();
        let id = d.add_part(PartKind::Footer, paras("First footer line", first));
        d.last_section.title_page = true;
        d.last_section.footers.first = Some(id);
        let other = default.map(|n| d.add_part(PartKind::Footer, paras("Footer line", n)));
        d.last_section.footers.default = other;
        d
    };
    let on_page_one = |d: &Document| lay(d).pages[0].items.iter().filter(|it| matches!(it, Placed::Lines { story: StoryRef::Body, .. })).count();
    for shift in 0..30 {
        assert_eq!(on_page_one(&doc(shift, 1, Some(8))), on_page_one(&doc(shift, 1, None)), "shift {shift}");
    }
}

/// Without a footer the leading of multiple spacing hangs into the bottom margin, but not past
/// the page edge: with a margin smaller than the leading, the last line's box stays on the page.
#[test]
fn line_spacing_leading_does_not_hang_past_the_page_edge() {
    use wordcraft_doc::props::LineSpacing;
    for shift in (0..90).step_by(3) {
        let mut d = Document::from_text(&"Body line\n".repeat(20));
        let end = Pos::body(d.body.len() - 1, 0);
        d.format_paragraphs(&Pos::body(0, 0), &end, &|p| {
            p.line_spacing = Some(LineSpacing::Multiple(6.0));
            p.space_after = Some(0.0);
        })
        .unwrap();
        d.format_paragraphs(&Pos::body(0, 0), &Pos::body(0, 0), &|p| p.space_before = Some(shift as f32)).unwrap();
        d.last_section.margin_bottom = 4.0;
        let l = lay(&d);
        for (i, p) in l.pages.iter().enumerate() {
            let (_, body_bottom) = extent(&p.items, StoryRef::Body).unwrap();
            assert!(body_bottom <= p.h + 0.01, "shift {shift}, page {i}: body ends at {body_bottom}, past the page edge at {}", p.h);
        }
    }
}

/// Keep with next looks ahead with the room the next paragraph's leading really has: past the
/// top of a tall footer that pushed the body up, as the line loop lets it (#8345), so a heading
/// and its double-spaced next paragraph stay together wherever the page breaks.
#[test]
fn keep_with_next_counts_the_leading_past_a_tall_footer() {
    use wordcraft_doc::props::LineSpacing;
    let page_of = |l: &DocLayout, block: usize| {
        l.pages
            .iter()
            .position(|p| p.items.iter().any(|it| matches!(it, Placed::Lines { story: StoryRef::Body, path, .. } if *path == Path::top(block))))
    };
    for shift in 300..520 {
        let mut d = Document::from_text("Filler\nHeading\nText");
        d.format_paragraphs(&Pos::body(0, 0), &Pos::body(2, 0), &|p| {
            p.space_before = Some(0.0);
            p.space_after = Some(0.0);
        })
        .unwrap();
        d.format_paragraphs(&Pos::body(0, 0), &Pos::body(0, 0), &|p| p.space_before = Some(shift as f32)).unwrap();
        d.format_paragraphs(&Pos::body(1, 0), &Pos::body(1, 0), &|p| p.keep_next = Some(true)).unwrap();
        d.format_paragraphs(&Pos::body(2, 0), &Pos::body(2, 0), &|p| p.line_spacing = Some(LineSpacing::Multiple(2.0))).unwrap();
        let id = d.add_part(PartKind::Footer, paras("Footer line", 8));
        d.last_section.footers.default = Some(id);
        let l = lay(&d);
        assert_eq!(page_of(&l, 1), page_of(&l, 2), "shift {shift}: the heading is left alone");
    }
}

/// Keep with next looks ahead as the line loop places: a next paragraph's line with a footnote
/// doesn't hang its leading into the bottom margin. Checked where the line fits only by hanging
/// (without the note): with the note it moves on, so the heading has to go along. (The note's own
/// room isn't looked ahead for.)
#[test]
fn keep_with_next_counts_the_leading_of_a_line_with_a_footnote() {
    use wordcraft_doc::props::LineSpacing;
    let doc = |shift: usize, note: bool| {
        let mut d = Document::from_text("Filler\nHeading\nText");
        d.format_paragraphs(&Pos::body(0, 0), &Pos::body(2, 0), &|p| {
            p.space_before = Some(0.0);
            p.space_after = Some(0.0);
        })
        .unwrap();
        d.format_paragraphs(&Pos::body(0, 0), &Pos::body(0, 0), &|p| p.space_before = Some(shift as f32)).unwrap();
        d.format_paragraphs(&Pos::body(1, 0), &Pos::body(1, 0), &|p| p.keep_next = Some(true)).unwrap();
        d.format_paragraphs(&Pos::body(2, 0), &Pos::body(2, 0), &|p| p.line_spacing = Some(LineSpacing::Multiple(2.0))).unwrap();
        if note {
            let id = d.add_part(PartKind::Footnote, paras("Note", 1));
            d.insert_object(&Pos::body(2, 4), InlineObject::NoteRef { kind: NoteKind::Footnote, id, custom: String::new() }, &Default::default())
                .unwrap();
        }
        lay(&d)
    };
    let text = |l: &DocLayout, block: usize| {
        l.pages.iter().enumerate().find_map(|(pi, p)| {
            p.items.iter().find_map(|it| match it {
                Placed::Lines { story: StoryRef::Body, path, para, l0, l1, y, .. } if *path == Path::top(block) => {
                    Some((pi, item_bottom(*y, para, *l0, *l1)?))
                }
                _ => None,
            })
        })
    };
    let mut checked = 0;
    for shift in 520..640 {
        if !text(&doc(shift, false), 2).is_some_and(|(pg, bottom)| pg == 0 && bottom > 720.01) {
            continue;
        }
        checked += 1;
        let l = doc(shift, true);
        assert_eq!(text(&l, 1).map(|t| t.0), text(&l, 2).map(|t| t.0), "shift {shift}: the heading is left alone");
    }
    assert!(checked > 0);
}

/// Keep with next looks ahead as the line loop places: once the kept paragraph's footnote is on
/// the page, the next paragraph's leading can't hang into the bottom margin either. Checked where
/// that paragraph fits only by hanging (without the note): with the note in the heading, the
/// heading goes along with it (triple spacing: a hang longer than the note's room).
#[test]
fn keep_with_next_counts_no_hang_after_its_own_footnote() {
    use wordcraft_doc::props::LineSpacing;
    let doc = |shift: usize, note: bool| {
        let mut d = Document::from_text("Filler\nHeading\nText");
        d.format_paragraphs(&Pos::body(0, 0), &Pos::body(2, 0), &|p| {
            p.space_before = Some(0.0);
            p.space_after = Some(0.0);
        })
        .unwrap();
        d.format_paragraphs(&Pos::body(0, 0), &Pos::body(0, 0), &|p| p.space_before = Some(shift as f32)).unwrap();
        d.format_paragraphs(&Pos::body(1, 0), &Pos::body(1, 0), &|p| p.keep_next = Some(true)).unwrap();
        d.format_paragraphs(&Pos::body(2, 0), &Pos::body(2, 0), &|p| p.line_spacing = Some(LineSpacing::Multiple(3.0))).unwrap();
        if note {
            let id = d.add_part(PartKind::Footnote, paras("Note", 1));
            d.insert_object(&Pos::body(1, 7), InlineObject::NoteRef { kind: NoteKind::Footnote, id, custom: String::new() }, &Default::default())
                .unwrap();
        }
        lay(&d)
    };
    let page_of = |l: &DocLayout, block: usize| {
        l.pages
            .iter()
            .position(|p| p.items.iter().any(|it| matches!(it, Placed::Lines { story: StoryRef::Body, path, .. } if *path == Path::top(block))))
    };
    let bottom = |l: &DocLayout| {
        l.pages.first()?.items.iter().find_map(|it| match it {
            Placed::Lines { story: StoryRef::Body, path, para, l0, l1, y, .. } if *path == Path::top(2) => item_bottom(*y, para, *l0, *l1),
            _ => None,
        })
    };
    let mut checked = 0;
    for shift in 520..640 {
        if !bottom(&doc(shift, false)).is_some_and(|b| b > 720.01) {
            continue;
        }
        checked += 1;
        let l = doc(shift, true);
        assert_eq!(page_of(&l, 1), page_of(&l, 2), "shift {shift}: the heading is left alone");
    }
    assert!(checked > 0);
}

/// Keep with next counts the kept paragraph's space after: the next paragraph starts below it,
/// so a heading whose next paragraph's first two lines fit only without that space moves on
/// with it instead of staying alone (docxide-pdf's polish_procurement_statement).
#[test]
fn keep_with_next_counts_the_space_after_the_kept_paragraph() {
    let doc = |shift: usize| {
        let mut d = Document::from_text(&format!("Filler\nHeading\n{}", "Several words wrap onto more lines. ".repeat(20)));
        d.format_paragraphs(&Pos::body(0, 0), &Pos::body(2, 0), &|p| {
            p.space_before = Some(0.0);
            p.space_after = Some(0.0);
        })
        .unwrap();
        d.format_paragraphs(&Pos::body(0, 0), &Pos::body(0, 0), &|p| p.space_before = Some(shift as f32)).unwrap();
        d.format_paragraphs(&Pos::body(1, 0), &Pos::body(1, 0), &|p| {
            p.keep_next = Some(true);
            p.space_after = Some(20.0);
        })
        .unwrap();
        lay(&d)
    };
    let page_of = |l: &DocLayout, block: usize| {
        l.pages
            .iter()
            .position(|p| p.items.iter().any(|it| matches!(it, Placed::Lines { story: StoryRef::Body, path, .. } if *path == Path::top(block))))
    };
    for shift in 560..680 {
        let l = doc(shift);
        assert_eq!(page_of(&l, 1), page_of(&l, 2), "shift {shift}: the heading is left alone");
    }
}

/// Keep with next leaves out the next paragraph's space before where placing it does:
/// contextual spacing drops it after a paragraph of its style, so the heading stays wherever it
/// would with no space before at all.
#[test]
fn keep_with_next_leaves_out_a_space_before_contextual_spacing_drops() {
    let doc = |shift: usize, before: f32| {
        let mut d = Document::from_text(&format!("Filler\nHeading\n{}", "Several words wrap onto more lines. ".repeat(20)));
        d.format_paragraphs(&Pos::body(0, 0), &Pos::body(2, 0), &|p| {
            p.space_before = Some(0.0);
            p.space_after = Some(0.0);
        })
        .unwrap();
        d.format_paragraphs(&Pos::body(0, 0), &Pos::body(0, 0), &|p| p.space_before = Some(shift as f32)).unwrap();
        d.format_paragraphs(&Pos::body(1, 0), &Pos::body(1, 0), &|p| p.keep_next = Some(true)).unwrap();
        d.format_paragraphs(&Pos::body(2, 0), &Pos::body(2, 0), &|p| {
            p.contextual_spacing = Some(true);
            p.space_before = Some(before);
        })
        .unwrap();
        lay(&d)
    };
    let page_of = |l: &DocLayout, block: usize| {
        l.pages
            .iter()
            .position(|p| p.items.iter().any(|it| matches!(it, Placed::Lines { story: StoryRef::Body, path, .. } if *path == Path::top(block))))
    };
    for shift in 560..680 {
        assert_eq!(page_of(&doc(shift, 200.0), 1), page_of(&doc(shift, 0.0), 1), "shift {shift}");
    }
}

/// The same with a table after the kept paragraph: the table starts below its space after.
#[test]
fn keep_with_next_counts_the_space_after_before_a_table() {
    let doc = |shift: usize| {
        let mut d = Document::from_text("Filler\nHeading");
        d.format_paragraphs(&Pos::body(0, 0), &Pos::body(1, 0), &|p| {
            p.space_before = Some(0.0);
            p.space_after = Some(0.0);
        })
        .unwrap();
        d.format_paragraphs(&Pos::body(0, 0), &Pos::body(0, 0), &|p| p.space_before = Some(shift as f32)).unwrap();
        d.format_paragraphs(&Pos::body(1, 0), &Pos::body(1, 0), &|p| {
            p.keep_next = Some(true);
            p.space_after = Some(20.0);
        })
        .unwrap();
        d.insert_block(StoryRef::Body, &Path::top(2), Block::Table(wordcraft_doc::Table::new(3, 1, 300.0))).unwrap();
        lay(&d)
    };
    let page_of = |l: &DocLayout, block: u32| {
        l.pages
            .iter()
            .position(|p| p.items.iter().any(|it| matches!(it, Placed::Lines { story: StoryRef::Body, path, .. } if path.0.first() == Some(&block))))
    };
    for shift in 560..680 {
        let l = doc(shift);
        assert_eq!(page_of(&l, 1), page_of(&l, 2), "shift {shift}: the heading is left alone");
    }
}

/// Keep lines together measures a paragraph whose last line has a footnote as the line loop
/// places it: that line can't hang its leading into the bottom margin. Checked where the
/// paragraph fits only by hanging (without the note): with the note it moves on whole instead of
/// splitting. (The note's own room isn't counted here.)
#[test]
fn keep_lines_counts_the_leading_of_a_last_line_with_a_footnote() {
    use wordcraft_doc::props::LineSpacing;
    let doc = |shift: usize, note: bool| {
        let mut d = Document::from_text("Filler\nalpha bravo");
        d.format_paragraphs(&Pos::body(0, 0), &Pos::body(1, 0), &|p| {
            p.space_before = Some(0.0);
            p.space_after = Some(0.0);
        })
        .unwrap();
        d.format_paragraphs(&Pos::body(0, 0), &Pos::body(0, 0), &|p| p.space_before = Some(shift as f32)).unwrap();
        d.format_paragraphs(&Pos::body(1, 0), &Pos::body(1, 0), &|p| {
            p.keep_lines = Some(true);
            // (Widow control alone would move two lines whole.)
            p.widow_control = Some(false);
            p.line_spacing = Some(LineSpacing::Multiple(2.0));
            // One word a line.
            p.indent_right = Some(468.0 - 50.0);
        })
        .unwrap();
        if note {
            let id = d.add_part(PartKind::Footnote, paras("Note", 1));
            d.insert_object(&Pos::body(1, 11), InlineObject::NoteRef { kind: NoteKind::Footnote, id, custom: String::new() }, &Default::default())
                .unwrap();
        }
        lay(&d)
    };
    // The paragraph's pieces: (page, bottom).
    let pieces = |l: &DocLayout| -> Vec<(usize, f32)> {
        l.pages
            .iter()
            .enumerate()
            .flat_map(|(pi, p)| {
                p.items.iter().filter_map(move |it| match it {
                    Placed::Lines { story: StoryRef::Body, path, para, l0, l1, y, .. } if *path == Path::top(1) => {
                        Some((pi, item_bottom(*y, para, *l0, *l1)?))
                    }
                    _ => None,
                })
            })
            .collect()
    };
    let mut checked = 0;
    for shift in 560..680 {
        if !matches!(pieces(&doc(shift, false))[..], [(0, bottom)] if bottom > 720.01) {
            continue;
        }
        checked += 1;
        let l = doc(shift, true);
        assert_eq!(pieces(&l).len(), 1, "shift {shift}: kept lines split");
    }
    assert!(checked > 0);
}

#[test]
fn a_linked_tall_header_pushes_the_next_sections_body_down() {
    crate::test_fonts();
    // #454: section 2 has no header of its own and shows section 1's (link to previous).
    let mut d = Document::from_text("First section\nSecond section");
    let id = d.add_part(PartKind::Header, paras("Header line", 8));
    let first = SectionProps { headers: wordcraft_doc::section::HeaderSet { default: Some(id), ..Default::default() }, ..d.last_section.clone() };
    d.para_mut(StoryRef::Body, &Path::top(0)).unwrap().section = Some(Box::new(first));
    let l = lay(&d);
    assert_eq!(l.pages.len(), 2);
    for (i, p) in l.pages.iter().enumerate() {
        assert_eq!(p.header_story, Some(id), "page {i}");
        let (_, header_bottom) = extent(&p.header, StoryRef::Part(id)).unwrap();
        assert!(header_bottom > 72.0, "the header reaches past the top margin");
        let (body_top, _) = extent(&p.items, StoryRef::Body).unwrap();
        assert!(body_top >= header_bottom - 0.01, "page {i}: body at {body_top}, header ends at {header_bottom}");
    }
    assert_eq!(l.pages[0].body.y, l.pages[1].body.y, "same header, same body top");
}

#[test]
fn long_endnotes_continue_on_new_pages() {
    crate::test_fonts();
    // #456: an 80-paragraph endnote after a one-line body.
    let mut d = Document::from_text("Body");
    let id = d.add_part(PartKind::Endnote, paras("Endnote paragraph", 80));
    d.insert_object(&Pos::body(0, 4), InlineObject::NoteRef { kind: NoteKind::Endnote, id, custom: String::new() }, &Default::default()).unwrap();
    let l = lay(&d);
    assert!(l.pages.len() >= 2, "{} pages", l.pages.len());
    let mut seen = Vec::new();
    for (i, p) in l.pages.iter().enumerate() {
        if let Some((top, bottom)) = extent(&p.items, StoryRef::Part(id)) {
            assert!(top >= p.body.y - 0.01 && bottom <= p.body.bottom() + 0.01, "page {i}: note at {top}..{bottom}, body {:?}", p.body);
        }
        for it in &p.items {
            if let Placed::Lines { story: StoryRef::Part(s), path, l0: 0, .. } = it
                && *s == id
            {
                seen.push(path.0.clone());
            }
        }
    }
    assert_eq!(seen, (0..80u32).map(|i| vec![i]).collect::<Vec<_>>(), "every paragraph once, in order");
    // The caret reaches the last paragraph, on a page.
    let c = l.caret(&Pos { story: StoryRef::Part(id), path: Path::top(79), off: 0 }).unwrap();
    assert!(c.top < 792.0 - 72.0, "{c:?}");
}

#[test]
fn caret_in_a_continued_footnote_is_found_on_its_page() {
    crate::test_fonts();
    // #457: one long footnote paragraph split over pages 1 and 2.
    let mut d = Document::from_text(&"Body text line.\n".repeat(16));
    let id = d.add_part(
        PartKind::Footnote,
        vec![para_block(Paragraph::with_text(&"A long footnote that runs on and on. ".repeat(100), Default::default()))],
    );
    d.insert_object(&Pos::body(4, 4), InlineObject::NoteRef { kind: NoteKind::Footnote, id, custom: String::new() }, &Default::default()).unwrap();
    let l = lay(&d);
    // The first line of the piece on page 2.
    let (para, k) = l.pages[1]
        .items
        .iter()
        .find_map(|it| match it {
            Placed::Lines { story: StoryRef::Part(s), para, l0, .. } if *s == id && *l0 > 0 => Some((para.clone(), *l0)),
            _ => None,
        })
        .expect("the note continues on page 2");
    let at = |off: usize| Pos { story: StoryRef::Part(id), path: Path::top(0), off };
    let cont = at(para.lines[k + 1].start);
    for hint in [0, 1] {
        assert_eq!(l.caret_on(&at(0), hint).map(|c| c.page), Some(0), "start, hint {hint}");
        let c = l.caret_on(&cont, hint).unwrap_or_else(|| panic!("no caret with hint {hint}"));
        assert_eq!(c.page, 1, "hint {hint}");
        // Up goes to the line above, not to the note's start.
        let (up, _) = l.vertical(&cont, None, -1, hint).unwrap();
        assert_eq!(para.line_of(up.off), k, "hint {hint}: {up:?}");
    }
}

/// A letter per section, each restarting its page numbers, with "Page X of Y" in its footer
/// where Y is a `PAGEREF` to a bookmark at the letter's end (how mail-merged letters count their
/// own pages). The footer shows each letter's last page, not the file's stale result.
#[test]
fn page_references_in_footers_show_their_bookmarks_page() {
    crate::test_fonts();
    let field =
        |instr: &str| InlineObject::Field { instr: instr.into(), result: "9".into(), locked: false, dirty: false, code: false, form: String::new() };
    let footer = |d: &mut Document, mark: &str| {
        let mut p = Paragraph::with_text("Page  of ", Default::default());
        p.insert_object(5, field("PAGE"), &Default::default()).unwrap();
        let n = p.len();
        p.insert_object(n, field(&format!("PAGEREF {mark} \\* Arabic \\* MERGEFORMAT")), &Default::default()).unwrap();
        d.add_part(PartKind::Footer, vec![para_block(p)])
    };
    let mut d = Document::from_text("Letter A 1\nLetter A 2\nLetter A 3\nLetter B 1\nLetter B 2");
    let (fa, fb) = (footer(&mut d, "End_A"), footer(&mut d, "End_B"));
    for i in [1, 2, 4] {
        d.para_mut(StoryRef::Body, &Path::top(i)).unwrap().props.page_break_before = Some(true);
    }
    for (i, mark) in [(2, "End_A"), (4, "End_B")] {
        let p = d.para_mut(StoryRef::Body, &Path::top(i)).unwrap();
        let n = p.len();
        p.insert_object(n, InlineObject::BookmarkStart { name: mark.into() }, &Default::default()).unwrap();
    }
    let restart = |id| SectionProps {
        page_num_start: Some(1),
        footers: wordcraft_doc::section::HeaderSet { default: Some(id), ..Default::default() },
        ..d.last_section.clone()
    };
    let (a, b) = (restart(fa), restart(fb));
    d.para_mut(StoryRef::Body, &Path::top(2)).unwrap().section = Some(Box::new(a));
    d.last_section = b;
    let shown = |l: &DocLayout| -> Vec<String> {
        l.pages
            .iter()
            .map(|p| {
                p.footer
                    .iter()
                    .flat_map(|it| if let Placed::Lines { para, .. } = it { para.shown.iter().map(|s| s.1.clone()).collect() } else { vec![] })
                    .collect::<Vec<_>>()
                    .join("/")
            })
            .collect()
    };
    let mut cache = LayoutCache::new();
    let l = layout(&d, &mut cache, &LayoutOptions::default());
    assert_eq!(shown(&l), ["1/3", "2/3", "3/3", "1/2", "2/2"]);
    // The bookmark moves to the letter's first page: only the reference changes, and the
    // footers laid out before (same page, same totals) aren't reused.
    let last = d.para_mut(StoryRef::Body, &Path::top(4)).unwrap();
    let n = last.len();
    last.delete(n - '\u{FFFC}'.len_utf8(), n).unwrap();
    let first = d.para_mut(StoryRef::Body, &Path::top(3)).unwrap();
    let n = first.len();
    first.insert_object(n, InlineObject::BookmarkStart { name: "End_B".into() }, &Default::default()).unwrap();
    assert_eq!(shown(&layout(&d, &mut cache, &LayoutOptions::default())), ["1/3", "2/3", "3/3", "1/1", "2/1"]);
    // In the body, a page reference keeps its result until fields are updated.
    let mut body = Document::from_text("Intro\nSee page ");
    let p = body.para_mut(StoryRef::Body, &Path::top(0)).unwrap();
    p.insert_object(0, InlineObject::BookmarkStart { name: "Intro".into() }, &Default::default()).unwrap();
    let p = body.para_mut(StoryRef::Body, &Path::top(1)).unwrap();
    let n = p.len();
    p.insert_object(n, field("PAGEREF Intro"), &Default::default()).unwrap();
    // The footer's reference to the same bookmark is resolved.
    let mut fp = Paragraph::new();
    fp.insert_object(0, field("PAGEREF Intro"), &Default::default()).unwrap();
    let id = body.add_part(PartKind::Footer, vec![para_block(fp)]);
    body.last_section.footers.default = Some(id);
    let l = lay(&body);
    assert_eq!(footer_shown(&l), ["1"]);
    let texts: Vec<String> = l.pages[0]
        .items
        .iter()
        .flat_map(|it| if let Placed::Lines { para, .. } = it { para.shown.iter().map(|s| s.1.clone()).collect() } else { vec![] })
        .collect();
    assert_eq!(texts, ["9"]);
}

/// Output (PDF, print, page images) shows each body `PAGEREF` its bookmark's page, counted from
/// the section's restart, as Word fills them in when it prints or exports; the editor keeps the
/// stored result until fields are updated, and a locked reference keeps it in output too.
/// Measured in Word for Microsoft 365: references stored as "9" to a heading on the third page
/// print and export as 3, or 2 when the second page starts a section numbered from 1; a locked
/// one stays 9, in the body and in a footer.
#[test]
fn page_references_in_the_body_show_their_bookmarks_page_in_output() {
    let field = |instr: &str, locked: bool| InlineObject::Field {
        instr: instr.into(),
        result: "9".into(),
        locked,
        dirty: false,
        code: false,
        form: String::new(),
    };
    let mut d = Document::from_text("See page \nLocked \nBlank\nHeading");
    for (i, instr, locked) in [(0, "PAGEREF _Toc1 \\h", false), (1, "PAGEREF _Toc1", true)] {
        let p = d.para_mut(StoryRef::Body, &Path::top(i)).unwrap();
        let n = p.len();
        p.insert_object(n, field(instr, locked), &Default::default()).unwrap();
    }
    for i in [2, 3] {
        d.para_mut(StoryRef::Body, &Path::top(i)).unwrap().props.page_break_before = Some(true);
    }
    let heading = d.para_mut(StoryRef::Body, &Path::top(3)).unwrap();
    heading.insert_object(0, InlineObject::BookmarkStart { name: "_Toc1".into() }, &Default::default()).unwrap();
    let refs = |l: &DocLayout| -> Vec<String> {
        l.pages[0]
            .items
            .iter()
            .flat_map(|it| if let Placed::Lines { para, .. } = it { para.shown.iter().map(|s| s.1.clone()).collect() } else { vec![] })
            .collect()
    };
    let output = LayoutOptions { output_page_refs: true, ..Default::default() };
    // Only an unlocked reference calls for the extra pass: a locked one keeps its result.
    assert!(crate::headers::flow_refers_to_pages(&d));
    let mut all_locked = d.clone();
    if let Some(InlineObject::Field { locked, .. }) = all_locked.para_mut(StoryRef::Body, &Path::top(0)).unwrap().objects.last_mut() {
        *locked = true;
    }
    assert!(!crate::headers::flow_refers_to_pages(&all_locked));
    let l = lay(&d);
    assert_eq!(l.pages.len(), 3);
    assert_eq!(refs(&l), ["9", "9"]);
    assert_eq!(refs(&layout(&d, &mut LayoutCache::new(), &output)), ["3", "9"]);
    // The second page starts a section that numbers its pages from 1.
    let first = d.last_section.clone();
    d.para_mut(StoryRef::Body, &Path::top(1)).unwrap().section = Some(Box::new(first));
    d.last_section.page_num_start = Some(1);
    let l = layout(&d, &mut LayoutCache::new(), &output);
    assert_eq!(l.pages.iter().map(|p| p.number).collect::<Vec<_>>(), [1, 1, 2]);
    assert_eq!(refs(&l), ["2", "9"]);
    assert_eq!(refs(&lay(&d)), ["9", "9"]);
    // A footer's references: the unlocked one shows the page, the locked one keeps its result.
    let mut fp = Paragraph::new();
    fp.insert_object(0, field("PAGEREF _Toc1", false), &Default::default()).unwrap();
    fp.insert_object(fp.len(), field("PAGEREF _Toc1", true), &Default::default()).unwrap();
    d.last_section.footers.default = Some(d.add_part(PartKind::Footer, vec![para_block(fp)]));
    assert_eq!(footer_shown(&lay(&d)).last().map(String::as_str), Some("2/9"));
}

/// Printed or exported, a reference to a bookmark the document doesn't have shows Word's error,
/// whether or not the document has other bookmarks (measured in Word for Windows: "Error!
/// Bookmark not defined."); the editor keeps the stored result, and so does a reference that
/// shows "above" or "below" (`\p`).
#[test]
fn a_page_reference_to_a_missing_bookmark_shows_words_error_in_output() {
    let field =
        |instr: &str| InlineObject::Field { instr: instr.into(), result: "9".into(), locked: false, dirty: false, code: false, form: String::new() };
    let output = LayoutOptions { output_page_refs: true, ..Default::default() };
    for other_mark in [false, true] {
        let mut d = Document::from_text("See \nAbove \nTarget");
        for (i, instr) in [(0, "PAGEREF NoSuchMark \\h"), (1, "PAGEREF NoSuchMark \\p")] {
            let p = d.para_mut(StoryRef::Body, &Path::top(i)).unwrap();
            let n = p.len();
            p.insert_object(n, field(instr), &Default::default()).unwrap();
        }
        if other_mark {
            let p = d.para_mut(StoryRef::Body, &Path::top(2)).unwrap();
            p.insert_object(0, InlineObject::BookmarkStart { name: "Elsewhere".into() }, &Default::default()).unwrap();
        }
        let shown = |l: &DocLayout| -> Vec<String> {
            l.pages[0]
                .items
                .iter()
                .flat_map(|it| if let Placed::Lines { para, .. } = it { para.shown.iter().map(|s| s.1.clone()).collect() } else { vec![] })
                .collect()
        };
        assert_eq!(shown(&layout(&d, &mut LayoutCache::new(), &output)), [crate::fields::BOOKMARK_NOT_DEFINED, "9"], "other bookmark: {other_mark}");
        assert_eq!(shown(&lay(&d)), ["9", "9"], "the editor, other bookmark: {other_mark}");
        // One cache for the editor's layout and then output's: output doesn't reuse the
        // editor's paragraphs, and the editor doesn't reuse output's after it.
        let mut cache = LayoutCache::new();
        let editor = LayoutOptions::default();
        assert_eq!(shown(&layout(&d, &mut cache, &editor)), ["9", "9"]);
        assert_eq!(
            shown(&layout(&d, &mut cache, &output)),
            [crate::fields::BOOKMARK_NOT_DEFINED, "9"],
            "a shared cache, other bookmark: {other_mark}"
        );
        assert_eq!(shown(&layout(&d, &mut cache, &editor)), ["9", "9"], "the editor after output, other bookmark: {other_mark}");
    }
}

/// Printed or exported, a reference to a bookmark in a text box shows the page of the box's
/// anchor (measured in Word for Windows), not "Error! Bookmark not defined.".
#[test]
fn a_page_reference_to_a_bookmark_in_a_text_box_shows_its_anchors_page_in_output() {
    use wordcraft_doc::para::{Float, ShapeKind, Wrap};
    let mut d = Document::from_text("See \nSecond");
    d.para_mut(StoryRef::Body, &Path::top(1)).unwrap().props.page_break_before = Some(true);
    let mut inner = Paragraph::with_text("Caption", Default::default());
    inner.insert_object(0, InlineObject::BookmarkStart { name: "Boxed".into() }, &Default::default()).unwrap();
    let story = d.add_part(PartKind::TextBox, vec![para_block(inner)]);
    let shape = InlineObject::Shape {
        kind: ShapeKind::TextBox,
        w: 100.0,
        h: 40.0,
        fill: None,
        stroke: None,
        stroke_width: 0.0,
        float: Float { wrap: Wrap::Inline, ..Default::default() },
        story: Some(story),
        freeform: None,
        effects: Default::default(),
        extra: Default::default(),
    };
    d.para_mut(StoryRef::Body, &Path::top(1)).unwrap().insert_object(0, shape, &Default::default()).unwrap();
    let field =
        InlineObject::Field { instr: "PAGEREF Boxed \\h".into(), result: "9".into(), locked: false, dirty: false, code: false, form: String::new() };
    let p = d.para_mut(StoryRef::Body, &Path::top(0)).unwrap();
    let n = p.len();
    p.insert_object(n, field, &Default::default()).unwrap();
    let output = layout(&d, &mut LayoutCache::new(), &LayoutOptions { output_page_refs: true, ..Default::default() });
    let shown: Vec<String> = output.pages[0]
        .items
        .iter()
        .flat_map(|it| match it {
            Placed::Lines { story: StoryRef::Body, para, .. } => para.shown.iter().map(|s| s.1.clone()).collect(),
            _ => vec![],
        })
        .collect();
    assert_eq!(shown, ["2"]);
}

/// The field results shown on page `page` by the lines of `story`.
fn shown_in(l: &DocLayout, page: usize, story: StoryRef) -> Vec<String> {
    l.pages[page]
        .items
        .iter()
        .flat_map(|it| match it {
            Placed::Lines { story: s, para, .. } if *s == story => para.shown.iter().map(|s| s.1.clone()).collect(),
            _ => vec![],
        })
        .collect()
}

/// A page reference field showing `result` until it is updated.
fn pageref(instr: &str, result: &str) -> InlineObject {
    InlineObject::Field { instr: instr.into(), result: result.into(), locked: false, dirty: false, code: false, form: String::new() }
}

/// Three pages, a bookmark "Body" on the third; a text box on the first page and a footnote on
/// the second refer to it, the footnote also to a bookmark that doesn't exist, and holds the
/// bookmark "InNote"; the header holds the bookmark "InHeader". With `body_refs` the first
/// paragraph refers to "InNote" and "InHeader" too. Returns the document and the box's and the
/// note's stories.
fn refs_outside_the_body(body_refs: bool) -> (Document, StoryRef, StoryRef) {
    use wordcraft_doc::para::{Float, ShapeKind, Wrap};
    let mut d = Document::from_text("Intro \nSecond\nTarget");
    for i in [1, 2] {
        d.para_mut(StoryRef::Body, &Path::top(i)).unwrap().props.page_break_before = Some(true);
    }
    d.para_mut(StoryRef::Body, &Path::top(2))
        .unwrap()
        .insert_object(0, InlineObject::BookmarkStart { name: "Body".into() }, &Default::default())
        .unwrap();
    let mut boxed = Paragraph::with_text("Box ", Default::default());
    boxed.insert_object(boxed.len(), pageref("PAGEREF Body \\h", "9"), &Default::default()).unwrap();
    let box_story = d.add_part(PartKind::TextBox, vec![para_block(boxed)]);
    let shape = InlineObject::Shape {
        kind: ShapeKind::TextBox,
        w: 100.0,
        h: 40.0,
        fill: None,
        stroke: None,
        stroke_width: 0.0,
        float: Float { wrap: Wrap::Inline, ..Default::default() },
        story: Some(box_story),
        freeform: None,
        effects: Default::default(),
        extra: Default::default(),
    };
    d.para_mut(StoryRef::Body, &Path::top(0)).unwrap().insert_object(0, shape, &Default::default()).unwrap();
    let mut note = Paragraph::with_text("Note ", Default::default());
    note.insert_object(0, InlineObject::BookmarkStart { name: "InNote".into() }, &Default::default()).unwrap();
    for f in [pageref("PAGEREF Body \\h", "9"), pageref("PAGEREF Gone \\h", "9")] {
        note.insert_object(note.len(), f, &Default::default()).unwrap();
    }
    let note_id = d.add_part(PartKind::Footnote, vec![para_block(note)]);
    d.insert_object(&Pos::body(1, 6), InlineObject::NoteRef { kind: NoteKind::Footnote, id: note_id, custom: String::new() }, &Default::default())
        .unwrap();
    let mut hp = Paragraph::with_text("Header", Default::default());
    hp.insert_object(0, InlineObject::BookmarkStart { name: "InHeader".into() }, &Default::default()).unwrap();
    d.last_section.headers.default = Some(d.add_part(PartKind::Header, vec![para_block(hp)]));
    if body_refs {
        let p = d.para_mut(StoryRef::Body, &Path::top(0)).unwrap();
        for f in [pageref("PAGEREF InNote \\h", "9"), pageref("PAGEREF InHeader \\h", "9")] {
            p.insert_object(p.len(), f, &Default::default()).unwrap();
        }
    }
    (d, StoryRef::Part(box_story), StoryRef::Part(note_id))
}

/// Printed or exported, page references in text boxes and notes show their bookmarks' pages too,
/// also when the body has none (the extra pass is for them as well); a bookmark in a note is on
/// the page that shows the note; a reference to a bookmark that exists where pages aren't found
/// (a header) keeps its result, and only one to a bookmark nowhere in the document shows Word's
/// error. The editor keeps every stored result.
#[test]
fn page_references_outside_the_body_show_pages_in_output() {
    let output = LayoutOptions { output_page_refs: true, ..Default::default() };
    for body_refs in [false, true] {
        let (d, boxed, note) = refs_outside_the_body(body_refs);
        assert!(crate::headers::flow_refers_to_pages(&d));
        let l = layout(&d, &mut LayoutCache::new(), &output);
        assert_eq!(l.pages.len(), 3);
        assert_eq!(shown_in(&l, 0, boxed), ["3"], "the text box, body refs: {body_refs}");
        assert_eq!(shown_in(&l, 1, note), ["3", crate::fields::BOOKMARK_NOT_DEFINED], "the footnote, body refs: {body_refs}");
        let body: Vec<String> = if body_refs { vec!["2".into(), "9".into()] } else { vec![] };
        assert_eq!(shown_in(&l, 0, StoryRef::Body), body, "body refs: {body_refs}");
        let editor = lay(&d);
        assert_eq!(shown_in(&editor, 0, boxed), ["9"]);
        assert_eq!(shown_in(&editor, 1, note), ["9", "9"]);
    }
}

/// Output shows a reference to a missing bookmark in the text it is given for the interface
/// language (Word prints its error in its own), English without one.
#[test]
fn a_missing_bookmarks_error_is_in_the_interface_language() {
    let (d, _, note) = refs_outside_the_body(false);
    let french: Arc<str> = "Erreur ! Signet non défini.".into();
    let l =
        layout(&d, &mut LayoutCache::new(), &LayoutOptions { output_page_refs: true, bookmark_error: Some(french.clone()), ..Default::default() });
    assert_eq!(shown_in(&l, 1, note), ["3", &*french]);
}

/// The first pass of output, before any bookmark's page is known, shows the stored results (the
/// closest guess: a table of contents isn't stretched by errors), not Word's error.
#[test]
fn outputs_first_pass_shows_stored_page_references() {
    let mut d = Document::from_text("See ");
    let p = d.para_mut(StoryRef::Body, &Path::top(0)).unwrap();
    p.insert_object(p.len(), pageref("PAGEREF Gone \\h", "9"), &Default::default()).unwrap();
    let output = LayoutOptions { output_page_refs: true, ..Default::default() };
    let totals = crate::cache::Totals::first_guess(d.sections().len());
    let first = crate::pass::layout_pass(
        &d,
        &mut LayoutCache::new(),
        &output,
        (&std::collections::HashMap::new(), None, &Default::default()),
        &totals,
        true,
        (&crate::floats::EarlyFloats::new(), true),
    );
    let crate::ctx::Pass::Done(l) = first else { panic!("one page needs no other pass") };
    assert_eq!(shown_in(&l, 0, StoryRef::Body), ["9"]);
    assert_eq!(shown_in(&layout(&d, &mut LayoutCache::new(), &output), 0, StoryRef::Body), [crate::fields::BOOKMARK_NOT_DEFINED]);
}

/// Output's page references can change the page count after the totals settled (here many
/// references to a missing bookmark grow from their stored "9" to Word's error, adding pages):
/// the body's `NUMPAGES` still shows the pages the document ends with.
#[test]
fn output_page_references_that_change_the_page_count_leave_totals_right() {
    const REFS: usize = 300;
    let mut d = Document::from_text(&" ".repeat(REFS));
    let p = d.para_mut(StoryRef::Body, &Path::top(0)).unwrap();
    for off in (1..=REFS).rev() {
        p.insert_object(off, pageref("PAGEREF Gone \\h", "9"), &Default::default()).unwrap();
    }
    p.insert_object(0, pageref("NUMPAGES", "9"), &Default::default()).unwrap();
    let stored = lay(&d).pages.len();
    let l = layout(&d, &mut LayoutCache::new(), &LayoutOptions { output_page_refs: true, ..Default::default() });
    assert!(l.pages.len() > stored, "{} pages, {stored} with the stored results", l.pages.len());
    assert_eq!(shown_in(&l, 0, StoryRef::Body).first(), Some(&l.pages.len().to_string()));
}

/// The fields' text in each page's footer, joined with "/".
fn footer_shown(l: &DocLayout) -> Vec<String> {
    l.pages
        .iter()
        .map(|p| {
            p.footer
                .iter()
                .flat_map(|it| if let Placed::Lines { para, .. } = it { para.shown.iter().map(|s| s.1.clone()).collect() } else { vec![] })
                .collect::<Vec<_>>()
                .join("/")
        })
        .collect()
}

/// A footer of `PAGEREF` fields to `marks` (stored result "9"), set on the last section.
fn page_ref_footer(d: &mut Document, marks: &[&str]) -> u32 {
    let mut p = Paragraph::new();
    for mark in marks {
        let n = p.len();
        let field = InlineObject::Field {
            instr: format!("PAGEREF {mark}"),
            result: "9".into(),
            locked: false,
            dirty: false,
            code: false,
            form: String::new(),
        };
        p.insert_object(n, field, &Default::default()).unwrap();
    }
    let id = d.add_part(PartKind::Footer, vec![para_block(p)]);
    d.last_section.footers.default = Some(id);
    id
}

fn mark(d: &mut Document, path: &Path, off: usize, name: &str) {
    d.para_mut(StoryRef::Body, path).unwrap().insert_object(off, InlineObject::BookmarkStart { name: name.into() }, &Default::default()).unwrap();
}

/// Bookmarks in the second half of a paragraph split over two pages, in a table cell and in a
/// section numbered in roman numerals are found on the page and in the format they land in.
#[test]
fn page_references_find_bookmarks_in_split_paragraphs_tables_and_roman_sections() {
    crate::test_fonts();
    // One long paragraph over two pages, marked at its start and its end.
    let mut d = Document::from_text(&"Long paragraph text running on. ".repeat(160));
    let n = d.para(StoryRef::Body, &Path::top(0)).unwrap().len();
    mark(&mut d, &Path::top(0), n, "End");
    mark(&mut d, &Path::top(0), 0, "Start");
    page_ref_footer(&mut d, &["Start", "End"]);
    let l = lay(&d);
    assert_eq!(l.pages.len(), 2, "the paragraph runs over two pages");
    assert_eq!(footer_shown(&l), ["1/2", "1/2"]);

    // A table cell on the second page.
    let mut d = Document::from_text("First\nSecond");
    d.para_mut(StoryRef::Body, &Path::top(1)).unwrap().props.page_break_before = Some(true);
    d.insert_block(StoryRef::Body, &Path::top(2), Block::Table(wordcraft_doc::Table::new(1, 1, 300.0))).unwrap();
    let cell = Path(vec![2, 0, 0, 0]);
    d.para_mut(StoryRef::Body, &cell).unwrap().insert_text(0, "In a cell", &Default::default()).unwrap();
    mark(&mut d, &cell, 0, "Cell");
    page_ref_footer(&mut d, &["Cell"]);
    assert_eq!(footer_shown(&lay(&d)), ["2", "2"]);

    // The second section numbers its pages in lower-case roman numerals.
    let mut d = Document::from_text("Arabic\nRoman 1\nRoman 2");
    d.para_mut(StoryRef::Body, &Path::top(2)).unwrap().props.page_break_before = Some(true);
    let n = d.para(StoryRef::Body, &Path::top(2)).unwrap().len();
    mark(&mut d, &Path::top(2), n, "End");
    let first = d.last_section.clone();
    d.para_mut(StoryRef::Body, &Path::top(0)).unwrap().section = Some(Box::new(first));
    d.last_section.page_num_start = Some(1);
    d.last_section.page_num_format = wordcraft_doc::section::NumFormat::LowerRoman;
    page_ref_footer(&mut d, &["End"]);
    assert_eq!(footer_shown(&lay(&d)), ["", "ii", "ii"], "the first section has no footer of its own");

    // Two bookmarks of the same name: the first in the document counts.
    let mut d = Document::from_text("First\nSecond");
    d.para_mut(StoryRef::Body, &Path::top(1)).unwrap().props.page_break_before = Some(true);
    mark(&mut d, &Path::top(1), 0, "Twice");
    mark(&mut d, &Path::top(0), 0, "Twice");
    page_ref_footer(&mut d, &["Twice"]);
    assert_eq!(footer_shown(&lay(&d)), ["1", "1"]);
}

/// A text box in a footer resolves its page references; one in the body keeps its result.
#[test]
fn page_references_in_footer_text_boxes_are_resolved() {
    crate::test_fonts();
    use wordcraft_doc::para::{Float, ShapeKind, Wrap};
    let text_box = |d: &mut Document| {
        let mut p = Paragraph::new();
        let field =
            InlineObject::Field { instr: "PAGEREF End".into(), result: "9".into(), locked: false, dirty: false, code: false, form: String::new() };
        p.insert_object(0, field, &Default::default()).unwrap();
        let story = d.add_part(PartKind::TextBox, vec![para_block(p)]);
        InlineObject::Shape {
            kind: ShapeKind::TextBox,
            w: 100.0,
            h: 40.0,
            fill: None,
            stroke: None,
            stroke_width: 0.0,
            float: Float { wrap: Wrap::Inline, ..Default::default() },
            story: Some(story),
            freeform: None,
            effects: Default::default(),
            extra: Default::default(),
        }
    };
    let box_text = |l: &DocLayout, story: Option<u32>| -> Vec<String> {
        l.pages
            .iter()
            .flat_map(|p| p.items.iter().chain(&p.footer))
            .flat_map(|it| match it {
                Placed::Lines { story: StoryRef::Part(id), para, .. } if Some(*id) == story => para.shown.iter().map(|s| s.1.clone()).collect(),
                _ => vec![],
            })
            .collect()
    };
    let mut d = Document::from_text("First\nSecond");
    d.para_mut(StoryRef::Body, &Path::top(1)).unwrap().props.page_break_before = Some(true);
    let n = d.para(StoryRef::Body, &Path::top(1)).unwrap().len();
    mark(&mut d, &Path::top(1), n, "End");
    let in_footer = text_box(&mut d);
    let footer_box = in_footer.text_box();
    let mut fp = Paragraph::with_text("Footer ", Default::default());
    let n = fp.len();
    fp.insert_object(n, in_footer, &Default::default()).unwrap();
    let id = d.add_part(PartKind::Footer, vec![para_block(fp)]);
    d.last_section.footers.default = Some(id);
    let in_body = text_box(&mut d);
    let body_box = in_body.text_box();
    d.para_mut(StoryRef::Body, &Path::top(0)).unwrap().insert_object(0, in_body, &Default::default()).unwrap();
    let l = lay(&d);
    assert!(box_text(&l, footer_box).iter().all(|t| t == "2") && !box_text(&l, footer_box).is_empty(), "{:?}", box_text(&l, footer_box));
    assert_eq!(box_text(&l, body_box), ["9"]);
}

#[test]
fn widow_control_moves_a_three_line_paragraph_whole() {
    crate::test_fonts();
    // A three-line paragraph with room for two at the bottom of a page can't leave a widow (two
    // and one) nor an orphan (one and two): Word moves it whole. A four-line one splits two and
    // two. Sweep the paragraph down the page a point at a time and check every split.
    // Shift the filler immediately before the probe, so the sweep tests partial-line room.
    let mut split4 = false;
    for (want, words) in [(3usize, 45usize), (4, 55)] {
        for (fill, shift) in (30usize..60).flat_map(|f| (0..15).step_by(2).map(move |s| (f, s))) {
            let filler = "Filler line.\n".repeat(fill);
            let mut d = Document::from_text(&format!("{filler}{}\nAfter.", "word ".repeat(words)));
            Arc::make_mut(&mut d.styles).default_chr.font = Some("Source Sans 3".into());
            d.format_paragraphs(&Pos::body(0, 0), &Pos::body(0, 0), &|p| p.space_before = Some(shift as f32)).unwrap();
            let l = lay(&d);
            let pieces: Vec<(usize, usize)> = l
                .pages
                .iter()
                .filter_map(|p| {
                    p.items.iter().find_map(|it| match it {
                        Placed::Lines { story: StoryRef::Body, path, para, l0, l1, .. } if *path == Path::top(fill) => {
                            Some((l1 - l0, para.lines.len()))
                        }
                        _ => None,
                    })
                })
                .collect();
            assert!(pieces.iter().all(|&(_, n)| n == want), "{words} words: {pieces:?}");
            assert!(pieces.iter().all(|&(c, _)| c >= 2), "shift {shift}, {want} lines split as {pieces:?}");
            split4 |= want == 4 && pieces.len() == 2;
        }
    }
    assert!(split4, "the sweep never took the paragraph across a page break");
}

#[test]
fn footer_border_limits_body() {
    crate::test_fonts();
    use wordcraft_doc::props::{Border, Borders, HeightRule};
    let mut d = Document::from_text(&"Body line\n".repeat(40));
    d.last_section.page_h = 400.0;
    d.last_section.margin_bottom = 36.0;
    d.last_section.footer = 16.0;
    let mut table = wordcraft_doc::Table::new(1, 1, d.last_section.text_width());
    table.rows[0].props.height = Some(160.0);
    table.rows[0].props.height_rule = HeightRule::Exact;
    table.props.borders = Some(Borders::all(Border::single(4.0)));
    let id = d.add_part(PartKind::Footer, vec![Arc::new(Block::Table(table))]);
    d.last_section.footers.default = Some(id);
    for page in &lay(&d).pages {
        let top = page
            .footer
            .iter()
            .filter_map(|item| match item {
                Placed::Rule { y0, y1, border, .. } if (y0 - y1).abs() < 0.01 => Some(y0 - border.width / 2.0),
                _ => None,
            })
            .fold(f32::MAX, f32::min);
        assert!(page.body.bottom() <= top + 0.01, "body {}, footer stroke {top}", page.body.bottom());
    }
}

/// A section numbering its pages in lower-case roman shows them so in its footer when the body
/// shows the page count (`NUMPAGES`): the footer laid out while paginating, before the section's
/// number format is known, isn't taken for the page's own footer.
#[test]
fn a_roman_page_number_in_the_footer_stays_roman_with_the_page_count_in_the_body() {
    crate::test_fonts();
    let field = |instr: &str| InlineObject::Field {
        instr: instr.into(),
        result: String::new(),
        locked: false,
        dirty: false,
        code: false,
        form: String::new(),
    };
    let mut d = Document::new();
    let mut fp = Paragraph::new();
    fp.insert_object(0, field("PAGE"), &Default::default()).unwrap();
    let id = d.add_part(PartKind::Footer, vec![para_block(fp)]);
    d.last_section.footers.default = Some(id);
    let mut np = Paragraph::with_text(" pages", Default::default());
    np.insert_object(0, field("NUMPAGES"), &Default::default()).unwrap();
    d.body = vec![para_block(np)];
    d.body.extend(paras(&"word ".repeat(40), 40));
    let mut end = Paragraph::with_text("end", Default::default());
    end.section = Some(Box::new(d.last_section.clone()));
    d.body.push(para_block(end));
    d.body.extend(paras(&"word ".repeat(40), 120));
    d.last_section.page_num_start = Some(1);
    d.last_section.page_num_format = wordcraft_doc::section::NumFormat::LowerRoman;
    let l = lay(&d);
    let roman: Vec<_> = l.pages.iter().filter(|p| p.section == 1).collect();
    assert!(roman.len() > 5);
    for p in roman {
        let glyphs: usize = p.footer.iter().map(|it| if let Placed::Lines { para, .. } = it { para.glyphs.len() } else { 0 }).sum();
        let want = wordcraft_doc::section::NumFormat::LowerRoman.format(p.number);
        assert_eq!(glyphs, want.chars().count(), "page {}: the footer should show {want}", p.number);
    }
}

#[test]
fn a_multiple_spaced_lines_leading_may_run_past_a_footer_above_the_margin() {
    // A footer reaching above the bottom margin: Word lets the leading of the page's last
    // 1.5-spaced line run past its top as into the margin, only the text has to fit, whatever the
    // footer holds. Word for Mac and Windows, a 1.5-spaced 12pt line pushed down by half a point:
    // it stays while its text ends above the footer (up to 0.4pt above), with a one-line
    // page-number footer above the margin by 6.6pt and by 28pt, with a four-line footer, and with
    // an empty exact-height 120pt paragraph. Also when the footer is the first page's own (a title
    // page footer, the other pages' footer short): the first page's footer counts there.
    use wordcraft_doc::props::LineSpacing;
    // (footer lines, their text, the title page's own footer, footer distance from the page bottom)
    let cases: [(usize, &str, bool, Option<f32>); 4] =
        [(1, "", false, None), (1, "", true, None), (1, "7", false, Some(72.0)), (4, "Footer line", false, None)];
    for (lines, text, first, from_bottom) in cases {
        let mut past_footer = 0;
        for shift in (0..28).step_by(2) {
            let mut d = Document::from_text(&"Several words wrap onto many lines of a long paragraph. ".repeat(60));
            if let Some(wordcraft_doc::Block::Para(p)) = d.body.get_mut(0).map(Arc::make_mut) {
                p.props.line_spacing = Some(LineSpacing::Multiple(1.5));
                p.props.space_before = Some(shift as f32);
                p.props.widow_control = Some(false);
            }
            let foot_paras = (0..lines)
                .map(|_| {
                    let mut f = Paragraph::with_text(text, Default::default());
                    if text.is_empty() {
                        f.props.line_spacing = Some(LineSpacing::Exactly(120.0));
                    }
                    para_block(f)
                })
                .collect();
            let id = d.add_part(PartKind::Footer, foot_paras);
            if let Some(f) = from_bottom {
                d.last_section.footer = f;
            }
            if first {
                d.last_section.title_page = true;
                d.last_section.footers.first = Some(id);
            } else {
                d.last_section.footers.default = Some(id);
            }
            let l = lay(&d);
            let foot = l.pages[0].body.bottom();
            let what = format!("footer of {lines} x {text:?}, shift {shift}");
            assert!(foot < d.last_section.page_h - d.last_section.margin_bottom - 1.0, "{what}: the footer reaches above the margin: {foot}");
            let Some(Placed::Lines { y, para, l0, l1, .. }) =
                l.pages[0].items.iter().find(|i| matches!(i, Placed::Lines { story: StoryRef::Body, .. }))
            else {
                panic!("{what}: no body lines on page 1")
            };
            let (first, last, next) = (&para.lines[*l0], &para.lines[*l1 - 1], &para.lines[*l1]);
            let top = y + last.top - first.top;
            let text_end = top + (last.baseline - last.top) + last.text_desc;
            assert!(text_end <= foot + 0.01, "{what}: the last line's text ends at {text_end}, below the footer at {foot}");
            let next_text_end = top + last.height + (next.baseline - next.top) + next.text_desc;
            assert!(next_text_end > foot + 0.01, "{what}: the next line's text would end at {next_text_end}, above the footer at {foot}");
            if top + last.height > foot + 0.01 {
                past_footer += 1;
            }
        }
        assert!(past_footer > 0, "footer of {lines} x {text:?}: some shift should leave the last line's leading past the footer");
    }
}

#[test]
fn a_page_ends_when_a_multiple_spaced_lines_text_no_longer_fits() {
    // Multiple spacing puts its extra leading below the text, and Word lets that leading of a
    // page's last line run into the bottom margin: a multiple-spaced line stays on the page while
    // its text ends above the margin (observed in Word at 1.15, 1.5 and double spacing: the page
    // holds one more line than when the whole line box must fit, for shifts up to about the
    // leading). Each shift moves the text down; on every page the last line's text ends within
    // the margin, and the next line's would not.
    use wordcraft_doc::props::LineSpacing;
    for multiple in [1.15, 1.5, 2.0] {
        let mut past_margin = 0;
        for shift in (0..28).step_by(2) {
            let mut d = Document::from_text(&"Several words wrap onto many lines of a long paragraph. ".repeat(60));
            if let Some(wordcraft_doc::Block::Para(p)) = d.body.get_mut(0).map(Arc::make_mut) {
                p.props.line_spacing = Some(LineSpacing::Multiple(multiple));
                p.props.space_before = Some(shift as f32);
                p.props.widow_control = Some(false);
            }
            let bottom = d.last_section.page_h - d.last_section.margin_bottom;
            let l = lay(&d);
            assert!(l.pages.len() >= 2, "{multiple} shift {shift}: the paragraph should run onto a second page");
            let Some(Placed::Lines { y, para, l0, l1, .. }) =
                l.pages[0].items.iter().find(|i| matches!(i, Placed::Lines { story: StoryRef::Body, .. }))
            else {
                panic!("{multiple} shift {shift}: no body lines on page 1")
            };
            let (first, last, next) = (&para.lines[*l0], &para.lines[*l1 - 1], &para.lines[*l1]);
            let top = y + last.top - first.top;
            let text_end = top + (last.baseline - last.top) + last.text_desc;
            assert!(text_end <= bottom + 0.01, "{multiple} shift {shift}: the last line's text ends at {text_end}, below the margin at {bottom}");
            let next_text_end = top + last.height + (next.baseline - next.top) + next.text_desc;
            assert!(
                next_text_end > bottom + 0.01,
                "{multiple} shift {shift}: the next line's text would end at {next_text_end}, within the margin at {bottom}"
            );
            if top + last.height > bottom + 0.01 {
                past_margin += 1;
            }
        }
        assert!(past_margin > 0, "{multiple}: some shift should leave the last line's leading past the margin");
    }
}

#[test]
fn a_sections_header_is_measured_without_the_previous_sections_grid() {
    // #4501 follow-up: section 1 has a line grid, section 2 a tall header of its own. The header
    // room is measured before section 2's grid is on, so section 1's pitch never reaches it.
    let body_top = |grid: Option<wordcraft_doc::section::DocGrid>| {
        let mut d = Document::from_text("First section\nSecond section");
        let id = d.add_part(PartKind::Header, paras("Header line", 8));
        d.last_section.headers.default = Some(id);
        let first = SectionProps { doc_grid: grid, headers: Default::default(), ..d.last_section.clone() };
        d.para_mut(StoryRef::Body, &Path::top(0)).unwrap().section = Some(Box::new(first));
        let l = lay(&d);
        assert_eq!(l.pages.len(), 2);
        l.pages[1].body.y
    };
    let grid = wordcraft_doc::section::DocGrid { kind: wordcraft_doc::section::DocGridType::Lines, line_pitch: 18.0, char_space: 0 };
    let plain = body_top(None);
    assert!(plain > 72.0, "the header reaches past the top margin: {plain}");
    assert_eq!(body_top(Some(grid)), plain, "section 1's grid leaked into section 2's header");
}

#[test]
fn a_sections_header_is_measured_with_its_own_section_page_count() {
    // #4501 follow-up: section 1 has one page ("one"), section 2 twenty-three ("twenty-three").
    // Section 2's header room is measured with its own SECTIONPAGES, so its body starts below it.
    // (The total in the body makes layout run again with the page totals found.)
    let mut d = Document::from_text(&format!("First section\n{}", "Second section\n".repeat(22)));
    for i in 1..d.body.len() {
        d.para_mut(StoryRef::Body, &Path::top(i)).unwrap().props.page_break_before = Some(i > 1);
    }
    let field = InlineObject::Field {
        instr: r"SECTIONPAGES \* CardText".into(),
        result: String::new(),
        locked: false,
        dirty: true,
        code: false,
        form: String::new(),
    };
    let first_para = d.para_mut(StoryRef::Body, &Path::top(0)).unwrap();
    first_para.insert_object(first_para.len(), field.clone(), &Default::default()).unwrap();
    let mut header = Paragraph::new();
    for _ in 0..60 {
        header.insert_object(header.len(), field.clone(), &Default::default()).unwrap();
    }
    let id = d.add_part(PartKind::Header, vec![para_block(header)]);
    d.last_section.headers.default = Some(id);
    let first = SectionProps { headers: Default::default(), ..d.last_section.clone() };
    d.para_mut(StoryRef::Body, &Path::top(0)).unwrap().section = Some(Box::new(first));
    let l = lay(&d);
    assert_eq!(l.pages.len(), 24);
    let p = &l.pages[1];
    let (_, header_bottom) = extent(&p.header, StoryRef::Part(id)).unwrap();
    assert!(header_bottom > 72.0, "the header reaches past the top margin: {header_bottom}");
    assert!(header_bottom <= p.body.y + 0.01, "the body starts at {} inside the header ending at {header_bottom}", p.body.y);
}

/// A body PAGE field shows the page number in the section's number format, as Word does (a
/// cardinal-text section shows "one"), and `\*` overrides it.
#[test]
fn body_page_field_uses_the_section_number_format() {
    let mut d = Document::from_text("Page \nPage ");
    d.last_section.page_num_format = wordcraft_doc::section::NumFormat::CardinalText;
    for (i, instr) in ["PAGE", "PAGE \\* Upper"].into_iter().enumerate() {
        let p = d.para_mut(StoryRef::Body, &Path::top(i)).unwrap();
        let off = p.len();
        let field = InlineObject::Field { instr: instr.into(), result: "1".into(), locked: false, dirty: false, code: false, form: String::new() };
        p.insert_object(off, field, &Default::default()).unwrap();
    }
    let l = lay(&d);
    let shown: Vec<String> = l.pages[0]
        .items
        .iter()
        .filter_map(|it| if let Placed::Lines { para, .. } = it { Some(para.shown.iter().map(|x| x.1.clone()).collect::<String>()) } else { None })
        .collect();
    assert_eq!(shown, ["one", "ONE"], "{shown:?}");
}

#[test]
fn reflow_page_field_uses_the_current_section_number_format() {
    let mut d = Document::from_text("First section\nSecond section");
    let first = d.last_section.clone();
    d.para_mut(StoryRef::Body, &Path::top(0)).unwrap().section = Some(Box::new(first));
    d.last_section.page_num_format = wordcraft_doc::section::NumFormat::CardinalText;
    let p = d.para_mut(StoryRef::Body, &Path::top(1)).unwrap();
    let off = p.len();
    p.insert_object(
        off,
        InlineObject::Field { instr: "PAGE".into(), result: "1".into(), locked: false, dirty: false, code: false, form: String::new() },
        &Default::default(),
    )
    .unwrap();

    for view in [ViewMode::Web, ViewMode::Draft, ViewMode::Read, ViewMode::Outline] {
        let mut cache = LayoutCache::new();
        let layout = layout(&d, &mut cache, &LayoutOptions { view, ..Default::default() });
        let shown: Vec<_> = layout
            .pages
            .iter()
            .flat_map(|page| {
                page.items.iter().filter_map(move |item| {
                    if let Placed::Lines { para, path, .. } = item {
                        (path == &Path::top(1)).then(|| (page.number, para.shown.iter().map(|x| x.1.as_str()).collect::<String>()))
                    } else {
                        None
                    }
                })
            })
            .collect();
        assert!(!shown.is_empty(), "{view:?}: no second-section text");
        for (number, text) in shown {
            let expected = wordcraft_doc::section::NumFormat::CardinalText.format(number).to_lowercase();
            assert!(text.ends_with(&expected), "{view:?}, page {number}: {text:?}, expected {expected:?}");
        }
    }
}

/// A PAGE field in a table that opens the body uses the section's number format too: the table
/// is placed without the paragraph path that sets it.
#[test]
fn table_cell_page_field_uses_the_section_number_format() {
    use wordcraft_doc::Table;
    let mut d = Document::from_text("after");
    d.last_section.page_num_format = wordcraft_doc::section::NumFormat::CardinalText;
    let mut t = Table::new(1, 1, 200.0);
    let mut p = wordcraft_doc::Paragraph::with_text("", Default::default());
    let field = InlineObject::Field { instr: "PAGE".into(), result: "1".into(), locked: false, dirty: false, code: false, form: String::new() };
    p.insert_object(0, field, &Default::default()).unwrap();
    if let Some(c) = t.rows.first_mut().and_then(|r| r.cells.first_mut()) {
        c.blocks = vec![para_block(p)];
    }
    d.insert_block(StoryRef::Body, &Path::top(0), Block::Table(t)).unwrap();
    let l = lay(&d);
    let shown: String = l.pages[0]
        .items
        .iter()
        .filter_map(|it| {
            if let Placed::Lines { para, path, .. } = it {
                (path.0.len() > 1).then(|| para.shown.iter().map(|x| x.1.clone()).collect::<String>())
            } else {
                None
            }
        })
        .collect();
    assert_eq!(shown, "one");
}

/// Printed or exported, a reference to a bookmark in a text box nested in text boxes shows the
/// outermost box's anchor page as deep as layout shows the boxes ([`wordcraft_doc::MAX_TEXT_BOX_DEPTH`]
/// levels); one nested deeper, which layout doesn't show, keeps its stored result.
#[test]
fn a_page_reference_into_nested_text_boxes_stops_where_layout_does() {
    use wordcraft_doc::para::{Float, ShapeKind, Wrap};
    let shape = |story: u32| InlineObject::Shape {
        kind: ShapeKind::TextBox,
        w: 100.0,
        h: 40.0,
        fill: None,
        stroke: None,
        stroke_width: 0.0,
        float: Float { wrap: Wrap::Inline, ..Default::default() },
        story: Some(story),
        freeform: None,
        effects: Default::default(),
        extra: Default::default(),
    };
    let deepest = wordcraft_doc::MAX_TEXT_BOX_DEPTH + 1;
    let mut d = Document::from_text("See \nSecond");
    d.para_mut(StoryRef::Body, &Path::top(1)).unwrap().props.page_break_before = Some(true);
    // From the deepest box out: box `level` holds bookmark "Level{level}" and the box inside it.
    let mut inner: Option<u32> = None;
    for level in (1..=deepest).rev() {
        let mut p = Paragraph::with_text("Box", Default::default());
        p.insert_object(0, InlineObject::BookmarkStart { name: format!("Level{level}") }, &Default::default()).unwrap();
        if let Some(id) = inner {
            p.insert_object(p.len(), shape(id), &Default::default()).unwrap();
        }
        inner = Some(d.add_part(PartKind::TextBox, vec![para_block(p)]));
    }
    d.para_mut(StoryRef::Body, &Path::top(1)).unwrap().insert_object(0, shape(inner.unwrap()), &Default::default()).unwrap();
    let p = d.para_mut(StoryRef::Body, &Path::top(0)).unwrap();
    for level in [1, wordcraft_doc::MAX_TEXT_BOX_DEPTH, deepest] {
        let n = p.len();
        p.insert_object(n, pageref(&format!("PAGEREF Level{level} \\h"), "9"), &Default::default()).unwrap();
    }
    let output = layout(&d, &mut LayoutCache::new(), &LayoutOptions { output_page_refs: true, ..Default::default() });
    assert_eq!(shown_in(&output, 0, StoryRef::Body), ["2", "2", "9"]);
}

/// Word's exact margins: a negative top (bottom) margin starts (ends) the body at its size from
/// the page edge even when the header (footer) is taller, and the two overlap (ECMA-376
/// §17.6.11, `w:pgMar` below zero; DOC `dyaTop` / `dyaBottom`), so the same text fits on fewer
/// pages. Positive margins stay "at least": a taller header or footer pushes the body.
#[test]
fn negative_margins_are_exact_and_let_the_header_and_footer_overlap_the_body() {
    crate::test_fonts();
    let make = |top: f32, bottom: f32| {
        let mut d = Document::from_text(&"Body line\n".repeat(100));
        d.last_section.page_w = 595.3;
        d.last_section.page_h = 841.9;
        d.last_section.margin_top = top;
        d.last_section.margin_bottom = bottom;
        d.last_section.header = 36.0;
        d.last_section.footer = 36.0;
        let head = d.add_part(PartKind::Header, paras("Header line", 6));
        let foot = d.add_part(PartKind::Footer, paras("Footer line", 6));
        d.last_section.headers.default = Some(head);
        d.last_section.footers.default = Some(foot);
        let l = lay(&d);
        let body = extent(&l.pages[0].items, StoryRef::Body).unwrap();
        let header = extent(&l.pages[0].header, StoryRef::Part(head)).unwrap();
        let footer = extent(&l.pages[0].footer, StoryRef::Part(foot)).unwrap();
        (l.pages.len(), body, header, footer)
    };
    let (pages, body, header, footer) = make(-60.0, -60.0);
    assert!(header.1 > 60.0 && footer.0 < 841.9 - 60.0, "the bands reach past the margins: {header:?} {footer:?}");
    assert!((body.0 - 60.0).abs() < 0.5, "the body starts at the exact top margin, over the header: {body:?}");
    assert!(
        body.1 <= 841.9 - 60.0 + 0.01 && body.1 > footer.0,
        "the body runs down to the exact bottom margin, over the footer: {body:?} {footer:?}"
    );
    let (at_least_pages, at_least_body, at_least_header, at_least_footer) = make(60.0, 60.0);
    assert!(at_least_body.0 >= at_least_header.1 - 0.01 && at_least_body.1 <= at_least_footer.0 + 0.01, "{at_least_body:?}");
    assert!(pages < at_least_pages, "exact margins: {pages} pages, at least: {at_least_pages}");
}

#[test]
fn a_page_keeps_a_multiple_spaced_picture_line_while_the_picture_fits() {
    // A paragraph holding only a picture, at 1.15 spacing, as the page's last line stays on the
    // page while the picture itself ends above the bottom margin; the font's descent and the
    // spacing's leading below it may run into the margin. Only the picture's own extent counts:
    // ending 1 pt above the margin it stays, reaching past the margin it moves on.
    crate::test_fonts();
    use wordcraft_doc::props::LineSpacing;
    let make = |h: f32| {
        let mut d = Document::from_text("A line of text\n");
        for b in &mut d.body {
            if let wordcraft_doc::Block::Para(p) = Arc::make_mut(b) {
                p.props.line_spacing = Some(LineSpacing::Multiple(1.15));
                p.props.space_after = Some(0.0);
                p.props.space_before = Some(0.0);
            }
        }
        d.insert_object(&Pos::body(1, 0), super::rect_shape(200.0, h, Default::default()), &Default::default()).unwrap();
        lay(&d)
    };
    let bottom = {
        let s = &Document::from_text("").last_section;
        s.page_h - s.margin_bottom
    };
    // Where the picture's line starts: below the text line, whatever the test font's height.
    let control = make(10.0);
    assert_eq!(control.pages.len(), 1);
    let pic_top = control.pages[0]
        .items
        .iter()
        .filter_map(|it| match it {
            Placed::Lines { story: StoryRef::Body, y, para, l0, .. } if para.lines.get(*l0).is_some() => Some(*y),
            _ => None,
        })
        .fold(f32::MIN, f32::max);
    let room = bottom - pic_top;
    assert!(room > 500.0, "{room}");
    let fits = make(room - 1.0);
    assert_eq!(fits.pages.len(), 1, "a picture ending 1 pt above the margin stays on the page ({room})");
    let too_tall = make(room + 0.5);
    assert_eq!(too_tall.pages.len(), 2, "a picture reaching past the margin moves on ({room})");
}
