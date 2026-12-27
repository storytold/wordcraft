//! Header tables built in the test. No external documents or image assets are used.
use super::*;
use crate::para::ClKind;
use wordcraft_doc::{PartKind, para_block};

const NAME: &str = "A_very_long_report_filename_that_cannot_fit_in_one_cell.docx";

/// The first cell's paragraph in a two-cell header table.
fn first_cell(first: Paragraph) -> Arc<ParaLayout> {
    crate::test_fonts();
    let mut d = Document::from_text("Body");
    let mut table = Table::new(1, 2, 240.0);
    table.props.style = None;
    table.props.width = Some(240.0);
    table.props.fixed = true;
    table.rows[0].cells[0].blocks = vec![para_block(first)];
    table.rows[0].cells[1].blocks = vec![para_block(Paragraph::with_text("Confidential", Default::default()))];
    let id = d.add_part(PartKind::Header, vec![Arc::new(Block::Table(table))]);
    d.last_section.headers.default = Some(id);
    let l = lay(&d);
    l.pages[0].header.iter().find_map(|it| if let Placed::Lines { para, .. } = it { Some(para.clone()) } else { None }).unwrap()
}

/// Its lines, each as (the right edge of its text, the right edge of the line).
fn first_cell_lines(first: Paragraph) -> Vec<(f32, f32)> {
    let para = first_cell(first);
    para.lines
        .iter()
        .map(|line| {
            let text = line.xs.iter().zip(&para.clusters[line.c0..line.c1]).map(|(x, c)| x + c.adv).fold(0.0, f32::max);
            (text, line.right)
        })
        .collect()
}

fn field(result: &str) -> Paragraph {
    let mut p = Paragraph::new();
    let field =
        InlineObject::Field { instr: "FILENAME".into(), result: result.into(), locked: false, dirty: false, code: false, form: String::new() };
    p.insert_object(0, field, &Default::default()).unwrap();
    p
}

/// A field result longer than its cell goes on to the next line inside the cell, as the same text
/// typed there does, and does not run over the next cell.
#[test]
fn long_field_result_wraps_inside_its_header_cell() {
    let typed = first_cell_lines(Paragraph::with_text(NAME, Default::default()));
    assert!(typed.len() > 1, "the name is too long for the cell: {typed:?}");
    let lines = first_cell_lines(field(NAME));
    assert_eq!(lines.len(), typed.len(), "as many lines as the text typed: {lines:?}, {typed:?}");
    for (text, right) in &lines {
        assert!(text <= &(right + 0.1), "the result stays inside its cell: {lines:?}");
    }
}

/// A long result with spaces breaks at them, like typed text: its lines are the typed text's.
#[test]
fn long_field_result_breaks_at_its_spaces() {
    let words = "Quarterly report for the northern region, second draft";
    let typed = first_cell_lines(Paragraph::with_text(words, Default::default()));
    assert!(typed.len() > 1, "the words are too long for the cell: {typed:?}");
    let lines = first_cell_lines(field(words));
    assert_eq!(lines.len(), typed.len());
    for ((text, _), (typed_text, _)) in lines.iter().zip(&typed) {
        assert!((text - typed_text).abs() < 0.5, "each line ends where the typed one does: {lines:?}, {typed:?}");
    }
}

/// A result that fits a line stays in one piece: it moves to the next line whole.
#[test]
fn short_field_result_stays_whole() {
    let lines = first_cell_lines(field("Short name.docx"));
    assert_eq!(lines.len(), 1, "{lines:?}");
}

/// The caret before a field whose result wraps is on the line the result starts on, and the one
/// after it on the line it ends on.
#[test]
fn caret_around_a_wrapped_field_result() {
    let mut p = field(NAME);
    let after = p.text.len();
    p.insert_text(after, " end", &Default::default()).unwrap();
    let para = first_cell(p);
    assert!(para.lines.len() > 1);
    assert_eq!(para.line_of(0), 0, "before the field");
    assert_eq!(para.line_of(after + 1), para.lines.len() - 1, "after the field");
}

