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
    story_box(d, para, vec![para_block(Paragraph::with_text(text, Default::default()))], (w, h), body, float)
}

/// A text box `w` × `h` (`size`) showing the blocks `story`, placed as `float` says at the end of
/// body paragraph `para`; its story id.
fn story_box(d: &mut Document, para: usize, story: Vec<Arc<Block>>, (w, h): (f32, f32), body: TextBody, float: wordcraft_doc::para::Float) -> u32 {
    let id = d.add_part(PartKind::TextBox, story);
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

/// The text story `id`'s runs of lines show on the first page, top to bottom: (y, text).
fn shown_text(l: &DocLayout, d: &Document, id: u32) -> Vec<(f32, String)> {
    let mut out: Vec<(f32, String)> = l.pages[0]
        .items
        .iter()
        .filter_map(|it| match it {
            Placed::Lines { story: StoryRef::Part(s), path, para, l0, l1, y, .. } if *s == id && l1 > l0 => {
                let p = d.para(StoryRef::Part(id), path)?;
                let (from, to) = (para.lines.get(*l0)?.start, para.lines.get(*l1 - 1)?.stop);
                Some((*y, p.text.get(from..to)?.to_string()))
            }
            _ => None,
        })
        .collect();
    out.sort_by(|a, b| a.0.total_cmp(&b.0));
    out
}

/// Two linked boxes at the ends of body paragraphs 0 and 1: the first `wa` × 22 pt (a line
/// deep) showing `story`, the second `wb` × 100 pt. The first box's id.
fn linked_pair(d: &mut Document, story: Vec<Paragraph>, wa: f32, wb: f32) -> u32 {
    linked_blocks(d, story.into_iter().map(para_block).collect(), (wa, 22.0), (wb, 100.0))
}

/// [`linked_pair`] showing the blocks `story`, the boxes `a` and `b` in size.
fn linked_blocks(d: &mut Document, story: Vec<Arc<Block>>, a: (f32, f32), b: (f32, f32)) -> u32 {
    let first = story_box(d, 0, story, a, TextBody::default(), Default::default());
    let next = text_box(d, 1, "", b.0, b.1, TextBody::default());
    d.parts.get_mut(&first).unwrap().body.next = Some(next);
    first
}

/// Each of the paragraphs `paths` of story `id` shows on the first page once, all of it: the
/// lines its runs of lines show, in order of their text, follow on from each other.
fn assert_each_once(l: &DocLayout, d: &Document, id: u32, paths: &[Path]) {
    for path in paths {
        let mut ranges: Vec<(usize, usize)> = l.pages[0]
            .items
            .iter()
            .filter_map(|it| match it {
                Placed::Lines { story: StoryRef::Part(s), path: p, para, l0, l1, .. } if *s == id && p == path && l1 > l0 => {
                    Some((para.lines.get(*l0)?.start, para.lines.get(*l1 - 1)?.stop))
                }
                _ => None,
            })
            .collect();
        ranges.sort_unstable();
        let text = &d.para(StoryRef::Part(id), path).unwrap().text;
        let shown: Vec<&str> = ranges.iter().filter_map(|&(a, b)| text.get(a..b)).collect();
        let mut at = 0;
        for &(a, b) in &ranges {
            assert_eq!(a, at, "paragraph {path:?} shows {shown:?}: not each word once");
            at = b;
        }
        assert_eq!(at, text.len(), "paragraph {path:?} shows {shown:?}: not all of it");
    }
}

/// #4400: a paragraph going on from the line of one whose mark is hidden (laid out from a copy)
/// goes on in a wider linked box where the box before stopped.
#[test]
fn a_paragraph_going_on_from_a_hidden_mark_goes_on_in_a_wider_linked_box_where_it_stopped() {
    crate::test_fonts();
    let mut go = Paragraph::with_text("go", Default::default());
    go.mark = wordcraft_doc::props::CharProps { hidden: Some(true), ..Default::default() };
    go.touch();
    let mut d = Document::from_text("one\ntwo");
    let a = linked_pair(&mut d, vec![go, Paragraph::with_text("alpha beta gamma delta", Default::default())], 70.0, 300.0);
    let l = lay(&d);
    // The first box shows the shared line, which ends inside the second paragraph.
    let first = shown_text(&l, &d, a);
    assert!(first.iter().any(|(_, s)| s.starts_with("alpha") && s.len() < 22), "the first box cuts the second paragraph: {first:?}");
    assert_each_once(&l, &d, a, &[Path::top(0), Path::top(1)]);
}

/// #4400: past the chain's work cap, a box whose nearest layout has no line starting at the cut
/// still goes on exactly where the box before stopped.
#[test]
fn past_the_work_cap_a_linked_box_still_goes_on_where_the_box_before_stopped() {
    crate::test_fonts();
    let text = (1..=60).map(|k| format!("w{k:02}")).collect::<Vec<_>>().join(" ");
    let mut d = Document::from_text("one\ntwo\nthree");
    let a = story_box(
        &mut d,
        0,
        vec![para_block(Paragraph::with_text(&text, Default::default()))],
        (120.0, 22.0),
        TextBody::default(),
        Default::default(),
    );
    // A turned box, a line deep: it is laid out on its own (the first in its direction), with
    // lines of another length than the first box's.
    let b = text_box(&mut d, 1, "", 22.0, 200.0, TextBody { vert: TextVert::Vert, ..Default::default() });
    // Past the cap this one takes the first box's layout, nearest its width.
    let c = text_box(&mut d, 2, "", 130.0, 150.0, TextBody::default());
    d.parts.get_mut(&a).unwrap().body.next = Some(b);
    d.parts.get_mut(&b).unwrap().body.next = Some(c);
    crate::textbox::FLOW_WORK_CAP.with(|cap| cap.set(1));
    let l = lay(&d);
    crate::textbox::FLOW_WORK_CAP.with(|cap| cap.set(crate::textbox::MAX_FLOW_WORK));
    assert_each_once(&l, &d, a, &[Path::top(0)]);
}

/// #4400: a table row split across linked boxes of different widths shows each cell's text once.
/// Word keeps the table's column widths in the next box and each cell goes on where it stopped
/// (a fixed-width table and one sized to the window, measured with two linked boxes 120 and
/// 300 pt wide).
#[test]
fn a_table_row_split_across_linked_boxes_of_different_widths_shows_each_cell_once() {
    crate::test_fonts();
    for pct in [None, Some(100.0)] {
        let mut t = wordcraft_doc::Table::new(1, 2, 105.0);
        t.props.width_pct = pct;
        for (c, text) in ["alpha beta gamma delta epsilon zeta eta theta iota kappa", "lambda mu nu xi omicron pi rho sigma"].into_iter().enumerate()
        {
            t.rows[0].cells[c].blocks = vec![para_block(Paragraph::with_text(text, Default::default()))];
        }
        let mut d = Document::from_text("one\ntwo");
        let a = linked_blocks(&mut d, vec![Arc::new(Block::Table(t))], (120.0, 60.0), (300.0, 150.0));
        let l = lay(&d);
        // Both boxes show the cells at the widths the first gave them.
        let widths: Vec<f32> = l.pages[0]
            .items
            .iter()
            .filter_map(|it| match it {
                Placed::Lines { story: StoryRef::Part(s), path, para, .. } if *s == a && path.0.get(2) == Some(&0) => {
                    para.lines.first().map(|l| l.right)
                }
                _ => None,
            })
            .collect();
        assert!(widths.len() == 2 && (widths[0] - widths[1]).abs() < 0.01, "first cell's line lengths in the two boxes ({pct:?}): {widths:?}");
        assert_each_once(&l, &d, a, &[Path(vec![0, 0, 0, 0]), Path(vec![0, 0, 1, 0])]);
    }
}

/// #4400: a box wider than the one before it goes on where that one stopped, as in Word: it
/// doesn't show again the start of the line that holds the cut at its own width.
#[test]
fn a_wider_linked_box_goes_on_where_the_narrower_one_stopped() {
    crate::test_fonts();
    let text = "alpha beta gamma delta";
    let mut d = Document::from_text("one\ntwo");
    let a = linked_pair(&mut d, vec![Paragraph::with_text(text, Default::default())], 50.0, 300.0);
    let l = lay(&d);
    let shown = shown_text(&l, &d, a);
    assert_eq!(shown.iter().map(|(_, s)| s.as_str()).collect::<String>(), text, "each word once: {shown:?}");
    assert_eq!(shown.first().map(|(_, s)| s.as_str()), Some("alpha "), "{shown:?}");
    assert_eq!(shown.last().map(|(_, s)| s.as_str()), Some("beta gamma delta"), "{shown:?}");
}

/// #4400: the rest of a list item goes on in the next, wider box without its label again (Word
/// draws the number once, on the item's first line), at the left indent, and the next item takes
/// the next number.
#[test]
fn a_list_item_going_on_in_a_wider_linked_box_shows_its_label_once() {
    crate::test_fonts();
    let mut d = Document::from_text("one\ntwo");
    let num = Arc::make_mut(&mut d.numbering).add_list(wordcraft_doc::ListKind::Numbered);
    let item = |text: &str| {
        let mut p = Paragraph::with_text(text, Default::default());
        p.props.numbering = Some(wordcraft_doc::props::NumRef { num, level: 0 });
        p.touch();
        p
    };
    let first = "alpha beta gamma delta epsilon";
    let a = linked_pair(&mut d, vec![item(first), item("zeta")], 100.0, 300.0);
    let l = lay(&d);
    let shown = shown_text(&l, &d, a);
    assert_eq!(shown.iter().map(|(_, s)| s.as_str()).collect::<String>(), format!("{first}zeta"), "each word once: {shown:?}");
    let mut labels = Vec::new();
    for it in &l.pages[0].items {
        let Placed::Lines { story: StoryRef::Part(s), path, para, l0, l1, .. } = it else { continue };
        if *s != a {
            continue;
        }
        if let Some(label) = para.label.as_ref().filter(|_| (*l0..*l1).contains(&para.label_line())) {
            labels.push(label.text.clone());
        }
        if *path == Path::top(0) && *l0 > 0 {
            // The item's rest starts at its left indent, not at its first line's.
            let x = para.lines[*l0].xs.first().copied().unwrap_or(f32::NAN);
            assert!((x - para.rp.indent_left).abs() < 0.5, "the rest starts at {x}, the left indent is {}", para.rp.indent_left);
        }
    }
    assert_eq!(labels, ["1.", "2."], "{shown:?}");
}

/// #4400: the caret and a click in the box that goes on with a paragraph find the text it shows.
#[test]
fn the_caret_and_a_click_find_the_text_a_wider_linked_box_goes_on_with() {
    crate::test_fonts();
    let mut d = Document::from_text("one\ntwo");
    let a = linked_pair(&mut d, vec![Paragraph::with_text("alpha beta gamma delta", Default::default())], 50.0, 300.0);
    let l = lay(&d);
    let mut frames: Vec<Rect> = l.pages[0]
        .items
        .iter()
        .filter_map(|it| match it {
            Placed::Object { rect, text_box: Some(s), .. } if *s == a => Some(*rect),
            _ => None,
        })
        .collect();
    frames.sort_by(|p, q| p.y.total_cmp(&q.y));
    let (ra, rb) = (frames[0], frames[1]);
    let at = |off: usize| Pos { story: StoryRef::Part(a), path: Path::top(0), off };
    let inside = |r: Rect, off: usize| {
        let c = l.caret(&at(off)).unwrap();
        r.contains(wordcraft_geom::Point::new(c.x, c.top + c.height / 2.0))
    };
    assert!(inside(ra, 2), "al|pha is in the first box");
    assert!(inside(rb, 8), "be|ta is in the second box");
    assert!(inside(rb, 6), "|beta starts the second box");
    // A click at the start of the second box's line lands before "beta".
    let c = l.caret(&at(8)).unwrap();
    let hit = l.hit(0, rb.x + BOX_INSET_X + 0.5, c.top + c.height / 2.0, StoryRef::Part(a)).unwrap();
    assert_eq!((hit.path, hit.off), (Path::top(0), 6));
}

/// The frames of the boxes showing story `id` on the first page, top to bottom.
fn frames_of(l: &DocLayout, id: u32) -> Vec<Rect> {
    let mut frames: Vec<Rect> = l.pages[0]
        .items
        .iter()
        .filter_map(|it| match it {
            Placed::Object { rect, text_box: Some(s), .. } if *s == id => Some(*rect),
            _ => None,
        })
        .collect();
    frames.sort_by(|p, q| p.y.total_cmp(&q.y));
    frames
}

/// The paragraphs of story `id` with lines starting in frame `r` on the first page.
fn paths_in(l: &DocLayout, id: u32, r: Rect) -> Vec<Path> {
    l.pages[0]
        .items
        .iter()
        .filter_map(|it| match it {
            Placed::Lines { story: StoryRef::Part(s), path, y, l1, l0, .. } if *s == id && l1 > l0 && *y >= r.y - 0.5 && *y < r.bottom() => {
                Some(path.clone())
            }
            _ => None,
        })
        .collect()
}

/// #4400: a linked box too short for a table row's taller cell shows the row whole, the shorter
/// cell's line beside it too, and the next box, as short, goes on below it: no box goes empty.
/// Measured in Word: two linked boxes 30 pt tall, a row of a 10 pt cell and a 28 pt one; the
/// first shows the row's first line in both cells, the second goes on with the taller one.
#[test]
fn a_linked_box_too_short_for_a_rows_taller_cell_shows_the_row_and_the_next_goes_on() {
    crate::test_fonts();
    let mut t = wordcraft_doc::Table::new(1, 2, 180.0);
    let big = wordcraft_doc::props::CharProps { size: Some(28.0), ..Default::default() };
    t.rows[0].cells[0].blocks = vec![para_block(Paragraph::with_text("alpha beta", Default::default()))];
    t.rows[0].cells[1].blocks = vec![para_block(Paragraph::with_text("lambda mu nu xi omicron", big))];
    let mut d = Document::from_text("one\ntwo\nthree");
    let a = linked_blocks(&mut d, vec![Arc::new(Block::Table(t))], (200.0, 30.0), (200.0, 30.0));
    let c = text_box(&mut d, 2, "", 200.0, 200.0, TextBody::default());
    let b = d.parts[&a].body.next.unwrap();
    d.parts.get_mut(&b).unwrap().body.next = Some(c);
    let l = lay(&d);
    let (cells, frames) = ([Path(vec![0, 0, 0, 0]), Path(vec![0, 0, 1, 0])], frames_of(&l, a));
    assert_eq!(frames.len(), 3);
    let shown = shown_text(&l, &d, a);
    let first = paths_in(&l, a, frames[0]);
    assert!(cells.iter().all(|c| first.contains(c)), "the first box shows the row's first line in both cells: {shown:?}");
    assert!(!paths_in(&l, a, frames[1]).is_empty(), "the second box goes on: {shown:?}");
    assert_each_once(&l, &d, a, &cells);
}

/// #4400: a box's first row is that of its topmost line, not of the first cell laid out: a short
/// cell aligned to its bottom, laid out before a taller cell whose lines start above it, doesn't
/// keep the taller cell's lines that don't fit in the box; they go on in the next one.
#[test]
fn a_bottom_aligned_short_cell_leaves_the_lines_beside_it_that_dont_fit_to_the_next_linked_box() {
    crate::test_fonts();
    let mut t = wordcraft_doc::Table::new(1, 2, 180.0);
    t.rows[0].cells[0].props.valign = Some(VAlign::Bottom);
    t.rows[0].cells[0].blocks = vec![para_block(Paragraph::with_text("x", Default::default()))];
    let long = "one two three four five six seven eight nine ten eleven twelve thirteen fourteen";
    t.rows[0].cells[1].blocks = vec![para_block(Paragraph::with_text(long, Default::default()))];
    let mut d = Document::from_text("one\ntwo");
    let a = linked_blocks(&mut d, vec![Arc::new(Block::Table(t))], (200.0, 30.0), (200.0, 200.0));
    let l = lay(&d);
    let (cells, frames) = ([Path(vec![0, 0, 0, 0]), Path(vec![0, 0, 1, 0])], frames_of(&l, a));
    let shown = shown_text(&l, &d, a);
    assert!(paths_in(&l, a, frames[1]).contains(&cells[1]), "the taller cell goes on in the second box: {shown:?}");
    assert_each_once(&l, &d, a, &cells);
}

/// #4400: before Word 2013 mode, a tab that runs behind a floating object on the line the box
/// before stopped after doesn't send the next box's text past the object: its first line starts
/// at the left indent, on a row of its own.
#[test]
fn a_tab_behind_a_floating_object_before_the_cut_doesnt_move_the_next_linked_boxs_text() {
    use wordcraft_doc::para::{Anchor, Float, Wrap};
    crate::test_fonts();
    let text = "aaa\tbbbbbbbbbbbb cccc dddd eeee ffff gggg hhhh";
    let mut p = Paragraph::with_text(text, Default::default());
    p.props.tabs = Some(vec![wordcraft_doc::props::TabStop { pos: 200.0, align: Default::default(), leader: Default::default() }]);
    let float = Float { wrap: Wrap::Square, h_rel: Anchor::Column, v_rel: Anchor::Paragraph, x: 150.0, y: 0.0, dist: 0.0, ..Default::default() };
    p.insert_object(text.len(), super::rect_shape(30.0, 40.0, float), &Default::default()).unwrap();
    let mut d = Document::from_text("one\ntwo");
    d.settings.compat_mode = Some(14);
    let a = linked_pair(&mut d, vec![p], 205.0 + 2.0 * BOX_INSET_X, 300.0 + 2.0 * BOX_INSET_X);
    let l = lay(&d);
    let frames = frames_of(&l, a);
    let shown = shown_text(&l, &d, a);
    let first = l.pages[0].items.iter().find_map(|it| match it {
        Placed::Lines { story: StoryRef::Part(s), para, l0, x, y, .. } if *s == a && *y >= frames[1].y - 0.5 => {
            para.lines.get(*l0).and_then(|line| line.xs.first()).map(|lx| x + lx)
        }
        _ => None,
    });
    let left = frames[1].x + BOX_INSET_X;
    assert!(first.is_some_and(|x| (x - left).abs() < 1.0), "the second box's text starts at {first:?}, its left edge is {left}: {shown:?}");
    assert_each_once(&l, &d, a, &[Path::top(0)]);
}

/// #4400: a box goes on with an earlier layout at its line length when a line of it starts
/// where the box's text starts: boxes taking turns between two widths, each showing one
/// paragraph, lay the story out once for each width, not once for each box.
#[test]
fn linked_boxes_taking_turns_between_two_widths_lay_the_story_out_once_for_each() {
    crate::test_fonts();
    let mut d = Document::from_text("p0\np1\np2\np3\np4\np5");
    let story: Vec<Arc<Block>> = (0..6).map(|k| para_block(Paragraph::with_text(&format!("item {k:02}"), Default::default()))).collect();
    let mut ids = vec![story_box(&mut d, 0, story, (120.0, 40.0), TextBody::default(), Default::default())];
    for k in 1..6 {
        let w = if k % 2 == 1 { 300.0 } else { 120.0 };
        ids.push(story_box(&mut d, k, vec![para_block(Paragraph::new())], (w, 40.0), TextBody::default(), Default::default()));
    }
    for w in ids.windows(2) {
        d.parts.get_mut(&w[0]).unwrap().body.next = Some(w[1]);
    }
    crate::textbox::FLOW_KEPT.with(|k| k.set(0));
    let l = lay(&d);
    let kept = crate::textbox::FLOW_KEPT.with(|k| k.get());
    assert_eq!(kept, 2, "layouts of the story kept at once");
    let paths: Vec<Path> = (0..6).map(Path::top).collect();
    assert_each_once(&l, &d, ids[0], &paths);
}

/// #4400: the rest of a table a linked box cut is that table's alone: a later table's text
/// turned to run up, below it, shows once in the next box, not again with the table's rest.
#[test]
fn turned_text_of_a_later_table_shows_once_in_the_box_going_on_with_a_cut_table() {
    crate::test_fonts();
    let mut first = wordcraft_doc::Table::new(1, 2, 105.0);
    for (c, text) in ["alpha beta gamma delta epsilon zeta eta theta", "lambda mu nu xi omicron pi"].into_iter().enumerate() {
        first.rows[0].cells[c].blocks = vec![para_block(Paragraph::with_text(text, Default::default()))];
    }
    let mut later = wordcraft_doc::Table::new(1, 2, 105.0);
    later.rows[0].cells[0].props.text_direction = wordcraft_doc::props::TextDirection::Up;
    later.rows[0].cells[0].blocks = vec![para_block(Paragraph::with_text("up", Default::default()))];
    later.rows[0].cells[1].blocks = vec![para_block(Paragraph::with_text("side", Default::default()))];
    let story = vec![Arc::new(Block::Table(first)), para_block(Paragraph::with_text("between", Default::default())), Arc::new(Block::Table(later))];
    let mut d = Document::from_text("one\ntwo");
    let a = linked_blocks(&mut d, story, (120.0, 40.0), (300.0, 300.0));
    let l = lay(&d);
    assert_each_once(&l, &d, a, &[Path(vec![0, 0, 0, 0]), Path(vec![0, 0, 1, 0]), Path::top(1), Path(vec![2, 0, 0, 0]), Path(vec![2, 0, 1, 0])]);
}

/// The chain of three linked boxes for a paragraph beside a floating object 40 pt from the left
/// (a 30 pt Square rectangle): the first `w` wide and a row deep, the second `mid` (its line
/// length as wide as the text left of the object, so it breaks its line where that does) and a
/// line deep, `vert` its text direction, the last `w` wide and 200 pt deep. The layout, the
/// story, and its paragraph.
fn beside_a_float(w: f32, mid: (f32, f32, TextVert)) -> (DocLayout, Document, u32) {
    use wordcraft_doc::para::{Anchor, Float, Wrap};
    let text = (1..=40).map(|k| format!("w{k:02}")).collect::<Vec<_>>().join(" ");
    let mut p = Paragraph::with_text(&text, Default::default());
    let float = Float { wrap: Wrap::Square, h_rel: Anchor::Column, v_rel: Anchor::Paragraph, x: 40.0, y: 0.0, dist: 0.0, ..Default::default() };
    p.insert_object(text.len(), super::rect_shape(30.0, 120.0, float), &Default::default()).unwrap();
    let mut d = Document::from_text("one\ntwo\nthree");
    let a = story_box(&mut d, 0, vec![para_block(p)], (w, 22.0), TextBody::default(), Default::default());
    let b = text_box(&mut d, 1, "", mid.0, mid.1, TextBody { vert: mid.2, ..Default::default() });
    let c = text_box(&mut d, 2, "", w, 200.0, TextBody::default());
    d.parts.get_mut(&a).unwrap().body.next = Some(b);
    d.parts.get_mut(&b).unwrap().body.next = Some(c);
    (lay(&d), d, a)
}

/// #4400: a box doesn't go on with an earlier layout at its width whose line at the cut is on
/// the far side of a floating object: that row's near side, before the cut, would show again.
/// The first box shows a row of a paragraph split by the object; the second, narrower, one line
/// of the next row's near side; the third, as wide as the first, goes on after it.
#[test]
fn a_linked_box_doesnt_go_on_from_the_far_side_of_a_floating_object_in_an_earlier_layout() {
    crate::test_fonts();
    let w = 300.0 + 2.0 * BOX_INSET_X;
    let narrow = 40.0 + 2.0 * BOX_INSET_X;
    let (l, d, a) = beside_a_float(w, (narrow, 22.0, TextVert::Horz));
    assert_each_once(&l, &d, a, &[Path::top(0)]);
}

/// #4400: the same past the work cap, the second box turned so it is laid out on its own: the
/// third box takes neither the first box's layout nor any other whose line at the cut is on the
/// far side of the object.
#[test]
fn past_the_work_cap_a_linked_box_doesnt_go_on_from_the_far_side_of_a_floating_object() {
    crate::test_fonts();
    let w = 300.0 + 2.0 * BOX_INSET_X;
    crate::textbox::FLOW_WORK_CAP.with(|cap| cap.set(1));
    let (l, d, a) = beside_a_float(w, (22.0, 40.0 + 2.0 * BOX_INSET_Y, TextVert::Vert));
    crate::textbox::FLOW_WORK_CAP.with(|cap| cap.set(crate::textbox::MAX_FLOW_WORK));
    // Past the cap the last box goes on with the second's short lines and shows what fits of
    // them: each word once, from the start, but not all of them.
    let mut ranges: Vec<(usize, usize)> = l.pages[0]
        .items
        .iter()
        .filter_map(|it| match it {
            Placed::Lines { story: StoryRef::Part(s), para, l0, l1, .. } if *s == a && l1 > l0 => {
                Some((para.lines.get(*l0)?.start, para.lines.get(*l1 - 1)?.stop))
            }
            _ => None,
        })
        .collect();
    ranges.sort_unstable();
    let shown: Vec<&str> = ranges.iter().filter_map(|&(x, y)| d.para(StoryRef::Part(a), &Path::top(0))?.text.get(x..y)).collect();
    assert!(
        ranges.len() == 3 && ranges.first().is_some_and(|r| r.0 == 0) && ranges.windows(2).all(|w| w[0].1 == w[1].0),
        "each word once past the cap: {shown:?}"
    );
}

/// #4400: where a box stops on a row of lines it keeps part of, the next box goes on from the
/// row's start. A paragraph whose mark is hidden shares its last row with the next paragraph's
/// first line (#3986), and a floating object centred in the box splits that row: the small first
/// paragraph's line fits the box, the big second paragraph's lines on the row don't (its first
/// line stays with the row it shares, the line on the object's far side is where the box stops).
/// The box leaves the whole row to the next, wider one, whose row breaks elsewhere: it shows the
/// row from its start, not from the far-side line's byte (which lost the row's near side).
#[test]
fn a_linked_box_stopping_on_a_shared_row_beside_a_floating_object_leaves_the_next_the_whole_row() {
    use wordcraft_doc::para::{Anchor, Float, Wrap};
    crate::test_fonts();
    let mut small = Paragraph::with_text("a01", Default::default());
    small.mark = wordcraft_doc::props::CharProps { hidden: Some(true), ..Default::default() };
    small.touch();
    let big = wordcraft_doc::props::CharProps { size: Some(28.0), ..Default::default() };
    let text = "B1 B2 B3 B4 B5 B6 B7 B8 B9";
    let mut tall = Paragraph::with_text(text, big);
    let float = Float {
        wrap: Wrap::Square,
        h_rel: Anchor::Column,
        v_rel: Anchor::Paragraph,
        h_align: Some(wordcraft_doc::para::FloatAlign::Center),
        dist: 0.0,
        ..Default::default()
    };
    tall.insert_object(text.len(), super::rect_shape(30.0, 120.0, float), &Default::default()).unwrap();
    let story = vec![para_block(Paragraph::with_text("top", Default::default())), para_block(small), para_block(tall)];
    // The narrow ones have no room for both paragraphs on a row: the small one is above.
    for w in [300.0, 70.0, 50.0, 40.0] {
        let mut d = Document::from_text("one\ntwo");
        let a = linked_blocks(&mut d, story.clone(), (160.0 + 2.0 * BOX_INSET_X, 44.0 + 2.0 * BOX_INSET_Y), (w + 2.0 * BOX_INSET_X, 480.0));
        let l = lay(&d);
        assert_each_once(&l, &d, a, &[Path::top(0), Path::top(1), Path::top(2)]);
    }
}

/// #4400: a linked box goes on where the box before stopped when, at its own width, a floating
/// object beside the text splits the row the cut is on: the line from the cut starts a row of
/// its own, and the start of the row's line before it isn't shown again.
#[test]
fn a_linked_box_goes_on_where_the_box_before_stopped_beside_a_floating_object() {
    use wordcraft_doc::para::{Anchor, Float, Wrap};
    crate::test_fonts();
    let text = "alpha beta gamma delta epsilon zeta eta theta iota kappa lambda mu nu xi omicron";
    let mut p = Paragraph::with_text(text, Default::default());
    let float = Float { wrap: Wrap::Square, h_rel: Anchor::Column, v_rel: Anchor::Paragraph, x: 150.0, y: 0.0, ..Default::default() };
    p.insert_object(text.len(), super::rect_shape(30.0, 40.0, float), &Default::default()).unwrap();
    let mut d = Document::from_text("one\ntwo");
    let a = linked_pair(&mut d, vec![p], 50.0, 300.0);
    let l = lay(&d);
    let shown = shown_text(&l, &d, a);
    assert_eq!(shown.first().map(|(_, s)| s.as_str()), Some("alpha "), "{shown:?}");
    assert_each_once(&l, &d, a, &[Path::top(0)]);
}

/// #4400: past the work cap, boxes that keep cutting a table and take turns between two
/// layouts keep one rest of the table at a time, not one for each box.
#[test]
fn linked_boxes_that_keep_cutting_a_table_keep_one_rest_of_it() {
    crate::test_fonts();
    let rows = 14;
    let mut t = wordcraft_doc::Table::new(rows, 1, 100.0);
    for (r, row) in t.rows.iter_mut().enumerate() {
        row.cells[0].blocks = vec![para_block(Paragraph::with_text(&format!("row {r}"), Default::default()))];
    }
    let mut d = Document::from_text("one");
    let box_at = |d: &mut Document, k: usize, story: Vec<Arc<Block>>, (w, h): (f32, f32), vert: TextVert| {
        let float = super::page_float(20.0 + (k % 4) as f32 * 150.0, 20.0 + (k / 4) as f32 * 180.0);
        story_box(d, 0, story, (w, h), TextBody { vert, ..Default::default() }, float)
    };
    // Turned boxes take turns with upright ones: each is the nearest of the two layouts in its
    // direction past the cap, and goes on in the table the box before cut.
    let mut ids = vec![box_at(&mut d, 0, vec![Arc::new(Block::Table(t))], (140.0, 50.0), TextVert::Horz)];
    for k in 1..8 {
        let (size, vert) = if k % 2 == 1 { ((50.0, 140.0), TextVert::Vert) } else { ((140.0, 50.0), TextVert::Horz) };
        ids.push(box_at(&mut d, k, vec![para_block(Paragraph::new())], size, vert));
    }
    ids.push(box_at(&mut d, 8, vec![para_block(Paragraph::new())], (140.0, 260.0), TextVert::Horz));
    for w in ids.windows(2) {
        d.parts.get_mut(&w[0]).unwrap().body.next = Some(w[1]);
    }
    crate::textbox::FLOW_WORK_CAP.with(|cap| cap.set(1));
    crate::textbox::FLOW_KEPT.with(|k| k.set(0));
    let l = lay(&d);
    crate::textbox::FLOW_WORK_CAP.with(|cap| cap.set(crate::textbox::MAX_FLOW_WORK));
    let kept = crate::textbox::FLOW_KEPT.with(|k| k.get());
    // A layout in each direction, and the rest of the table one box goes on with.
    assert!(kept <= 3, "{kept} layouts kept at once");
    let cells: Vec<Path> = (0..rows as u32).map(|r| Path(vec![0, r, 0, 0])).collect();
    assert_each_once(&l, &d, ids[0], &cells);
}

/// #4400: the rest of a table a linked box cut ends at the table's bottom when a cell's text is
/// turned to run up: what follows the table goes on at the next box's own width.
#[test]
fn what_follows_a_table_with_text_turned_up_goes_on_at_the_next_linked_boxs_width() {
    crate::test_fonts();
    let mut t = wordcraft_doc::Table::new(1, 2, 105.0);
    t.rows[0].cells[0].props.text_direction = wordcraft_doc::props::TextDirection::Up;
    t.rows[0].cells[0].blocks = vec![para_block(Paragraph::with_text("up", Default::default()))];
    t.rows[0].cells[1].blocks = vec![para_block(Paragraph::with_text("lambda mu nu xi omicron pi rho sigma", Default::default()))];
    let after = Paragraph::with_text("tau upsilon phi chi psi omega", Default::default());
    let mut d = Document::from_text("one\ntwo");
    let a = linked_blocks(&mut d, vec![Arc::new(Block::Table(t)), para_block(after)], (120.0, 40.0), (300.0, 200.0));
    let l = lay(&d);
    assert_each_once(&l, &d, a, &[Path(vec![0, 0, 1, 0]), Path::top(1)]);
    let after_lines: usize = l.pages[0]
        .items
        .iter()
        .map(|it| match it {
            Placed::Lines { story: StoryRef::Part(s), path, l0, l1, .. } if *s == a && *path == Path::top(1) => l1 - l0,
            _ => 0,
        })
        .sum();
    assert_eq!(after_lines, 1, "the paragraph after the table is one line, at the second box's width");
}

/// A paragraph holding `text`, then an inline text box `w` × `h` showing the paragraphs `lines`;
/// the box's story id.
fn para_with_box(d: &mut Document, text: &str, lines: &[&str], (w, h): (f32, f32), float: wordcraft_doc::para::Float) -> (Arc<Block>, u32) {
    let id = d.add_part(PartKind::TextBox, lines.iter().map(|t| para_block(Paragraph::with_text(t, Default::default()))).collect());
    let mut shape = super::rect_shape(w, h, float);
    if let InlineObject::Shape { kind, story, .. } = &mut shape {
        *kind = wordcraft_doc::para::ShapeKind::TextBox;
        *story = Some(id);
    }
    let mut p = Paragraph::with_text(text, Default::default());
    p.insert_object(text.len(), shape, &Default::default()).unwrap();
    (para_block(p), id)
}

/// #4400: the rest of a table a linked box cut keeps the text of a text box in one of its cells:
/// that text's paragraphs are counted in the text box's own story, not the table's.
#[test]
fn a_text_box_in_the_rest_of_a_cut_table_keeps_its_text_in_the_next_linked_box() {
    crate::test_fonts();
    let mut d = Document::from_text("one\ntwo");
    let mut t = wordcraft_doc::Table::new(2, 1, 105.0);
    t.rows[0].cells[0].blocks = vec![para_block(Paragraph::with_text("alpha beta gamma delta epsilon zeta eta theta", Default::default()))];
    let (cell, inner) = para_with_box(&mut d, "x", &["inside", "more"], (80.0, 50.0), Default::default());
    t.rows[1].cells[0].blocks = vec![cell];
    let story = vec![para_block(Paragraph::with_text("top", Default::default())), Arc::new(Block::Table(t))];
    let a = linked_blocks(&mut d, story, (120.0, 60.0), (300.0, 300.0));
    let l = lay(&d);
    let shown = shown_text(&l, &d, a);
    assert!(shown.iter().any(|(_, s)| s.starts_with("alpha") && s.len() < 44), "the first box cuts the table's first row: {shown:?}");
    assert_eq!(frames_of(&l, inner).len(), 1, "the text box in the cell shows once");
    assert_each_once(&l, &d, a, &[Path::top(0), Path(vec![1, 0, 0, 0])]);
    assert_each_once(&l, &d, inner, &[Path::top(0), Path::top(1)]);
}

/// #4400: a linked box stops at a line of its chain's own story: a line of a text box in that
/// story, numbered in a story of its own, doesn't say where the next box goes on from.
#[test]
fn a_line_of_a_text_box_inside_doesnt_say_where_the_next_linked_box_goes_on() {
    use wordcraft_doc::para::{Anchor, Float, Wrap};
    crate::test_fonts();
    let float =
        Float { wrap: Wrap::InFrontOfText, h_rel: Anchor::Column, v_rel: Anchor::Paragraph, x: 60.0, y: 0.0, dist: 0.0, ..Default::default() };
    let mut d = Document::from_text("one\ntwo");
    let (first, _) = para_with_box(&mut d, "p0", &["i0", "i1", "i2", "i3", "i4", "i5"], (60.0, 120.0), float);
    let mut story = vec![first];
    // Taller lines than the inner box's: its line is the topmost that doesn't fit.
    let big = wordcraft_doc::props::CharProps { size: Some(20.0), ..Default::default() };
    story.extend((1..6).map(|k| para_block(Paragraph::with_text(&format!("p{k}"), big.clone()))));
    for h in [40.0, 50.0, 60.0, 70.0, 80.0] {
        for w in [150.0, 300.0] {
            let mut d = d.clone();
            let a = linked_blocks(&mut d, story.clone(), (150.0, h), (w, 300.0));
            let l = lay(&d);
            assert_each_once(&l, &d, a, &(0..6).map(Path::top).collect::<Vec<_>>());
        }
    }
}

/// #4400: a second table right below the one a linked box cut keeps its first row's cells and
/// top border in the next box: the ones at that place left out are the cut table's.
#[test]
fn a_table_right_below_a_cut_one_keeps_its_first_rows_cells_and_borders_in_the_next_linked_box() {
    crate::test_fonts();
    let table = |cols: usize, width: f32, text: &str| {
        let mut t = wordcraft_doc::Table::new(1, cols, width);
        t.props.fixed = true;
        for c in &mut t.rows[0].cells {
            c.blocks = vec![para_block(Paragraph::with_text(text, Default::default()))];
        }
        Arc::new(Block::Table(t))
    };
    let mut d = Document::from_text("one\ntwo");
    let story = vec![table(1, 100.0, "alpha beta gamma delta epsilon zeta eta theta"), table(3, 240.0, "next")];
    let a = linked_blocks(&mut d, story, (120.0, 40.0), (300.0, 300.0));
    let l = lay(&d);
    let second = frames_of(&l, a)[1];
    let mut cells: Vec<Rect> = Vec::new();
    for it in &l.pages[0].items {
        if let Placed::Cell { story: StoryRef::Part(s), table, rect, .. } = it
            && *s == a
            && table.0 == [1]
            && rect.y >= second.y
        {
            cells.push(*rect);
        }
    }
    assert_eq!(cells.len(), 3, "the second table's cells in the second box: {cells:?}");
    // Its top border runs over the three cells, wider than the table above.
    let top = cells[0].y;
    let (left, right) = (cells[0].x, cells[2].right());
    let rules: Vec<(f32, f32)> = l.pages[0]
        .items
        .iter()
        .filter_map(|it| match it {
            Placed::Rule { x0, y0, x1, y1, .. } if (y0 - top).abs() < 0.6 && (y1 - top).abs() < 0.6 && x1 > x0 => Some((*x0, *x1)),
            _ => None,
        })
        .collect();
    let covered = |x: f32| rules.iter().any(|&(a, b)| a <= x && x <= b);
    assert!(
        (1..12).all(|k| covered(left + (right - left) * k as f32 / 12.0)),
        "the second table's top border at {top}: {rules:?} over {left}..{right}"
    );
    assert_each_once(&l, &d, a, &[Path(vec![0, 0, 0, 0]), Path(vec![1, 0, 0, 0]), Path(vec![1, 0, 1, 0]), Path(vec![1, 0, 2, 0])]);
}

/// A paragraph of `size` pt text, its mark hidden or not (one with a hidden mark goes on in the
/// next paragraph's first line, #3986).
fn sized(text: &str, size: f32, hidden_mark: bool) -> Arc<Block> {
    let mut p = Paragraph::with_text(text, wordcraft_doc::props::CharProps { size: Some(size), ..Default::default() });
    if hidden_mark {
        p.mark = wordcraft_doc::props::CharProps { hidden: Some(true), ..Default::default() };
        p.touch();
    }
    para_block(p)
}

/// The size of a box with `w` × `h` inside its margins.
fn with_margins(w: f32, h: f32) -> (f32, f32) {
    (w + 2.0 * BOX_INSET_X, h + 2.0 * BOX_INSET_Y)
}

/// #4400: a paragraph whose first line has no room beside the one before it, whose mark is
/// hidden, starts the next linked box alone: a wider box, with room for both on a row, doesn't
/// show the first paragraph again. Nor with a paragraph that shows nothing between the two.
#[test]
fn a_wider_linked_box_doesnt_show_a_paragraph_with_a_hidden_mark_again() {
    crate::test_fonts();
    for empties in 0..3 {
        let mut story = vec![sized("top", 11.0, false), sized("a01", 11.0, true)];
        story.extend((0..empties).map(|_| sized("", 11.0, true)));
        story.push(sized("B1 B2 B3 B4 B5", 28.0, false));
        let last = Path::top(story.len() - 1);
        for w in [50.0, 100.0, 300.0] {
            let mut d = Document::from_text("one\ntwo");
            let (first, second) = (with_margins(40.0, 44.0), with_margins(w, 400.0));
            let a = linked_blocks(&mut d, story.clone(), first, second);
            let l = lay(&d);
            let in_first = paths_in(&l, a, frames_of(&l, a)[0]);
            assert!(in_first.contains(&Path::top(1)) && !in_first.contains(&last), "the first box ends between the two paragraphs: {in_first:?}");
            assert_each_once(&l, &d, a, &[Path::top(0), Path::top(1), last.clone()]);
        }
    }
}

/// #4400: three linked boxes of many sizes show each word once, whichever row they stop on: of
/// paragraphs that share rows (hidden marks), in a table cell or not, also past the work cap.
#[test]
fn linked_boxes_of_any_size_show_each_word_of_rows_paragraphs_share_once() {
    crate::test_fonts();
    let mut cases = Vec::new();
    for cap in [crate::textbox::MAX_FLOW_WORK, 1] {
        for in_cell in [false, true] {
            for (empties, sizes) in [(0, (11.0, 24.0)), (1, (11.0, 11.0)), (2, (24.0, 11.0))] {
                for first in [(60.0, 16.0), (120.0, 34.0), (220.0, 50.0)] {
                    cases.extend([60.0, 110.0, 160.0, 300.0].map(|w| (cap, in_cell, (empties, sizes), first, w)));
                }
            }
        }
    }
    for (cap, in_cell, (empties, (s1, s2)), (w1, h1), w2) in cases {
        let mut story = vec![sized("a1 a2 a3 a4", s1, true)];
        story.extend((0..empties).map(|_| sized("", 11.0, true)));
        story.extend([sized("B1 B2 B3 B4", s2, true), sized("c1 c2 c3", 11.0, false), sized("d1", 11.0, false)]);
        let mut paths: Vec<Path> = (0..story.len()).map(Path::top).collect();
        if in_cell {
            let mut t = wordcraft_doc::Table::new(1, 1, 90.0);
            t.rows[0].cells[0].blocks = story;
            story = vec![Arc::new(Block::Table(t)), sized("after it", 11.0, false)];
            paths = (0..paths.len() as u32).map(|k| Path(vec![0, 0, 0, k])).chain([Path::top(1)]).collect();
        }
        let mut d = Document::from_text("one\ntwo\nthree");
        let a = linked_blocks(&mut d, story, with_margins(w1, h1), with_margins(w2, 16.0));
        let c = text_box(&mut d, 2, "", 150.0, 420.0, TextBody::default());
        let b = d.parts[&a].body.next.unwrap();
        d.parts.get_mut(&b).unwrap().body.next = Some(c);
        crate::textbox::FLOW_WORK_CAP.with(|k| k.set(cap));
        let l = lay(&d);
        crate::textbox::FLOW_WORK_CAP.with(|k| k.set(crate::textbox::MAX_FLOW_WORK));
        println!("cap {cap}, in a cell {in_cell}, {empties} empty between, {s1} and {s2} pt, {w1} x {h1} then {w2} wide");
        assert_each_once(&l, &d, a, &paths);
    }
}

/// #4400: text beside a floating table goes on in the next linked box, of another width, where
/// the box before stopped, and so do the table's rows, whichever of the two it stopped in.
#[test]
fn text_beside_a_floating_table_goes_on_with_it_in_the_next_linked_box() {
    crate::test_fonts();
    let mut t = wordcraft_doc::Table::new(3, 1, 70.0);
    t.props.fixed = true;
    for (r, row) in t.rows.iter_mut().enumerate() {
        row.cells[0].blocks = vec![sized(&format!("r{r} aa bb cc dd"), 11.0, false)];
    }
    t.props.float = Some(wordcraft_doc::props::TableFloat { v_rel: wordcraft_doc::para::Anchor::Paragraph, ..Default::default() });
    let long = (1..=30).map(|k| format!("w{k:02}")).collect::<Vec<_>>().join(" ");
    let story = vec![Arc::new(Block::Table(t)), sized(&long, 11.0, false), sized("last one", 11.0, false)];
    let paths = [Path(vec![0, 0, 0, 0]), Path(vec![0, 1, 0, 0]), Path(vec![0, 2, 0, 0]), Path::top(1), Path::top(2)];
    for h in [16.0, 44.0, 80.0, 100.0] {
        for (w1, w2) in [(160.0, 120.0), (160.0, 300.0), (260.0, 160.0)] {
            let mut d = Document::from_text("one\ntwo\nthree");
            let a = linked_blocks(&mut d, story.clone(), with_margins(w1, h), with_margins(w2, 30.0));
            let (w3, h3) = with_margins(w1, 400.0);
            let c = text_box(&mut d, 2, "", w3, h3, TextBody::default());
            let b = d.parts[&a].body.next.unwrap();
            d.parts.get_mut(&b).unwrap().body.next = Some(c);
            println!("{w1} x {h}, then {w2} wide");
            assert_each_once(&lay(&d), &d, a, &paths);
        }
    }
}

/// #4400: a linked box's first row is its own story's: a text box in it whose text starts higher
/// doesn't keep a line taller than the linked box from showing. Nor does one whose text is cut
/// off come between two paragraphs that share a row: the second stays on it with the first.
#[test]
fn the_text_of_a_text_box_inside_is_no_row_of_a_linked_box() {
    use wordcraft_doc::para::{Anchor, Float, Wrap};
    crate::test_fonts();
    let at =
        |y: f32| Float { wrap: Wrap::InFrontOfText, h_rel: Anchor::Column, v_rel: Anchor::Paragraph, x: 80.0, y, dist: 0.0, ..Default::default() };
    let mut d = Document::from_text("one\ntwo");
    let (inside, _) = para_with_box(&mut d, "", &["i0"], (60.0, 30.0), at(-12.0));
    let mut tall = inside.as_para().unwrap().clone();
    tall.insert_text(0, "p0", &wordcraft_doc::props::CharProps { size: Some(28.0), ..Default::default() }).unwrap();
    let a = linked_blocks(&mut d, vec![para_block(tall), sized("p1", 11.0, false)], with_margins(150.0, 12.0), with_margins(300.0, 300.0));
    let l = lay(&d);
    assert!(paths_in(&l, a, frames_of(&l, a)[0]).contains(&Path::top(0)), "the box shows its first line: {:?}", shown_text(&l, &d, a));
    assert_each_once(&l, &d, a, &[Path::top(0), Path::top(1)]);

    let mut d = Document::from_text("one\ntwo");
    let (small, _) = para_with_box(&mut d, "a01", &["i0", "i1", "i2", "i3", "i4", "i5"], (60.0, 120.0), at(0.0));
    let mut small = small.as_para().unwrap().clone();
    small.mark = wordcraft_doc::props::CharProps { hidden: Some(true), ..Default::default() };
    small.touch();
    let story = vec![sized("top", 11.0, false), para_block(small), sized("B1", 28.0, false)];
    let a = linked_blocks(&mut d, story, with_margins(200.0, 44.0), with_margins(300.0, 300.0));
    let l = lay(&d);
    let first = paths_in(&l, a, frames_of(&l, a)[0]);
    assert!(first.contains(&Path::top(1)) && first.contains(&Path::top(2)), "the shared row stays whole: {first:?}");
    assert_each_once(&l, &d, a, &[Path::top(0), Path::top(1), Path::top(2)]);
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
