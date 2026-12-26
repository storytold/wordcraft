//! Text drawn on the grid Word prints on (`DisplayOptions::print_grid`).

use std::sync::Arc;

use wordcraft_doc::props::{Align, Border, Borders, LineSpacing};
use wordcraft_doc::{Block, CharProps, Document, Paragraph, Table, para_block};

use crate::display::{DisplayOptions, Draw, ItemDisplay, page_display};
use crate::{LayoutCache, LayoutOptions, layout};

/// The glyphs of each run on the first page, off and on the grid.
fn runs(d: &Document) -> [Vec<Vec<(u32, f32, f32)>>; 2] {
    crate::test_fonts();
    let l = layout(d, &mut LayoutCache::new(), &LayoutOptions::default());
    [false, true].map(|print_grid| {
        let draws = page_display(d, &l.pages[0], &DisplayOptions { print_grid, ..Default::default() });
        draws.into_iter().filter_map(|d| if let Draw::Glyphs { glyphs, .. } = d { Some(glyphs) } else { None }).collect()
    })
}

fn on_grid(v: f32) -> bool {
    (v * 4.0 - (v * 4.0).round()).abs() < 0.01
}

/// Word's PDFs have every baseline and glyph on whole quarter points, whatever the alignment, size
/// and line spacing; none strays from its place in the layout by more than a rounding or two.
#[test]
fn printed_text_sits_on_quarter_points() {
    let mut d = Document::new();
    d.body.clear();
    for (align, size, spacing) in [
        (Align::Left, 11.0, LineSpacing::Multiple(1.0)),
        (Align::Center, 13.0, LineSpacing::Multiple(1.15)),
        (Align::Right, 9.5, LineSpacing::AtLeast(17.3)),
        (Align::Justify, 12.0, LineSpacing::Exactly(15.1)),
    ] {
        let text = "A line long enough to wrap at least once at every one of these sizes, whichever way it is set. ".repeat(3);
        let mut p = Paragraph::with_text(&text, CharProps { size: Some(size), ..Default::default() });
        p.props.align = Some(align);
        p.props.line_spacing = Some(spacing);
        d.body.push(para_block(p));
    }
    let [plain, printed] = runs(&d);
    assert!(plain.iter().flatten().any(|g| !on_grid(g.2)), "the layout itself is off the grid");
    assert!(plain.iter().map(Vec::len).eq(printed.iter().map(Vec::len)), "every run keeps its glyphs");
    for (a, b) in plain.iter().flatten().zip(printed.iter().flatten()) {
        assert!(on_grid(b.1) && on_grid(b.2), "{b:?}");
        assert!((a.1 - b.1).abs() < 1.0 && (a.2 - b.2).abs() < 0.5, "{a:?} drawn at {b:?}");
    }
}

/// Each glyph advances by its own rounded width, so equal letters stand equally far apart until
/// the rounding has added up; then one goes back to its place, so none is ever far from it.
#[test]
fn rounded_advances_do_not_add_up() {
    let mut d = Document::new();
    d.body = vec![para_block(Paragraph::with_text(&"n".repeat(60), CharProps { size: Some(12.0), ..Default::default() }))];
    let [plain, printed] = runs(&d);
    let steps: Vec<f32> = printed[0].windows(2).map(|w| w[1].1 - w[0].1).collect();
    assert!(steps.iter().filter(|s| (**s - steps[0]).abs() < 0.01).count() * 2 > steps.len(), "{steps:?}");
    // The rounding would add up to much more than this over the run.
    let added = plain[0][1].1 - plain[0][0].1 - steps[0];
    assert!(added.abs() * steps.len() as f32 > 2.0, "{added} a glyph");
    for (a, b) in plain[0].iter().zip(&printed[0]) {
        assert!((a.1 - b.1).abs() <= 0.51, "{a:?} drawn at {b:?}");
    }
}