/// "Above", a narrow paragraph holding a field with a long result and then `tail`, and "Below":
/// the document and the offset after the field.
fn narrow_body(rtl: bool, tail: &str) -> (Document, usize) {
    narrow_body_of(NAME, rtl, tail)
}

/// [`narrow_body`] with `result` as the field's result.
fn narrow_body_of(result: &str, rtl: bool, tail: &str) -> (Document, usize) {
    crate::test_fonts();
    let mut d = Document::from_text("Above\n\nBelow");
    let at = Pos::body(1, 0);
    let field =
        InlineObject::Field { instr: "FILENAME".into(), result: result.into(), locked: false, dirty: false, code: false, form: String::new() };
    let after = d.insert_object(&at, field, &Default::default()).unwrap();
    d.insert_text(&after, tail, &Default::default()).unwrap();
    d.format_paragraphs(&at, &at, &|p: &mut ParaProps| {
        p.indent_right = Some(330.0);
        p.bidi = rtl.then_some(true);
    })
    .unwrap();
    (d, after.off)
}

/// The layout of body paragraph `i`.
fn body_para(l: &DocLayout, i: u32) -> Arc<ParaLayout> {
    let found = l.pages.iter().flat_map(|p| &p.items).find_map(|it| match it {
        Placed::Lines { path, para, .. } if path.0 == vec![i] => Some(para.clone()),
        _ => None,
    });
    found.unwrap()
}

/// A Latin result that wraps in a right-to-left paragraph still reads left to right on each of
/// its lines, as the result in one piece does.
#[test]
fn wrapped_latin_result_reads_left_to_right_in_a_right_to_left_paragraph() {
    let (d, _) = narrow_body(true, "");
    let para = body_para(&lay(&d), 1);
    assert!(para.lines.len() > 1, "the result wraps");
    for line in &para.lines {
        let lefts: Vec<f32> = (line.c0..line.c1).filter(|&k| para.clusters[k].kind == ClKind::Text).filter_map(|k| line.cl_left(k)).collect();
        assert!(lefts.len() > 1 && lefts.windows(2).all(|w| w[0] < w[1]), "each letter is right of the one before: {lefts:?}");
    }
}

/// Down from before a field whose result takes several lines, and Up from after it, leave the
/// field: the lines that hold only the middle of the result have no place for the caret.
#[test]
fn arrows_cross_a_wrapped_field_result() {
    for tail in ["", " end"] {
        let (d, after) = narrow_body(false, tail);
        let l = lay(&d);
        let lines = body_para(&l, 1).lines.len();
        assert!(lines > 2, "the result takes three lines or more: {lines}");
        for (from, dir, to) in [(Pos::body(1, 0), 1, 2), (Pos::body(1, after), -1, 0)] {
            let (mut pos, mut goal) = (from, None);
            for _ in 0..lines {
                let (next, gx, _) = l.vertical(&pos, goal, dir, 0).unwrap();
                assert_ne!(next, pos, "the caret moves ({tail:?}, {dir})");
                (pos, goal) = (next, Some(gx));
                if pos.path.0 != vec![1] {
                    break;
                }
            }
            assert_eq!(pos.path.0, vec![to], "it reaches the next paragraph ({tail:?}, {dir})");
        }
    }
}

/// Selecting a line that holds part of a wrapped field result selects the whole field.
#[test]
fn a_line_of_a_wrapped_field_result_selects_the_field() {
    for tail in ["", " end"] {
        let (d, after) = narrow_body(false, tail);
        let l = lay(&d);
        for off in [0, after] {
            let (a, b, _) = l.line_span(&Pos::body(1, off), 0).unwrap();
            assert!(a.off == 0 && b.off >= after, "the field is inside {}..{} ({tail:?}, from {off})", a.off, b.off);
        }
    }
}

