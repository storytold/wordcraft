//! Vertical sections (`w:textDirection` in `w:sectPr`): lines run down the page and stack from
//! the right (`tbRl`), or run up and stack from the left (`btLr`).

use crate::*;
use wordcraft_doc::Pos;

fn lay(doc: &Document) -> DocLayout {
    let mut c = LayoutCache::new();
    layout(doc, &mut c, &LayoutOptions::default())
}

fn vertical_doc(dir: TextDirection) -> Document {
    let text = "Vertical sections lay their lines out down the page, one after another from right to left. ".repeat(4);
    let mut d = Document::from_text(&format!("{text}\n日本語のテキスト"));
    d.last_section.text_direction = dir;
    d
}

/// Body lines on page 0: (x, y, turn) of each piece.
fn body_lines(l: &DocLayout) -> Vec<(f32, f32, TextDirection)> {
    l.pages[0]
        .items
        .iter()
        .filter_map(|it| match it {
            Placed::Lines { story: StoryRef::Body, x, y, turn, .. } => Some((*x, *y, *turn)),
            _ => None,
        })
        .collect()
}

#[test]
fn top_to_bottom_section_stacks_lines_from_the_right() {
    crate::test_fonts();
    let d = vertical_doc(TextDirection::Down);
    let l = lay(&d);
    let page = &l.pages[0];
    // The page keeps its size; the text area is the real one (inside the margins).
    assert_eq!((page.w, page.h), (d.last_section.page_w, d.last_section.page_h));
    assert!(page.body.x >= d.last_section.margin_left - 0.5 && page.body.right() <= page.w - d.last_section.margin_right + 0.5);
    let lines = body_lines(&l);
    assert!(lines.len() >= 2);
    assert!(lines.iter().all(|(.., t)| *t == TextDirection::Down));
    // The first paragraph's first line is the rightmost, the next paragraph left of it.
    let p0 = Pos::body(0, 0);
    let c0 = l.caret(&p0).unwrap();
    let c1 = l.caret(&Pos::body(1, 0)).unwrap();
    assert!(c1.x < c0.x, "second paragraph left of the first: {c1:?} vs {c0:?}");
    assert!(c0.x <= page.body.right() + 0.5 && c0.top >= page.body.y - 0.5);
    // Characters progress downward along a line; the caret lies across it.
    let c5 = l.caret(&Pos::body(0, 2)).unwrap();
    assert!(c5.top > c0.top && (c5.x - c0.x).abs() < 0.5, "{c5:?} vs {c0:?}");
    assert!(c0.width > c0.height);
    // Line two of the first paragraph is left of line one.
    let p = d.para(StoryRef::Body, &Path::top(0)).unwrap();
    let wrap = l.index.get(&(StoryRef::Body, Path::top(0))).map(|v| v[0]).unwrap();
    let Placed::Lines { para, .. } = &l.pages[wrap.0].items[wrap.1] else { panic!() };
    assert!(para.lines.len() >= 2 && para.lines[1].start < p.len());
    let c_next = l.caret(&Pos::body(0, para.lines[1].start + 1)).unwrap();
    assert!(c_next.x < c0.x - 1.0);
    // Clicking a caret position finds it again.
    for off in [0, 2, para.lines[1].start + 1] {
        let c = l.caret(&Pos::body(0, off)).unwrap();
        let hit = l.hit(c.page, c.x + c.width / 2.0, c.top + 0.2, StoryRef::Body).unwrap();
        assert_eq!(hit.off, off);
    }
    // Clicking in the empty space below a short line lands on that line (its end).
    let c_cjk = l.caret(&Pos::body(1, 0)).unwrap();
    let below = l.hit(0, c_cjk.x + c_cjk.width / 2.0, page.body.bottom() - 2.0, StoryRef::Body).unwrap();
    assert_eq!(below.path, Path::top(1));
}

