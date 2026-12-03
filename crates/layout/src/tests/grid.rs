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

/// Multiple spacing on an 18 pt grid, against Word for Mac's line heights (grid probe, Roboto
/// Regular): 11 and 14 pt text is m pitches tall; 18 pt text, whose natural height (about 21 pt)
/// is over one pitch, is 36 pt up to 2× and 54 pt at 3×. Natural heights are passed in directly,
/// so the assertions hold whatever font the machine has.
#[test]
fn multiple_spacing_follows_word_on_an_18_point_grid() {
    let g = para::Grid { line: Some(18.0), ..Default::default() };
    for natural in [13.0, 16.5] {
        for (m, want) in [(1.0, 18.0), (1.5, 27.0), (2.0, 36.0), (3.0, 54.0)] {
            assert_eq!(g.multiple_height(natural, m), want, "natural {natural} at {m}x");
        }
    }
    for (m, want) in [(1.0, 36.0), (1.5, 36.0), (2.0, 36.0), (3.0, 54.0)] {
        assert_eq!(g.multiple_height(21.1, m), want, "18 pt text at {m}x");
    }
    // Below single spacing the multiple still scales the snapped height.
    assert_eq!(g.multiple_height(13.0, 0.5), 9.0);
    // Without a line grid the natural height is simply multiplied.
    assert_eq!(para::Grid::default().multiple_height(21.0, 1.5), 31.5);
}

/// Lays out a 3× grid-aligned line against a page-anchored top-and-bottom shape.
fn grid_multiple_line_with_float(font_size: f32, float_top: f32) -> (f32, f32, f32) {
    use wordcraft_doc::para::{Anchor, Float, InlineObject, ShapeKind, Wrap};
    use wordcraft_doc::{CharProps, Paragraph, Pos};
    let mut d = Document::new();
    d.last_section.doc_grid = Some(DocGrid { kind: DocGridType::Lines, line_pitch: 18.0, char_space: 0 });
    let ch = CharProps { font: Some("Source Sans 3".into()), size: Some(font_size), ..Default::default() };
    d.body = (1..=3)
        .map(|n| {
            let mut p = Paragraph::with_text(&format!("P{n}"), ch.clone());
            p.mark = ch.clone();
            p.props = wordcraft_doc::props::ParaProps {
                space_before: Some(0.0),
                space_after: Some(0.0),
                line_spacing: Some(LineSpacing::Multiple(3.0)),
                widow_control: Some(false),
                ..Default::default()
            };
            wordcraft_doc::para_block(p)
        })
        .collect();
    let shape = InlineObject::Shape {
        kind: ShapeKind::Rectangle,
        w: 468.0,
        h: 20.0,
        fill: None,
        stroke: None,
        stroke_width: 0.0,
        float: Float { wrap: Wrap::TopAndBottom, h_rel: Anchor::Page, v_rel: Anchor::Page, x: 72.0, y: 72.0 + float_top, ..Default::default() },
        story: None,
        effects: Default::default(),
        freeform: None,
        extra: Default::default(),
    };
    d.insert_object(&Pos::body(0, 0), shape, &Default::default()).unwrap();
    let l = lay(&d);
    l.pages[0]
        .items
        .iter()
        .find_map(|it| match it {
            Placed::Lines { path, y, para, story: StoryRef::Body, .. } if path.0.len() == 1 => {
                let line = para.lines.first()?;
                let style = para.styles.first()?;
                Some((*y, line.height, style.ascent + style.descent))
            }
            _ => None,
        })
        .expect("first paragraph's lines")
}

/// A 55 pt offset leaves the measured 54 pt line above the shape; the old `natural × 3` estimate
/// was over 63 pt and moved it below the shape unnecessarily.
#[test]
fn grid_multiple_spacing_estimates_the_line_the_float_check_meets() {
    let (y, height, _) = grid_multiple_line_with_float(18.0, 55.0);
    assert!((height - 54.0).abs() < 0.01, "a 3× line on an 18 pt grid is 3 pitches: {height}");
    assert!((y - 72.0).abs() < 0.01, "the line ends above the shape, so it stays at the top: {y}");
}