/// [`narrow_body`] with a result of many lines, on pages with room for `height` points of text:
/// its pages end inside the result.
fn short_pages(height: f32, tail: &str) -> (Document, usize) {
    let (mut d, after) = narrow_body_of(&[NAME; 3].join("_"), false, tail);
    let at = Pos::body(1, 0);
    d.format_paragraphs(&at, &at, &|p: &mut ParaProps| p.widow_control = Some(false)).unwrap();
    let s = &mut d.last_section;
    s.page_h = s.margin_top + s.margin_bottom + height;
    (d, after)
}

/// The pieces of body paragraph `i`, in the order they are placed: each one's layout, its first
/// line and the line after its last.
fn pieces(l: &DocLayout, i: u32) -> Vec<(Arc<ParaLayout>, usize, usize)> {
    let items = l.pages.iter().flat_map(|p| &p.items);
    items
        .filter_map(|it| match it {
            Placed::Lines { path, para, l0, l1, .. } if path.0 == vec![i] => Some((para.clone(), *l0, *l1)),
            _ => None,
        })
        .collect()
}

/// A page or column that ends inside a wrapped field result goes on with the result's next line
/// in the next one, in a paragraph laid out again there for its page number too: no line is
/// placed twice.
#[test]
fn a_page_or_column_ending_inside_a_wrapped_field_result_goes_on_with_its_next_line() {
    for columns in [1, 2] {
        let mut inside = 0;
        for height in (40..=120).step_by(8) {
            let (mut d, after) = short_pages(height as f32, " page ");
            let page =
                InlineObject::Field { instr: "PAGE".into(), result: "1".into(), locked: false, dirty: false, code: false, form: String::new() };
            d.insert_object(&Pos::body(1, after + " page ".len()), page, &Default::default()).unwrap();
            d.last_section.columns.count = columns;
            d.format_paragraphs(&Pos::body(1, 0), &Pos::body(1, 0), &|p: &mut ParaProps| p.indent_right = Some(330.0 / columns as f32)).unwrap();
            let pieces = pieces(&lay(&d), 1);
            let mut next = 0;
            for (para, l0, l1) in &pieces {
                assert_eq!(*l0, next, "each piece starts with the line after the last one's ({height} pt, {columns})");
                inside += usize::from(*l0 > 1 && para.wraps_inside_object(l0 - 1));
                next = *l1;
            }
            assert_eq!(Some(next), pieces.last().map(|(para, ..)| para.lines.len()), "all its lines are placed ({height} pt, {columns})");
        }
        assert!(inside > 0, "a piece ends after the result's second line or a later one ({columns})");
    }
}

/// Down and Up cross a wrapped field result that goes over several pages: a page that starts or
/// ends with a line holding only the middle of the result does not stop them.
#[test]
fn arrows_cross_a_wrapped_field_result_over_pages() {
    for height in (40..=120).step_by(8) {
        let (d, after) = short_pages(height as f32, "");
        let l = lay(&d);
        let lines = pieces(&l, 1).last().map_or(0, |(para, ..)| para.lines.len());
        assert!(l.pages.len() > 1, "the result goes over pages ({height} pt)");
        for (from, dir, to) in [(Pos::body(1, 0), 1, 2), (Pos::body(1, after), -1, 0)] {
            let (mut pos, mut goal) = (from, None);
            for _ in 0..lines {
                let (next, gx, _) = l.vertical(&pos, goal, dir, 0).unwrap();
                assert_ne!(next, pos, "the caret moves ({height} pt, {dir})");
                (pos, goal) = (next, Some(gx));
                if pos.path.0 != vec![1] {
                    break;
                }
            }
            assert_eq!(pos.path.0, vec![to], "it reaches the next paragraph ({height} pt, {dir})");
        }
    }
}

