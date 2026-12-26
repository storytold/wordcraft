//! Text boxes' text direction, alignment and linked boxes (Shape Format › Text).

#[allow(unused_imports)]
use crate::*;
use wordcraft_doc::props::{TextVert, VAlign};
use wordcraft_doc::{PartKind, Pos, TextBody, para_block};

fn lay(doc: &Document) -> DocLayout {
    let mut c = LayoutCache::new();
    layout(doc, &mut c, &LayoutOptions::default())
}

/// A text box `w` × `h` showing `text`, inline at the end of body paragraph `para`; its story id.
fn text_box(d: &mut Document, para: usize, text: &str, w: f32, h: f32, body: TextBody) -> u32 {
    text_box_with(d, para, text, w, h, body, Default::default())
}

/// [`text_box`] placed as `float` says.
fn text_box_with(d: &mut Document, para: usize, text: &str, w: f32, h: f32, body: TextBody, float: wordcraft_doc::para::Float) -> u32 {
    let id = d.add_part(PartKind::TextBox, vec![para_block(Paragraph::with_text(text, Default::default()))]);
    if let Some(p) = d.parts.get_mut(&id) {
        p.body = body;
    }
    let shape = InlineObject::Shape {
        kind: wordcraft_doc::para::ShapeKind::TextBox,
        w,
        h,
        fill: None,
        stroke: None,
        stroke_width: 1.0,
        float,
        story: Some(id),
        effects: Default::default(),
        freeform: None,
        extra: Default::default(),
    };
    let off = d.para(StoryRef::Body, &Path::top(para)).map_or(0, |p| p.len());
    d.insert_object(&Pos::body(para, off), shape, &Default::default()).unwrap();
    id
}

/// The lines of story `id` on the first page: (x, y, turn, l0, l1).
fn lines(l: &DocLayout, id: u32) -> Vec<(f32, f32, TextDirection, usize, usize)> {
    l.pages[0]
        .items
        .iter()
        .filter_map(|it| match it {
            Placed::Lines { story: StoryRef::Part(s), x, y, turn, l0, l1, .. } if *s == id => Some((*x, *y, *turn, *l0, *l1)),
            _ => None,
        })
        .collect()
}

fn frame_of(l: &DocLayout, id: u32) -> Rect {
    l.find_object(0, |o| o.text_box == Some(id)).unwrap().rect
}

/// The frame of the first box of a chain showing story `id` on page `page`: the topmost, then the
/// leftmost (the boxes after it show the same story).
fn first_frame(l: &DocLayout, page: usize, id: u32) -> Rect {
    let mut frames: Vec<Rect> = l.pages[page]
        .items
        .iter()
        .filter_map(|it| match it {
            Placed::Object { rect, text_box: Some(s), .. } if *s == id => Some(*rect),
            _ => None,
        })
        .collect();
    frames.sort_by(|a, b| (a.y, a.x).partial_cmp(&(b.y, b.x)).unwrap());
    frames[0]
}
#[test]
fn align_text_and_text_direction_place_the_text_in_the_box() {
    crate::test_fonts();
    let at = |body: TextBody| {
        let mut d = Document::from_text("x");
        let id = text_box(&mut d, 0, "Hi", 144.0, 144.0, body);
        let l = lay(&d);
        (lines(&l, id)[0], frame_of(&l, id))
    };
    let ((_, top, turn, ..), r) = at(TextBody::default());
    assert_eq!(turn, TextDirection::Horizontal);
    assert!((top - (r.y + BOX_INSET_Y)).abs() < 1.0, "top-aligned text starts under the top inset: {top} in {r:?}");
    let ((_, mid, ..), _) = at(TextBody { anchor: VAlign::Center, ..Default::default() });
    let ((_, bottom, ..), _) = at(TextBody { anchor: VAlign::Bottom, ..Default::default() });
    assert!(mid > top + 40.0 && bottom > mid + 40.0, "{top} {mid} {bottom}");
    assert!(bottom < r.bottom() - BOX_INSET_Y, "the line stays inside the box");
    // Rotated 90°: lines run down from the top right corner; 270°: up from the bottom left.
    let ((x, y, turn, ..), r) = at(TextBody { vert: TextVert::Vert, ..Default::default() });
    assert_eq!(turn, TextDirection::Down);
    assert!((x - (r.right() - BOX_INSET_X)).abs() < 1.0 && (y - (r.y + BOX_INSET_Y)).abs() < 1.0, "{x},{y} in {r:?}");
    let ((x, y, turn, ..), r) = at(TextBody { vert: TextVert::Vert270, anchor: VAlign::Bottom, ..Default::default() });
    assert_eq!(turn, TextDirection::Up);
    assert!(x > r.x + 100.0 && (y - (r.bottom() - BOX_INSET_Y)).abs() < 1.0, "bottom-aligned turned text sits at the far side: {x},{y} in {r:?}");
    // Stacked: one letter to a line, upright.
    let mut d = Document::from_text("x");
    let id = text_box(&mut d, 0, "Hi", 144.0, 144.0, TextBody { vert: TextVert::Stacked, ..Default::default() });
    let l = lay(&d);
    let (.., l0, l1) = lines(&l, id)[0];
    assert_eq!(l1 - l0, 2, "two letters, two lines");
}

#[test]
fn linked_boxes_continue_the_text() {
    crate::test_fonts();
    let mut d = Document::from_text("one\ntwo");
    let text = "Words that run on well past the first little box. ".repeat(6);
    let a = text_box(&mut d, 0, &text, 144.0, 48.0, TextBody::default());
    let b = text_box(&mut d, 1, "", 144.0, 400.0, TextBody::default());
    let unlinked = lay(&d);
    let shown = |l: &DocLayout| lines(l, a).iter().map(|(.., l0, l1)| l1 - l0).sum::<usize>();
    let in_a = shown(&unlinked);
    d.parts.get_mut(&a).unwrap().body.next = Some(b);
    let l = lay(&d);
    // Both boxes show (and edit) the first box's story.
    let frames: Vec<Rect> = l.pages[0]
        .items
        .iter()
        .filter_map(|it| match it {
            Placed::Object { rect, text_box: Some(s), .. } if *s == a => Some(*rect),
            _ => None,
        })
        .collect();
    assert_eq!(frames.len(), 2);
    let rb = frames[1];
    let ls = lines(&l, a);
    // The first box shows what fits; the second picks up at the next line, at its top.
    let (first, rest): (Vec<(f32, f32, TextDirection, usize, usize)>, Vec<_>) = ls.iter().partition(|(_, y, ..)| *y < rb.y);
    assert_eq!(first.iter().map(|(.., l0, l1)| l1 - l0).sum::<usize>(), in_a);
    let (_, y, _, l0, _) = rest[0];
    assert_eq!(l0, in_a, "continues with the first line the first box couldn't show");
    assert!((y - (rb.y + BOX_INSET_Y)).abs() < 1.0);
    // Every line shows once.
    let total = ls.iter().map(|(.., l0, l1)| l1 - l0).sum::<usize>();
    let all = l.pages[0].items.iter().find_map(|it| match it {
        Placed::Lines { story: StoryRef::Part(s), para, .. } if *s == a => Some(para.lines.len()),
        _ => None,
    });
    assert_eq!(Some(total), all);
}

