//! The room a character border (`w:bdr`) takes in the text.

use crate::display::{DisplayOptions, Draw, page_display};
use crate::{DocLayout, Document, LayoutCache, LayoutOptions, Path, Placed, Rect, Rgb, StoryRef, layout};
use wordcraft_doc::Pos;
use wordcraft_doc::para::{InlineObject, LINE_BREAK};
use wordcraft_doc::props::{Align, Border, BorderStyle, LineSpacing};

const WIDTH: f32 = 1.5;

fn lay(doc: &Document) -> DocLayout {
    layout(doc, &mut LayoutCache::new(), &LayoutOptions::default())
}

/// "One two three" in one line, "two" with a border when `bordered`.
fn doc(bordered: bool) -> Document {
    crate::test_fonts();
    let mut d = Document::from_text("One two three");
    if bordered {
        let border = Border { space: 0.0, ..Border::single(WIDTH) };
        d.format_range(&Pos::body(0, 4), &Pos::body(0, 7), &|c| c.border = Some(border)).unwrap();
    }
    d
}

/// The x of byte `at` in the first line, and that line's height.
fn x_and_height(d: &Document, at: usize) -> (f32, f32) {
    let l = lay(d);
    let Some(Placed::Lines { para, x, .. }) = l.pages[0].items.iter().find(|i| matches!(i, Placed::Lines { .. })) else { panic!("no text") };
    (x + para.x_of(0, at).unwrap(), para.lines[0].height)
}

#[test]
fn a_character_border_makes_room_for_itself() {
    let (plain, bordered) = (doc(false), doc(true));
    // The text after the border moves on by its two sides, the line grows by its top and bottom.
    let ((x, h), (bx, bh)) = (x_and_height(&plain, 8), x_and_height(&bordered, 8));
    assert!((bx - x - 2.0 * WIDTH).abs() < 0.01, "text after the border: {x} to {bx}");
    assert!(bh > h + WIDTH, "line height {h} to {bh}");

    // The box is drawn inside that room, clear of the letters before and after it.
    let l = lay(&bordered);
    let sides: Vec<f32> = page_display(&bordered, &l.pages[0], &DisplayOptions::default())
        .into_iter()
        .filter_map(|i| if let Draw::Line { x0, x1, .. } = i { (x0 == x1).then_some(x0) } else { None })
        .collect();
    let (from, to) = (x_and_height(&bordered, 4).0, x_and_height(&bordered, 7).0);
    assert_eq!(sides.len(), 2, "{sides:?}");
    assert!(sides.iter().all(|s| *s > from && *s < to), "{sides:?} not in {from}..{to}");
}

#[test]
fn runs_sharing_a_character_border_take_its_room_once() {
    // "two" as a run "t" and an underlined run "wo".
    let split = |bordered: bool| {
        let mut d = doc(bordered);
        d.format_range(&Pos::body(0, 5), &Pos::body(0, 7), &|c| c.underline = Some(wordcraft_doc::props::Underline::Single)).unwrap();
        x_and_height(&d, 8).0
    };
    assert!((split(true) - split(false) - 2.0 * WIDTH).abs() < 0.01, "{} to {}", split(false), split(true));
}

/// Where a picture alone in a paragraph, raised by `position`, is drawn, the box of its border (if it has one), and the
/// top and bottom of its line.
fn picture_and_box(size: (f32, f32), border: Option<Border>, position: f32) -> (Rect, Option<Rect>, (f32, f32)) {
    crate::test_fonts();
    let mut d = Document::from_text("");
    let p = d.para_mut(StoryRef::Body, &Path::top(0)).unwrap();
    let chr = wordcraft_doc::CharProps { border, position: Some(position), ..Default::default() };
    let mut object = super::picture(size.0, size.1, Default::default());
    if let InlineObject::Shape { fill, .. } = &mut object {
        *fill = Some(wordcraft_doc::fill::Fill::Solid { color: Rgb(9, 8, 7), transparency: 0.0 });
    }
    p.insert_object(0, object, &chr).unwrap();
    let l = lay(&d);
    let (mut shape, mut sides): (Option<Rect>, Option<Rect>) = (None, None);
    for draw in page_display(&d, &l.pages[0], &DisplayOptions::default()) {
        match draw {
            Draw::Shape { rect, .. } => shape = Some(rect),
            Draw::Line { x0, y0, x1, y1, .. } => {
                let side = Rect::new(x0, y0, x1 - x0, y1 - y0);
                sides = Some(sides.map_or(side, |r| r.union(&side)));
            }
            _ => {}
        }
    }
    let line = |i: &Placed| if let Placed::Lines { para, y, .. } = i { Some((*y, y + para.lines[0].height)) } else { None };
    (shape.unwrap(), sides, l.pages[0].items.iter().find_map(line).unwrap())
}

