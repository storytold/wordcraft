//! #11673: each comment shades its own range. Ranges nest when a phrase inside a commented sentence
//! gets a comment of its own, overlap, and repeat where a reply carries a range over its parent's
//! words; none of that moves the shading to the start of the paragraph.

use crate::display::{self, DisplayOptions, Draw, MarkupOptions};
use crate::{DocLayout, Document, LayoutCache, LayoutOptions, layout};
use wordcraft_doc::para::InlineObject;
use wordcraft_doc::props::CharProps;
use wordcraft_doc::{Paragraph, Pos};
use wordcraft_geom::Rect;

/// Adds comment `id`. Markers go in last to first, so earlier offsets stay those of the plain text.
fn comment(d: &mut Document, id: u32) {
    let part = d.add_part(wordcraft_doc::PartKind::Comment, vec![wordcraft_doc::para_block(Paragraph::with_text("note", CharProps::default()))]);
    d.comments.insert(id, wordcraft_doc::Comment { author: "Ada".into(), part, ..Default::default() });
}

fn start(d: &mut Document, para: usize, off: usize, id: u32) {
    d.insert_object(&Pos::body(para, off), InlineObject::CommentStart { id }, &CharProps::default()).unwrap();
}

fn end(d: &mut Document, para: usize, off: usize, id: u32) {
    d.insert_object(&Pos::body(para, off), InlineObject::CommentEnd { id }, &CharProps::default()).unwrap();
}

/// Where the byte offset of `word` in the paragraph's text is.
fn at(text: &str, word: &str) -> usize {
    text.find(word).unwrap()
}

/// The x of comment `id`'s start (or end) marker on the page.
fn marker_x(d: &Document, l: &DocLayout, para: usize, id: u32, is_start: bool) -> f32 {
    let p = d.para(wordcraft_doc::StoryRef::Body, &wordcraft_doc::Path::top(para)).unwrap();
    let (off, _) = p
        .objects_with_offsets()
        .find(|(_, o)| match o {
            InlineObject::CommentStart { id: m } => is_start && *m == id,
            InlineObject::CommentEnd { id: m } => !is_start && *m == id,
            _ => false,
        })
        .unwrap();
    l.caret(&Pos::body(para, off)).unwrap().x
}

/// The comment shading on page one: the fills that showing comments adds, left to right.
fn shaded(d: &Document) -> (DocLayout, Vec<Rect>) {
    crate::test_fonts();
    let l = layout(d, &mut LayoutCache::new(), &LayoutOptions::default());
    let fills = |comments: bool| -> Vec<Rect> {
        let opts = DisplayOptions { markup: true, revisions: MarkupOptions { comments, ..Default::default() }, ..Default::default() };
        display::page_display(d, &l.pages[0], &opts)
            .into_iter()
            .filter_map(|draw| if let Draw::Fill { rect, .. } = draw { Some(rect) } else { None })
            .collect()
    };
    let without = fills(false);
    let mut with: Vec<Rect> = fills(true).into_iter().filter(|r| !without.contains(r)).collect();
    with.sort_by(|a, b| a.y.total_cmp(&b.y).then(a.x.total_cmp(&b.x)));
    (l, with)
}

/// Asserts that `rects` on the line of body paragraph `para` cover `x0..x1` without a gap and nothing else.
fn assert_covers(l: &DocLayout, rects: &[Rect], para: usize, x0: f32, x1: f32, what: &str) {
    let line = l.caret(&Pos::body(para, 0)).unwrap();
    let mut on_line: Vec<&Rect> = rects.iter().filter(|r| r.y < line.top + line.height && r.y + r.h > line.top).collect();
    on_line.sort_by(|a, b| a.x.total_cmp(&b.x));
    assert!(!on_line.is_empty(), "{what}: nothing is shaded in paragraph {para}");
    assert!((on_line[0].x - x0).abs() < 0.5, "{what}: shading starts at {} and the range at {x0}: {on_line:?}", on_line[0].x);
    let mut right = on_line[0].x;
    for r in &on_line {
        assert!(r.x <= right + 0.5, "{what}: a gap in the shading before {}: {on_line:?}", r.x);
        right = right.max(r.x + r.w);
    }
    assert!((right - x1).abs() < 0.5, "{what}: shading ends at {right} and the range at {x1}: {on_line:?}");
}

#[test]
fn a_nested_comment_leaves_the_text_before_the_outer_range_unshaded() {
    let text = "Before an outer phrase with an inner part in it, after.";
    let mut d = Document::from_text(text);
    comment(&mut d, 1);
    comment(&mut d, 2);
    end(&mut d, 0, at(text, ", after"), 1);
    end(&mut d, 0, at(text, " in it"), 2);
    start(&mut d, 0, at(text, "an inner"), 2);
    start(&mut d, 0, at(text, "an outer"), 1);
    let (l, rects) = shaded(&d);
    let (outer_start, outer_end) = (marker_x(&d, &l, 0, 1, true), marker_x(&d, &l, 0, 1, false));
    assert!(outer_start > l.caret(&Pos::body(0, 0)).unwrap().x + 1.0, "the outer range starts inside the line");
    assert_covers(&l, &rects, 0, outer_start, outer_end, "nested");
}

