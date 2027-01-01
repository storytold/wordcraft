//! Where a table nested in a cell sits in an older-mode document (compatibility mode below 15).
//! The docxide-pdf `nested-autofit-padding-*` fixtures (Word's PDFs) put each nested level's
//! text one left cell margin further in; only the outer table moves out by its margin.

use crate::{Arc, Block, DocLayout, Document, LayoutCache, LayoutOptions, Placed, StoryRef, display, layout};
use wordcraft_doc::para::{Anchor, InlineObject, ShapeKind};
use wordcraft_doc::props::{Border, Borders, LineSpacing, TableFloat, TextDirection, TextFrame};
use wordcraft_doc::{Paragraph, PartKind, Path, Pos, Table, para_block};

const MARGIN: f32 = 10.8;

fn table(width: f32, margin: f32, blocks: Vec<Arc<Block>>) -> Table {
    let mut t = Table::new(1, 1, width);
    t.props.style = None;
    t.props.width = Some(width);
    t.props.fixed = true;
    t.props.cell_margins = Some([0.0, margin, 0.0, margin]);
    t.rows[0].cells[0].blocks = blocks;
    t
}

/// How far right of the text after the table the innermost cell's text starts, in `story`.
fn inset_in(d: &Document, story: StoryRef) -> f32 {
    let l = layout(d, &mut LayoutCache::new(), &LayoutOptions::default());
    let lines: Vec<(usize, f32)> = l
        .pages
        .iter()
        .flat_map(|p| p.items.iter().chain(&p.header))
        .filter_map(|it| match it {
            Placed::Lines { story: s, path, x, .. } if *s == story => Some((path.0.len(), *x)),
            _ => None,
        })
        .collect();
    let body = lines.iter().find(|(depth, _)| *depth == 1).unwrap().1;
    let inner = lines.iter().max_by_key(|(depth, _)| *depth).unwrap().1;
    inner - body
}

fn inset(d: &Document) -> f32 {
    inset_in(d, StoryRef::Body)
}

fn document(levels: usize) -> Document {
    let mut d = Document::new();
    d.settings.compat_mode = Some(12);
    let mut blocks = vec![wordcraft_doc::para_block(Paragraph::with_text("Inner", Default::default()))];
    for _ in 0..levels {
        let nested = table(300.0, MARGIN, blocks);
        blocks = vec![Arc::new(Block::Table(nested)), wordcraft_doc::para_block(Paragraph::with_text("", Default::default()))];
    }
    d.body = vec![Arc::new(Block::Table(table(400.0, 0.0, blocks))), wordcraft_doc::para_block(Paragraph::with_text("Body", Default::default()))];
    d
}

/// A paragraph in a frame anchored to the text, `x` across.
fn framed(text: &str, x: f32) -> Paragraph {
    let mut p = Paragraph::with_text(text, Default::default());
    p.props.frame =
        Some(TextFrame { h_anchor: "text".into(), v_anchor: "text".into(), wrap: "around".into(), h_space: 9.0, x, y: 0.05, ..Default::default() });
    p.props.line_spacing = Some(LineSpacing::Exactly(14.0));
    p
}

/// `paragraphs` in the nested cell of a floating table.
fn nested_cell(paragraphs: Vec<Paragraph>) -> Document {
    let mut d = document(1);
    nested(&mut d).rows[0].cells[0].blocks = paragraphs.into_iter().map(para_block).collect();
    let Block::Table(outer) = Arc::make_mut(&mut d.body[0]) else { panic!("outer table") };
    outer.props.float = Some(TableFloat { h_rel: Anchor::Margin, v_rel: Anchor::Paragraph, ..Default::default() });
    d
}

fn nested_cell_layout(paragraphs: Vec<Paragraph>) -> DocLayout {
    layout(&nested_cell(paragraphs), &mut LayoutCache::new(), &LayoutOptions::default())
}

fn nested_pos(i: usize) -> Pos {
    Pos::new(StoryRef::Body, Path(vec![0, 0, 0, 0, 0, 0, i as u32]), 0)
}

/// The items of [`nested_cell_layout`].
fn in_nested_cell(paragraphs: Vec<Paragraph>) -> Vec<Placed> {
    std::mem::take(&mut nested_cell_layout(paragraphs).pages[0].items)
}

/// Where the text of the nested cell's paragraph `i` is: its left, top, bottom and line count.
/// It is placed once.
fn nested_text(items: &[Placed], i: u32) -> (f32, f32, f32, usize) {
    let placed: Vec<_> = items
        .iter()
        .filter_map(|it| match it {
            Placed::Lines { path, x, y, para, l0, l1, .. } if path.0 == [0, 0, 0, 0, 0, 0, i] => Some((*x, *y, *y + para.height, l1 - l0)),
            _ => None,
        })
        .collect();
    assert_eq!(placed.len(), 1, "paragraph {i} is placed once");
    placed[0]
}

/// Where the nested cell ends.
fn nested_bottom(items: &[Placed]) -> f32 {
    items
        .iter()
        .find_map(|it| match it {
            Placed::Cell { table, rect, .. } if table.0 == [0, 0, 0, 0] => Some(rect.bottom()),
            _ => None,
        })
        .unwrap()
}