/// Nor does the rounding of each run's width add up over a line of many runs: one that would start
/// too far from its place goes back to it.
#[test]
fn rounded_runs_do_not_add_up() {
    let mut p = Paragraph::with_text("", Default::default());
    for i in 0..40 {
        let color = Some(wordcraft_doc::TextColor::Rgb(wordcraft_doc::Rgb(i, 0, 0)));
        p.insert_text(p.len(), "n", &CharProps { size: Some(12.0), color, ..Default::default() }).unwrap();
    }
    let mut d = Document::new();
    d.body = vec![para_block(p)];
    let [plain, printed] = runs(&d);
    assert_eq!((plain.len(), printed.len()), (40, 40));
    let added = plain[1][0].1 - plain[0][0].1 - (printed[1][0].1 - printed[0][0].1);
    assert!(added.abs() * 40.0 > 2.0, "{added} a run");
    for (a, b) in plain.iter().flatten().zip(printed.iter().flatten()) {
        assert!(on_grid(b.1) && (a.1 - b.1).abs() <= 0.51, "{a:?} drawn at {b:?}");
    }
}

/// A Words underline runs from where each word's first letter is drawn to where the space after it
/// is, as in Word's PDFs, also in the middle of a run.
#[test]
fn a_words_underline_goes_from_letter_to_letter() {
    crate::test_fonts();
    let look = CharProps { size: Some(12.0), underline: Some(wordcraft_doc::props::Underline::Words), ..Default::default() };
    let mut d = Document::new();
    d.body = vec![para_block(Paragraph::with_text(&"nnn ".repeat(15), look))];
    let l = layout(&d, &mut LayoutCache::new(), &LayoutOptions::default());
    let draws = page_display(&d, &l.pages[0], &DisplayOptions { print_grid: true, ..Default::default() });
    let glyphs = draws.iter().find_map(|d| if let Draw::Glyphs { glyphs, .. } = d { Some(glyphs) } else { None }).unwrap();
    let lines: Vec<_> = draws.iter().filter_map(|d| if let Draw::Line { x0, x1, .. } = d { Some((*x0, *x1)) } else { None }).collect();
    assert_eq!(lines.len(), 15);
    for (word, (x0, x1)) in glyphs.chunks(4).zip(lines) {
        assert!((word[0].1 - x0).abs() < 0.01 && (word[3].1 - x1).abs() < 0.01, "{word:?} underlined from {x0} to {x1}");
    }
}

/// The dots of a tab leader stand equally far apart along its whole length, as in Word's PDFs:
/// their distance is rounded once, unlike that of dots typed as text, and never made up for.
#[test]
fn a_leaders_dots_are_evenly_spaced() {
    use wordcraft_doc::props::{TabAlign, TabLeader, TabStop};
    let mut d = Document::new();
    d.body = [9.0, 10.3, 11.0, 13.0]
        .into_iter()
        .map(|size| {
            let mut p = Paragraph::with_text("Chapter\t12", CharProps { size: Some(size), ..Default::default() });
            p.props.tabs = Some(vec![TabStop { pos: 400.0, align: TabAlign::Right, leader: TabLeader::Dot }]);
            para_block(p)
        })
        .collect();
    let [plain, printed] = runs(&d);
    let leaders: Vec<_> = plain.iter().zip(&printed).filter(|(a, _)| a.len() > 50).collect();
    assert_eq!(leaders.len(), 4);
    let mut moved = 0;
    for (a, b) in leaders {
        let step = b[1].1 - b[0].1;
        assert!(on_grid(b[0].1) && on_grid(b[0].2) && on_grid(step), "{b:?}");
        assert!(b.windows(2).all(|w| (w[1].1 - w[0].1 - step).abs() < 0.01), "{b:?}");
        moved += usize::from((a[1].1 - a[0].1 - step).abs() > 0.01);
    }
    assert!(moved > 1, "the layout's own pitch is off the grid");
}