/// Page Down and Page Up in a view that is one long page, aimed at a line holding only the
/// middle of a wrapped field result, go to a line the caret has a place on that way.
#[test]
fn paging_toward_the_middle_of_a_wrapped_field_result_moves_the_caret() {
    let (d, after) = narrow_body_of(&[NAME; 6].join("_"), false, "");
    let l = layout(&d, &mut LayoutCache::new(), &LayoutOptions { view: ViewMode::Web, web_width: 800.0, ..Default::default() });
    let lines = crate::hit::page_lines(&l.pages[0], StoryRef::Body);
    let middle = lines.iter().find(|h| h.path.0 == vec![1] && !h.para.holds_caret(h.li)).expect("a line with only the middle of the result");
    let (x, y) = (middle.left, (middle.top + middle.bottom) / 2.0);
    let top = |pos: &Pos| l.caret_on(pos, 0).unwrap().top;
    for (from, dir) in [(Pos::body(1, 0), 1), (Pos::body(1, after), -1), (Pos::body(0, 0), 1), (Pos::body(2, 0), -1)] {
        let to = l.line_toward(&from, 0, x, y, dir).unwrap();
        assert!((top(&to) - top(&from)) * dir as f32 > 0.0, "from {from:?} the caret goes that way: {to:?}");
    }
}

/// In text turned on its side, the keys that change line cross a wrapped field result.
#[test]
fn turned_lines_cross_a_wrapped_field_result() {
    let (mut d, after) = narrow_body_of(&[NAME; 6].join("_"), false, "");
    d.last_section.text_direction = TextDirection::Down;
    let l = lay(&d);
    let lines = pieces(&l, 1).last().map_or(0, |(para, ..)| para.lines.len());
    assert!(lines > 2, "the result takes three lines or more: {lines}");
    for (from, next, to) in [(Pos::body(1, 0), true, 2), (Pos::body(1, after), false, 0)] {
        let (mut pos, mut goal) = (from, None);
        for _ in 0..lines {
            let (step, g) = l.turned_line(&pos, goal, next, 0).unwrap();
            assert_ne!(step, pos, "the caret moves (next: {next})");
            (pos, goal) = (step, Some(g));
            if pos.path.0 != vec![1] {
                break;
            }
        }
        assert_eq!(pos.path.0, vec![to], "it reaches the next paragraph (next: {next})");
    }
}

/// The result's text shown by the pieces of body paragraph `i`, in the order they are placed.
fn shown_by_pieces(l: &DocLayout, i: u32) -> String {
    let mut text = String::new();
    for (para, l0, l1) in pieces(l, i) {
        let (c0, c1) = (para.lines[l0].c0, para.lines[l1 - 1].c1);
        text.extend(para.shown.iter().filter(|(k, ..)| (c0..c1).contains(k)).map(|(_, part, _)| part.as_str()));
    }
    text
}

/// A column that ends inside a wrapped field result goes on in the next one with the text after
/// its last line, also when an outline there, reaching above the column's top, would break the
/// lines already placed another way: no part of the result is drawn twice or left out.
#[test]
fn a_column_goes_on_inside_a_wrapped_field_result_beside_an_outline_reaching_above_it() {
    use wordcraft_doc::para::{Anchor, Float, ShapeKind, Wrap, WrapText};
    let result = [NAME; 12].join("_");
    let mut relaid = 0;
    for height in (120..=240).step_by(8) {
        for above in [10.0, 25.0, 40.0, 55.0] {
            let (mut d, _) = narrow_body_of(&result, false, "");
            d.format_paragraphs(&Pos::body(1, 0), &Pos::body(1, 0), &|p: &mut ParaProps| (p.indent_right, p.widow_control) = (None, Some(false)))
                .unwrap();
            let s = &mut d.last_section;
            s.columns.count = 2;
            s.page_h = s.margin_top + s.margin_bottom + height as f32;
            let (x, y) = (s.margin_left + s.column_boxes()[1].0, s.margin_top - above);
            let float = Float { wrap: Wrap::Tight, wrap_text: WrapText::Right, h_rel: Anchor::Page, v_rel: Anchor::Page, x, y, ..Default::default() };
            let shape = InlineObject::Shape {
                kind: ShapeKind::Ellipse,
                w: 120.0,
                h: 120.0,
                fill: None,
                stroke: None,
                stroke_width: 1.0,
                float,
                story: None,
                freeform: None,
                effects: Default::default(),
                extra: Default::default(),
            };
            d.insert_object(&Pos::body(0, 0), shape, &Default::default()).unwrap();
            crate::WRAP_RELAYS.with(|c| c.set(0));
            let l = lay(&d);
            relaid += crate::WRAP_RELAYS.with(|c| c.get());
            assert_eq!(shown_by_pieces(&l, 1), result, "the result is shown once, whole ({height} pt, {above} above)");
        }
    }
    assert!(relaid > 0, "a column's lines are broken again around the outline");
}