/// #7723: identical text-anchored frames in a nested cell form one stack, not several
/// paragraphs painted at the same offset. A different frame still starts at its own anchor.
#[test]
fn a_nested_cell_holds_all_the_paragraphs_of_a_shared_frame() {
    let items = in_nested_cell(vec![framed("Name", 0.0), framed("Postal address", 0.0), framed("Town", 0.0), framed("Code", 180.0)]);
    let line = |i| nested_text(&items, i);
    let bottom = nested_bottom(&items);
    assert!(line(1).1 >= line(0).2 - 0.01 && line(2).1 >= line(1).2 - 0.01, "the shared frame's paragraphs must not overlap");
    for i in 0..3 {
        assert!((line(i).0 - line(0).0).abs() < 0.01 && line(i).3 == 1, "the frame is as wide as its widest paragraph");
    }
    assert!(bottom >= line(2).2 - 0.01, "the row must hold the whole frame");
    assert!((line(3).1 - line(0).1).abs() < 0.01, "the other frame starts beside the first");
}

/// [`framed`] with a border around it, `space` from the text.
fn boxed(text: &str, space: f32) -> Paragraph {
    let mut p = framed(text, 0.0);
    p.props.borders = Some(Borders::all(Border { space, ..Border::single(1.5) }));
    p
}

/// The lines of the paragraphs' borders: where each starts and ends, across and down.
fn border_lines(items: &[Placed]) -> Vec<[f32; 4]> {
    items
        .iter()
        .filter_map(|it| match it {
            Placed::Rule { x0, y0, x1, y1, border } if border.space > 0.0 => Some([*x0, *y0, *x1, *y1]),
            _ => None,
        })
        .collect()
}

fn horizontal_borders(items: &[Placed]) -> Vec<f32> {
    border_lines(items).into_iter().filter(|[_, y0, _, y1]| y0 == y1).map(|[_, y, ..]| y).collect()
}

/// Borders in a shared frame take room between its paragraphs, and those alike are one box.
#[test]
fn a_shared_frames_borders_stay_clear_of_its_text() {
    let items = in_nested_cell(vec![boxed("Name", 3.0), boxed("Town", 3.0), boxed("Code", 4.0)]);
    let rules = horizontal_borders(&items);
    assert_eq!(rules.len(), 4, "a box around the two alike and one around the third");
    for i in 0..3 {
        let (_, top, bottom, _) = nested_text(&items, i);
        assert!(rules.iter().all(|y| *y <= top + 0.01 || *y >= bottom - 0.01), "a border crosses paragraph {i}");
    }
}

/// A paragraph whose text and mark are hidden shows nothing: before, between or after the others
/// of a shared frame, also with a wider indent, it leaves their box, their text and the row as
/// they are. Its caret stands on the line above it.
#[test]
fn a_collapsed_neighbour_leaves_the_visible_frame_border_closed() {
    let without = in_nested_cell(vec![boxed("Name", 3.0), boxed("Town", 3.0)]);
    let text = |i| nested_text(&without, i);
    for (at, indent, above) in [(0, None, text(0).1), (1, None, text(0).1), (2, None, text(1).1), (1, Some(90.0), text(0).1)] {
        let mut hidden = boxed("", 3.0);
        hidden.mark.hidden = Some(true);
        hidden.props.indent_right = indent;
        let mut paragraphs = vec![boxed("Name", 3.0), boxed("Town", 3.0)];
        paragraphs.insert(at, hidden);
        let items = in_nested_cell(paragraphs);
        let case = format!("hidden paragraph {at}, indent {indent:?}");
        assert_eq!(border_lines(&items), border_lines(&without), "{case}: the box");
        let shown: Vec<_> = (0..3).filter(|i| *i != at).map(|i| nested_text(&items, i as u32)).collect();
        assert_eq!(shown, [text(0), text(1)], "{case}: the text");
        assert_eq!(nested_bottom(&items), nested_bottom(&without), "{case}: the row");
        let (_, top, bottom, _) = nested_text(&items, at as u32);
        assert!((top - above).abs() < 0.01 && top == bottom, "{case}: its caret, {top} to {bottom}, not on the line at {above}");
    }
}

/// Nor does it part the shading of the paragraphs before and after it, which without borders runs
/// on through the space between them.
#[test]
fn a_collapsed_neighbour_leaves_the_shading_of_a_shared_frame_whole() {
    let shaded = |text| {
        let mut p = framed(text, 0.0);
        p.props.shading = Some(wordcraft_doc::Rgb(0xEE, 0xEE, 0xEE));
        p
    };
    let mut hidden = shaded("");
    hidden.mark.hidden = Some(true);
    let bands = |paragraphs| {
        let fill = |it| if let Placed::Fill { rect, .. } = it { Some(rect) } else { None };
        in_nested_cell(paragraphs).into_iter().filter_map(fill).collect::<Vec<_>>()
    };
    let without = bands(vec![shaded("Name"), shaded("Town")]);
    assert_eq!(without.len(), 1, "one band behind both");
    assert_eq!(bands(vec![shaded("Name"), hidden, shaded("Town")]), without);
}

/// [`framed`] in a frame exactly `height` high.
fn exact_frame(text: &str, height: f32) -> Paragraph {
    let mut p = framed(text, 0.0);
    let fr = p.props.frame.as_mut().unwrap();
    fr.h = Some(height);
    fr.h_exact = true;
    p
}

/// A paragraph for each of `texts` in one frame exactly `height` high, then a line that goes below it.
fn frame_above_a_line(texts: &[&str], height: f32) -> Vec<Paragraph> {
    let line = |text: &&str| {
        let mut p = exact_frame(text, height);
        p.props.frame.as_mut().unwrap().wrap = "notBeside".into();
        p.props.space_before = Some(0.0);
        p.props.space_after = Some(0.0);
        p
    };
    let mut paragraphs: Vec<_> = texts.iter().map(line).collect();
    let mut after = framed("After", 0.0);
    after.props.frame = None;
    after.props.space_before = Some(0.0);
    paragraphs.push(after);
    paragraphs
}