/// An emphasis mark, and the circle around an enclosed character, move as their letter does, not as
/// an accent on it or a letter of the reading above it.
#[test]
fn marks_on_letters_move_with_them() {
    use wordcraft_doc::eq::{EncloseShape, EncloseStyle, Enclosure};
    use wordcraft_doc::graphic::PathSeg;
    use wordcraft_doc::props::EmphasisMark;
    crate::test_fonts();
    let own = wordcraft_fonts::word::resolve("Inter", false, false).face;
    let (dot, comma, none) = (EmphasisMark::Dot, EmphasisMark::Comma, EmphasisMark::None);
    for (case, mark, base) in
        [("dots", dot, "n"), ("commas", comma, "n"), ("accents", dot, "n\u{308}"), ("readings", dot, "n"), ("enclosed", none, "A")]
    {
        let look = CharProps { size: Some(12.0), emphasis: Some(mark), font: Some("Inter".into()), ..Default::default() };
        let mut p = Paragraph::with_text(&base.repeat(40), look.clone());
        if case == "readings" {
            p = Paragraph::with_text("", look.clone());
            for _ in 0..20 {
                let reading = wordcraft_doc::para::InlineObject::Ruby {
                    base: base.into(),
                    ruby: "wide".into(),
                    align: wordcraft_doc::para::RubyAlign::Left,
                    size: 6.0,
                    raise: 12.0,
                    base_size: 12.0,
                    lang: String::new(),
                    props: Default::default(),
                };
                p.insert_object(p.len(), reading, &look).unwrap();
            }
        }
        if case == "enclosed" {
            p = Paragraph::with_text("Enclosed: ", look.clone());
            for _ in 0..20 {
                let e = Enclosure { shape: EncloseShape::Circle, style: EncloseStyle::Shrink, text: "A".into() };
                let field = wordcraft_doc::para::InlineObject::Field {
                    instr: e.instr(),
                    result: "A".into(),
                    locked: false,
                    dirty: false,
                    code: false,
                    form: String::new(),
                };
                p.insert_object(p.len(), field, &look).unwrap();
            }
        }
        p.props.line_spacing = Some(LineSpacing::Exactly(20.7));
        p.props.space_before = Some(3.2);
        let mut d = Document::new();
        d.body = vec![para_block(p)];
        let l = layout(&d, &mut LayoutCache::new(), &LayoutOptions::default());
        let [plain, printed] = [false, true].map(|print_grid| page_display(&d, &l.pages[0], &DisplayOptions { print_grid, ..Default::default() }));
        let (mut letters, mut marks) = (Vec::new(), Vec::new());
        for pair in plain.iter().zip(&printed) {
            match pair {
                (Draw::Glyphs { glyphs: a, .. }, Draw::Glyphs { glyphs: b, .. }) => {
                    let letter = own.glyph_for(base.chars().find(char::is_ascii).unwrap());
                    letters.extend(a.iter().zip(b).filter(|(a, _)| a.0 == letter).map(|(a, b)| (a.1, b.1 - a.1, b.2 - a.2)));
                }
                (Draw::Shape { rect: a, .. }, Draw::Shape { rect: b, .. }) => marks.push((a.x + a.w / 2.0, b.x - a.x, b.y - a.y)),
                (Draw::Path { segs: a, .. }, Draw::Path { segs: b, .. }) => {
                    let start = |segs: &[PathSeg]| match segs[0] {
                        PathSeg::Move(x, y) => (x, y),
                        _ => panic!("{segs:?}"),
                    };
                    let ((x, y), (to, down)) = (start(a), start(b));
                    marks.push((x, to - x, down - y));
                }
                _ => panic!("{pair:?}"),
            }
        }
        letters.sort_by(|a, b| a.0.total_cmp(&b.0));
        assert!(marks.len() >= 20 && letters.iter().any(|(_, x, _)| x.abs() > 0.1), "{case}: {} marks, {letters:?}", marks.len());
        for (at, x, y) in marks {
            let letter = letters.iter().rfind(|l| l.0 <= at).unwrap();
            assert!((x - letter.1).abs() < 0.01 && (y - letter.2).abs() <= 0.13, "{case}: mark at {at} moved by {x}, {y}; its letter {letter:?}");
        }
    }
}