#[test]
fn overlapping_comments_shade_from_the_first_start_to_the_last_end() {
    let text = "Before first both second after.";
    let mut d = Document::from_text(text);
    comment(&mut d, 1);
    comment(&mut d, 2);
    end(&mut d, 0, at(text, " after"), 2);
    end(&mut d, 0, at(text, " second"), 1);
    start(&mut d, 0, at(text, "both"), 2);
    start(&mut d, 0, at(text, "first"), 1);
    let (l, rects) = shaded(&d);
    assert_covers(&l, &rects, 0, marker_x(&d, &l, 0, 1, true), marker_x(&d, &l, 0, 2, false), "overlapping");
}

#[test]
fn a_reply_with_its_parents_range_adds_no_shading() {
    let text = "A comment on these three words with a reply.";
    let (a, b) = (at(text, "these"), at(text, " with"));
    let mut parent_only = Document::from_text(text);
    comment(&mut parent_only, 3);
    end(&mut parent_only, 0, b, 3);
    start(&mut parent_only, 0, a, 3);
    // The reply's markers as a file nests them: both starts, then the parent's end and the reply's.
    let mut d = Document::from_text(text);
    comment(&mut d, 3);
    comment(&mut d, 4);
    if let Some(reply) = d.comments.get_mut(&4) {
        reply.parent = Some(3);
    }
    end(&mut d, 0, b, 4);
    end(&mut d, 0, b, 3);
    start(&mut d, 0, a, 4);
    start(&mut d, 0, a, 3);
    let (l, rects) = shaded(&d);
    assert_covers(&l, &rects, 0, marker_x(&d, &l, 0, 3, true), marker_x(&d, &l, 0, 3, false), "reply");
    let (_, alone) = shaded(&parent_only);
    assert_eq!(rects.len(), alone.len(), "the reply's range is drawn with its parent's: {rects:?} vs {alone:?}");
}

#[test]
fn a_comment_across_paragraphs_stays_shaded_after_a_comment_inside_it() {
    let (first, second) = ("Before an outer start with an inner part and more.", "The outer end is here, after.");
    let mut d = Document::from_text(&format!("{first}\n{second}"));
    comment(&mut d, 1);
    comment(&mut d, 2);
    end(&mut d, 1, at(second, ", after"), 1);
    end(&mut d, 0, at(first, " and more"), 2);
    start(&mut d, 0, at(first, "an inner"), 2);
    start(&mut d, 0, at(first, "an outer"), 1);
    let (l, rects) = shaded(&d);
    // The first paragraph is shaded from the outer start to its end, past the inner comment's end.
    let first_end = l.caret(&Pos::body(0, d.para(wordcraft_doc::StoryRef::Body, &wordcraft_doc::Path::top(0)).unwrap().len())).unwrap().x;
    assert_covers(&l, &rects, 0, marker_x(&d, &l, 0, 1, true), first_end, "first paragraph");
    // The second is shaded up to the outer end: that range does cover the paragraph's start.
    assert_covers(&l, &rects, 1, l.caret(&Pos::body(1, 0)).unwrap().x, marker_x(&d, &l, 1, 1, false), "second paragraph");
}

#[test]
fn an_end_marker_ahead_of_its_start_marker_shades_nothing() {
    let text = "Before the end then the start after.";
    let mut d = Document::from_text(text);
    comment(&mut d, 1);
    start(&mut d, 0, at(text, "start"), 1);
    end(&mut d, 0, at(text, " then"), 1);
    let (_, rects) = shaded(&d);
    assert!(rects.is_empty(), "a broken pair is no range: {rects:?}");
}

/// The x of each of comment `id`'s start (or end) markers in the paragraph, in order.
fn marker_xs(d: &Document, l: &DocLayout, para: usize, id: u32, is_start: bool) -> Vec<f32> {
    let p = d.para(wordcraft_doc::StoryRef::Body, &wordcraft_doc::Path::top(para)).unwrap();
    p.objects_with_offsets()
        .filter(|(_, o)| match o {
            InlineObject::CommentStart { id: m } => is_start && *m == id,
            InlineObject::CommentEnd { id: m } => !is_start && *m == id,
            _ => false,
        })
        .map(|(off, _)| l.caret(&Pos::body(para, off)).unwrap().x)
        .collect()
}

#[test]
fn a_pair_after_a_broken_pair_of_the_same_comment_shades_from_its_start_marker() {
    // A comment id met again in one paragraph: an end, then two starts, then an end.
    let text = "Before the end then one start and another start to the end, after.";
    let mut d = Document::from_text(text);
    comment(&mut d, 1);
    end(&mut d, 0, at(text, ", after"), 1);
    start(&mut d, 0, at(text, "another"), 1);
    start(&mut d, 0, at(text, "one start"), 1);
    end(&mut d, 0, at(text, " then"), 1);
    let (l, rects) = shaded(&d);
    let (starts, ends) = (marker_xs(&d, &l, 0, 1, true), marker_xs(&d, &l, 0, 1, false));
    assert!(starts[0] > ends[0] + 1.0, "the first start marker is past the lone end");
    assert_covers(&l, &rects, 0, starts[0], ends[1], "pair after a broken pair");
}

#[test]
fn every_end_marker_ahead_of_its_start_marker_shades_nothing() {
    let text = "Before one end and another end then the start after.";
    let mut d = Document::from_text(text);
    comment(&mut d, 1);
    start(&mut d, 0, at(text, "start"), 1);
    end(&mut d, 0, at(text, " then"), 1);
    end(&mut d, 0, at(text, " and another"), 1);
    let (_, rects) = shaded(&d);
    assert!(rects.is_empty(), "a broken pair is no range, with one end or two: {rects:?}");
}