/// Text below an exact frame clears both the frame and its printed text, whichever is taller.
#[test]
fn text_wraps_clear_of_a_single_exact_frame_and_its_text() {
    for height in [5.0, 25.0] {
        let l = nested_cell_layout(frame_above_a_line(&["Name"], height));
        let items = &l.pages[0].items;
        let (_, top, bottom, _) = nested_text(items, 0);
        let below = nested_text(items, 1).1;
        assert!((below - (top + height).max(bottom)).abs() < 0.01, "following text at {below}, frame ends at {}, text at {bottom}", top + height);
        assert_eq!(l.vertical(&nested_pos(0), None, 1, 0).unwrap().0, nested_pos(1));
        assert_eq!(l.vertical(&nested_pos(1), None, -1, 0).unwrap().0, nested_pos(0));
    }
}

/// Several paragraphs in a frame of an exact height too short for them are all drawn: what
/// follows starts below the last that has text, also when an empty one stands before or after it.
#[test]
fn text_after_a_shared_frame_clears_the_last_painted_line() {
    for texts in [&["Name", "Town"][..], &["", "Town"], &["Name", "Town", ""]] {
        let items = in_nested_cell(frame_above_a_line(texts, 14.0));
        let (left, _, bottom, _) = nested_text(&items, 1);
        let (x, top, _, _) = nested_text(&items, texts.len() as u32);
        assert!((x - left).abs() < 0.01 && (top - bottom).abs() < 0.01, "{texts:?}: following text starts at {top}, last line ends at {bottom}");
        let lowest = (0..texts.len() as u32).map(|i| nested_text(&items, i).2).fold(0.0, f32::max);
        assert!(lowest <= top + 0.01, "{texts:?}: a line of the frame ends at {lowest}, on the text that starts at {top}");
    }
}

/// A paragraph with no line of its own must not take clicks on the text below the frame, or
/// make Up or Down skip a line, even an indented one. An empty line that fits is still a stop.
#[test]
fn clicks_and_arrows_reach_the_text_around_empty_frame_paragraphs() {
    for (height, hidden, last) in [(14.0, &[false][..], 1), (14.0, &[true], 1), (14.0, &[false, true], 1), (42.0, &[false], 2)] {
        let below = hidden.len() + 2;
        let mut paragraphs = frame_above_a_line(&["Name", "Town", "", ""][..below], height);
        paragraphs[1].props.indent_left = Some(18.0);
        for (p, hidden) in paragraphs[2..].iter_mut().zip(hidden) {
            p.mark.hidden = Some(*hidden);
        }
        let l = nested_cell_layout(paragraphs);
        let case = format!("height {height}, hidden: {hidden:?}");
        let text = l.caret(&nested_pos(below)).unwrap();
        let click = l.hit(text.page, text.x + 10.0, text.top + text.height / 2.0, StoryRef::Body).unwrap();
        assert_eq!(click.path, nested_pos(below).path, "{case}: a click below the frame");
        for i in 2..below {
            assert!(l.caret(&nested_pos(i)).unwrap().top < text.top, "{case}: the caret of paragraph {i} stays in the frame");
        }
        let step = |i, dir| l.vertical(&nested_pos(i), None, dir, 0).unwrap().0.path;
        assert_eq!(step(0, 1), nested_pos(1).path, "{case}: Down to the indented line");
        assert_eq!(step(last, 1), nested_pos(below).path, "{case}: Down out of the frame");
        assert_eq!(step(below, -1), nested_pos(last).path, "{case}: Up into the frame");
    }
}

fn frame_with_blank(height: f32, blank: f32) -> Document {
    let mut paragraphs = frame_above_a_line(&["Name", ""], height);
    paragraphs[1].props.line_spacing = Some(LineSpacing::Exactly(blank));
    nested_cell(paragraphs)
}