#[test]
fn top_to_bottom_left_to_right_section_stacks_lines_from_the_left() {
    crate::test_fonts();
    let d = vertical_doc(TextDirection::DownLeftToRight);
    let l = lay(&d);
    let page = &l.pages[0];
    assert_eq!((page.w, page.h), (d.last_section.page_w, d.last_section.page_h));
    assert!(page.body.x >= d.last_section.margin_left - 0.5 && page.body.right() <= page.w - d.last_section.margin_right + 0.5);
    assert!(body_lines(&l).iter().all(|(.., t)| *t == TextDirection::DownLeftToRight));
    // The first paragraph's first line is the leftmost, the next paragraph right of it.
    let c0 = l.caret(&Pos::body(0, 0)).unwrap();
    let c1 = l.caret(&Pos::body(1, 0)).unwrap();
    let c5 = l.caret(&Pos::body(0, 2)).unwrap();
    assert!(c1.x > c0.x, "second paragraph right of the first: {c1:?} vs {c0:?}");
    assert!(c5.top > c0.top && (c5.x - c0.x).abs() < 0.5, "characters progress downward: {c5:?} vs {c0:?}");
    // Line two of the first paragraph is right of line one.
    let p = d.para(StoryRef::Body, &Path::top(0)).unwrap();
    let wrap = l.index.get(&(StoryRef::Body, Path::top(0))).map(|v| v[0]).unwrap();
    let Placed::Lines { para, .. } = &l.pages[wrap.0].items[wrap.1] else { panic!() };
    assert!(para.lines.len() >= 2 && para.lines[1].start < p.len());
    let c_next = l.caret(&Pos::body(0, para.lines[1].start + 1)).unwrap();
    assert!(c_next.x > c0.x + 1.0, "line two right of line one: {c_next:?} vs {c0:?}");
    // Hit testing roundtrips on each line.
    for off in [0, 2, para.lines[1].start + 1] {
        let c = l.caret(&Pos::body(0, off)).unwrap();
        let hit = l.hit(c.page, c.x + c.width / 2.0, c.top + 0.2, StoryRef::Body).unwrap();
        assert_eq!(hit.off, off);
    }
    // Display draws each line rotated 90° clockwise (unmirrored) in left-to-right x order.
    let draws = display::page_display(&d, page, &Default::default());
    let xs: Vec<f32> = draws
        .iter()
        .filter_map(|it| match it {
            display::Draw::Turned { x, turn, .. } => {
                assert_eq!(*turn, TextDirection::Down);
                Some(*x)
            }
            _ => None,
        })
        .collect();
    assert!(xs.len() >= 3 && xs.windows(2).all(|w| w[1] > w[0]), "lines draw left to right: {xs:?}");
}

#[test]
fn bottom_to_top_section_stacks_lines_from_the_left() {
    crate::test_fonts();
    let l = lay(&vertical_doc(TextDirection::Up));
    assert!(body_lines(&l).iter().all(|(.., t)| *t == TextDirection::Up));
    let c0 = l.caret(&Pos::body(0, 0)).unwrap();
    let c1 = l.caret(&Pos::body(1, 0)).unwrap();
    let c5 = l.caret(&Pos::body(0, 2)).unwrap();
    assert!(c1.x > c0.x, "second paragraph right of the first");
    assert!(c5.top < c0.top, "characters progress upward");
}

#[test]
fn east_asian_characters_stand_upright_in_top_to_bottom_text() {
    crate::test_fonts();
    let l = lay(&vertical_doc(TextDirection::Down));
    let d = vertical_doc(TextDirection::Down);
    let draws = display::page_display(&d, &l.pages[0], &Default::default());
    let turned: Vec<&Vec<display::Draw>> =
        draws.iter().filter_map(|x| if let display::Draw::Turned { items, .. } = x { Some(items) } else { None }).collect();
    let text_of = |ds: &[display::Draw]| -> String {
        ds.iter()
            .map(|x| match x {
                display::Draw::Glyphs { text, .. } => text.clone(),
                display::Draw::Rotated { items, .. } => {
                    items.iter().map(|i| if let display::Draw::Glyphs { text, .. } = i { text.clone() } else { String::new() }).collect()
                }
                _ => String::new(),
            })
            .collect()
    };
    // Each ideograph turned back upright on its own; the Latin text lies with the line.
    let cjk = turned.iter().find(|ds| text_of(ds).contains('日')).expect("the Japanese line is drawn turned");
    let upright = cjk.iter().filter(|x| matches!(x, display::Draw::Rotated { spin, .. } if spin.deg == 270.0)).count();
    assert_eq!(upright, "日本語のテキスト".chars().count());
    assert!(turned.iter().any(|ds| text_of(ds).contains("Vertical") && ds.iter().all(|x| !matches!(x, display::Draw::Rotated { .. }))));
}

