//! The room a paragraph's last line needs above a Top-and-Bottom object. Word's PDFs of docxide-pdf's
//! `band-gap-too-small-for-space-after`, `band-gap-holds-line-and-space-after` and
//! `band-keeps-own-space-before` are the evidence.

use super::{lay, rect_shape};
use crate::{Placed, StoryRef};
use wordcraft_doc::para::{Anchor, Float, Wrap};
use wordcraft_doc::props::LineSpacing;
use wordcraft_doc::{Document, Paragraph, Pos, para_block};

const LINE: f32 = 20.0;
const BAND_H: f32 = 50.0;

/// `text` with 6 pt after, and "Next", from `down` below the default top margin.
fn document(text: &str, spacing: LineSpacing, down: f32) -> Document {
    crate::test_fonts();
    let mut d = Document::new();
    d.body = [text, "Next"]
        .map(|t| {
            let mut p = Paragraph::with_text(t, Default::default());
            p.props.line_spacing = Some(spacing);
            p.props.space_after = Some(6.0);
            para_block(p)
        })
        .into();
    d.last_section.margin_top += down;
    d
}

/// A Top-and-Bottom object on the page at `y`, anchored to body block `anchor`.
fn add_band(d: &mut Document, y: f32, anchor: usize) {
    let float = Float { wrap: Wrap::TopAndBottom, h_rel: Anchor::Margin, v_rel: Anchor::Page, y, ..Default::default() };
    d.insert_object(&Pos::body(anchor, 0), rect_shape(300.0, BAND_H, float), &Default::default()).unwrap();
}

/// The page, top and bottom of each line of body block `block`.
fn lines(d: &Document, block: u32) -> Vec<(usize, f32, f32)> {
    let mut out = Vec::new();
    for (page, pg) in lay(d).pages.iter().enumerate() {
        for i in &pg.items {
            let Placed::Lines { story: StoryRef::Body, path, y, para, l0, l1, .. } = i else { continue };
            if path.0 == [block] {
                let up = y - para.lines[*l0].top;
                out.extend(para.lines[*l0..*l1].iter().map(|l| (page, up + l.top, up + l.top + l.height)));
            }
        }
    }
    out
}

/// The tops of the lines of `text`, first on the page, from the top of the page's text. The object
/// starts `gap` below its last line.
fn line_tops(text: &str, gap: f32, anchor: usize) -> Vec<f32> {
    let mut d = document(text, LineSpacing::Exactly(LINE), 0.0);
    let top = d.last_section.margin_top;
    add_band(&mut d, top + LINE * text.lines().count() as f32 + gap, anchor);
    lines(&d, 0).iter().map(|l| l.1 - top).collect()
}

#[test]
fn a_last_line_goes_below_a_band_that_leaves_no_room_for_its_space_after() {
    // The object is anchored to the paragraph after: room for the space after, then too little.
    assert_eq!(line_tops("One", 7.0, 1), [0.0]);
    let below = line_tops("One", 4.0, 1);
    assert!(below[0] >= LINE + 4.0 + BAND_H, "{below:?}");
    // One anchored to the paragraph itself lies in its space after and moves nothing (#7143).
    assert_eq!(line_tops("One", 4.0, 0), [0.0]);
}

/// Whether only the last line of block 0 moved below the band put `gap` below it.
fn assert_only_last_moves(mut d: Document, case: &str) {
    let plain = lines(&d, 0);
    let &(page, _, bottom) = plain.last().unwrap();
    add_band(&mut d, bottom + 4.0, 1);
    let moved = lines(&d, 0);
    assert_eq!(moved.len(), plain.len(), "{case}");
    let kept = plain.len() - 1;
    for (a, b) in plain[..kept].iter().zip(&moved) {
        assert!(a.0 == b.0 && (a.1 - b.1).abs() < 0.01, "{case}: a line above the last moved: {plain:?}, {moved:?}");
    }
    assert!(moved[kept].0 == page && moved[kept].1 >= bottom + 4.0 + BAND_H - 0.01, "{case}: {plain:?}, {moved:?}");
}

/// Also where the lines are closer than the mark's font is tall: the line above the last still
/// fits above the object.
#[test]
fn only_the_last_line_goes_below_the_band() {
    for spacing in [LineSpacing::Multiple(1.0), LineSpacing::Multiple(2.0), LineSpacing::Exactly(12.0), LineSpacing::Exactly(LINE)] {
        for size in [12.0, 10.0] {
            for down in [0.0, 0.3, 7.77, 101.13, 333.37] {
                let mut d = document("One\nTwo\nThree", spacing, down);
                d.format_range(&Pos::body(0, 0), &Pos::body(0, 13), &|c| c.size = Some(size)).unwrap();
                d.para_mut(StoryRef::Body, &crate::Path::top(0)).unwrap().mark.size = Some(12.0);
                assert_only_last_moves(d, &format!("{spacing:?}, {size} pt text, {down} pt down"));
            }
        }
    }
}

#[test]
fn a_last_line_continued_onto_a_page_goes_below_the_band_there() {
    let d = document(&["Line"; 40].join("\n"), LineSpacing::Exactly(LINE), 0.0);
    assert_eq!(lines(&d, 0).last().unwrap().0, 1, "the paragraph ends on the second page");
    assert_only_last_moves(d, "second page");
}

/// The last line is the only one on its page.
#[test]
fn a_single_line_continued_onto_a_page_goes_below_the_band_there() {
    let text = format!("One{}Two", wordcraft_doc::para::PAGE_BREAK);
    let d = document(&text, LineSpacing::Exactly(LINE), 0.0);
    assert_eq!(lines(&d, 0).iter().map(|l| l.0).collect::<Vec<_>>(), [0, 1]);
    assert_only_last_moves(d, "after a page break");
    let mut d = document(&["Line"; 33].join("\n"), LineSpacing::Exactly(LINE), 0.0);
    d.para_mut(StoryRef::Body, &crate::Path::top(0)).unwrap().props.widow_control = Some(false);
    assert_eq!(lines(&d, 0).iter().filter(|l| l.0 == 1).count(), 1);
    assert_only_last_moves(d, "a widow");
}

/// The paragraph moves on to a page with fewer wrap areas than the one it left.
#[test]
fn an_own_band_moves_nothing_on_the_next_page_either() {
    let mut d = document("One", LineSpacing::Exactly(LINE), 0.0);
    let mut full = Paragraph::with_text(&["Line"; 32].join("\n"), Default::default());
    full.props.line_spacing = Some(LineSpacing::Exactly(LINE));
    full.props.space_after = Some(0.0);
    d.body.insert(0, para_block(full));
    for _ in 0..3 {
        let float = Float { wrap: Wrap::Square, h_rel: Anchor::Page, v_rel: Anchor::Page, ..Default::default() };
        d.insert_object(&Pos::body(0, 0), rect_shape(10.0, 10.0, float), &Default::default()).unwrap();
    }
    let plain = lines(&d, 1);
    assert_eq!(plain[0].0, 1, "on the second page");
    let float = Float { wrap: Wrap::TopAndBottom, h_rel: Anchor::Margin, v_rel: Anchor::Paragraph, y: LINE + 4.0, ..Default::default() };
    d.insert_object(&Pos::body(1, 0), rect_shape(300.0, BAND_H, float), &Default::default()).unwrap();
    assert_eq!(lines(&d, 1), plain);
}