/// Show/Hide must not paint a second ¶ through Name, Town or the following line. Check
/// the actual marks, including the ordinary ones on both sides and on a blank that fits.
#[test]
fn only_a_blank_with_room_paints_its_paragraph_mark() {
    use display::Draw;
    for turned in [false, true] {
        for (texts, height, spacing, fits) in [
            (&["Name", ""][..], Some(14.0), 14.0, false),
            (&["Name", "Town", ""], Some(28.0), 14.0, false),
            (&["Name", "Town", ""], Some(42.0), 14.0, true),
            (&["Name", "Town", ""], None, 14.0, true),
            // Three lines of 282 twips fit in 846 twips, but not in 845.
            (&["Name", "Town", ""], Some(42.3), 14.1, true),
            (&["Name", "Town", ""], Some(42.25), 14.1, false),
        ] {
            let mut paragraphs = frame_above_a_line(texts, height.unwrap_or_default());
            for p in &mut paragraphs[..texts.len()] {
                p.props.line_spacing = Some(LineSpacing::Exactly(spacing));
                if height.is_none() {
                    let frame = p.props.frame.as_mut().unwrap();
                    frame.h = None;
                    frame.h_exact = false;
                }
            }
            let mut d = nested_cell(paragraphs);
            if turned {
                turn_cell(&mut d);
            }
            let l = layout(&d, &mut LayoutCache::new(), &LayoutOptions::default());
            let page = &l.pages[0];
            let display = display::ItemDisplay::new(&d, page);
            let opts = display::DisplayOptions { marks: true, ..Default::default() };
            for i in 0..=texts.len() {
                let pos = nested_pos(i);
                let item = page.items.iter().find(|it| matches!(it, Placed::Lines { path, .. } if *path == pos.path)).unwrap();
                let draws = display.draws(item, &opts);
                let ink = match draws.as_slice() {
                    [Draw::Turned { items, .. }] => items.as_slice(),
                    other => other,
                };
                let case = format!("{texts:?}, height {height:?}, turned {turned}, paragraph {i}");
                let c = l.caret(&pos).unwrap();
                let hit = l.hit(0, c.x + c.width / 2.0, c.top + c.height / 2.0, StoryRef::Body).unwrap();
                if i == texts.len() - 1 && !fits {
                    assert!(ink.is_empty(), "{case}: the blank must have no ink");
                    assert_ne!(hit.path, pos.path, "{case}: the blank is not a target");
                } else {
                    assert_eq!(ink.iter().filter(|it| matches!(it, Draw::Mark { ch: '¶', .. })).count(), 1, "{case}");
                    assert_eq!(hit.path, pos.path, "{case}: a click on the line");
                }
            }
            let step = |i, next| {
                let pos = nested_pos(i);
                if turned { l.turned_line(&pos, None, next, 0).unwrap().0 } else { l.vertical(&pos, None, if next { 1 } else { -1 }, 0).unwrap().0 }
            };
            let blank = texts.len() - 1;
            assert_eq!(step(blank - 1, true), nested_pos(if fits { blank } else { blank + 1 }), "forward, {height:?}, turned {turned}");
            assert_eq!(step(blank + 1, false), nested_pos(if fits { blank } else { blank - 1 }), "back, {height:?}, turned {turned}");
        }
    }
}

/// Even a blank taller than the whole frame keeps its caret above the following text.
#[test]
fn a_tall_blank_keeps_its_caret_inside_the_frame_without_changing_the_cache() {
    let mut d = frame_with_blank(14.0, 28.0);
    let mut cache = LayoutCache::new();
    let l = layout(&d, &mut cache, &LayoutOptions::default());
    let page = &l.pages[0];
    let (_, top, bottom, _) = nested_text(&page.items, 0);
    let pos = nested_pos(1);
    let caret = l.caret(&pos).unwrap();
    let blank = page.items.iter().find(|it| matches!(it, Placed::Lines { path, .. } if *path == pos.path)).unwrap();
    assert!((nested_text(&page.items, 2).1 - bottom).abs() < 0.01, "the exact frame ends with Name");
    let end = caret.top + caret.height;
    assert!(caret.top >= top && end <= bottom + 0.01, "caret ends at {end}, frame {top}..{bottom}");
    assert!(blank.vertical_span().1 <= bottom + 0.01 && nested_text(&page.items, 1).2 <= bottom + 0.01);

    // The same blank at the start of the frame still has its full height in the cache.
    nested(&mut d).rows[0].cells[0].blocks.swap(0, 1);
    let warm = layout(&d, &mut cache, &LayoutOptions::default());
    let (_, start, end, _) = nested_text(&warm.pages[0].items, 0);
    assert!((end - start - 28.0).abs() < 0.01);
}

/// The first paragraph can itself overflow an exact frame. Its last line is not a safe
/// starting height for the blank, even when the frame is shorter than a normal caret.
#[test]
fn a_blank_after_an_overflowing_paragraph_stays_in_the_frame() {
    for height in [2.0, 14.0] {
        let l = nested_cell_layout(frame_above_a_line(&["Name\nTown", ""], height));
        let items = &l.pages[0].items;
        let (_, top, bottom, lines) = nested_text(items, 0);
        let after = nested_text(items, 2).1;
        let edge = top + height;
        assert!(lines > 1 && bottom > edge && (after - bottom).abs() < 0.01, "the text below must clear both lines");
        let c = l.caret(&nested_pos(1)).unwrap();
        assert!(c.height > 0.0 && c.top >= top - 0.01 && (c.top + c.height - edge).abs() < 0.01, "{c:?} in {top}..{edge}");
        let blank = nested_pos(1);
        let town = Pos { off: "Name\n".len(), ..nested_pos(0) };
        let below = nested_pos(2);
        for (from, dir, to) in [(&blank, 1, &below), (&town, 1, &below), (&below, -1, &town), (&blank, -1, &town)] {
            let step = l.vertical(from, None, dir, 0).unwrap().0;
            assert_eq!(&step, to, "from {from:?} in a {height} pt frame");
            let target = l.caret(to).unwrap();
            assert_eq!(l.line_toward(from, 0, target.x, target.top, dir).as_ref(), Some(to));
        }
    }
}

fn turn_cell(d: &mut Document) {
    let row = &mut nested(d).rows[0];
    row.props.height = Some(100.0);
    row.cells[0].props.text_direction = TextDirection::Down;
}

fn turned_frame(height: f32, blank: f32) -> DocLayout {
    let mut d = frame_with_blank(height, blank);
    turn_cell(&mut d);
    layout(&d, &mut LayoutCache::new(), &LayoutOptions::default())
}

#[test]
fn a_blank_that_does_not_fit_cannot_take_clicks_in_a_turned_cell() {
    // On After, just inside its edge and in the gap nearer it than Name.
    for (height, blank, across) in [(14.0, 28.0, 21.0), (24.0, 14.0, 25.0), (24.0, 14.0, 21.0)] {
        let l = turned_frame(height, blank);
        let (x, y, ..) = nested_text(&l.pages[0].items, 0);
        let click = l.hit(0, x - across, y + 10.0, StoryRef::Body).unwrap();
        assert_eq!(click.path, nested_pos(2).path, "{across} pt across a {height} pt frame");
    }
}