/// #6770: a linked box sized as a share of the page or a margin takes its share of the chain's
/// text at the size it is drawn, as a box drawn that size by its own width does.
#[test]
fn a_linked_box_sized_by_a_share_splits_the_text_at_its_drawn_size() {
    use wordcraft_doc::para::{Float, RelSize, SizeFrom};
    crate::test_fonts();
    let text = "Words that run on well past the first little box. ".repeat(12);
    let chain = |rel: bool| {
        let mut d = Document::from_text("one\ntwo");
        let w = if rel { 72.0 } else { d.last_section.text_width() };
        let rel_w = rel.then_some(RelSize { from: SizeFrom::Margin, pct: 100_000 });
        let a = text_box_with(&mut d, 0, &text, w, 60.0, TextBody::default(), Float { rel_w, ..super::page_float(72.0, 72.0) });
        let b = text_box_with(&mut d, 1, "", 144.0, 400.0, TextBody::default(), super::page_float(72.0, 300.0));
        d.parts.get_mut(&a).unwrap().body.next = Some(b);
        let l = lay(&d);
        // The lines both boxes show: fewer when the first box takes more of the text.
        (first_frame(&l, 0, a).w, lines(&l, a).iter().map(|(.., l0, l1)| l1 - l0).sum::<usize>())
    };
    let (drawn_w, drawn) = chain(true);
    let (own_w, own) = chain(false);
    assert!((drawn_w - own_w).abs() < 0.01, "{drawn_w} {own_w}");
    assert_eq!(drawn, own, "the first box takes the text that fits the width it is drawn at");
}
#[test]
fn hostile_link_chains_stay_bounded() {
    crate::test_fonts();
    // Boxes linking in a circle show their own text; a box linking to itself too.
    let mut d = Document::from_text("one\ntwo\nthree");
    let a = text_box(&mut d, 0, "A", 72.0, 36.0, TextBody::default());
    let b = text_box(&mut d, 1, "B", 72.0, 36.0, TextBody::default());
    let c = text_box(&mut d, 2, "C", 72.0, 36.0, TextBody::default());
    d.parts.get_mut(&a).unwrap().body.next = Some(b);
    d.parts.get_mut(&b).unwrap().body.next = Some(a);
    d.parts.get_mut(&c).unwrap().body.next = Some(c);
    assert!(d.text_box_chains().is_empty());
    let l = lay(&d);
    for id in [a, b, c] {
        assert_eq!(lines(&l, id).len(), 1, "box {id} shows its own text");
    }
}

#[test]
fn own_margins_and_resize_to_fit_keep_the_text_in_view() {
    crate::test_fonts();
    // #743: a cover page's two-line box with no margins (`lIns="0"`…) is just tall enough for
    // its text; with Word's default margins its second line would be cut.
    let two = |h: f32, body: TextBody| {
        let mut d = Document::from_text("x");
        let id = text_box(&mut d, 0, "One", 144.0, h, body);
        d.parts.get_mut(&id).unwrap().blocks =
            vec![para_block(Paragraph::with_text("One", Default::default())), para_block(Paragraph::with_text("Two", Default::default()))];
        let l = lay(&d);
        let shown: usize = lines(&l, id).iter().map(|(.., l0, l1)| l1 - l0).sum();
        (shown, lines(&l, id).first().map(|(x, y, ..)| (*x, *y)), frame_of(&l, id))
    };
    // How deep the two lines reach without margins, from a box with room to spare.
    let zero = TextBody { inset: Some([0; 4]), ..Default::default() };
    let mut d = Document::from_text("x");
    let id = text_box(&mut d, 0, "One", 144.0, 400.0, zero);
    d.parts.get_mut(&id).unwrap().blocks =
        vec![para_block(Paragraph::with_text("One", Default::default())), para_block(Paragraph::with_text("Two", Default::default()))];
    let l = lay(&d);
    let r = frame_of(&l, id);
    let need = l.pages[0]
        .items
        .iter()
        .filter_map(|it| match it {
            Placed::Lines { story: StoryRef::Part(s), para, l0, l1, y, .. } if *s == id => {
                let (first, last) = (para.lines.get(*l0)?, para.lines.get(l1.checked_sub(1)?)?);
                Some(y + last.top + last.height - first.top - r.y)
            }
            _ => None,
        })
        .fold(0.0f32, f32::max);
    assert!(need > 10.0, "{need}");
    let (shown, at, r) = two(need + 1.0, zero);
    assert_eq!(shown, 2, "both lines fit without margins");
    let (x, y) = at.unwrap();
    assert!((x - r.x).abs() < 0.5 && (y - r.y).abs() < 0.5, "text starts at the box's corner: {x},{y} in {r:?}");
    assert_eq!(two(need + 1.0, TextBody::default()).0, 1, "Word's default margins cut the second line");
    let (shown, ..) = two(need / 2.0, TextBody { auto_fit: true, ..Default::default() });
    assert_eq!(shown, 2, "a box that resizes to fit its text shows it all");
    // Hostile margins wider than the box still lay out.
    let (shown, ..) = two(20.0, TextBody { inset: Some([u32::MAX; 4]), ..Default::default() });
    assert!(shown >= 1);
}

/// An auto-fit inline box shrinks to its three lines and keeps the explicit page break on page
/// one; a fixed 10 cm box keeps its saved height and pushes the break and following text to
/// later pages.
#[test]
fn inline_box_that_resizes_to_fit_takes_its_texts_height() {
    // #2791: an inline box with Resize shape to fit text, saved 10 cm tall around three short
    // lines, shrinks to them as in Word; the page break after it stays on the first page.
    let brk = wordcraft_doc::para::PAGE_BREAK;
    let doc = |auto_fit: bool| {
        let filler: Vec<String> = (1..=FILLER).map(|i| format!("Filler line {i}")).collect();
        let mut d = super::pagination_fixture_document(&format!("{}\n\n\n{brk}\nSecond page text.", filler.join("\n")));
        // Exact spacing is only for the filler/short text. The object paragraph must retain
        // automatic spacing so its inline box really contributes its physical height.
        d.para_mut(StoryRef::Body, &Path::top(FILLER)).unwrap().props.line_spacing = Some(wordcraft_doc::props::LineSpacing::Multiple(1.15));
        let probe = lay(&d);
        super::assert_pagination_fixture_font(&probe);
        let body_para = |layout: &DocLayout, index: usize| {
            layout
                .pages
                .iter()
                .enumerate()
                .find_map(|(page, p)| {
                    p.items.iter().find_map(|it| match it {
                        Placed::Lines { story: StoryRef::Body, path, para, y, .. } if path.0 == [index as u32] => {
                            Some((page, *y, para.height, para.rp.space_after))
                        }
                        _ => None,
                    })
                })
                .unwrap()
        };
        let (anchor_page, anchor_y, _, _) = body_para(&probe, FILLER);
        assert_eq!(anchor_page, 0, "all twenty-two original filler paragraphs must precede the box on page one");
        assert_eq!(d.body.len(), FILLER + 4, "all original blank, break and following paragraphs remain");
        assert_eq!(d.para(StoryRef::Body, &Path::top(FILLER + 1)).unwrap().text, "");
        assert_eq!(d.para(StoryRef::Body, &Path::top(FILLER + 2)).unwrap().text, brk.to_string());
        let available = probe.pages[0].body.bottom() - anchor_y;
        let (_, _, blank_h, blank_after) = body_para(&probe, FILLER + 1);
        let (_, _, break_h, break_after) = body_para(&probe, FILLER + 2);
        let id = text_box(&mut d, FILLER, "", 453.5, 283.46, TextBody { auto_fit, anchor: VAlign::Center, ..Default::default() });
        d.parts.get_mut(&id).unwrap().blocks = (1..=3)
            .map(|i| {
                let mut p = Paragraph::with_text(&format!("Text box line {i}"), Default::default());
                p.props.line_spacing = Some(wordcraft_doc::props::LineSpacing::Exactly(14.0));
                p.props.space_before = Some(0.0);
                p.props.space_after = Some(8.0);
                para_block(p)
            })
            .collect();
        let l = lay(&d);
        super::assert_pagination_fixture_font(&l);
        let (object_page, r) = l
            .pages
            .iter()
            .enumerate()
            .find_map(|(page, p)| {
                p.items.iter().find_map(|it| match it {
                    Placed::Object { rect, text_box: Some(s), .. } if *s == id => Some((page, *rect)),
                    _ => None,
                })
            })
            .unwrap();
        let (_, _, object_line_h, object_after) = body_para(&l, FILLER);
        let needed = object_line_h + object_after + blank_h + blank_after + break_h + break_after;
        assert!(available > 0.0, "the box anchor must have measured space available");
        if auto_fit {
            assert!(needed < available - 1.0, "auto-fit box plus blank and break need {needed}pt, only {available}pt available");
        } else {
            assert!(r.h > available + 1.0, "the fixed 10cm box itself must exceed the {available}pt remaining");
        }
        let shown: Vec<_> = l
            .pages
            .iter()
            .flat_map(|p| &p.items)
            .filter_map(|it| match it {
                Placed::Lines { story: StoryRef::Part(s), path, l0, l1, .. } if *s == id => Some((path.0.clone(), l1 - l0)),
                _ => None,
            })
            .collect();
        assert_eq!(shown.iter().map(|(_, count)| count).sum::<usize>(), 3, "all three original text-box paragraphs remain visible");
        assert_eq!(shown.iter().map(|(path, _)| path.clone()).collect::<Vec<_>>(), vec![vec![0], vec![1], vec![2]]);
        assert_eq!(object_page, usize::from(!auto_fit), "the real inline box moves only when its saved height cannot fit");
        assert_eq!(body_para(&l, FILLER + 2).0, usize::from(!auto_fit), "the explicit page break follows the box on its page");
        assert_eq!(body_para(&l, FILLER + 3).0, if auto_fit { 1 } else { 2 }, "the following text stays after the explicit break");
        (l.pages.len(), r, d, l)
    };
    let (pages, r, d, l) = doc(true);
    assert!(
        r.h > 3.0 * 12.0 && r.h < 80.0,
        "the box fits its three lines: {r:?}{}",
        super::pagination_fixture_diagnostics("inline_autofit/height", Some(&d), &l)
    );
    assert_eq!(
        pages,
        2,
        "the page break stays on the first page; filler={FILLER} box={r:?}{}",
        super::pagination_fixture_diagnostics("inline_autofit/pages", Some(&d), &l)
    );
    let (pages, saved, d, l) = doc(false);
    assert_eq!(
        pages,
        3,
        "a box keeping its 10 cm pushes the page break over; filler={FILLER} box={saved:?}{}",
        super::pagination_fixture_diagnostics("inline_fixed/pages", Some(&d), &l)
    );
    assert!(
        (saved.h - 283.46).abs() < 1.0,
        "without auto-fit the box keeps its saved height: {saved:?}{}",
        super::pagination_fixture_diagnostics("inline_fixed/height", Some(&d), &l)
    );
}

