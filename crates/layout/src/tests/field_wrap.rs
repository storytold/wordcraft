//! Header tables built in the test. No external documents or image assets are used.
use super::*;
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
