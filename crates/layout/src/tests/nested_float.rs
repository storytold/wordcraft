//! Floating tables nested in a table cell: what they keep clear of, and what keeps clear of them.
//! The geometry follows Word's PDFs of docxide-pdf's nested float fixtures; the documents are ours.
use super::*;
use wordcraft_doc::para_block;
use wordcraft_doc::props::{LineSpacing, TableFloat};

const LINE: f32 = 20.0;

/// A paragraph one exact 20 pt line tall, or `lines` single-spaced lines of the test font.
fn para(text: &str, lines: Option<f32>) -> Arc<Block> {
    let mut p = Paragraph::with_text(text, Default::default());
    p.props.space_after = Some(0.0);
    p.props.line_spacing = Some(lines.map_or(LineSpacing::Exactly(LINE), LineSpacing::Multiple));
    para_block(p)
}

fn table(width: f32, margin: f32, blocks: Vec<Arc<Block>>) -> Table {
    let mut t = Table::new(1, 1, width);
    t.props.style = None;
    t.props.width = Some(width);
    t.props.fixed = true;
    t.props.cell_margins = Some([0.0, margin, 0.0, margin]);
    t.rows[0].cells[0].blocks = blocks;
    t
}

/// A floating table `width` wide holding `text`, `(x, y)` from its anchor, 9 pt from text beside it.
fn float(text: &str, width: f32, margin: f32, (x, y): (f32, f32), overlap: bool) -> Arc<Block> {
    let mut t = table(width, margin, vec![para(text, None)]);
    t.props.float =
        Some(TableFloat { h_rel: Anchor::Margin, v_rel: Anchor::Paragraph, x, y, dist: [9.0, 0.0, 9.0, 0.0], overlap, ..Default::default() });
    Arc::new(Block::Table(t))
}

/// The document with `blocks` in a cell 200 pt wide, `margin` its left and right margins, "Below"
/// after it, laid out in compatibility mode `mode`.
fn cell(mode: u32, margin: f32, blocks: Vec<Arc<Block>>) -> DocLayout {
    crate::test_fonts();
    let mut d = Document::new();
    d.settings.compat_mode = Some(mode);
    d.body = vec![Arc::new(Block::Table(table(200.0, margin, blocks))), para("Below", None)];
    lay(&d)
}

/// Where the paragraph at `path` starts, and its first line's top.
fn at(l: &DocLayout, path: &[u32]) -> (f32, f32) {
    let found = para_at(l, path);
    let &[(x, y, _)] = found.as_slice() else { panic!("{path:?}: {found:?}") };
    (x, y)
}

/// The path of the text of the table at block `i` of the cell.
fn inside(i: u32) -> [u32; 7] {
    [0, 0, 0, i, 0, 0, 0]
}

/// docxide-pdf `nested-adjacent-*` and `nested-negative-*`: a table raised over the line before it
/// stays where it is and the line goes below it, taking what is anchored after it along; the cell
/// still ends with its last table.
#[test]
fn a_line_a_nested_table_is_raised_over_goes_below_it() {
    let blocks =
        || vec![para("Lead", None), float("First", 200.0, 0.0, (0.0, -2.0), false), float("Second", 200.0, 0.0, (0.0, 5.0), false), para("", None)];
    for mode in [12, 15] {
        let l = cell(mode, 0.0, blocks());
        let (lead, first, second, below) = (at(&l, &[0, 0, 0, 0]).1, at(&l, &inside(1)).1, at(&l, &inside(2)).1, at(&l, &[1]).1);
        assert!((lead - first - LINE).abs() < 0.01, "mode {mode}: the line at {lead} goes right below the table at {first}");
        assert!((second - lead - LINE - 5.0).abs() < 0.01, "mode {mode}: the next table at {second} is anchored below the line at {lead}");
        assert!((below - second - LINE).abs() < 0.01, "mode {mode}: the cell ends with its last table: {below}, {second}");
    }
    // Raised into the extra room of 1.5 line spacing only, the table touches no text.
    let l = cell(15, 0.0, vec![para("Lead", Some(1.5)), float("First", 200.0, 0.0, (0.0, -2.0), false), para("", None)]);
    let (lead, first, below) = (at(&l, &[0, 0, 0, 0]).1, at(&l, &inside(1)).1, at(&l, &[1]).1);
    assert!(lead < first, "the line at {lead} stays above the table at {first}");
    assert!((below - first - LINE).abs() < 0.01, "the empty end mark takes no line below the table: {below}, {first}");
    // With room beside the table the line keeps its height and goes there.
    let l = cell(15, 0.0, vec![para("Lead", None), float("First", 100.0, 0.0, (0.0, -2.0), false), para("", None)]);
    let ((x, lead), (left, first)) = (at(&l, &[0, 0, 0, 0]), at(&l, &inside(1)));
    assert!(lead < first && x > left + 100.0, "beside the table at {left}, {first}: {x}, {lead}");
}

/// A cell's empty end mark loses its line below a raised table only when the text before it went
/// below that table: text that wraps on beside it leaves the mark a line of its own.
#[test]
fn an_end_mark_after_text_wrapping_beside_a_raised_table_keeps_its_line() {
    // Each word fills its line; the last goes beside the table and on to a line more.
    let word = "m".repeat(9);
    let lead = para(&format!("{word} {word} {word} mm"), None);
    let below = |tail: Vec<Arc<Block>>| at(&cell(15, 0.0, [vec![lead.clone(), float("In", 100.0, 0.0, (0.0, -2.0), false)], tail].concat()), &[1]).1;
    let (marked, texted) = (below(vec![para("", None)]), below(vec![para("End", None)]));
    assert!((marked - texted).abs() < 0.01, "the row ends at {marked}, with text in the mark's place at {texted}");
}

/// docxide-pdf `nested-final-mark-modern-y-33-n1`: a table raised out of the top of its cell stays
/// at the cell's top; one that fits in the cell's top margin is raised into it.
#[test]
fn a_nested_table_is_not_raised_above_its_cells_top() {
    crate::test_fonts();
    let raised = |margin: f32, y: f32| {
        let mut outer = table(200.0, 0.0, vec![float("In", 100.0, 0.0, (0.0, y), false), para("", None)]);
        outer.props.cell_margins = Some([margin, 0.0, 0.0, 0.0]);
        let mut d = Document::new();
        d.body = vec![Arc::new(Block::Table(outer)), para("Below", None)];
        at(&lay(&d), &inside(0)).1
    };
    assert!((raised(0.0, -5.0) - raised(0.0, 0.0)).abs() < 0.01, "raised out of the cell: {}", raised(0.0, -5.0));
    assert!((raised(10.0, -50.0) - raised(0.0, 0.0)).abs() < 0.01, "raised past the margin: {}", raised(10.0, -50.0));
    assert!((raised(10.0, -5.0) - raised(10.0, 0.0) + 5.0).abs() < 0.01, "raised into the margin: {}", raised(10.0, -5.0));
}

/// docxide-pdf `case139` and `case144`, which differ only in `w:tblOverlap`.
#[test]
fn nested_tables_keep_apart_whether_they_may_overlap_or_not() {
    let tops = |overlap: bool| {
        let l =
            cell(15, 0.0, vec![float("First", 150.0, 0.0, (0.0, 0.0), overlap), float("Second", 150.0, 0.0, (0.0, 5.0), overlap), para("", None)]);
        (at(&l, &inside(0)), at(&l, &inside(1)))
    };
    let (first, second) = tops(true);
    assert!(second.1 >= first.1 + LINE - 0.01, "second at {second:?}, first at {first:?}");
    assert_eq!((first, second), tops(false));
}
