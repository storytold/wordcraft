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
    crate::test_fonts();
    let mut d = Document::from_text("Above\n\nBelow");
    let at = Pos::body(1, 0);
    let field = InlineObject::Field { instr: "FILENAME".into(), result: NAME.into(), locked: false, dirty: false, code: false, form: String::new() };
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
                let (next, gx) = l.vertical(&pos, goal, dir, 0).unwrap();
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