#[test]
fn a_character_border_leaves_a_pictures_size_alone() {
    let (plain, ..) = picture_and_box((60.0, 40.0), None, 0.0);
    let (drawn, ..) = picture_and_box((60.0, 40.0), Some(Border::single(WIDTH)), 0.0);
    assert!((drawn.w - plain.w).abs() < 0.01 && (drawn.h - plain.h).abs() < 0.01, "{plain:?} to {drawn:?}");
}

#[test]
fn a_character_border_goes_around_a_picture() {
    // Taller and lower than the font's line, and lowered further than its height.
    for (height, position) in [(90.0, 0.0), (8.0, 0.0), (8.0, -30.0)] {
        let border = Border { space: 2.0, ..Border::single(WIDTH) };
        let (drawn, around, (top, bottom)) = picture_and_box((60.0, height), Some(border), position);
        let around = around.unwrap();
        assert!(around.x < drawn.x && around.right() > drawn.right(), "{around:?} beside {drawn:?}");
        assert!(around.y < drawn.y && around.bottom() > drawn.bottom(), "{around:?} above and below {drawn:?}");
        assert!(around.y > top - 0.01 && around.bottom() < bottom + 0.01, "{around:?} inside its line, {top} to {bottom}");
    }
}

#[test]
fn a_bordered_character_has_its_emphasis_mark_over_it() {
    // The first and the last character, from the glyph's origin to the mark's centre.
    let offsets = |border: Option<Border>| {
        crate::test_fonts();
        let mut d = Document::from_text("oo");
        let emphasis = Some(wordcraft_doc::props::EmphasisMark::Dot);
        d.format_range(&Pos::body(0, 0), &Pos::body(0, 2), &|c| (c.border, c.emphasis) = (border, emphasis)).unwrap();
        let (mut glyphs, mut marks) = (Vec::new(), Vec::new());
        for draw in page_display(&d, &lay(&d).pages[0], &DisplayOptions::default()) {
            match draw {
                Draw::Glyphs { glyphs: g, .. } => glyphs.extend(g.iter().map(|g| g.1)),
                Draw::Shape { rect, .. } => marks.push(rect.x + rect.w / 2.0),
                _ => {}
            }
        }
        assert_eq!((glyphs.len(), marks.len()), (2, 2));
        [marks[0] - glyphs[0], marks[1] - glyphs[1]]
    };
    let (plain, bordered) = (offsets(None), offsets(Some(Border { space: 4.0, ..Border::single(WIDTH) })));
    assert!(plain.iter().zip(bordered).all(|(p, b)| (p - b).abs() < 0.01), "{plain:?} to {bordered:?}");
}

/// The first paragraph of `d`, and by line the line's top and bottom and the boxes drawn on it: the
/// centres of their lines, from the paragraph's left edge.
type Lines = Vec<((f32, f32), Vec<Rect>)>;
fn boxes(d: &Document) -> (std::sync::Arc<crate::ParaLayout>, Lines) {
    let l = lay(d);
    let Some(Placed::Lines { para, x, y, .. }) = l.pages[0].items.iter().find(|i| matches!(i, Placed::Lines { .. })) else { panic!("no text") };
    let mut lines: Lines = para.lines.iter().map(|l| ((y + l.top, y + l.top + l.height), Vec::new())).collect();
    let sides: Vec<Rect> = page_display(d, &l.pages[0], &DisplayOptions::default())
        .into_iter()
        .filter_map(|i| {
            if let Draw::Line { x0, y0, x1, y1, .. } = i { (x0 == x1).then_some(Rect::new(x0 - x, y0.min(y1), 0.0, (y1 - y0).abs())) } else { None }
        })
        .collect();
    for sides in sides.chunks(2) {
        let around = Rect { w: sides[1].x - sides[0].x, ..sides[0] };
        let middle = around.y + around.h / 2.0;
        lines.iter_mut().find(|((_, bottom), _)| middle < *bottom).unwrap().1.push(around);
    }
    (para.clone(), lines)
}

/// `text` in one paragraph with single line spacing, the bytes `range` of it with `border`.
fn bordered(text: &str, range: std::ops::Range<usize>, border: Border) -> Document {
    crate::test_fonts();
    let mut d = Document::from_text(text);
    d.para_mut(StoryRef::Body, &Path::top(0)).unwrap().props.line_spacing = Some(LineSpacing::Multiple(1.0));
    d.format_range(&Pos::body(0, range.start), &Pos::body(0, range.end), &|c| c.border = Some(border)).unwrap();
    d
}