/// #6059: symbols whose Unicode vertical orientation is upright (UAX #50 `U` or `Tu`) stand up
/// in top-to-bottom text like the ideographs around them: geometric shapes, stars, the reference
/// mark, circled digits, Roman numerals, the degree Celsius sign. Latin letters, digits and
/// arrows (`R`) still lie with the line.
#[test]
fn upright_symbols_stand_upright_in_top_to_bottom_text() {
    crate::test_fonts();
    let symbols = "記号▲△■◆●★☆※①②Ⅳ℃の向き";
    let mut d = Document::from_text(&format!("{symbols}\nA1→B"));
    d.last_section.text_direction = TextDirection::Down;
    let l = lay(&d);
    let draws = display::page_display(&d, &l.pages[0], &Default::default());
    // The text drawn upright (turned back on its own) and the text drawn lying with the line.
    let (mut upright, mut lying) = (String::new(), String::new());
    for d in &draws {
        let display::Draw::Turned { items, .. } = d else { continue };
        for x in items {
            match x {
                display::Draw::Glyphs { text, .. } => lying.push_str(text),
                display::Draw::Rotated { items, .. } => {
                    upright.extend(items.iter().filter_map(|i| if let display::Draw::Glyphs { text, .. } = i { Some(text.as_str()) } else { None }))
                }
                _ => {}
            }
        }
    }
    assert_eq!(upright, symbols, "lying with the line: {lying:?}");
    assert_eq!(lying.trim(), "A1→B");
    // Either side of where the property changes inside a block, and the usual cases.
    for c in ['■', '◿', '☀', '❶', '➓', '①', '⓿', 'Ⅰ', '℃', '№', '※', '‰', '∞', '⌚', '⬛', '😀', '🀄', '、', 'ア', '日']
    {
        assert!(display::upright_in_vertical(c), "{c} U+{:04X} stands upright", c as u32);
    }
    for c in ['A', '1', '→', '─', '▟', '❨', '➔', '⟨', '≠', '⬀', '🠀', 'ー', '「', '：', '＜', 'ｱ', '§', '×'] {
        assert!(!display::upright_in_vertical(c), "{c} U+{:04X} lies with the line", c as u32);
    }
}

#[test]
fn headers_stay_horizontal_and_a_vertical_section_starts_a_page() {
    crate::test_fonts();
    use wordcraft_doc::section::SectionStart;
    let mut d = Document::from_text("Horizontal\nVertical");
    // Section 1 ends after paragraph 0 (continuous), section 2 is vertical.
    let first = SectionProps { start: SectionStart::Continuous, ..Default::default() };
    d.para_mut(StoryRef::Body, &Path::top(0)).unwrap().section = Some(Box::new(first));
    d.last_section.start = SectionStart::Continuous;
    d.last_section.text_direction = TextDirection::Down;
    let l = lay(&d);
    assert_eq!(l.pages.len(), 2);
    assert_eq!(l.caret(&Pos::body(0, 0)).unwrap().width, 0.0);
    assert!(l.caret(&Pos::body(1, 0)).unwrap().width > 0.0);
}

