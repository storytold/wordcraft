//! Text drawn on the grid Word prints on (`DisplayOptions::print_grid`).

use wordcraft_doc::props::{Align, Border, LineSpacing};
use wordcraft_doc::{CharProps, Document, Paragraph, para_block};

use crate::display::{DisplayOptions, Draw, page_display};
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
    assert_eq!(plain.len(), printed.len());
    for (a, b) in plain.iter().flatten().zip(printed.iter().flatten()) {
        assert!(on_grid(b.1) && on_grid(b.2), "{b:?}");
        assert!((a.1 - b.1).abs() < 1.0 && (a.2 - b.2).abs() < 0.5, "{a:?} drawn at {b:?}");
    }
}

/// Each glyph advances by its own rounded width, so equal letters stand equally far apart until
/// the rounding has added up, and a long run still ends where the layout has it.
#[test]
fn rounded_advances_do_not_add_up() {
    let mut d = Document::new();
    d.body = vec![para_block(Paragraph::with_text(&"n".repeat(60), CharProps { size: Some(11.0), ..Default::default() }))];
    let [plain, printed] = runs(&d);
    let steps: Vec<f32> = printed[0].windows(2).map(|w| w[1].1 - w[0].1).collect();
    assert!(steps.iter().filter(|s| (**s - steps[0]).abs() < 0.01).count() * 2 > steps.len(), "{steps:?}");
    let (a, b) = (plain[0].last().unwrap(), printed[0].last().unwrap());
    assert!((a.1 - b.1).abs() < 1.0, "{a:?} drawn at {b:?}");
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