/// What is drawn around and between the letters moves with its own line's text, however far that is
/// from the baseline: character borders, fraction bars, raised letters and outlined ones.
#[test]
fn a_lines_draws_move_together() {
    use kurbo::Shape as _;
    crate::test_fonts();
    let look = |position, border, outline| CharProps {
        size: Some(11.0),
        highlight: Some(wordcraft_doc::props::Highlight::Yellow),
        position,
        border,
        outline,
        ..Default::default()
    };
    let mut p = Paragraph::with_text("", Default::default());
    for _ in 0..12 {
        p.insert_text(p.len(), "Plain text, ", &look(None, None, None)).unwrap();
        p.insert_text(p.len(), "raised, ", &look(Some(9.0), None, None)).unwrap();
        p.insert_text(p.len(), "boxed, ", &look(None, Some(Border::single(0.5)), None)).unwrap();
        p.insert_text(p.len(), "outlined. ", &look(None, None, Some(true))).unwrap();
        let math = wordcraft_doc::math::Math { nodes: wordcraft_doc::math::parse_linear("a/b"), ..Default::default() };
        let fraction = wordcraft_doc::para::InlineObject::Equation { linear: "a/b".into(), display: false, math };
        p.insert_object(p.len(), fraction, &look(None, None, None)).unwrap();
    }
    p.props.line_spacing = Some(LineSpacing::Multiple(1.07));
    let mut d = Document::new();
    d.body = vec![para_block(p)];
    let l = layout(&d, &mut LayoutCache::new(), &LayoutOptions::default());
    let [plain, printed] = [false, true].map(|print_grid| page_display(&d, &l.pages[0], &DisplayOptions { print_grid, ..Default::default() }));
    assert_eq!(plain.len(), printed.len());
    // The top of each draw, off the grid and on it, by line: the highlight comes first in each.
    let mut lines: Vec<Vec<(f32, f32)>> = Vec::new();
    let (mut bars, mut sides, mut outlines) = (0, 0, 0);
    let mut highlights = Vec::new();
    // Where the runs and the sides of the boxes around them stand, off the grid and on it.
    let (mut starts, mut beside): (Vec<Vec<(f32, f32)>>, Vec<_>) = Default::default();
    for pair in plain.iter().zip(&printed) {
        let tops = match pair {
            (Draw::Fill { text_bg: true, .. }, Draw::Fill { rect, .. }) => {
                highlights.push(*rect);
                lines.push(Vec::new());
                starts.push(Vec::new());
                continue;
            }
            (Draw::Fill { rect: a, .. }, Draw::Fill { rect: b, .. }) => {
                bars += 1;
                (a.y, b.y)
            }
            (Draw::Line { x0, x1, y0: a, .. }, Draw::Line { x0: x, y0: b, .. }) if x0 == x1 => {
                sides += 1;
                beside.push((starts.len() - 1, *x0, *x));
                (*a, *b)
            }
            (Draw::Line { y0: a, width: v, .. }, Draw::Line { y0: b, width: w, .. }) => (a - v / 2.0, b - w / 2.0),
            (Draw::Art { path: a, .. }, Draw::Art { path: b, .. }) => {
                outlines += 1;
                // Only how far it moves counts.
                (0.0, (b.bounding_box().y0 - a.bounding_box().y0) as f32)
            }
            (Draw::Glyphs { glyphs: a, .. }, Draw::Glyphs { glyphs: b, .. }) => {
                starts.last_mut().unwrap().push((a[0].1, b[0].1));
                (a[0].2, b[0].2)
            }
            _ => panic!("{pair:?}"),
        };
        lines.last_mut().unwrap().push(tops);
    }
    assert!(lines.len() > 3 && bars > 6 && sides > 6 && outlines > 6, "{} lines, {bars} bars, {sides} sides, {outlines} outlines", lines.len());
    let mut most = 0.0f32;
    for line in &lines {
        let moved = || line.iter().map(|(a, b)| b - a);
        let (up, down) = (moved().fold(f32::MAX, f32::min), moved().fold(f32::MIN, f32::max));
        // Each keeps its distance from the baseline to the nearest step.
        assert!(down - up <= 0.26, "{line:?}");
        most = most.max(down).max(-up);
    }
    assert!(most > 0.26, "no line moved far enough to tell");
    assert!(highlights.iter().all(|r| on_grid(r.y) && on_grid(r.h)), "{highlights:?}");
    // A box's sides stand where a run starts, and move with it to the nearest step.
    let (mut met, mut most) = (0, 0.0f32);
    for (line, a, b) in beside {
        let Some((from, to)) = starts[line].iter().find(|(from, _)| (from - a).abs() < 0.05) else { continue };
        assert!(((b - a) - (to - from)).abs() <= 0.13, "side at {a} drawn at {b}, run at {from} drawn at {to}");
        met += 1;
        most = most.max((to - from).abs());
    }
    // Rounding alone moves a run by an eighth at most.
    assert!(met > 6 && most > 0.13, "{met} sides, moved by {most} at most");
}