/// #2038 in a vertical section, where every line is turned: a click outside a floating table
/// goes to the text beside or after it, not to a cell of the table nearer the click.
#[test]
fn a_click_outside_a_floating_table_in_a_vertical_section_skips_its_cells() {
    use wordcraft_doc::para::Anchor;
    use wordcraft_doc::props::TableFloat;
    let mut d = Document::from_text("Text");
    d.last_section.text_direction = TextDirection::Down;
    let mut t = wordcraft_doc::Table::new(3, 2, 200.0);
    t.props.float = Some(TableFloat {
        h_rel: Anchor::Column,
        v_rel: Anchor::Paragraph,
        x: 150.0,
        dist: [9.0, 0.0, 9.0, 0.0],
        overlap: true,
        ..Default::default()
    });
    d.insert_block(StoryRef::Body, &Path::top(0), Block::Table(t)).unwrap();
    let l = lay(&d);
    let page = &l.pages[0];
    assert_eq!(page.float_tables, [Path::top(0)]);
    let area =
        page.items.iter().filter_map(|it| if let Placed::Cell { rect, .. } = it { Some(*rect) } else { None }).reduce(|a, b| a.union(&b)).unwrap();
    let turned: Vec<(&Path, Rect)> = page
        .items
        .iter()
        .filter_map(|it| match it {
            Placed::Lines { story: StoryRef::Body, path, .. } => it.turned_bounds().map(|r| (path, r)),
            _ => None,
        })
        .collect();
    assert!(!turned.is_empty() && hit::page_lines(page, StoryRef::Body).is_empty(), "only turned lines on the page");
    let band = |v: f32, lo: f32, len: f32| (lo - v).max(v - lo - len).max(0.0);
    let dist = |r: &Rect, x: f32, y: f32| band(x, r.x, r.w).hypot(band(y, r.y, r.h));
    // Points just outside the table, off every line, whose nearest line is one of the table's.
    let (cx, cy) = (area.x + area.w / 2.0, area.y + area.h / 2.0);
    let points: Vec<(f32, f32)> = [(area.x - 12.0, cy), (area.right() + 12.0, cy), (cx, area.y - 12.0), (cx, area.bottom() + 12.0)]
        .into_iter()
        .filter(|&(x, y)| page.body.contains(Point::new(x, y)) && turned.iter().all(|(_, r)| !r.expand(2.0).contains(Point::new(x, y))))
        .filter(|&(x, y)| turned.iter().min_by(|a, b| dist(&a.1, x, y).total_cmp(&dist(&b.1, x, y))).is_some_and(|(p, _)| p.0.len() > 1))
        .collect();
    assert!(!points.is_empty(), "a click there would land in the table: {area:?}");
    for (x, y) in points {
        assert_eq!(l.hit(0, x, y, StoryRef::Body).unwrap().path, Path::top(1), "a click at ({x}, {y})");
    }
    // Inside the table a click still lands in a cell.
    assert!(l.hit(0, cx, cy, StoryRef::Body).unwrap().path.0.len() > 1);
}

/// #8986: in vertical text the next line is the next paragraph's, left of this one, at the same
/// distance along it; the first and last lines have no previous/next.
#[test]
fn turned_line_steps_to_the_adjacent_column() {
    crate::test_fonts();
    let mut d = Document::from_text("abc\ndef\nghi");
    d.last_section.text_direction = TextDirection::Down;
    let l = lay(&d);
    let p = Pos::body(1, 1);
    assert_eq!(l.turn_at(&p, 0), Some(TextDirection::Down));
    let (next, g) = l.turned_line(&p, None, true, 0).unwrap();
    assert_eq!((next.path, next.off), (Path::top(2), 1));
    let (prev, _) = l.turned_line(&p, Some(g), false, 0).unwrap();
    assert_eq!((prev.path, prev.off), (Path::top(0), 1));
    assert!(l.turned_line(&Pos::body(2, 0), None, true, 0).is_none());
    assert_eq!(lay(&Document::from_text("abc")).turn_at(&Pos::body(0, 0), 0), None);
}

/// #8986: in a table whose cells run vertical text, the next line is one of the same cell, never
/// another cell's (a cell's only line has no previous/next).
#[test]
fn turned_line_stays_in_its_table_cell() {
    crate::test_fonts();
    let mut d = Document::from_text("before");
    let mut t = wordcraft_doc::Table::new(1, 3, 468.0);
    for (i, c) in t.rows[0].cells.iter_mut().enumerate() {
        c.props.text_direction = TextDirection::Down;
        let paras = if i == 1 { ["abc", "def"].as_slice() } else { ["xyz"].as_slice() };
        c.blocks = paras.iter().map(|s| wordcraft_doc::para_block(wordcraft_doc::Paragraph::with_text(s, Default::default()))).collect();
    }
    d.insert_block(StoryRef::Body, &Path::top(1), Block::Table(t)).unwrap();
    let l = lay(&d);
    let at = |cell: u32, para: u32, off: usize| Pos { story: StoryRef::Body, path: Path(vec![1, 0, cell, para]), off };
    let (next, _) = l.turned_line(&at(1, 0, 1), None, true, 0).unwrap();
    assert_eq!((next.path, next.off), (Path(vec![1, 0, 1, 1]), 1));
    assert!(l.turned_line(&at(1, 1, 1), None, true, 0).is_none());
    assert!(l.turned_line(&at(1, 0, 1), None, false, 0).is_none());
    for cell in [0, 2] {
        assert!(l.turned_line(&at(cell, 0, 1), None, true, 0).is_none());
        assert!(l.turned_line(&at(cell, 0, 1), None, false, 0).is_none());
    }
}

