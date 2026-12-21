//! Document grid (`w:docGrid`): line pitch and character pitch (#391). Assertions are relations
//! to the pitch, never font metrics (fonts differ between machines; CJK glyphs may be missing).

#[allow(unused_imports)]
use crate::*;
use wordcraft_doc::Pos;
use wordcraft_doc::props::LineSpacing;
use wordcraft_doc::section::{DocGrid, DocGridType};

fn lay(doc: &Document) -> DocLayout {
    layout(doc, &mut LayoutCache::new(), &LayoutOptions::default())
}

fn with_grid(text: &str, kind: DocGridType, char_space: i32) -> Document {
    let mut d = Document::from_text(text);
    for b in d.body.iter_mut() {
        if let Block::Para(p) = std::sync::Arc::make_mut(b) {
            p.props.space_before = Some(0.0);
            p.props.space_after = Some(0.0);
            p.props.line_spacing = Some(LineSpacing::Multiple(1.0));
        }
    }
    d.last_section.doc_grid = Some(DocGrid { kind, line_pitch: 18.0, char_space });
    d
}

/// (first-page lines, every line height) of a layout.
fn lines(l: &DocLayout) -> (usize, Vec<f32>) {
    let mut first = 0;
    let mut hs = Vec::new();
    for (pi, p) in l.pages.iter().enumerate() {
        for it in &p.items {
            if let Placed::Lines { para, l0, l1, .. } = it {
                if pi == 0 {
                    first += l1 - l0;
                }
                hs.extend(para.lines[*l0..*l1].iter().map(|line| line.height));
            }
        }
    }
    (first, hs)
}

#[test]
fn line_grid_snaps_line_heights_and_fixes_lines_per_page() {
    crate::test_fonts();
    let text = vec!["Grid line"; 80].join("\n");
    let d = with_grid(&text, DocGridType::Lines, 0);
    let (first, hs) = lines(&lay(&d));
    for h in &hs {
        let cells = h / 18.0;
        assert!((cells - cells.round()).abs() < 1e-3 && cells >= 1.0, "line height {h} is not a multiple of the pitch");
    }
    // Text at the default size fits one pitch: 648 pt of text height holds 36 lines.
    let h = hs[0];
    assert_eq!(first, (648.0 / h + 1e-3).floor() as usize, "heights {h}");
    // Turning the paragraphs' snapToGrid off leaves their natural line heights.
    let mut off = d.clone();
    for b in off.body.iter_mut() {
        if let Block::Para(p) = std::sync::Arc::make_mut(b) {
            p.props.snap_to_grid = Some(false);
        }
    }
    let plain = with_grid(&text, DocGridType::Default, 0);
    assert_eq!(lines(&lay(&off)).1[0], lines(&lay(&plain)).1[0]);
}

/// Spacing in lines (`w:beforeLines`/`w:afterLines`): a line is 12 pt, whatever the font size,
/// unless the section has a line grid, whose pitch it then is (measured in Word: 100 hundredths
/// before with no grid or a `linePitch` but no grid type is 12 pt; with `type="lines"` and
/// `linePitch="360"` it is 18 pt, as with `linesAndChars` or `snapToChars`, and in a paragraph
/// that doesn't snap to the grid too). Non-zero lines win over the points.
#[test]
fn spacing_in_lines_is_twelve_points_or_the_line_pitch() {
    let gap = |kind: DocGridType, lines: Option<f32>| {
        let mut d = with_grid("A\nB", kind, 0);
        if let Some(Block::Para(p)) = d.body.get_mut(1).map(std::sync::Arc::make_mut) {
            p.props.space_before = Some(5.0);
            p.props.space_before_lines = lines;
        }
        let l = lay(&d);
        let y = |block: usize| {
            l.pages[0]
                .items
                .iter()
                .find_map(|it| match it {
                    Placed::Lines { path, y, .. } if *path == Path::top(block) => Some(*y),
                    _ => None,
                })
                .unwrap()
        };
        y(1) - y(0)
    };
    let kinds = [(DocGridType::Default, 12.0), (DocGridType::Lines, 18.0), (DocGridType::LinesAndChars, 18.0), (DocGridType::SnapToChars, 18.0)];
    for (kind, line) in kinds {
        let points = gap(kind, None);
        let one = gap(kind, Some(1.0)) - points + 5.0;
        assert!((one - line).abs() < 0.01, "{kind:?}: one line of space before is {one}, not {line}");
        let half = gap(kind, Some(0.5)) - points + 5.0;
        assert!((half - line / 2.0).abs() < 0.01, "{kind:?}: half a line is {half}");
        assert!((gap(kind, Some(0.0)) - points).abs() < 0.01, "{kind:?}: zero lines leave the points");
    }
}

#[test]
fn character_grid_places_east_asian_text_on_the_pitch() {
    crate::test_fonts();
    let text = "日本語の文書abc";
    // The default font size plus 2.5 pt: a pitch unlike any font's advance.
    let lines = wordcraft_doc::SectionProps { doc_grid: Some(DocGrid { kind: DocGridType::Lines, ..Default::default() }), ..Default::default() };
    let size = para::Grid::of(&Document::from_text(""), &lines).font_size;
    let cs = DocGrid::char_space_for(size + 2.5, size);
    let d = with_grid(text, DocGridType::LinesAndChars, cs);
    let pitch = d.last_section.grid_char_pitch(size).unwrap();
    assert!((pitch - (size + 2.5)).abs() < 0.01);
    let l = lay(&d);
    let plain = lay(&with_grid(text, DocGridType::Lines, cs));
    let first =
        |l: &DocLayout| l.pages[0].items.iter().find_map(|it| if let Placed::Lines { para, .. } = it { Some(para.clone()) } else { None }).unwrap();
    let (g, p) = (first(&l), first(&plain));
    let line = &g.lines[0];
    let latin = text.find('a').unwrap();
    let last_asian = text[..latin].char_indices().last().unwrap().0;
    for (k, c) in g.clusters.iter().enumerate() {
        let x = line.xs[k] - line.xs[0];
        if c.start < latin {
            // Ideographs and kana sit on the pitch, one cell each; the last one before the Latin
            // text keeps the automatic space after it, as on a line grid (#6584).
            assert!((x - pitch * k as f32).abs() < 0.01, "cluster {k} at {x}, pitch {pitch}");
            let auto_space = if c.start == last_asian { size / 4.0 } else { 0.0 };
            assert!((c.adv - pitch - auto_space).abs() < 0.01, "cluster {k} advances {}", c.adv);
        } else {
            // Latin text keeps its own advances.
            assert!((c.adv - p.clusters[k].adv).abs() < 0.01, "latin cluster {k}");
        }
    }
}