/// Filler paragraphs before the box in [`inline_box_that_resizes_to_fit_takes_its_texts_height`]:
/// enough that a 10 cm box no longer leaves room for the page break on the first page, while the
/// box fitted to its three lines does (a paragraph of only a page break that doesn't fit goes to
/// the next page, as in Word).
const FILLER: usize = 20;

/// #5060: a warped text box inside a group (WordArt in a Word 2007 locked canvas) is drawn bent
/// and stretched over its frame, as one on its own is, by the PDF export too (it draws the page
/// one item at a time); without the warp its text is plain.
#[test]
fn a_warped_text_box_in_a_group_is_drawn_bent() {
    use kurbo::Shape as _;
    use wordcraft_doc::para::{Anchor, Float, GroupChild, ShapeKind, Wrap};
    let drawn = |warp: Option<wordcraft_doc::wordart::TextWarp>| {
        let mut d = Document::from_text("Under the group.");
        let id = d.add_part(PartKind::TextBox, vec![para_block(Paragraph::with_text("Wide", Default::default()))]);
        let member = InlineObject::Shape {
            kind: ShapeKind::TextBox,
            w: 200.0,
            h: 60.0,
            fill: None,
            stroke: None,
            stroke_width: 0.0,
            float: Float::default(),
            story: Some(id),
            effects: Default::default(),
            freeform: None,
            extra: wordcraft_doc::connector::ShapeExtra { warp, ..Default::default() },
        };
        let float = Float { wrap: Wrap::InFrontOfText, h_rel: Anchor::Column, v_rel: Anchor::Paragraph, x: 20.0, y: 20.0, ..Default::default() };
        let group = InlineObject::Group {
            w: 240.0,
            h: 100.0,
            float,
            ch_w: 240.0,
            ch_h: 100.0,
            children: vec![GroupChild { x: 20.0, y: 20.0, obj: member }],
            canvas: None,
        };
        d.insert_object(&Pos::body(0, 0), group, &Default::default()).unwrap();
        let l = lay(&d);
        let page = &l.pages[0];
        let arts = |draws: Vec<crate::display::Draw>| {
            draws
                .into_iter()
                .filter_map(|i| match i {
                    crate::display::Draw::Art { path, .. } => Some(path.bounding_box()),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        // The page as drawn on screen, and one item at a time as the PDF export draws it.
        let shown = crate::display::ItemDisplay::new(&d, page);
        let opts = Default::default();
        let per_item = page.header.iter().chain(&page.footer).chain(&page.items).flat_map(|it| shown.draws(it, &opts)).collect();
        (arts(crate::display::page_display(&d, page, &opts)), arts(per_item))
    };
    let (bent, per_item) = drawn(wordcraft_doc::wordart::TextWarp::new("textChevron"));
    let [art] = bent.as_slice() else { panic!("one bent text: {bent:?}") };
    // Stretched over the 200 pt frame inside its 7.2 pt margins.
    assert!((art.width() - 185.6).abs() < 2.0, "{art:?}");
    assert_eq!(per_item, bent, "the PDF export draws it bent too");
    assert_eq!(drawn(None), (Vec::new(), Vec::new()), "plain text without a warp");
}

/// A floating box that resizes to fit its text takes its text's height too, both where it is
/// drawn and the room the text beside it wraps around (an OpenDocument frame without a height).
#[test]
fn floating_box_that_resizes_to_fit_takes_its_texts_height() {
    use wordcraft_doc::para::{Float, Wrap};
    let rect = |auto_fit: bool, h: f32| {
        let mut d = Document::from_text("Beside the box the text runs on and on and on.");
        let id = text_box(&mut d, 0, "Inside", 144.0, h, TextBody { auto_fit, ..Default::default() });
        if let Some(Block::Para(p)) = d.body.get_mut(0).map(std::sync::Arc::make_mut)
            && let Some(InlineObject::Shape { float, .. }) = p.objects.first_mut()
        {
            *float = Float { wrap: Wrap::Square, ..Default::default() };
        }
        frame_of(&lay(&d), id)
    };
    let fixed = rect(false, 1.0);
    assert!(fixed.h < 2.0, "a box that keeps its height: {fixed:?}");
    let grown = rect(true, 1.0);
    assert!(grown.h > 15.0 && grown.h < 30.0, "one line and the margins: {grown:?}");
    let shrunk = rect(true, 300.0);
    assert!((shrunk.h - grown.h).abs() < 0.5, "{shrunk:?} {grown:?}");
}

/// #4250: on a later page of its paragraph, a floating box that resizes to fit its text takes its
/// text's height too.
#[test]
fn a_floating_box_on_a_later_page_of_its_paragraph_fits_its_text() {
    let mut d = Document::from_text(&"The quick brown fox jumps over the lazy dog. ".repeat(400));
    let float = wordcraft_doc::para::Float { wrap: wordcraft_doc::para::Wrap::Square, ..Default::default() };
    let id = text_box_with(&mut d, 0, "Inside", 144.0, 1.0, TextBody { auto_fit: true, ..Default::default() }, float);
    let l = lay(&d);
    assert!(l.pages.len() >= 3, "pages {}", l.pages.len());
    let hit = l.find_object(0, |o| o.text_box == Some(id)).unwrap();
    assert!(hit.page > 0, "drawn on the page of its anchor");
    assert!(hit.rect.h > 15.0 && hit.rect.h < 30.0, "one line and the margins: {:?}", hit.rect);
}

#[test]
fn a_turned_linked_box_turns_only_its_own_lines() {
    // Linked boxes show the first box's story; turning the second box turns the lines it shows,
    // not the ones the first box shows (on screen and drawn item by item, as PDF export draws).
    let mut d = Document::from_text("one\ntwo");
    let text = "Words that run on well past the first little box. ".repeat(6);
    let a = text_box(&mut d, 0, &text, 144.0, 48.0, TextBody::default());
    let float = wordcraft_doc::para::Float { wrap: wordcraft_doc::para::Wrap::Square, x: 20.0, y: 300.0, rot: 30.0, ..Default::default() };
    let b = text_box_with(&mut d, 1, "", 144.0, 400.0, TextBody::default(), float);
    d.parts.get_mut(&a).unwrap().body.next = Some(b);
    let l = lay(&d);
    // (Words drawn turned, words drawn upright.)
    let turned_texts = |draws: &[display::Draw]| -> (bool, bool) {
        let mut inside = String::new();
        let mut outside = String::new();
        for x in draws {
            match x {
                display::Draw::Rotated { items, .. } => items.iter().for_each(|g| {
                    if let display::Draw::Glyphs { text, .. } = g {
                        inside.push_str(text)
                    }
                }),
                display::Draw::Glyphs { text, .. } => outside.push_str(text),
                _ => {}
            }
        }
        (inside.contains("Words"), outside.contains("Words"))
    };
    let page = display::page_display(&d, &l.pages[0], &display::DisplayOptions::default());
    assert_eq!(turned_texts(&page), (true, true), "the first box's lines stay upright, the second's turn");
    let shown = display::ItemDisplay::new(&d, &l.pages[0]);
    let items: Vec<display::Draw> = l.pages[0].items.iter().flat_map(|it| shown.draws(it, &Default::default())).collect();
    assert_eq!(turned_texts(&items), (true, true));
}

#[test]
fn a_clipped_line_in_a_turned_box_is_drawn_once_turned_and_clipped() {
    // Lines in a cell cut off at its edge (an exact-height row) inside a turned text box: drawn
    // once, clipped, inside the box's turn (it was drawn upright and clipped, and again turned).
    let mut d = Document::from_text("one");
    let text = "Words in the box.";
    let float = wordcraft_doc::para::Float { wrap: wordcraft_doc::para::Wrap::Square, x: 20.0, y: 100.0, rot: 30.0, ..Default::default() };
    let b = text_box_with(&mut d, 0, text, 144.0, 200.0, TextBody::default(), float);
    let l = lay(&d);
    let mut page = l.pages[0].clone();
    let in_box: Vec<usize> = page
        .items
        .iter()
        .enumerate()
        .filter(|(_, it)| matches!(it, Placed::Lines { story: StoryRef::Part(s), .. } if *s == b))
        .map(|(i, _)| i)
        .collect();
    // Its lines taken as ones in a clipped cell (table 5, row 0, cell 0).
    let Some(Placed::Lines { path, .. }) = in_box.first().and_then(|&i| page.items.get_mut(i)) else { panic!("the box has no lines") };
    *path = wordcraft_doc::Path(vec![5, 0, 0, 0]);
    let rect = Rect::new(0.0, 0.0, 1000.0, 1000.0);
    page.items.push(Placed::Cell {
        rect,
        covered: false,
        table: wordcraft_doc::Path(vec![5]),
        row: 0,
        cell: 0,
        story: StoryRef::Part(b),
        clip: true,
    });
    let draws = display::page_display(&d, &page, &display::DisplayOptions::default());
    let upright_clips = draws.iter().filter(|x| matches!(x, display::Draw::Clip { .. })).count();
    let turned_clips: usize = draws
        .iter()
        .map(|x| match x {
            display::Draw::Rotated { items, .. } => items.iter().filter(|g| matches!(g, display::Draw::Clip { .. })).count(),
            _ => 0,
        })
        .sum();
    assert_eq!((upright_clips, turned_clips), (0, 1));
}

/// #6770: a text box that resizes to fit its text, its width a share of the page or a margin, is as
/// tall as its text at the width it is drawn at.
#[test]
fn a_fitted_box_sized_by_a_share_fits_its_text_at_its_drawn_width() {
    use wordcraft_doc::para::{Float, RelSize, SizeFrom};
    crate::test_fonts();
    let text = "Words that run on well past a narrow box. ".repeat(6);
    let fitted = |rel: bool| {
        let mut d = Document::from_text("one");
        let w = if rel { 72.0 } else { d.last_section.text_width() };
        let rel_w = rel.then_some(RelSize { from: SizeFrom::Margin, pct: 100_000 });
        let body = TextBody { auto_fit: true, ..Default::default() };
        let id = text_box_with(&mut d, 0, &text, w, 20.0, body, Float { rel_w, ..super::page_float(72.0, 72.0) });
        let r = frame_of(&lay(&d), id);
        (r.w, r.h)
    };
    let (drawn, own) = (fitted(true), fitted(false));
    assert!((drawn.0 - own.0).abs() < 0.01 && (drawn.1 - own.1).abs() < 0.01, "{drawn:?}, not {own:?}");
}

/// #6770: a linked box in line with text keeps its own size whatever share of the page or a margin
/// it holds: it is drawn at that size, and its part of the text is split there.
#[test]
fn an_inline_linked_box_splits_the_text_at_its_own_size() {
    use wordcraft_doc::para::{Float, RelSize, SizeFrom};
    crate::test_fonts();
    let text = "Words that run on well past the first little box. ".repeat(12);
    let chain = |rel: bool| {
        let mut d = Document::from_text("one\ntwo");
        let rel_w = rel.then_some(RelSize { from: SizeFrom::Margin, pct: 100_000 });
        let a = text_box_with(&mut d, 0, &text, 72.0, 60.0, TextBody::default(), Float { rel_w, ..Default::default() });
        let b = text_box_with(&mut d, 1, "", 144.0, 400.0, TextBody::default(), super::page_float(72.0, 300.0));
        d.parts.get_mut(&a).unwrap().body.next = Some(b);
        let l = lay(&d);
        (first_frame(&l, 0, a).w, lines(&l, a).iter().map(|(.., l0, l1)| l1 - l0).sum::<usize>())
    };
    let (shared_w, shared) = chain(true);
    assert!((shared_w - 72.0).abs() < 0.01, "{shared_w}");
    assert_eq!(shared, chain(false).1);
}

/// #6770: a linked box on an even page, sized as a share of the inside margin, takes its part of
/// the text at its size there: with a left margin of 90 pt and a right one of 54, the inside one
/// is 90 pt on page 2 (54 on an odd page).
#[test]
fn a_linked_box_on_an_even_page_splits_the_text_at_its_size_there() {
    use wordcraft_doc::para::{Float, RelSize, SizeFrom};
    crate::test_fonts();
    let text = "Words that run on well past the first little box. ".repeat(12);
    let chain = |rel: bool| {
        let mut d = Document::from_text("one\ntwo\nthree");
        d.last_section.margin_left = 90.0;
        d.last_section.margin_right = 54.0;
        d.para_mut(StoryRef::Body, &Path::top(1)).unwrap().props.page_break_before = Some(true);
        let w = if rel { 20.0 } else { 90.0 };
        let rel_w = rel.then_some(RelSize { from: SizeFrom::InsideMargin, pct: 100_000 });
        let a = text_box_with(&mut d, 1, &text, w, 200.0, TextBody::default(), Float { rel_w, ..super::page_float(0.0, 72.0) });
        let b = text_box_with(&mut d, 2, "", 144.0, 400.0, TextBody::default(), super::page_float(200.0, 300.0));
        d.parts.get_mut(&a).unwrap().body.next = Some(b);
        let l = lay(&d);
        let w = first_frame(&l, 1, a).w;
        let shown: usize = l.pages[1]
            .items
            .iter()
            .filter_map(|it| match it {
                Placed::Lines { story: StoryRef::Part(s), l0, l1, .. } if *s == a => Some(l1 - l0),
                _ => None,
            })
            .sum();
        (w, shown)
    };
    let (drawn_w, drawn) = chain(true);
    let (own_w, own) = chain(false);
    assert_eq!(drawn_w, own_w, "drawn 90 pt wide on page 2");
    assert!(drawn > 0);
    assert_eq!(drawn, own, "the first box takes the text that fits it on page 2");
}

/// #9786: a linked box in a header sized as a share of the margin takes its part of the chain's
/// text at the size it is drawn in the header, as a box that size by its own width does.
#[test]
fn a_linked_box_in_a_header_sized_by_a_share_splits_the_text_at_its_drawn_size() {
    use wordcraft_doc::para::{Float, RelSize, SizeFrom};
    crate::test_fonts();
    let text = "Words that run on well past the first little box. ".repeat(12);
    let chain = |rel: bool| {
        let mut d = Document::from_text("one\ntwo");
        let w = if rel { 72.0 } else { d.last_section.text_width() };
        let rel_w = rel.then_some(RelSize { from: SizeFrom::Margin, pct: 100_000 });
        let a = text_box_with(&mut d, 0, &text, w, 60.0, TextBody::default(), Float { rel_w, ..super::page_float(72.0, 72.0) });
        let b = text_box_with(&mut d, 1, "", 144.0, 400.0, TextBody::default(), super::page_float(72.0, 300.0));
        d.parts.get_mut(&a).unwrap().body.next = Some(b);
        // Both boxes' paragraphs become the header's.
        let blocks = std::mem::replace(&mut d.body, Document::from_text("body").body);
        let hid = d.add_part(PartKind::Header, blocks);
        d.last_section.headers.default = Some(hid);
        let l = lay(&d);
        let header = &l.pages[0].header;
        let w = header
            .iter()
            .filter_map(|it| match it {
                Placed::Object { rect, text_box: Some(s), .. } if *s == a => Some(*rect),
                _ => None,
            })
            .min_by(|p, q| (p.y, p.x).partial_cmp(&(q.y, q.x)).unwrap())
            .unwrap()
            .w;
        // The lines both boxes show: fewer when the first box takes more of the text.
        let shown: usize = header
            .iter()
            .filter_map(|it| match it {
                Placed::Lines { story: StoryRef::Part(s), l0, l1, .. } if *s == a => Some(l1 - l0),
                _ => None,
            })
            .sum();
        (w, shown)
    };
    let (drawn_w, drawn) = chain(true);
    let (own_w, own) = chain(false);
    assert!((drawn_w - own_w).abs() < 0.01, "{drawn_w} {own_w}");
    assert!(drawn > 0);
    assert_eq!(drawn, own, "the first box takes the text that fits the width it is drawn at in the header");
}

/// The width the first of two linked boxes is drawn at in the header of page `page`, and the
/// lines of the chain's text it shows. The first box is sized as a share of the inside margin
/// (`rel`), else is `fixed` wide; the page's left and right margins are 36 and 108 pt. `place`
/// gives the header part to the sections of a two-paragraph body.
fn first_header_box(rel: bool, fixed: f32, page: usize, place: impl Fn(&mut Document, u32)) -> (f32, usize) {
    use wordcraft_doc::para::{Float, RelSize, SizeFrom};
    crate::test_fonts();
    let text = "Words that run on well past the first little box. ".repeat(12);
    let mut d = Document::from_text(
        "one
two",
    );
    d.last_section.margin_left = 36.0;
    d.last_section.margin_right = 108.0;
    let w = if rel { 72.0 } else { fixed };
    let rel_w = rel.then_some(RelSize { from: SizeFrom::InsideMargin, pct: 100_000 });
    let a = text_box_with(&mut d, 0, &text, w, 60.0, TextBody::default(), Float { rel_w, ..super::page_float(0.0, 72.0) });
    let b = text_box_with(&mut d, 1, "", 144.0, 400.0, TextBody::default(), super::page_float(200.0, 300.0));
    d.parts.get_mut(&a).unwrap().body.next = Some(b);
    let blocks = std::mem::replace(
        &mut d.body,
        Document::from_text(
            "body
more",
        )
        .body,
    );
    let hid = d.add_part(PartKind::Header, blocks);
    place(&mut d, hid);
    let l = lay(&d);
    let header = &l.pages[page].header;
    let w = header
        .iter()
        .filter_map(|it| match it {
            Placed::Object { rect, text_box: Some(s), .. } if *s == a => Some(*rect),
            _ => None,
        })
        .min_by(|p, q| (p.y, p.x).partial_cmp(&(q.y, q.x)).unwrap())
        .unwrap()
        .w;
    let shown: usize = header
        .iter()
        .filter_map(|it| match it {
            Placed::Lines { story: StoryRef::Part(s), l0, l1, .. } if *s == a => Some(l1 - l0),
            _ => None,
        })
        .sum();
    (w, shown)
}

/// Ends the first section of `d` after its first paragraph, with the last section's props changed
/// by `f`.
fn split_section(d: &mut Document, f: impl Fn(&mut wordcraft_doc::section::SectionProps)) {
    let mut s = d.last_section.clone();
    f(&mut s);
    d.para_mut(StoryRef::Body, &Path::top(0)).unwrap().section = Some(Box::new(s));
}

/// #9786 review: a linked box in a section's first-page header, sized as a share of the inside
/// margin, takes its part of the text at its size on that page when the section's numbers start
/// at 2: the inside margin is then the left one, 36 pt (108 pt on an odd page).
#[test]
fn a_linked_box_in_a_first_page_header_numbered_even_splits_the_text_at_its_size_there() {
    let place = |d: &mut Document, hid: u32| {
        d.last_section.title_page = true;
        d.last_section.page_num_start = Some(2);
        d.last_section.headers.first = Some(hid);
    };
    let (drawn_w, drawn) = first_header_box(true, 0.0, 0, place);
    let (own_w, own) = first_header_box(false, 36.0, 0, place);
    assert!((drawn_w - own_w).abs() < 0.01, "{drawn_w} {own_w}");
    assert!(drawn > 0);
    assert_eq!(drawn, own, "the first box takes the text that fits the width it is drawn at on page 2");
}

/// #10411 review: an odd-page section whose numbers are set to start at 2 starts at 3, so a
/// linked box in its first-page header, sized by the inside margin, splits the text at its size
/// on an odd page (108 pt).
#[test]
fn a_linked_box_in_a_first_page_header_of_an_odd_page_section_numbered_from_2_splits_at_its_odd_size() {
    let place = |d: &mut Document, hid: u32| {
        split_section(d, |_| {});
        d.last_section.start = SectionStart::OddPage;
        d.last_section.title_page = true;
        d.last_section.page_num_start = Some(2);
        d.last_section.headers.first = Some(hid);
    };
    let (drawn_w, drawn) = first_header_box(true, 0.0, 1, place);
    let (own_w, own) = first_header_box(false, 108.0, 1, place);
    assert!((drawn_w - own_w).abs() < 0.01, "{drawn_w} {own_w}");
    assert!(drawn > 0);
    assert_eq!(drawn, own, "the first box takes the text that fits the width it is drawn at on page 3");
}

/// #10411 review: an even-page section with a different first page and no restart of its numbers
/// begins on an even page, so a linked box in its first-page header, sized by the inside margin,
/// splits the text at its size there (36 pt).
#[test]
fn a_linked_box_in_a_first_page_header_of_an_even_page_section_without_restart_splits_at_its_even_size() {
    let place = |d: &mut Document, hid: u32| {
        split_section(d, |_| {});
        d.last_section.start = SectionStart::EvenPage;
        d.last_section.title_page = true;
        d.last_section.headers.first = Some(hid);
    };
    let (drawn_w, drawn) = first_header_box(true, 0.0, 1, place);
    let (own_w, own) = first_header_box(false, 36.0, 1, place);
    assert!((drawn_w - own_w).abs() < 0.01, "{drawn_w} {own_w}");
    assert!(drawn > 0);
    assert_eq!(drawn, own, "the first box takes the text that fits the width it is drawn at on page 2");
}

/// #10411 review: a first-page header named by a section without a different first page, so not
/// shown there, takes its size from the later section that inherits it and shows it: there
/// numbered from 1, an odd page (108 pt), not from 2 as the section naming it.
#[test]
fn a_linked_box_in_an_inherited_first_page_header_splits_at_its_size_where_it_shows() {
    let place = |d: &mut Document, hid: u32| {
        split_section(d, |s| {
            s.page_num_start = Some(2);
            s.headers.first = Some(hid);
        });
        d.last_section.title_page = true;
        d.last_section.page_num_start = Some(1);
    };
    let (drawn_w, drawn) = first_header_box(true, 0.0, 1, place);
    let (own_w, own) = first_header_box(false, 108.0, 1, place);
    assert!((drawn_w - own_w).abs() < 0.01, "{drawn_w} {own_w}");
    assert!(drawn > 0);
    assert_eq!(drawn, own, "the first box takes the text that fits the width it is drawn at in the section showing it");
}

/// #10411 review: a section with a different first page that starts continuously on the page
/// before shows no first-page header, so the header it inherits takes its size from the later
/// section that starts a page and shows it: numbered from 1 there, an odd page (108 pt), not
/// from 2 as the continuous section.
#[test]
fn a_linked_box_in_a_first_page_header_skips_a_continuous_section_that_does_not_show_it() {
    let place = |d: &mut Document, hid: u32| {
        d.body = Document::from_text("body\nmore\nend").body;
        split_section(d, |s| s.headers.first = Some(hid));
        let mut b = d.last_section.clone();
        b.start = SectionStart::Continuous;
        b.title_page = true;
        b.page_num_start = Some(2);
        d.para_mut(StoryRef::Body, &Path::top(1)).unwrap().section = Some(Box::new(b));
        d.last_section.start = SectionStart::NextPage;
        d.last_section.title_page = true;
        d.last_section.page_num_start = Some(1);
    };
    let (drawn_w, drawn) = first_header_box(true, 0.0, 1, place);
    let (own_w, own) = first_header_box(false, 108.0, 1, place);
    assert!((drawn_w - own_w).abs() < 0.01, "{drawn_w} {own_w}");
    assert!(drawn > 0);
    assert_eq!(drawn, own, "the first box takes the text that fits the width it is drawn at in the section showing it");
}

/// A shared first-page part is first shown by a section that starts on a page despite its
/// continuous/next-column break. Return the drawn width and the end of the first box's text.
fn shared_first_part_box(start: SectionStart, footer: bool, relative: bool, fixed: f32) -> (f32, usize) {
    use wordcraft_doc::para::{Float, RelSize, SizeFrom};
    crate::test_fonts();
    let mut d = Document::from_text("one\ntwo");
    let text = "Words that run on well past the first little box. ".repeat(12);
    let rel_w = relative.then_some(RelSize { from: SizeFrom::InsideMargin, pct: 100_000 });
    let a = text_box_with(
        &mut d,
        0,
        &text,
        if relative { 72.0 } else { fixed },
        60.0,
        TextBody::default(),
        Float { rel_w, ..super::page_float(0.0, 72.0) },
    );
    let b = text_box_with(&mut d, 1, "", 144.0, 400.0, TextBody::default(), super::page_float(200.0, 300.0));
    d.parts.get_mut(&a).unwrap().body.next = Some(b);
    let blocks = std::mem::replace(&mut d.body, Document::from_text("before\nmiddle\nafter").body);
    let part = d.add_part(if footer { PartKind::Footer } else { PartKind::Header }, blocks);
    let mut first = d.last_section.clone();
    if footer {
        first.footers.first = Some(part);
    } else {
        first.headers.first = Some(part);
    }
    let mut middle = d.last_section.clone();
    middle.start = start;
    middle.title_page = true;
    middle.margin_left = 48.0;
    middle.margin_right = 120.0;
    d.para_mut(StoryRef::Body, &Path::top(0)).unwrap().section = Some(Box::new(first));
    d.para_mut(StoryRef::Body, &Path::top(1)).unwrap().section = Some(Box::new(middle));
    if start == SectionStart::Continuous {
        d.para_mut(StoryRef::Body, &Path::top(1)).unwrap().props.page_break_before = Some(true);
    }
    d.last_section.start = SectionStart::NextPage;
    d.last_section.title_page = true;
    d.last_section.margin_left = 72.0;
    d.last_section.margin_right = 180.0;
    let l = lay(&d);
    let page = l.pages.iter().find(|p| p.section == 1 && p.hf_slot == HfSlot::First).expect("middle section begins a page");
    assert!(page.number.is_multiple_of(2), "the inside margin is on the left on this page");
    assert_eq!(if footer { page.footer_story } else { page.header_story }, Some(part));
    let later = l.pages.iter().find(|p| p.section == 2 && p.hf_slot == HfSlot::First).expect("last section begins a page");
    assert!(!later.number.is_multiple_of(2), "the later inside margin is on the right");
    assert_eq!(if footer { later.footer_story } else { later.header_story }, Some(part));
    let items = if footer { &page.footer } else { &page.header };
    let width = items
        .iter()
        .find_map(|it| match it {
            Placed::Object { rect, text_box: Some(s), .. } if *s == a => Some(rect.w),
            _ => None,
        })
        .expect("first linked box is drawn");
    let end = items
        .iter()
        .filter_map(|it| match it {
            Placed::Lines { story: StoryRef::Part(s), para, l1, .. } if *s == a => {
                l1.checked_sub(1).and_then(|k| para.lines.get(k)).map(|line| line.stop)
            }
            _ => None,
        })
        .max()
        .expect("first box shows text");
    (width, end)
}

#[test]
fn linked_boxes_in_shared_first_parts_split_at_the_first_rendered_sections_width() {
    for start in [SectionStart::Continuous, SectionStart::NextColumn] {
        for footer in [false, true] {
            let (drawn_w, drawn) = shared_first_part_box(start, footer, true, 0.0);
            let (own_w, own) = shared_first_part_box(start, footer, false, 48.0);
            let (_, later) = shared_first_part_box(start, footer, false, 180.0);
            assert!((drawn_w - own_w).abs() < 0.01 && (own_w - 48.0).abs() < 0.01, "{drawn_w} {own_w}");
            assert_ne!(own, later, "the later section's width must split the text differently");
            assert_eq!(drawn, own, "the first rendered part uses its page's section");
        }
    }
}

/// #6770 review: a text box that fits its text keeps the height of its text whatever share of a
/// height it holds (Word for Windows: five lines 120.95 pt high where half the margin is 346.9 pt).
#[test]
fn a_fitted_box_keeps_its_text_height_over_a_share_of_a_height() {
    use wordcraft_doc::para::{Float, RelSize, SizeFrom};
    crate::test_fonts();
    let text = "Words that run on well past a narrow box. ".repeat(3);
    let fitted = |rel: bool| {
        let mut d = Document::from_text("one");
        let rel_h = rel.then_some(RelSize { from: SizeFrom::Margin, pct: 50_000 });
        let body = TextBody { auto_fit: true, ..Default::default() };
        let id = text_box_with(&mut d, 0, &text, 144.0, 20.0, body, Float { rel_h, ..super::page_float(72.0, 72.0) });
        frame_of(&lay(&d), id).h
    };
    let (shared, own) = (fitted(true), fitted(false));
    assert!((shared - own).abs() < 0.01 && own < 200.0, "{shared}, not {own}");
}

/// Paragraph `text` with `o` after it.
fn para_with(text: &str, o: InlineObject) -> std::sync::Arc<Block> {
    let mut p = Paragraph::with_text(text, Default::default());
    p.insert_object(text.len(), o, &Default::default()).unwrap();
    para_block(p)
}

/// The drawings (`true`) and text runs (`false`) among `draws`, each with the innermost clip it is
/// drawn in, in page coordinates.
fn cuts(draws: &[display::Draw], clip: Option<Rect>, out: &mut Vec<(bool, Option<Rect>)>) {
    use display::Draw;
    use wordcraft_doc::para::ShapeKind;
    for d in draws {
        match d {
            Draw::Clip { rect, items } => cuts(items, Some(*rect), out),
            Draw::Rotated { items, .. } => cuts(items, clip, out),
            Draw::Turned { x, y, turn, items } => {
                let from = out.len();
                cuts(items, None, out);
                for (_, c) in &mut out[from..] {
                    *c = c.map(|r| turn_rect(*turn, *x, *y, r)).or(clip);
                }
            }
            Draw::Figure { .. } | Draw::Path { .. } | Draw::Shape { kind: ShapeKind::Rectangle, .. } => out.push((true, clip)),
            Draw::Glyphs { .. } => out.push((false, clip)),
            _ => {}
        }
    }
}

/// Word cuts whatever is too big for a text box off at the box's internal margins, and the text on
/// its line at the margins above and below: also a turned picture, a freeform, a chart and a
/// picture in turned text.
#[test]
fn drawings_too_big_for_a_text_box_are_cut_off_whole() {
    use wordcraft_doc::graphic::{Graphic, GraphicKind};
    use wordcraft_doc::para::{Float, ShapeKind};
    crate::test_fonts();
    let picture = |w, h| super::picture(w, h, Default::default());
    let mut connector = picture(400.0, 20.0);
    if let InlineObject::Shape { kind, stroke, .. } = &mut connector {
        (*kind, *stroke) = (ShapeKind::StraightConnector, Some(wordcraft_doc::props::Rgb::BLACK));
    }
    let graphic = std::sync::Arc::new(Graphic { kind: GraphicKind::Chart, ..Default::default() });
    let chart = InlineObject::Graphic { w: 400.0, h: 40.0, alt: String::new(), float: Default::default(), graphic };
    let cases = [
        ("flipped", super::picture(400.0, 20.0, Float { flip_h: true, ..Default::default() }), TextVert::Horz),
        ("rotated", super::picture(400.0, 20.0, Float { rot: 10.0, ..Default::default() }), TextVert::Horz),
        ("freeform", connector, TextVert::Horz),
        ("chart", chart, TextVert::Horz),
        ("tall", picture(40.0, 400.0), TextVert::Horz),
        ("turned down", picture(400.0, 20.0), TextVert::Vert),
        ("turned up", picture(400.0, 20.0), TextVert::Vert270),
    ];
    for (what, o, vert) in cases {
        let mut d = Document::from_text("");
        let id = text_box(&mut d, 0, "", 144.0, 144.0, TextBody { vert, ..Default::default() });
        d.parts.get_mut(&id).unwrap().blocks = vec![para_with("x", o)];
        let l = lay(&d);
        let frame = frame_of(&l, id);
        let whole = display::page_display(&d, &l.pages[0], &Default::default());
        // The PDF export draws the page item by item.
        let each = display::ItemDisplay::new(&d, &l.pages[0]);
        let each: Vec<display::Draw> = l.pages[0].items.iter().flat_map(|it| each.draws(it, &Default::default())).collect();
        for draws in [whole, each] {
            let mut found = Vec::new();
            cuts(&draws, None, &mut found);
            assert!(found.iter().any(|(drawing, _)| *drawing) && found.iter().any(|(drawing, _)| !drawing), "{what}: {found:?}");
            for (drawing, clip) in found {
                let c = clip.unwrap_or_else(|| panic!("{what}: not cut off"));
                assert!(c.w > 100.0 && c.h > 100.0, "{what}: {c:?}");
                assert!(c.x >= frame.x && c.y >= frame.y && c.right() <= frame.right() && c.bottom() <= frame.bottom(), "{what}: {c:?} in {frame:?}");
                if drawing {
                    assert!(c.x > frame.x && c.right() < frame.right(), "{what}: {c:?} in {frame:?}");
                }
            }
        }
    }
}

/// A picture too tall for the rest of a linked box goes on in the next box, and shows there only.
#[test]
fn a_picture_that_moves_on_to_the_linked_box_is_drawn_once() {
    crate::test_fonts();
    let mut d = Document::from_text("one\ntwo");
    let a = text_box(&mut d, 0, "Above", 144.0, 72.0, TextBody::default());
    let b = text_box(&mut d, 1, "", 144.0, 144.0, TextBody::default());
    let part = d.parts.get_mut(&a).unwrap();
    part.blocks.push(para_with("", super::picture(60.0, 60.0, Default::default())));
    part.body.next = Some(b);
    let mut found = Vec::new();
    cuts(&display::page_display(&d, &lay(&d).pages[0], &Default::default()), None, &mut found);
    assert_eq!(found.iter().filter(|(drawing, _)| *drawing).count(), 1);
}

/// The part of a picture its text box cuts off takes no press: it isn't there to see.
#[test]
fn a_press_beside_a_text_box_misses_the_cut_off_part_of_its_picture() {
    crate::test_fonts();
    let mut d = Document::from_text("");
    let id = text_box(&mut d, 0, "", 144.0, 72.0, TextBody::default());
    d.parts.get_mut(&id).unwrap().blocks = vec![para_with("", super::picture(400.0, 40.0, Default::default()))];
    let l = lay(&d);
    let r = frame_of(&l, id);
    let story_at = |x: f32| l.object_at(0, x, r.y + 20.0, 4.0).map(|o| o.story);
    assert_eq!(story_at(r.x + 60.0), Some(StoryRef::Part(id)), "the picture");
    assert_eq!(story_at(r.right() - 1.0), Some(StoryRef::Body), "the box's edge");
    assert_eq!(story_at(r.right() + 40.0), None);
}

/// A text box in a text box, alone or in a group, is fitted to the line: its text is laid out in
/// its frame, so cutting off the frame alone would leave the text running over the page.
#[test]
fn a_text_box_too_wide_for_the_box_it_is_in_is_fitted_with_its_text() {
    use wordcraft_doc::para::{GroupChild, ShapeKind};
    crate::test_fonts();
    for grouped in [false, true] {
        let mut d = Document::from_text("");
        let outer = text_box(&mut d, 0, "", 144.0, 72.0, TextBody::default());
        let words = "Words that run on past the box. ".repeat(3);
        let inner = d.add_part(PartKind::TextBox, vec![para_block(Paragraph::with_text(&words, Default::default()))]);
        let mut o = super::picture(400.0, 300.0, Default::default());
        if let InlineObject::Shape { kind, story, .. } = &mut o {
            (*kind, *story) = (ShapeKind::TextBox, Some(inner));
        }
        if grouped {
            let children = vec![GroupChild { x: 0.0, y: 0.0, obj: o }];
            o = InlineObject::Group { w: 400.0, h: 300.0, float: Default::default(), ch_w: 400.0, ch_h: 300.0, children, canvas: None };
        }
        d.parts.get_mut(&outer).unwrap().blocks = vec![para_with("", o)];
        let l = lay(&d);
        let frame = frame_of(&l, outer);
        let mut rights = l.pages[0].items.iter().filter_map(|it| match it {
            Placed::Lines { story: StoryRef::Part(s), x, para, l0, l1, .. } if *s == inner => {
                Some(para.lines[*l0..*l1].iter().fold(0.0f32, |r, l| r.max(x + l.right)))
            }
            _ => None,
        });
        let right = rights.next().expect("the inner text");
        assert!(right <= frame.right(), "grouped {grouped}: {right} in {frame:?}");
        // Nothing of it is cut off, so it is grabbed where it hangs out of the box too.
        let own = l.pages[0].items.iter().find_map(|it| match it {
            Placed::Object { rect, story: StoryRef::Part(s), .. } if *s == outer => Some(*rect),
            _ => None,
        });
        let own = own.expect("the inner object");
        assert!(own.bottom() > frame.bottom() + 5.0, "grouped {grouped}: {own:?} in {frame:?}");
        let hit = l.object_at(0, own.x + own.w / 2.0, own.bottom() - 1.0, 4.0);
        assert_eq!(hit.map(|o| o.story), Some(StoryRef::Part(outer)), "grouped {grouped}");
    }
}

/// A last line that doesn't fit is left out with a check box in it too: that is text, no picture.
#[test]
fn a_line_with_a_check_box_that_does_not_fit_is_left_out() {
    crate::test_fonts();
    let shown = |h: f32| {
        let mut d = Document::from_text("");
        let id = text_box(&mut d, 0, "Above", 144.0, h, TextBody::default());
        let form = r#"<w:ffData><w:name w:val="Box"/><w:checkBox><w:sizeAuto/></w:checkBox></w:ffData>"#.into();
        let field = InlineObject::Field { instr: "FORMCHECKBOX".into(), result: String::new(), locked: false, dirty: false, code: false, form };
        d.parts.get_mut(&id).unwrap().blocks.push(para_with("", field));
        let l = lay(&d);
        (frame_of(&l, id).y, lines(&l, id))
    };
    let (top, all) = shown(144.0);
    assert_eq!(all.len(), 2);
    // The margin ends half way down the second line.
    let (_, small) = shown(all[1].1 - top + 5.0 + BOX_INSET_Y);
    assert_eq!(small.len(), 1);
}

/// What is cut off is measured for pictures in a box's own paragraphs only: in a table's cells they
/// are fitted to the cell and left whole, so they don't run over the cells beside them.
#[test]
fn a_picture_in_a_table_cell_of_a_text_box_is_fitted_to_the_cell() {
    crate::test_fonts();
    for turn in [TextDirection::Down, TextDirection::Horizontal] {
        let mut d = Document::from_text("");
        let id = text_box(&mut d, 0, "", 144.0, 72.0, TextBody::default());
        let mut t = wordcraft_doc::Table::new(1, 2, 120.0);
        t.props.fixed = true;
        t.rows[0].cells[0].props.text_direction = turn;
        t.rows[0].cells[0].blocks = vec![para_with("x", super::picture(100.0, 20.0, Default::default()))];
        d.parts.get_mut(&id).unwrap().blocks = vec![std::sync::Arc::new(Block::Table(t))];
        let draws = display::page_display(&d, &lay(&d).pages[0], &Default::default());
        let mut found = Vec::new();
        cuts(&draws, None, &mut found);
        assert!(found.iter().any(|(drawing, _)| *drawing) && found.iter().all(|(_, clip)| clip.is_none()), "{turn:?}: {found:?}");
        if turn == TextDirection::Horizontal {
            let w = super::flat(draws).iter().find_map(|x| match x {
                display::Draw::Shape { rect, kind: wordcraft_doc::para::ShapeKind::Rectangle, .. } => Some(rect.w),
                _ => None,
            });
            assert!(w.is_some_and(|w| w <= 60.0), "{w:?}");
        }
    }
}

/// A box with text beside a picture that is too wide isn't cut off either: its text wouldn't be.
#[test]
fn a_text_box_beside_a_picture_too_wide_for_their_box_stays_whole() {
    crate::test_fonts();
    let mut d = Document::from_text("");
    let outer = text_box(&mut d, 0, "", 144.0, 72.0, TextBody::default());
    let inner = d.add_part(PartKind::TextBox, vec![para_block(Paragraph::with_text("Words", Default::default()))]);
    let mut nested = super::picture(100.0, 100.0, Default::default());
    if let InlineObject::Shape { story, .. } = &mut nested {
        *story = Some(inner);
    }
    let mut p = Paragraph::with_text("", Default::default());
    p.insert_object(0, nested, &Default::default()).unwrap();
    p.insert_object(0, super::picture(400.0, 20.0, Default::default()), &Default::default()).unwrap();
    d.parts.get_mut(&outer).unwrap().blocks = vec![para_block(p)];
    let mut found = Vec::new();
    cuts(&display::page_display(&d, &lay(&d).pages[0], &Default::default()), None, &mut found);
    assert!(found.iter().any(|(drawing, _)| *drawing) && found.iter().all(|(_, clip)| clip.is_none()), "{found:?}");
}

/// A picture lowered further than its height hangs from the baseline: there it fits the box.
#[test]
fn a_picture_lowered_below_its_line_is_not_cut_off_where_it_fits() {
    crate::test_fonts();
    let mut d = Document::from_text("");
    let id = text_box(&mut d, 0, "", 144.0, 72.0, TextBody::default());
    let lowered = wordcraft_doc::CharProps { position: Some(-60.0), ..Default::default() };
    let mut p = Paragraph::with_text("x", Default::default());
    p.insert_object(1, super::picture(40.0, 20.0, Default::default()), &lowered).unwrap();
    d.parts.get_mut(&id).unwrap().blocks = vec![para_block(p)];
    let mut found = Vec::new();
    cuts(&display::page_display(&d, &lay(&d).pages[0], &Default::default()), None, &mut found);
    assert!(found.iter().any(|(drawing, _)| *drawing) && found.iter().all(|(_, clip)| clip.is_none()), "{found:?}");
}

/// A box no taller than its margins shows its first line's text, with a picture beside it too.
#[test]
fn a_box_no_taller_than_its_margins_shows_its_text_beside_a_picture() {
    crate::test_fonts();
    let mut d = Document::from_text("");
    let id = text_box(&mut d, 0, "", 144.0, BOX_INSET_Y, TextBody::default());
    d.parts.get_mut(&id).unwrap().blocks = vec![para_with("x", super::picture(40.0, 20.0, Default::default()))];
    let mut found = Vec::new();
    cuts(&display::page_display(&d, &lay(&d).pages[0], &Default::default()), None, &mut found);
    let text = found.iter().find(|(drawing, _)| !drawing).expect("the text");
    assert!(text.1.is_none_or(|clip| clip.w > 0.0 && clip.h > 0.0), "{text:?}");
}

/// A press beside a turned text box, where the box would be unturned, misses its cut-off picture.
#[test]
fn a_press_beside_a_turned_text_box_misses_its_cut_off_picture() {
    crate::test_fonts();
    let mut d = Document::from_text("");
    let float = wordcraft_doc::para::Float { rot: 90.0, ..super::page_float(200.0, 200.0) };
    let id = text_box_with(&mut d, 0, "", 144.0, 72.0, TextBody::default(), float);
    d.parts.get_mut(&id).unwrap().blocks = vec![para_with("", super::picture(400.0, 40.0, Default::default()))];
    let l = lay(&d);
    let r = frame_of(&l, id);
    let story_at = |x: f32| l.object_at(0, x, r.y + 20.0, 4.0).map(|o| o.story);
    assert_eq!(story_at(r.x + r.w / 2.0), Some(StoryRef::Part(id)), "the picture");
    assert_eq!(story_at(r.x + 15.0), None);
}