#[test]
fn turned_line_steps_skip_only_the_blank_that_does_not_fit() {
    for (height, blank, next, prev) in [(14.0, 28.0, 2, 0), (14.0, 14.0, 2, 0), (28.0, 14.0, 1, 1)] {
        let l = turned_frame(height, blank);
        let step = |i, forward| l.turned_line(&nested_pos(i), None, forward, 0).unwrap().0.path;
        assert_eq!(step(0, true), nested_pos(next).path, "{blank} pt blank in a {height} pt frame");
        assert_eq!(step(2, false), nested_pos(prev).path);
        // A directly addressed blank is still a starting point, even when it isn't a stop.
        assert_eq!(step(1, true), nested_pos(2).path);
        assert_eq!(step(1, false), nested_pos(0).path);
    }
}

/// Headers use the same frame and ink bounds as cells.
#[test]
fn text_in_a_header_clears_a_single_exact_frame_and_its_text() {
    for height in [5.0, 25.0] {
        let mut d = Document::new();
        let paragraphs = frame_above_a_line(&["Name"], height);
        let id = d.add_part(PartKind::Header, paragraphs.into_iter().map(para_block).collect());
        d.last_section.headers.default = Some(id);
        let l = layout(&d, &mut LayoutCache::new(), &LayoutOptions::default());
        let lines: Vec<_> = l.pages[0]
            .header
            .iter()
            .filter_map(|it| match it {
                Placed::Lines { story, y, para, .. } if *story == StoryRef::Part(id) => Some((*y, para.height)),
                _ => None,
            })
            .collect();
        assert_eq!(lines.len(), 2, "both paragraphs are placed once");
        let offset = lines[1].0 - lines[0].0;
        assert!((offset - height.max(lines[0].1)).abs() < 0.01, "following text at {offset}, frame height {height}");
    }
}

/// Vary the blank's line and mark independently of the preceding line. A 1 pt preceding
/// line leaves less than a minimum caret between its top and the end of the frame.
fn blanks_without_room() -> impl Iterator<Item = (&'static str, Vec<Paragraph>)> {
    use LineSpacing::{Exactly, Multiple};
    [
        ("double-spaced", &["Name", "Town", ""][..], 14.0, Multiple(2.0), None),
        ("1 pt mark", &["Name", ""], 14.0, Exactly(28.0), Some(1.0)),
        ("1 pt line", &["Name", ""], 14.0, Exactly(1.0), None),
        ("28 pt line", &["Name", ""], 14.0, Exactly(28.0), None),
        ("short preceding line", &["Name", "Town", ""], 1.0, Exactly(14.0), None),
    ]
    .into_iter()
    .map(|(case, texts, last_height, spacing, size)| {
        let last = texts.len() - 2;
        let mut p = frame_above_a_line(texts, 14.0 * last as f32 + last_height);
        p[last].props.line_spacing = Some(Exactly(last_height));
        p[last + 1].props.line_spacing = Some(spacing);
        p[last + 1].mark.size = size;
        (case, p)
    })
}

/// A directly entered blank that has no room in its frame of an exact height keeps its caret
/// inside the frame, so that Down goes on to the text after the frame: not back to a line of the
/// frame, nor past that text. A band shorter than the caret's least height, under a 1 pt line,
/// starts the caret above that line rather than past the frame's bottom. The frame's own last line
/// is still where Up from that text lands.
#[test]
fn down_from_a_blank_that_does_not_fit_reaches_the_text_after_the_frame() {
    for (case, paragraphs) in blanks_without_room() {
        let after = paragraphs.len() - 1;
        let blank = after - 1;
        let last = blank - 1;
        let l = nested_cell_layout(paragraphs);
        let items = &l.pages[0].items;
        let frame_top = nested_text(items, 0).1;
        let last_top = nested_text(items, last as u32).1;
        let frame_end = nested_text(items, after as u32).1;
        let caret = l.caret(&nested_pos(blank)).unwrap();
        let (caret_top, end) = (caret.top, caret.top + caret.height);
        assert!(
            caret_top >= frame_top - 0.01
                && caret_top >= last_top.min(frame_end - 4.0) - 0.01
                && (end - frame_end).abs() < 0.01
                && caret.height >= 3.99,
            "{case}: the blank's caret runs {caret_top} to {end} in a frame from {frame_top} to {frame_end}, its last line at {last_top}"
        );
        let step = |i, dir| l.vertical(&nested_pos(i), None, dir, 0).map(|(p, _, _)| p.path);
        assert_eq!(step(blank, 1), Some(nested_pos(after).path), "{case}: Down from the blank");
        assert_eq!(step(last, 1), Some(nested_pos(after).path), "{case}: Down from the frame's last line");
        assert_eq!(step(after, -1), Some(nested_pos(last).path), "{case}: Up from the text after the frame");
        if last > 0 {
            assert_eq!(step(last, -1), Some(nested_pos(last - 1).path), "{case}: Up from the last line");
        }
    }
}