/// Every box of the paragraph is within its line; returns their heights.
fn heights_inside_lines(d: &Document) -> Vec<f32> {
    let (_, lines) = boxes(d);
    let inside = |((top, bottom), r): (&(f32, f32), &Rect)| {
        assert!(r.y - WIDTH / 2.0 > top - 0.01 && r.bottom() + WIDTH / 2.0 < bottom + 0.01, "{r:?} in the line {top} to {bottom}");
        r.h
    };
    lines.iter().flat_map(|(line, boxes)| boxes.iter().map(move |r| (line, r))).map(inside).collect()
}

#[test]
fn a_dropped_letter_takes_no_part_in_its_lines_character_border() {
    let text = "Dropped letters hang beside the lines after them. ".repeat(6);
    let mut d = bordered(&text, 0..text.len(), Border::single(WIDTH));
    d.para_mut(StoryRef::Body, &Path::top(0)).unwrap().props.drop_cap = Some(3);
    assert!(heights_inside_lines(&d).len() > 1);
    assert_eq!(boxes(&d).0.clusters[0].adv, 0.0, "the letter takes no room in the first line");
}

#[test]
fn a_character_border_around_spaces_stays_in_its_line() {
    let border = Border { space: 2.0, ..Border::single(WIDTH) };
    // A blank to fill in, by a tab or spaces, and nothing but one.
    for (text, range) in [("Name: \tend", 6..7), ("Name:    end", 6..8), ("   ", 0..3)] {
        for size in [None, Some(40.0)] {
            let mut d = bordered(text, range.clone(), border);
            d.format_range(&Pos::body(0, range.start), &Pos::body(0, range.end), &|c| c.size = size).unwrap();
            assert_eq!(heights_inside_lines(&d).len(), 1, "{text:?} {size:?}");
        }
    }
    // A large space among letters makes neither their line nor their box taller.
    let mut d = bordered("One two", 0..7, border);
    let small = heights_inside_lines(&d);
    d.format_range(&Pos::body(0, 3), &Pos::body(0, 4), &|c| c.size = Some(40.0)).unwrap();
    assert_eq!(heights_inside_lines(&d), small);
    // Nor does the border around small text with a space, beside larger text.
    let height = |border: Option<Border>| {
        let mut d = bordered("One two BIG", 0..7, Border::single(WIDTH));
        d.format_range(&Pos::body(0, 0), &Pos::body(0, 7), &|c| c.border = border).unwrap();
        d.format_range(&Pos::body(0, 8), &Pos::body(0, 11), &|c| c.size = Some(40.0)).unwrap();
        boxes(&d).0.lines[0].height
    };
    assert_eq!(height(Some(border)), height(None));
    // A small space with a wide border and a large one with a narrow border each count on their own.
    let height = |wide: bool, narrow: bool| {
        let mut d = bordered("a b c", 0..0, border);
        for (at, size, space, on) in [(1, 1.0, 20.0, wide), (3, 40.0, 0.0, narrow)] {
            let border = on.then_some(Border { space, ..border });
            d.format_range(&Pos::body(0, at), &Pos::body(0, at + 1), &|c| (c.size, c.border) = (Some(size), border)).unwrap();
        }
        let line = &boxes(&d).0.lines[0];
        (line.baseline - line.top, line.height - line.baseline + line.top)
    };
    let (wide, narrow, both) = (height(true, false), height(false, true), height(true, true));
    assert_eq!(both, (wide.0.max(narrow.0), wide.1.max(narrow.1)));
}

#[test]
fn a_character_border_stays_in_a_line_of_exact_height() {
    let mut d = bordered("One two", 0..7, Border::single(WIDTH));
    d.para_mut(StoryRef::Body, &Path::top(0)).unwrap().props.line_spacing = Some(LineSpacing::Exactly(9.0));
    assert_eq!(heights_inside_lines(&d).len(), 1);
    // Text lowered far enough puts the line's baseline above it, and the bordered text with it.
    d.format_range(&Pos::body(0, 4), &Pos::body(0, 7), &|c| (c.border, c.position) = (None, Some(-40.0))).unwrap();
    assert_eq!(heights_inside_lines(&d).len(), 1);
}