/// At 11 pt the old `natural × 3` estimate is below 45 pt, but the grid line measures 54 pt and
/// overlaps a shape starting at 45 pt. The line must move below the shape.
#[test]
fn grid_multiple_spacing_does_not_underestimate_float_overlap() {
    let (y, height, natural) = grid_multiple_line_with_float(11.0, 45.0);
    assert!(natural * 3.0 < 45.0, "fixture must exercise the underestimate case: {natural}");
    assert!((height - 54.0).abs() < 0.01, "a 3× line on an 18 pt grid is 3 pitches: {height}");
    assert!(y >= 137.0, "line must start below the shape at 137 pt: {y}");
}

#[test]
fn multiple_spacing_rechecks_tall_run_and_inline_content_against_floats() {
    use wordcraft_doc::para::{Anchor, Float, InlineObject, ShapeKind, Wrap};
    use wordcraft_doc::section::{DocGrid, DocGridType};
    use wordcraft_doc::{CharProps, Paragraph, Pos};

    crate::test_fonts();
    let mut d = Document::new();
    d.last_section.doc_grid = Some(DocGrid { kind: DocGridType::Lines, line_pitch: 18.0, char_space: 0 });
    let small = CharProps { font: Some("Source Sans 3".into()), size: Some(11.0), ..Default::default() };
    d.body = (1..=3)
        .map(|n| {
            let mut p = Paragraph::with_text(&format!("P{n}"), small.clone());
            p.format(0, 2, &|c| c.size = Some(50.0)).unwrap();
            p.mark = small.clone();
            if n == 1 {
                let image = InlineObject::Image {
                    media: "inline".into(),
                    w: 20.0,
                    h: 80.0,
                    alt: "inline image".into(),
                    float: Float { wrap: Wrap::Inline, ..Default::default() },
                    crop: [0.0; 4],
                    fx: Default::default(),
                    ole: None,
                };
                p.insert_object(2, image, &Default::default()).unwrap();
            }
            p.props = wordcraft_doc::props::ParaProps {
                space_before: Some(0.0),
                space_after: Some(0.0),
                line_spacing: Some(LineSpacing::Multiple(3.0)),
                widow_control: Some(false),
                ..Default::default()
            };
            wordcraft_doc::para_block(p)
        })
        .collect();
    let shape = InlineObject::Shape {
        kind: ShapeKind::Rectangle,
        w: 468.0,
        h: 20.0,
        fill: None,
        stroke: None,
        stroke_width: 0.0,
        float: Float { wrap: Wrap::TopAndBottom, h_rel: Anchor::Page, v_rel: Anchor::Page, x: 72.0, y: 145.0, ..Default::default() },
        story: None,
        effects: Default::default(),
        freeform: None,
        extra: Default::default(),
    };
    d.insert_object(&Pos::body(0, 0), shape, &Default::default()).unwrap();

    let l = lay(&d);
    let (y, height) = l.pages[0]
        .items
        .iter()
        .find_map(|it| match it {
            Placed::Lines { path, y, para, story: StoryRef::Body, .. } if path.0.len() == 1 => Some((*y, para.lines[0].height)),
            _ => None,
        })
        .unwrap();
    assert!(height > 72.0, "inline content must make the line taller than the run-based estimate: {height}");
    assert!(y >= 165.0, "the taller line must start below the shape at 165 pt: {y}");
}