#[test]
fn an_exact_character_grid_line_fits_all_its_cells_with_kerning() {
    crate::test_fonts();
    let text = "AVAVAVAVAVAVAVAVAVAV";
    let mut grid = with_grid(text, DocGridType::SnapToChars, 0);
    let styles = std::sync::Arc::make_mut(&mut grid.styles);
    styles.default_chr.font = Some("Inter".into());
    styles.default_chr.kern = Some(1.0);

    let set_width = |doc: &mut Document, width: f32| {
        let indent = doc.last_section.text_width() - width;
        doc.format_paragraphs(&Pos::body(0, 0), &Pos::body(0, 0), &|p| p.indent_right = Some(indent)).unwrap();
    };

    // In proportional text the fifth letter still needs its unkerned width at a line break.
    let mut plain = grid.clone();
    plain.last_section.doc_grid = None;
    let wide = lay(&plain);
    let para = wide.pages[0].items.iter().find_map(|it| if let Placed::Lines { para, .. } = it { Some(para) } else { None }).unwrap();
    let paired: f32 = para.clusters[..5].iter().map(|c| c.adv).sum();
    let kern = para.clusters[4].kern;
    assert!(kern < -0.02, "the test font must kern the pair across the break");
    set_width(&mut plain, paired - kern / 2.0);
    assert_eq!(super::body_lines(&lay(&plain), text)[0], "AVAV");

    let size = para::Grid::of(&grid, &grid.last_section).font_size;
    grid.last_section.doc_grid.as_mut().unwrap().char_space = DocGrid::char_space_for(20.0, size);
    let pitch = grid.last_section.grid_char_pitch(size).unwrap();
    set_width(&mut grid, 5.0 * pitch);
    for kern in [0.0, 1.0] {
        std::sync::Arc::make_mut(&mut grid.styles).default_chr.kern = Some(kern);
        let got = super::body_lines(&lay(&grid), text);
        assert_eq!(got[0], "AVAVA", "kerning threshold {kern}: {got:?}");
    }
}

/// An exactly spaced paragraph on a document grid that ends in a line break: the empty line after
/// the break puts its baseline 0.8 of its height down, as the line before it does.
#[test]
fn an_exact_empty_last_line_on_a_grid_keeps_the_exact_baseline() {
    let mut d = with_grid("Hxg", DocGridType::Lines, 0);
    if let Some(Block::Para(p)) = d.body.get_mut(0).map(std::sync::Arc::make_mut) {
        p.props.line_spacing = Some(LineSpacing::Exactly(30.0));
        let at = p.len();
        p.insert_text(at, &wordcraft_doc::para::LINE_BREAK.to_string(), &Default::default()).unwrap();
    }
    let l = lay(&d);
    let Some(Placed::Lines { para, .. }) = l.pages[0].items.iter().find(|i| matches!(i, Placed::Lines { .. })) else { panic!() };
    let offsets: Vec<f32> = para.lines.iter().map(|l| l.baseline - l.top).collect();
    assert_eq!(offsets.len(), 2, "{offsets:?}");
    assert!(offsets.iter().all(|o| (o - 24.0).abs() < 0.01), "{offsets:?}");
}

#[test]
fn a_joined_paragraph_s_spacing_in_lines_is_as_the_same_spacing_in_points() {
    // A paragraph going on from one with a hidden mark (#3986) starts on that one's line with no
    // space before, spacing in lines included, and its space after in lines is the grid's line,
    // as in points: every paragraph lands where it does with the spacing given in points.
    let tops = |in_lines: bool| {
        let mut d = with_grid("Alpha\nBeta\nGamma", DocGridType::Lines, 0);
        d.last_section.doc_grid = Some(DocGrid { kind: DocGridType::Lines, line_pitch: 10.0, char_space: 0 });
        d.para_mut(wordcraft_doc::StoryRef::Body, &Path::top(0)).unwrap().mark.hidden = Some(true);
        let beta = d.para_mut(wordcraft_doc::StoryRef::Body, &Path::top(1)).unwrap();
        if in_lines {
            beta.props.space_before_lines = Some(1.0);
            beta.props.space_after_lines = Some(1.0);
        } else {
            beta.props.space_after = Some(10.0);
        }
        let l = lay(&d);
        let tops: Vec<(Path, f32)> = l.pages[0]
            .items
            .iter()
            .filter_map(|it| match it {
                Placed::Lines { path, y, .. } => Some((path.clone(), *y)),
                _ => None,
            })
            .collect();
        tops
    };
    let (points, lines) = (tops(false), tops(true));
    assert_eq!(points.len(), lines.len(), "{points:?} / {lines:?}");
    for ((path, p), (_, l)) in points.iter().zip(&lines) {
        assert!((p - l).abs() < 0.01, "{path:?} is at {l} with spacing in lines, {p} in points");
    }
}