#[test]
fn a_character_border_is_clear_of_mixed_direction_text() {
    // Text that ends in the other direction than it starts in, in either paragraph direction.
    for (text, bidi) in [("abc אבג", false), ("שלום 123", true), ("abc", true), ("שלום", false)] {
        let border = Border { space: 2.0, ..Border::single(WIDTH) };
        let mut d = bordered(text, 0..text.len(), border);
        d.para_mut(StoryRef::Body, &Path::top(0)).unwrap().props.bidi = Some(bidi);
        let (para, lines) = boxes(&d);
        let line = &para.lines[0];
        let spans: Vec<(f32, f32)> = (line.c0..line.c1).map(|k| para.content_span(line, k)).map(|(x, w)| (x, x + w)).collect();
        let (left, right) = spans.iter().fold((f32::MAX, f32::MIN), |(l, r), s| (l.min(s.0), r.max(s.1)));
        let around = lines[0].1[0];
        // The letters stand as close together as without the border.
        let widths: f32 = spans.iter().map(|s| s.1 - s.0).sum();
        assert!((right - left - widths).abs() < 0.01, "{text}: room between the letters, {spans:?}");
        assert!((left - around.x - border.space - WIDTH / 2.0).abs() < 0.01, "{text}: {around:?} left of {left}");
        assert!((around.w - (right - left) - 2.0 * border.space - WIDTH).abs() < 0.01, "{text}: {around:?} around {left} to {right}");
    }
}

#[test]
fn a_character_border_takes_its_room_once_around_an_object() {
    // Ruby text high over its base, and a check box three times its text's size.
    let ruby = InlineObject::Ruby {
        base: "base".into(),
        ruby: "ruby".into(),
        align: wordcraft_doc::para::RubyAlign::Center,
        size: 6.0,
        raise: 40.0,
        base_size: 12.0,
        lang: String::new(),
        props: Default::default(),
    };
    let form = r#"<w:ffData><w:name w:val="Box"/><w:checkBox><w:size w:val="72"/></w:checkBox></w:ffData>"#.to_string();
    let check_box = InlineObject::Field { instr: "FORMCHECKBOX".into(), result: String::new(), locked: false, dirty: false, code: false, form };
    for object in [ruby, check_box] {
        let height = |border: Option<Border>| {
            crate::test_fonts();
            let mut d = Document::from_text("");
            d.para_mut(StoryRef::Body, &Path::top(0)).unwrap().props.line_spacing = Some(LineSpacing::Multiple(1.0));
            let chr = wordcraft_doc::CharProps { size: Some(12.0), border, ..Default::default() };
            d.insert_object(&Pos::body(0, 0), object.clone(), &chr).unwrap();
            boxes(&d).0.lines[0].height
        };
        let border = Border { space: 2.0, ..Border::single(WIDTH) };
        let grown = height(Some(border)) - height(None);
        assert!((grown - 2.0 * (WIDTH + border.space)).abs() < 0.01, "{object:?}: {grown}");
    }
}

#[test]
fn the_lines_of_a_compound_character_border_are_clear_of_the_letters() {
    for style in [BorderStyle::Double, BorderStyle::Triple] {
        let border = Border { style, space: 0.0, ..Border::single(WIDTH) };
        let (para, lines) = boxes(&bordered("One two three", 4..7, border));
        // How far the outer lines of the border reach from its centre.
        let reach = crate::table::border_outset(Some(border));
        let x = |at| para.x_of(0, at).unwrap();
        let ((top, bottom), around) = (lines[0].0, lines[0].1[0]);
        let line = &para.lines[0];
        let (first, last) = (para.content_span(line, 4), para.content_span(line, 6));
        let (left, right) = (around.x, around.right());
        assert!(left - reach > x(4) - 0.01 && right + reach < x(7) + 0.01, "{style:?} beside the letters around it");
        assert!(left + reach < first.0 + 0.01 && right - reach > last.0 + last.1 - 0.01, "{style:?} beside its own letters");
        assert!(around.y - reach > top - 0.01 && around.bottom() + reach < bottom + 0.01, "{style:?} in its line");
    }
}

#[test]
fn a_break_in_a_character_border_takes_none_of_its_room() {
    // The border's room is beside the last letter, inside the margin the text is aligned to.
    for align in [Align::Left, Align::Right] {
        let around = |to: usize| {
            let mut d = bordered("One two", 0..3, Border::single(WIDTH));
            let p = d.para_mut(StoryRef::Body, &Path::top(0)).unwrap();
            p.props.align = Some(align);
            p.insert_text(3, &LINE_BREAK.to_string(), &Default::default()).unwrap();
            d.format_range(&Pos::body(0, 0), &Pos::body(0, to), &|c| c.border = Some(Border::single(WIDTH))).unwrap();
            let (para, lines) = boxes(&d);
            assert!(lines[0].1[0].right() + WIDTH / 2.0 < para.lines[0].right + 0.01, "{align:?}: {:?}", lines[0].1);
            lines[0].1[0]
        };
        assert_eq!(around(4), around(3), "{align:?}");
    }
}