/// The same in a cell whose text runs downward: a line's band runs from where the next line is
/// placed to where it is placed itself, so the frame's last visible line ends on the right and the
/// text after the frame starts on the left. The blank's caret lies inside the frame, and a line
/// step from the blank goes on to that text.
#[test]
fn a_blank_that_does_not_fit_keeps_its_caret_inside_a_turned_frame() {
    for (case, paragraphs) in blanks_without_room() {
        let after = paragraphs.len() - 1;
        let blank = after - 1;
        let last = blank - 1;
        let mut d = nested_cell(paragraphs);
        turn_cell(&mut d);
        let l = layout(&d, &mut LayoutCache::new(), &LayoutOptions::default());
        let items = &l.pages[0].items;
        let first_x = nested_text(items, 0).0;
        let last_x = nested_text(items, last as u32).0;
        let after_x = nested_text(items, after as u32).0;
        let caret = l.caret(&nested_pos(blank)).unwrap();
        let (caret_left, end) = (caret.x, caret.x + caret.width);
        assert!(
            (caret_left - after_x).abs() < 0.01 && end <= first_x + 0.01 && end <= last_x.max(after_x + 4.0) + 0.01 && caret.width >= 3.99,
            "{case}: the blank's caret runs {caret_left} to {end} across a frame from {after_x} to {first_x}, its last line at {last_x}"
        );
        let step = |i, forward| l.turned_line(&nested_pos(i), None, forward, 0).map(|(p, _)| p.path);
        assert_eq!(step(blank, true), Some(nested_pos(after).path), "{case}: on from the blank");
        assert_eq!(step(last, true), Some(nested_pos(after).path), "{case}: on from the frame's last line");
        assert_eq!(step(after, false), Some(nested_pos(last).path), "{case}: back from the text after the frame");
    }
}

/// A paragraph whose mark is hidden is no stop for Up or Down, in a cell and in a header: Up from
/// the text after the frame reaches the frame's visible paragraph, Down returns, and the hidden
/// paragraph keeps a caret of its own.
#[test]
fn up_from_the_text_after_a_frame_does_not_stop_in_its_hidden_paragraph() {
    let mut paragraphs = frame_above_a_line(&["Name", ""], 14.0);
    paragraphs[0].props.space_after = Some(24.0);
    paragraphs[0].props.contextual_spacing = Some(false);
    paragraphs[1].mark.hidden = Some(true);
    paragraphs[2].props.space_before = Some(18.0);
    let l = nested_cell_layout(paragraphs.clone());
    let step = |i: usize, dir| l.vertical(&nested_pos(i), None, dir, 0).unwrap().0.path;
    assert_eq!(step(2, -1), nested_pos(0).path, "in a cell: Up from After reaches Name, not the hidden paragraph");
    assert_eq!(step(0, 1), nested_pos(2).path, "in a cell: Down from Name returns to After");
    assert!(l.caret(&nested_pos(1)).is_some(), "in a cell: the hidden paragraph keeps a caret");

    let mut d = Document::new();
    let id = d.add_part(PartKind::Header, paragraphs.into_iter().map(para_block).collect());
    d.last_section.headers.default = Some(id);
    let l = layout(&d, &mut LayoutCache::new(), &LayoutOptions::default());
    let at = |i: u32| Pos::new(StoryRef::Part(id), Path(vec![i]), 0);
    let step = |i: u32, dir| l.vertical(&at(i), None, dir, 0).unwrap().0.path;
    assert_eq!(step(2, -1), at(0).path, "in a header: Up from After reaches Name, not the hidden paragraph");
    assert_eq!(step(0, 1), at(2).path, "in a header: Down from Name returns to After");
    assert!(l.caret(&at(1)).is_some(), "in a header: the hidden paragraph keeps a caret");
}

/// The row must hold the frame and the text it draws, but not an empty trailing line,
/// one whose text is hidden or a fully hidden paragraph.
#[test]
fn an_exact_frame_counts_its_text_but_not_a_trailing_blank_in_the_row() {
    for height in [5.0, 25.0] {
        let name = exact_frame("Name", height);
        let mut unseen = exact_frame("Note", height);
        unseen.runs[0].props.hidden = Some(true);
        let mut hidden = unseen.clone();
        hidden.mark.hidden = Some(true);
        for (case, second) in [("alone", None), ("empty", Some(exact_frame("", height))), ("hidden text", Some(unseen)), ("hidden", Some(hidden))] {
            let items = in_nested_cell(std::iter::once(name.clone()).chain(second).collect());
            let (_, top, bottom, _) = nested_text(&items, 0);
            let end = nested_bottom(&items);
            assert!((end - (top + height).max(bottom)).abs() < 0.01, "{case}: row ends at {end}, frame at {}, text at {bottom}", top + height);
        }
    }
}

/// A frame with an exact height too short for its paragraphs still has the row hold their text.
#[test]
fn a_nested_cell_holds_a_shared_frames_text_past_its_exact_height() {
    let items = in_nested_cell(vec![exact_frame("Name", 5.0), exact_frame("Town", 5.0), exact_frame("Code", 5.0)]);
    let cell = nested_bottom(&items);
    let (_, _, bottom, _) = nested_text(&items, 2);
    assert!(bottom > 5.0 && cell >= bottom - 0.01, "the row ends at {cell} above the frame's text at {bottom}");
}

/// The row holds a frame's text past the height a floating object is limited to, in many
/// paragraphs or in one. It is measured before the pages split it.
#[test]
fn a_nested_cell_holds_frames_taller_than_the_float_limit() {
    crate::test_fonts();
    let check = |paragraphs: Vec<Paragraph>| {
        let last = (paragraphs.len() - 1) as u32;
        let mut d = document(1);
        nested(&mut d).rows[0].cells[0].blocks = paragraphs.into_iter().map(para_block).collect();
        let Block::Table(outer) = &*d.body[0] else { panic!("outer table") };
        crate::pass::with_flow_page(&d, |ctx, _| {
            let table = crate::table::layout_table(ctx, StoryRef::Body, outer, &[0], 400.0, 1, false);
            let items = &table.rows[0].items;
            let (_, _, bottom, _) = nested_text(items, last);
            let cell = nested_bottom(items);
            assert!(bottom - nested_text(items, 0).1 > crate::floats::MAX_SHARE, "text must exceed the float limit");
            assert!(cell >= bottom - 0.01, "last paragraph {last} ends at {bottom}, cell ends at {cell}");
        });
    };
    check(vec![framed("Name", 0.0); 1132]);
    check(vec![framed(&format!("{}Name", "Name\n".repeat(1131)), 0.0)]);
}