/// The X of a ticked check box runs from corner to corner of its frame.
#[test]
fn a_check_boxs_x_stays_in_its_frame() {
    crate::test_fonts();
    let mut p = Paragraph::with_text("Ticked ", CharProps { size: Some(11.3), ..Default::default() });
    let form = r#"<w:ffData><w:name w:val="Box"/><w:enabled/><w:checkBox><w:sizeAuto/><w:default w:val="1"/></w:checkBox></w:ffData>"#;
    let field = wordcraft_doc::para::InlineObject::Field {
        instr: " FORMCHECKBOX ".into(),
        result: String::new(),
        locked: false,
        dirty: false,
        code: false,
        form: form.into(),
    };
    p.insert_object(p.len(), field, &CharProps::default()).unwrap();
    let mut d = Document::new();
    d.body = vec![para_block(p)];
    let l = layout(&d, &mut LayoutCache::new(), &LayoutOptions::default());
    let draws = page_display(&d, &l.pages[0], &DisplayOptions { print_grid: true, ..Default::default() });
    let frame = draws.iter().find_map(|d| if let Draw::Shape { rect, .. } = d { Some(*rect) } else { None }).unwrap();
    let strokes: Vec<_> =
        draws.iter().filter_map(|d| if let Draw::Line { x0, y0, x1, y1, .. } = d { Some((*x0, *y0, *x1, *y1)) } else { None }).collect();
    let (l, t, r, b) = (frame.x, frame.y, frame.right(), frame.bottom());
    assert_eq!(strokes, [(l, t, r, b), (r, t, l, b)]);
}

/// Each border drawn on the first page as (its edge, and where the line drawn for it starts and
/// ends from there): the vertical ones, then the horizontal ones.
fn printed_borders(d: &Document) -> [Vec<(f32, f32, f32)>; 2] {
    crate::test_fonts();
    let l = layout(d, &mut LayoutCache::new(), &LayoutOptions::default());
    let (page, shown) = (&l.pages[0], ItemDisplay::new(d, &l.pages[0]));
    let rules =
        page.items.iter().filter_map(|it| if let crate::Placed::Rule { x0, y0, y1, .. } = it { Some((it, *x0, *y0, y0 == y1)) } else { None });
    let mut out: [Vec<(f32, f32, f32)>; 2] = Default::default();
    for (it, x, y, across) in rules {
        let draws = shown.draws(it, &DisplayOptions { print_grid: true, ..Default::default() });
        let [Draw::Line { x0, y0, width, .. }] = draws.as_slice() else { panic!("{draws:?}") };
        let (edge, at) = if across { (y, *y0) } else { (x, *x0) };
        assert!(on_grid(*width) && on_grid(at - width / 2.0), "{draws:?}");
        out[usize::from(across)].push((edge, at - width / 2.0 - edge, at + width / 2.0 - edge));
    }
    out
}

/// A `rows` by `cols` table with every border 2.1 pt wide.
fn ruled(rows: usize, cols: usize) -> Table {
    let line = Some(Border::single(2.1));
    let mut table = Table::new(rows, cols, 300.0);
    table.props.borders = Some(Borders { top: line, bottom: line, left: line, right: line, between: line, inside_v: line });
    table
}