/// #9151: in a multi-page vertical section, stepping past the last column of page 0 enters the
/// first column of page 1, and stepping back from page 1's first column returns to page 0.
#[test]
fn turned_line_crosses_page_boundary() {
    crate::test_fonts();
    let text = (0..60).map(|i| format!("col{i:02}")).collect::<Vec<_>>().join("\n");
    let mut d = Document::from_text(&text);
    d.last_section.text_direction = TextDirection::Down;
    let l = lay(&d);
    assert!(l.pages.len() >= 2, "expected multiple pages, got {}", l.pages.len());

    let page0_last_para = l.pages[0]
        .items
        .iter()
        .filter_map(|it| match it {
            crate::Placed::Lines { path, .. } => Some(path.last()),
            _ => None,
        })
        .next_back()
        .expect("page 0 has turned lines");
    let page1_first_para = l.pages[1]
        .items
        .iter()
        .filter_map(|it| match it {
            crate::Placed::Lines { path, .. } => Some(path.last()),
            _ => None,
        })
        .next()
        .expect("page 1 has turned lines");
    assert_eq!(page1_first_para, page0_last_para + 1);

    let last_on_p0 = Pos::body(page0_last_para, 2);
    let (next, g) = l.turned_line(&last_on_p0, None, true, 0).expect("steps onto page 1");
    assert_eq!((&next.path, next.off), (&Path::top(page1_first_para), 2));

    let (back, _) = l.turned_line(&next, Some(g), false, 1).expect("steps back onto page 0");
    assert_eq!((back.path, back.off), (Path::top(page0_last_para), 2));
}

/// A body table repeats its header without adding new editable columns to the vertical cell.
#[test]
fn turned_line_does_not_wrap_to_a_repeated_table_heading() {
    let mut d = Document::from_text("Before table");
    let mut t = wordcraft_doc::Table::new(80, 2, 468.0);
    t.rows[0].props.header = true;
    for cell in &mut t.rows[0].cells {
        cell.props.text_direction = TextDirection::Down;
        cell.blocks = ["ab", "cd"].into_iter().map(|s| wordcraft_doc::para_block(Paragraph::with_text(s, Default::default()))).collect();
    }
    d.insert_block(StoryRef::Body, &Path::top(1), Block::Table(t)).unwrap();
    let l = lay(&d);
    let first = Pos { story: StoryRef::Body, path: Path(vec![1, 0, 0, 0]), off: 1 };
    let last = Pos { story: StoryRef::Body, path: Path(vec![1, 0, 0, 1]), off: 1 };

    assert!(l.pages.len() >= 2);
    for (hint, page) in l.pages.iter().take(2).enumerate() {
        for pos in [&first, &last] {
            assert!(
                page.items.iter().any(|item| matches!(item, Placed::Lines { path, turn: TextDirection::Down, .. } if path == &pos.path)),
                "page {hint} draws both vertical lines of the heading"
            );
        }
        let (next, goal) = l.turned_line(&first, None, true, hint).expect("next column inside the cell");
        assert_eq!(next, last);
        let (prev, _) = l.turned_line(&last, Some(goal), false, hint).expect("previous column inside the cell");
        assert_eq!(prev, first);
        assert!(l.turned_line(&last, None, true, hint).is_none(), "no next column beyond the last, page hint {hint}");
        assert!(l.turned_line(&first, None, false, hint).is_none(), "no previous column before the first, page hint {hint}");
    }
}

/// A continued paragraph keeps its path while the adjacent page advances the line index.
#[test]
fn turned_line_crosses_pages_inside_a_single_paragraph() {
    let line_break = wordcraft_doc::para::LINE_BREAK.to_string();
    let text = ["column"; 110].join(&line_break);
    let mut d = Document::new();
    d.body = vec![wordcraft_doc::para_block(Paragraph::with_text(&text, Default::default()))];
    d.last_section.text_direction = TextDirection::Down;
    let l = lay(&d);
    let path = Path::top(0);
    let piece = |page: usize| {
        l.pages[page]
            .items
            .iter()
            .find_map(|item| match item {
                Placed::Lines { path: p, para, l0, l1, turn: TextDirection::Down, .. } if p == &path => Some((para, *l0, *l1)),
                _ => None,
            })
            .expect("vertical paragraph is placed on this page")
    };
    let (first, _, first_end) = piece(0);
    let (second, second_start, _) = piece(1);
    assert_eq!(first_end, second_start, "adjacent slices of the same paragraph");
    let from = Pos::body(0, first.lines[first_end - 1].start + 1);
    let want = Pos::body(0, second.lines[second_start].start + 1);
    let (next, goal) = l.turned_line(&from, None, true, 0).expect("forward to the continued line");
    assert_eq!(next, want);
    assert_eq!(l.caret_on(&next, 1).unwrap().page, 1);
    let (back, _) = l.turned_line(&next, Some(goal), false, 1).expect("back to the first page");
    assert_eq!(back, from);
}