#[test]
fn multiple_spacing_uses_the_current_run_for_its_first_row_placement() {
    use wordcraft_doc::para::{Anchor, Float, InlineObject, ShapeKind, Wrap};
    use wordcraft_doc::{CharProps, Paragraph, Pos};

    crate::test_fonts();
    let small = CharProps { font: Some("Source Sans 3".into()), size: Some(11.0), ..Default::default() };
    let mut p = Paragraph::with_text("Small\nTall", small.clone());
    p.format(6, 10, &|c| c.size = Some(50.0)).unwrap();
    p.mark = small;
    p.props = wordcraft_doc::props::ParaProps {
        space_before: Some(0.0),
        space_after: Some(0.0),
        line_spacing: Some(LineSpacing::Multiple(1.0)),
        widow_control: Some(false),
        ..Default::default()
    };
    let mut d = Document::new();
    d.body = vec![wordcraft_doc::para_block(p)];
    let shape = InlineObject::Shape {
        kind: ShapeKind::Rectangle,
        w: 468.0,
        h: 50.0,
        fill: None,
        stroke: None,
        stroke_width: 0.0,
        float: Float { wrap: Wrap::TopAndBottom, h_rel: Anchor::Page, v_rel: Anchor::Page, x: 72.0, y: 88.0, ..Default::default() },
        story: None,
        effects: Default::default(),
        freeform: None,
        extra: Default::default(),
    };
    d.insert_object(&Pos::body(0, 0), shape, &Default::default()).unwrap();

    let l = lay(&d);
    let lines = l.pages[0]
        .items
        .iter()
        .find_map(|it| match it {
            Placed::Lines { path, para, y, story: StoryRef::Body, .. } if path.0.len() == 1 => {
                Some(para.lines.iter().map(|line| y + line.top).collect::<Vec<_>>())
            }
            _ => None,
        })
        .unwrap();
    assert_eq!(lines.len(), 2);
    assert!((lines[0] - 72.0).abs() < 0.01, "the short first row ends before the float: {lines:?}");
    // The shape starts at 88 pt and is 50 pt tall.
    assert!(lines[1] >= 138.0 - 0.01, "the taller second row moves below the float's bottom: {lines:?}");
}

#[test]
fn a_taller_measured_line_rebreaks_in_a_square_float_span_at_the_same_top() {
    use wordcraft_doc::para::{Anchor, Float, InlineObject, ShapeKind, Wrap};
    use wordcraft_doc::{CharProps, Paragraph, Pos};

    crate::test_fonts();
    let small = CharProps { font: Some("Source Sans 3".into()), size: Some(11.0), ..Default::default() };
    let mut p = Paragraph::with_text("AB", small.clone());
    p.format(1, 2, &|c| c.size = Some(50.0)).unwrap();
    p.mark = small;
    p.props = wordcraft_doc::props::ParaProps {
        space_before: Some(0.0),
        space_after: Some(0.0),
        line_spacing: Some(LineSpacing::Multiple(3.0)),
        widow_control: Some(false),
        ..Default::default()
    };
    let mut d = Document::new();
    d.body = vec![wordcraft_doc::para_block(p)];
    let shape = InlineObject::Shape {
        kind: ShapeKind::Rectangle,
        w: 160.0,
        h: 100.0,
        fill: None,
        stroke: None,
        stroke_width: 0.0,
        float: Float { wrap: Wrap::Square, h_rel: Anchor::Page, v_rel: Anchor::Page, x: 172.0, y: 114.0, ..Default::default() },
        story: None,
        effects: Default::default(),
        freeform: None,
        extra: Default::default(),
    };
    d.insert_object(&Pos::body(0, 0), shape, &Default::default()).unwrap();

    let l = lay(&d);
    let (top, height, right) = l.pages[0]
        .items
        .iter()
        .find_map(|it| match it {
            Placed::Lines { path, para, x, y, story: StoryRef::Body, .. } if path.0.len() == 1 => {
                let line = para.lines.first()?;
                // Where the line's last cluster ends, on the page.
                let last = line.c1.checked_sub(1).filter(|&k| k >= line.c0)?;
                let end = line.xs.get(last - line.c0).copied()? + para.clusters.get(last)?.adv;
                Some((y + line.top, line.height, x + end))
            }
            _ => None,
        })
        .unwrap();
    assert!(height > 100.0, "the tall run makes the measured line overlap the float: {height}");
    assert!((top - 72.0).abs() < 0.01, "the line fits the open span beside the float: {top}");
    assert!(right <= 172.0, "the rebroken line fits the left span: {right}");
}