/// Paragraphs with the same borders and the same indent in characters, but in paragraph marks of
/// other font sizes, are indented by other widths: they stand in boxes of their own.
#[test]
fn borders_join_only_paragraphs_indented_alike_as_laid_out() {
    let rules = |size: Option<f32>| {
        let indented = |text, size| {
            let mut p = boxed(text, 3.0);
            p.props.indent_left_chars = Some(2.0);
            p.mark.size = size;
            p
        };
        let items = in_nested_cell(vec![indented("Name", None), indented("Town", size)]);
        horizontal_borders(&items).len()
    };
    assert_eq!(rules(None), 2, "alike: one box");
    assert_eq!(rules(Some(20.0)), 4, "unlike: a box each");
}

/// A hanging first line moves a side of the paragraph's border out, in right-to-left text the
/// right one. Paragraphs that hang by different amounts stand in boxes of their own.
#[test]
fn a_hanging_indent_moves_the_side_of_a_framed_border() {
    for bidi in [false, true] {
        let indented = |text, first| {
            let mut p = boxed(text, 3.0);
            p.props.bidi = Some(bidi);
            p.props.indent_left = Some(18.0);
            p.props.indent_first = Some(first);
            p
        };
        let rules = |first| horizontal_borders(&in_nested_cell(vec![indented("Name", first), indented("Town", -9.0)])).len();
        assert_eq!(rules(-9.0), 2, "matching hanging edges, bidi {bidi}");
        assert_eq!(rules(0.0), 4, "different hanging edges, bidi {bidi}");
    }
}

#[test]
fn a_nested_table_keeps_its_edge_at_its_cells_text() {
    for levels in 1..=3 {
        let inset = inset(&document(levels));
        assert!((inset - MARGIN * levels as f32).abs() < 0.01, "{levels} levels: inner text {inset}pt in");
    }
}

#[test]
fn a_nested_tables_indent_adds_to_its_cells_text_edge() {
    const INDENT: f32 = 15.0;
    let mut d = document(1);
    nested(&mut d).props.indent = Some(INDENT);
    let inset = inset(&d);
    assert!((inset - (MARGIN + INDENT)).abs() < 0.01, "inner text {inset}pt in");
}

#[test]
fn an_outer_table_still_moves_out_by_its_margin() {
    let mut d = document(0);
    let Some(Block::Table(t)) = d.body.first_mut().map(Arc::make_mut) else { panic!("table") };
    t.props.cell_margins = Some([0.0, MARGIN, 0.0, MARGIN]);
    // An older-mode table moves out only with an explicit indent (#3407).
    t.props.indent = Some(0.0);
    assert!(inset(&d).abs() < 0.01);
}

#[test]
fn a_table_at_the_top_of_a_text_box_still_moves_out_by_its_margin() {
    let mut d = Document::new();
    d.settings.compat_mode = Some(12);
    let inner = vec![para_block(Paragraph::with_text("Inner", Default::default()))];
    let mut t = table(200.0, MARGIN, inner);
    // An older-mode table moves out only with an explicit indent (#3407).
    t.props.indent = Some(0.0);
    let story = vec![Arc::new(Block::Table(t)), para_block(Paragraph::with_text("After", Default::default()))];
    let id = d.add_part(PartKind::TextBox, story);
    let shape = InlineObject::Shape {
        kind: ShapeKind::TextBox,
        w: 300.0,
        h: 200.0,
        fill: None,
        stroke: None,
        stroke_width: 1.0,
        float: Default::default(),
        story: Some(id),
        effects: Default::default(),
        freeform: None,
        extra: Default::default(),
    };
    d.insert_object(&Pos::body(0, 0), shape, &Default::default()).unwrap();
    assert!(inset_in(&d, StoryRef::Part(id)).abs() < 0.01);
}

/// The table nested in the outer table's cell of [`document`]`(1)`.
fn nested(d: &mut Document) -> &mut Table {
    let Some(Block::Table(outer)) = d.body.first_mut().map(Arc::make_mut) else { panic!("outer table") };
    let Some(Block::Table(nested)) = outer.rows[0].cells[0].blocks.first_mut().map(Arc::make_mut) else { panic!("nested table") };
    nested
}

/// Characterization, unverified in Word: a floating table nested in a cell (`w:tblpPr`, no
/// horizontal alignment) still moves out by its first cell's margin before mode 15.
#[test]
fn a_floating_nested_table_still_moves_out_by_its_margin() {
    let mut d = document(1);
    nested(&mut d).props.float = Some(TableFloat { h_rel: Anchor::Column, v_rel: Anchor::Paragraph, ..Default::default() });
    let inset = inset(&d);
    assert!(inset.abs() < 0.01, "inner text {inset}pt in");
}