/// Word centres a paragraph's border and a table's vertical ones on the edge they mark; a table
/// row's horizontal border starts at the edge, but the one closing the table ends there: the last
/// row is taller by it. A last row of exact height isn't, so its border starts at the edge too.
/// All of them are whole steps wide.
#[test]
fn row_borders_start_at_the_edge_and_others_straddle_it() {
    let near = |v: f32| v.abs() <= 0.26;
    let straddles = |(_, start, end): &(f32, f32, f32)| *start < -0.5 && *end > 0.5;
    for exact in [false, true] {
        let mut boxed = Paragraph::with_text("Boxed", CharProps::default());
        boxed.props.borders = Some(Borders { bottom: Some(Border::single(2.1)), ..Default::default() });
        let mut table = ruled(2, 2);
        if exact {
            table.rows[1].props.height = Some(30.0);
            table.rows[1].props.height_rule = wordcraft_doc::props::HeightRule::Exact;
        }
        let mut d = Document::new();
        d.body = vec![para_block(boxed), Arc::new(Block::Table(table))];
        let [down, across] = printed_borders(&d);
        assert!(!down.is_empty() && down.iter().all(straddles), "{down:?}");
        let (paragraph, table) = across.split_first().unwrap();
        assert!(straddles(paragraph), "{across:?}");
        let end = table.iter().fold(0.0f32, |end, r| end.max(r.0));
        let (closing, rows): (Vec<&(f32, f32, f32)>, Vec<_>) = table.iter().partition(|r| r.0 > end - 0.01);
        assert!(!rows.is_empty() && rows.iter().all(|r| near(r.1)), "{rows:?}");
        assert!(!closing.is_empty() && closing.iter().all(|r| near(if exact { r.1 } else { r.2 })), "exact {exact}: {closing:?}");
    }
}

/// Where the borders of two tables meet, each is placed by its own row: the one closing a table
/// ends at the edge, and that of the next table's first row, or of the row around it, starts there.
#[test]
fn borders_that_meet_go_by_their_own_rows() {
    let near = |v: f32| v.abs() <= 0.26;
    let mut d = Document::new();
    d.body = vec![Arc::new(Block::Table(ruled(1, 1))), Arc::new(Block::Table(ruled(1, 1)))];
    let [_, across] = printed_borders(&d);
    let [_, closing, opening, _] = across.as_slice() else { panic!("{across:?}") };
    assert!((closing.0 - opening.0).abs() < 0.01 && near(closing.2) && near(opening.1), "{across:?}");

    let mut outer = ruled(2, 1);
    let cell = &mut outer.rows[0].cells[0];
    (cell.props.hide_mark, cell.props.margins) = (true, Some([0.0; 4]));
    cell.blocks = vec![Arc::new(Block::Table(ruled(1, 1))), para_block(Paragraph::default())];
    d.body = vec![Arc::new(Block::Table(outer))];
    let [_, across] = printed_borders(&d);
    // The nested table's borders come first.
    let [_, closing, _, around, ..] = across.as_slice() else { panic!("{across:?}") };
    assert!((closing.0 - around.0).abs() < 0.01 && near(closing.2) && near(around.1), "{across:?}");
}

/// A horizontal border ends at the outer edges of the vertical ones it meets, wherever those are
/// rounded to: Word's PDFs have the corner no wider than the vertical border.
#[test]
fn borders_close_at_the_corners() {
    crate::test_fonts();
    for width in [300.0, 300.1, 300.2, 300.35, 300.45] {
        let line = Some(Border::single(2.1));
        let mut table = Table::new(2, 2, width);
        table.props.borders = Some(Borders { top: line, bottom: line, left: line, right: line, between: line, inside_v: line });
        let mut d = Document::new();
        d.body = vec![Arc::new(Block::Table(table))];
        let l = layout(&d, &mut LayoutCache::new(), &LayoutOptions::default());
        let (page, shown) = (&l.pages[0], ItemDisplay::new(&d, &l.pages[0]));
        let (mut ends, mut edges) = (Vec::new(), Vec::new());
        for it in page.items.iter().filter(|it| matches!(it, crate::Placed::Rule { .. })) {
            let draws = shown.draws(it, &DisplayOptions { print_grid: true, ..Default::default() });
            let [Draw::Line { x0, x1, width, .. }] = draws.as_slice() else { panic!("{draws:?}") };
            if x0 == x1 { edges.extend([x0 - width / 2.0, x0 + width / 2.0]) } else { ends.extend([*x0, *x1]) }
        }
        assert!(!ends.is_empty() && ends.iter().all(|e| edges.contains(e)), "{width}: ends {ends:?}, edges {edges:?}");
    }
}