#[test]
fn a_dropped_capitals_lines_stay_beside_it_when_a_tall_line_rebreaks_beside_a_float() {
    use wordcraft_doc::para::{Anchor, Float, InlineObject, ShapeKind, Wrap};
    use wordcraft_doc::{CharProps, Paragraph, Pos};

    crate::test_fonts();
    let small = CharProps { font: Some("Source Sans 3".into()), size: Some(11.0), ..Default::default() };
    // The second line, beside the dropped capital, is short; its large word makes it taller than
    // the row its first word gave, and only that height reaches the float on the right.
    let text = format!("Every line of this paragraph wraps around a large first letter.\nab Tall\n{}", "More text after it. ".repeat(20));
    let mut p = Paragraph::with_text(&text, small.clone());
    let tall = text.find("Tall").unwrap();
    p.format(tall, tall + 4, &|c| c.size = Some(50.0)).unwrap();
    p.mark = small;
    p.props = wordcraft_doc::props::ParaProps {
        space_before: Some(0.0),
        space_after: Some(0.0),
        drop_cap: Some(3),
        widow_control: Some(false),
        ..Default::default()
    };
    let mut d = Document::new();
    d.body = vec![wordcraft_doc::para_block(p)];
    let shape = InlineObject::Shape {
        kind: ShapeKind::Rectangle,
        w: 100.0,
        h: 60.0,
        fill: None,
        stroke: None,
        stroke_width: 0.0,
        float: Float { wrap: Wrap::Square, h_rel: Anchor::Page, v_rel: Anchor::Page, x: 440.0, y: 120.0, ..Default::default() },
        story: None,
        effects: Default::default(),
        freeform: None,
        extra: Default::default(),
    };
    d.insert_object(&Pos::body(0, 20), shape, &Default::default()).unwrap();

    let l = lay(&d);
    let pl = l.pages[0]
        .items
        .iter()
        .find_map(|it| match it {
            Placed::Lines { path, para, story: StoryRef::Body, .. } if path.0.len() == 1 => Some(para.clone()),
            _ => None,
        })
        .unwrap();
    let (_, dropped, w) = pl.drop_cap.unwrap_or((0, 0, 0.0));
    assert!(dropped >= 2 && w > 10.0, "setup: a dropped capital beside the first lines");
    let line = &pl.lines[1];
    assert!(line.height > 40.0 && line.right < 400.0, "setup: the tall second line is narrowed by the float: {} {}", line.height, line.right);
    assert!(line.left >= w - 0.5, "the rebroken line starts inside the dropped capital at {}", line.left);
}

#[test]
fn a_tall_line_too_long_for_the_span_beside_a_float_wraps_there_at_the_same_top() {
    use wordcraft_doc::para::{Anchor, Float, InlineObject, ShapeKind, Wrap};
    use wordcraft_doc::{CharProps, Paragraph, Pos};

    crate::test_fonts();
    let small = CharProps { font: Some("Source Sans 3".into()), size: Some(11.0), ..Default::default() };
    // The first line runs the full width; its large word makes it taller than the row its first
    // word gave, and only that height reaches the float on the right. The line is too long for
    // the span left of the float, but its words fit there.
    let text = format!("Some words before the Tall word on a line {}", "that goes on with more words. ".repeat(20));
    let mut p = Paragraph::with_text(&text, small.clone());
    let tall = text.find("Tall").unwrap();
    p.format(tall, tall + 4, &|c| c.size = Some(50.0)).unwrap();
    p.mark = small;
    p.props = wordcraft_doc::props::ParaProps { space_before: Some(0.0), space_after: Some(0.0), widow_control: Some(false), ..Default::default() };
    let mut d = Document::new();
    d.body = vec![wordcraft_doc::para_block(p)];
    let shape = InlineObject::Shape {
        kind: ShapeKind::Rectangle,
        w: 100.0,
        h: 60.0,
        fill: None,
        stroke: None,
        stroke_width: 0.0,
        float: Float { wrap: Wrap::Square, h_rel: Anchor::Page, v_rel: Anchor::Page, x: 440.0, y: 110.0, ..Default::default() },
        story: None,
        effects: Default::default(),
        freeform: None,
        extra: Default::default(),
    };
    d.insert_object(&Pos::body(0, 5), shape, &Default::default()).unwrap();

    let l = lay(&d);
    let (x, y, pl) = l.pages[0]
        .items
        .iter()
        .find_map(|it| match it {
            Placed::Lines { path, para, x, y, story: StoryRef::Body, .. } if path.0.len() == 1 => Some((*x, *y, para.clone())),
            _ => None,
        })
        .unwrap();
    let line = &pl.lines[0];
    assert!(line.height > 40.0, "setup: the large word is on the first line: {}", line.height);
    assert!((y + line.top - 72.0).abs() < 0.01, "the first line stays at the top, beside the float: {}", y + line.top);
    let last = line.c1 - 1;
    let end = x + line.xs[last - line.c0] + pl.clusters[last].adv;
    assert!(end <= 440.0 + 0.01, "the first line wraps left of the float, ending at {end}");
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