/// The reading view fits a floating nested table to its cell by the old outdent too: with a 20 pt
/// indent and a 10.8 pt margin it gives up 9.2 pt of a 300 pt cell, not the whole indent.
#[test]
fn the_reading_view_fits_a_floating_nested_table_by_its_old_outdent() {
    let mut d = Document::new();
    d.settings.compat_mode = Some(14);
    let mut inner = table(300.0, MARGIN, vec![para_block(Paragraph::with_text("Inner", Default::default()))]);
    inner.props.indent = Some(20.0);
    inner.props.float = Some(TableFloat { h_rel: Anchor::Column, v_rel: Anchor::Paragraph, ..Default::default() });
    let blocks = vec![Arc::new(Block::Table(inner)), para_block(Paragraph::with_text("", Default::default()))];
    d.body = vec![Arc::new(Block::Table(table(300.0, 0.0, blocks))), para_block(Paragraph::with_text("Body", Default::default()))];
    let opts = LayoutOptions { view: crate::ViewMode::Read, web_width: 360.0, read_height: 600.0, ..Default::default() };
    let l = layout(&d, &mut LayoutCache::new(), &opts);
    let widths: Vec<f32> =
        l.pages.iter().flat_map(|p| &p.items).filter_map(|i| if let Placed::Cell { rect, .. } = i { Some(rect.w) } else { None }).collect();
    let nested = widths.iter().copied().fold(f32::MAX, f32::min);
    assert!(widths.len() >= 2 && (nested - (300.0 - (20.0 - MARGIN))).abs() < 0.01, "cell widths {widths:?}");
}

/// Mode 15 never moved a table out, nested or not: each level's margin insets its text.
#[test]
fn in_mode_15_a_nested_tables_text_is_inset_by_its_margin() {
    for levels in 1..=3 {
        let mut d = document(levels);
        d.settings.compat_mode = Some(15);
        let inset = inset(&d);
        assert!((inset - MARGIN * levels as f32).abs() < 0.01, "{levels} levels: inner text {inset}pt in");
    }
}

/// A right-to-left nested table (`w:bidiVisual`) mirrors: its edge sits at the cell's text on
/// the right, so its 300pt column starts 100pt into the 400pt cell, plus its end margin.
#[test]
fn a_right_to_left_nested_table_keeps_its_edge_at_its_cells_text_on_the_right() {
    let mut d = document(1);
    nested(&mut d).props.bidi_visual = true;
    let inset = inset(&d);
    assert!((inset - (100.0 + MARGIN)).abs() < 0.01, "inner text {inset}pt in");
}

#[test]
fn a_table_at_the_top_of_a_header_still_moves_out_by_its_margin() {
    let mut d = document(0);
    let inner = vec![para_block(Paragraph::with_text("Inner", Default::default()))];
    let mut t = table(200.0, MARGIN, inner);
    // An older-mode table moves out only with an explicit indent (#3407).
    t.props.indent = Some(0.0);
    let header = vec![Arc::new(Block::Table(t)), para_block(Paragraph::with_text("After", Default::default()))];
    let id = d.add_part(PartKind::Header, header);
    d.last_section.headers.default = Some(id);
    assert!(inset_in(&d, StoryRef::Part(id)).abs() < 0.01);
}

/// Where the leftmost vertical line sits right of the body text: in [`document`]`(1)` the outer
/// table has no margin and no lines, so that is the nested table's left line from its cell's text.
fn line_in(d: &Document) -> f32 {
    let l = layout(d, &mut LayoutCache::new(), &LayoutOptions::default());
    let items = || l.pages.iter().flat_map(|p| &p.items);
    let body = items().find_map(|it| match it {
        Placed::Lines { path, x, .. } if path.0.len() == 1 => Some(*x),
        _ => None,
    });
    let line = items()
        .filter_map(|it| match it {
            Placed::Rule { x0, x1, .. } if (x0 - x1).abs() < 0.01 => Some(*x0),
            _ => None,
        })
        .reduce(f32::min);
    line.unwrap() - body.unwrap()
}

/// [`document`]`(1)` in `mode`, its nested table with a 1.5pt left line.
fn lined(mode: u32) -> Document {
    let mut d = document(1);
    d.settings.compat_mode = Some(mode);
    nested(&mut d).props.borders = Some(Borders { left: Some(Border::single(1.5)), ..Default::default() });
    d
}

/// Word for Windows, Nov 2026 (mode 14, then mode 15): cell text at 72.02pt, the nested
/// table's 1.5pt left line at 72.75pt; text at 76.58pt, line at 77.31pt.
#[test]
fn a_nested_tables_left_line_sits_half_its_width_in_from_its_cells_text() {
    for mode in [12, 14, 15] {
        let line = line_in(&lined(mode));
        assert!((line - 0.75).abs() < 0.01, "mode {mode}: line {line}pt in");
    }
}

/// Word for Windows, Nov 2026 (mode 14): `w:tblInd` 240 puts the line at 84.75pt, 12.75pt in.
#[test]
fn a_nested_tables_indent_adds_to_its_left_lines_half_width() {
    let mut d = lined(14);
    nested(&mut d).props.indent = Some(12.0);
    let line = line_in(&d);
    assert!((line - 12.75).abs() < 0.01, "line {line}pt in");
}

/// Word for Windows, Nov 2026 (mode 14): the nested table's own margins (10pt) or its first
/// cell's own left margin (15pt) leave its line at 72.75pt.
#[test]
fn a_nested_tables_own_margins_leave_its_edge() {
    let mut d = lined(14);
    let t = nested(&mut d);
    t.props.cell_margins = Some([0.0, 10.0, 0.0, 10.0]);
    t.rows[0].cells[0].props.margins = Some([0.0, 15.0, 0.0, 15.0]);
    let line = line_in(&d);
    assert!((line - 0.75).abs() < 0.01, "line {line}pt in");
}