/// #9151: a header is laid out again on every page, so a vertical text box in it holds the same
/// columns on each; stepping past its last or first column stays in the box instead of entering
/// the copy on the adjacent page.
#[test]
fn turned_line_does_not_cross_pages_in_a_header_text_box() {
    use wordcraft_doc::props::TextVert;
    use wordcraft_doc::{PartKind, TextBody, para_block};
    crate::test_fonts();
    let text = (0..200).map(|i| format!("line{i:03}")).collect::<Vec<_>>().join("\n");
    let mut d = Document::from_text(&text);
    let boxed = d.add_part(
        PartKind::TextBox,
        vec![para_block(Paragraph::with_text("ab", Default::default())), para_block(Paragraph::with_text("cd", Default::default()))],
    );
    if let Some(p) = d.parts.get_mut(&boxed) {
        p.body = TextBody { vert: TextVert::Vert, ..Default::default() };
    }
    let shape = InlineObject::Shape {
        kind: wordcraft_doc::para::ShapeKind::TextBox,
        w: 100.0,
        h: 100.0,
        fill: None,
        stroke: None,
        stroke_width: 1.0,
        float: Default::default(),
        story: Some(boxed),
        effects: Default::default(),
        freeform: None,
        extra: Default::default(),
    };
    let mut p = Paragraph::with_text("Header", Default::default());
    p.insert_object(6, shape, &Default::default()).unwrap();
    let header = d.add_part(PartKind::Header, vec![para_block(p)]);
    d.last_section.headers.default = Some(header);
    let l = lay(&d);
    assert!(l.pages.len() >= 4, "expected several pages, got {}", l.pages.len());
    let at = |para: usize, off: usize| Pos { story: StoryRef::Part(boxed), path: Path::top(para), off };
    // Within the box, the columns still step.
    assert_eq!(l.turned_line(&at(0, 1), None, true, 1).map(|(p, _)| p.path), Some(Path::top(1)));
    // Past its edges, there is no further column, on any page.
    for page in 1..3 {
        assert!(l.turned_line(&at(1, 1), None, true, page).is_none(), "next from the last column on page {page}");
        assert!(l.turned_line(&at(0, 1), None, false, page).is_none(), "previous from the first column on page {page}");
    }
}

#[test]
fn left_to_right_caret_follows_the_displayed_glyph_band_with_loose_line_spacing() {
    use wordcraft_doc::props::LineSpacing;
    crate::test_fonts();
    let mut d = vertical_doc(TextDirection::DownLeftToRight);
    for b in &mut d.body {
        if let wordcraft_doc::Block::Para(p) = std::sync::Arc::make_mut(b) {
            p.props.line_spacing = Some(LineSpacing::Exactly(96.0));
        }
    }
    let l = lay(&d);
    let wrap = l.index.get(&(StoryRef::Body, Path::top(0))).map(|v| v[0]).unwrap();
    let Placed::Lines { para, l0, x, .. } = &l.pages[wrap.0].items[wrap.1] else { panic!() };
    assert!(para.lines.len() >= 2);
    let first_top = para.lines[*l0].top;
    // Display turns each line as `Down` about its own right edge; the baseline lies `baseline - top` left of it.
    let mut prev: Option<f32> = None;
    for li in [0, 1] {
        let line = &para.lines[li];
        let baseline_x = *x + (line.top - first_top) + line.height - (line.baseline - line.top);
        let c = l.caret(&Pos::body(0, line.start + 1)).unwrap();
        assert!(line.height > 90.0);
        assert!(c.x <= baseline_x + 0.01 && baseline_x <= c.x + c.width + 0.01, "caret {c:?} must straddle baseline x {baseline_x}");
        assert!(c.x >= *x + (line.top - first_top) - 0.01 && c.x + c.width <= *x + (line.top - first_top) + line.height + 0.01);
        if let Some(p) = prev {
            assert!(c.x > p, "later line's caret is right of the earlier: {} vs {p}", c.x);
        }
        prev = Some(c.x);
    }
}