/// [`narrow_body_of`] turned on its side, on pages with room for `across` points of lines side
/// by side: a result of many lines takes whole pages. The layout, the offset after the field and
/// a page whose lines hold only the middle of the result.
fn turned_pages(across: f32) -> (DocLayout, usize, usize) {
    let (mut d, after) = narrow_body_of(&[NAME; 8].join("_"), false, "");
    d.format_paragraphs(&Pos::body(1, 0), &Pos::body(1, 0), &|p: &mut ParaProps| p.widow_control = Some(false)).unwrap();
    let s = &mut d.last_section;
    s.text_direction = TextDirection::Down;
    s.page_w = s.margin_left + s.margin_right + across;
    let l = lay(&d);
    let middle = l.pages.iter().position(|p| {
        let mut lines = p.items.iter().filter_map(|it| match it {
            Placed::Lines { para, l0, l1, .. } => Some((*l0..*l1).all(|li| !para.holds_caret(li))),
            _ => None,
        });
        lines.next() == Some(true) && lines.all(|only_middle| only_middle)
    });
    (l, after, middle.expect("a page with only the middle of the result"))
}

/// In text turned on its side, the keys that change line cross a wrapped field result that takes
/// a whole page: the page whose lines hold only its middle does not stop them.
#[test]
fn turned_lines_cross_a_page_of_a_wrapped_field_result() {
    let (l, after, middle) = turned_pages(40.0);
    for (from, next, to) in [(Pos::body(1, 0), true, 2), (Pos::body(1, after), false, 0)] {
        let before = l.caret_on(&from, middle).unwrap().page;
        let (mut pos, mut goal) = (from, None);
        for _ in 0..l.pages.len() {
            let (step, g) = l.turned_line(&pos, goal, next, middle).expect("a line that way");
            assert_ne!(step, pos, "the caret moves (next: {next})");
            (pos, goal) = (step, Some(g));
            if pos.path.0 != vec![1] {
                break;
            }
        }
        assert_eq!(pos.path.0, vec![to], "it reaches the next paragraph (next: {next})");
        let page = l.caret_on(&pos, middle).unwrap().page;
        assert!(if next { before < middle && middle < page } else { page < middle && middle < before }, "over page {middle}: {before} to {page}");
    }
}

/// Page Down and Page Up onto a page of turned text whose lines hold only the middle of a wrapped
/// field result go on to a page the caret has a place on, that way.
#[test]
fn paging_onto_a_turned_page_of_a_wrapped_field_result_goes_past_it() {
    let (l, _, middle) = turned_pages(40.0);
    let p = &l.pages[middle];
    for dir in [1, -1] {
        let (pos, page) = l.hit_toward(middle, p.w / 2.0, p.h / 2.0, StoryRef::Body, dir).unwrap();
        assert_eq!(l.caret_on(&pos, page).unwrap().page, page, "the caret is on the page given ({dir})");
        assert!((page as i32 - middle as i32) * dir > 0, "past page {middle} that way ({dir}): {page}");
    }
}
