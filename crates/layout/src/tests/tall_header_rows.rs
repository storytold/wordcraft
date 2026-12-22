//! Header rows (Repeat Header Rows) that are taller than a page, or leave the rows below them no
//! room, in a table in the body: where they break, and on which pages they repeat. No line of the
//! table may be left out. Every expected page is Word's own (Word for Windows 16.0.20625, exported
//! to PDF, the same tables with lines of exactly 20 pt and borders of 0.5 pt), except where a test
//! says that Word runs text off the page.
use crate::*;
use wordcraft_doc::para::LINE_BREAK;
use wordcraft_doc::props::{HeightRule, LineSpacing};
use wordcraft_doc::section::SectionStart;
use wordcraft_doc::{Pos, Row, Table, para_block};

fn line(text: &str, height: f32) -> Arc<Block> {
    paragraph(text, height, 1)
}

/// A paragraph of `n` lines `{label}{first}`, … each exactly `height` points high.
fn paragraph(text: &str, height: f32, n: usize) -> Arc<Block> {
    let (label, first) = text.split_at(1);
    let first: usize = first.parse().unwrap();
    let text = (first..first + n).map(|i| format!("{label}{i}")).collect::<Vec<_>>().join(&LINE_BREAK.to_string());
    let mut p = Paragraph::with_text(&text, Default::default());
    p.props.space_before = Some(0.0);
    p.props.space_after = Some(0.0);
    p.props.widow_control = Some(n > 1);
    p.props.line_spacing = Some(LineSpacing::Exactly(height));
    para_block(p)
}

/// One-line paragraphs `{label}1`, `{label}2`, … each exactly 20 pt high.
fn lines(label: &str, n: usize) -> Vec<Arc<Block>> {
    (1..=n).map(|i| line(&format!("{label}{i}"), 20.0)).collect()
}

/// A row with a cell for each of `cells`.
fn cells(cells: Vec<Vec<Arc<Block>>>) -> Row {
    let mut t = Table::new(1, cells.len(), 200.0);
    for (cell, blocks) in t.rows[0].cells.iter_mut().zip(cells) {
        cell.blocks = blocks;
    }
    t.rows.remove(0)
}

/// A one-cell row of `n` lines.
fn body(label: &str, n: usize) -> Row {
    cells(vec![lines(label, n)])
}

fn header(label: &str, n: usize) -> Row {
    as_header(body(label, n))
}

fn as_header(mut r: Row) -> Row {
    r.props.header = true;
    r
}

fn cant_split(mut r: Row) -> Row {
    r.props.cant_split = true;
    r
}

fn high(mut r: Row, height: f32, rule: HeightRule) -> Row {
    r.props.height = Some(height);
    r.props.height_rule = rule;
    r
}

/// `rows`, then rows of `n` lines each labelled by one of `labels`.
fn then(mut rows: Vec<Row>, labels: &str, n: usize) -> Vec<Row> {
    rows.extend(labels.chars().map(|l| body(&l.to_string(), n)));
    rows
}

/// A table of `rows` with `room` points left above the page's end (648: at its top), and a line
/// below it.
fn document(rows: Vec<Row>, room: f32, mode: u32) -> Document {
    let mut d = Document::new();
    d.body.clear();
    d.settings.compat_mode = Some(mode);
    let fill = d.last_section.text_height() - room;
    if fill > 0.0 {
        d.body.push(line("X1", fill));
    }
    let mut t = Table::new(1, rows[0].cells.len(), 200.0);
    t.rows = rows;
    d.body.push(Arc::new(Block::Table(t)));
    d.body.push(line("Z1", 20.0));
    d
}

/// The lines of each page column by column, a run of them as `H1-6`; columns after the first
/// start with `/`.
fn pages(d: &Document) -> String {
    let mut c = LayoutCache::new();
    let l = layout(d, &mut c, &LayoutOptions::default());
    let columns = d.last_section.column_boxes();
    let page = |pg: &Page| {
        let mut on: Vec<(usize, f32, f32, String)> = Vec::new();
        for it in &pg.items {
            let Placed::Lines { story: StoryRef::Body, path, x, y, l0, l1, para, .. } = it else { continue };
            let Some(p) = d.para(StoryRef::Body, path) else { continue };
            let from = x - d.last_section.margin_left;
            let col = columns.iter().filter(|(left, _)| *left > 0.0 && from >= left - 10.0).count();
            for (i, text) in p.text.split(LINE_BREAK).enumerate().take(*l1).skip(*l0) {
                // Into the bottom margin, as Word, but not off the paper.
                let bottom = crate::page::item_bottom(*y, para, *l0, i + 1).unwrap_or(f32::INFINITY);
                assert!(bottom <= pg.h + 0.01, "{text} runs off the page to {bottom}");
                on.push((col, *y + i as f32, *x, text.to_string()));
            }
        }
        on.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.total_cmp(&b.1)).then(a.2.total_cmp(&b.2)));
        let mut runs: Vec<(usize, String, usize, usize)> = Vec::new();
        for (col, _, _, text) in on.into_iter().filter(|l| !l.3.is_empty()) {
            let (label, n) = text.split_at(1);
            let n: usize = n.parse().unwrap();
            match runs.iter_mut().find(|(c, l, _, last)| *c == col && l == label && *last + 1 == n) {
                Some(run) => run.3 = n,
                None => runs.push((col, label.to_string(), n, n)),
            }
        }
        let mut last = 0;
        let mut out = Vec::new();
        for (col, l, a, b) in runs {
            if col != last {
                out.push("/".to_string());
                last = col;
            }
            out.push(if a == b { format!("{l}{a}") } else { format!("{l}{a}-{b}") });
        }
        out.join(" ")
    };
    l.pages.iter().map(page).collect::<Vec<_>>().join(" | ")
}

/// [`pages`] of a table that starts a page, in Word 2013 layout.
fn modern(rows: Vec<Row>) -> String {
    pages(&document(rows, 648.0, 15))
}

/// The same before Word 2013 layout.
fn legacy(rows: Vec<Row>) -> String {
    pages(&document(rows, 648.0, 14))
}

#[test]
fn a_header_row_taller_than_a_page_breaks_where_the_page_ends_and_does_not_repeat() {
    let two = || vec![header("H", 40), body("B", 2)];
    assert_eq!(modern(two()), "H1-32 | H33-40 B1-2 Z1");
    assert_eq!(modern(vec![header("H", 70), body("B", 2)]), "H1-32 | H33-64 | H65-70 B1-2 Z1", "over two pages");
    assert_eq!(modern(vec![header("H", 40)]), "H1-32 | H33-40 Z1", "a table's only row");
    assert_eq!(modern(vec![cant_split(header("H", 40)), body("B", 2)]), "H1-32 | H33-40 B1-2 Z1", "can't split");
    assert_eq!(pages(&document(two(), 130.0, 15)), "X1 | H1-32 | H33-40 B1-2 Z1", "it starts a page of its own");
    assert_eq!(pages(&document(two(), 10.0, 15)), "X1 | H1-32 | H33-40 B1-2 Z1");
    let one = vec![as_header(cells(vec![vec![paragraph("H1", 20.0, 33)]])), body("B", 2)];
    assert_eq!(modern(one), "H1-31 | H32-33 B1-2 Z1", "widow control applies in it");
}

#[test]
fn a_header_row_taller_than_a_page_leaves_every_body_row_its_place() {
    let rows = then(vec![header("H", 40)], "BCDEFGK", 9);
    assert_eq!(modern(rows), "H1-32 | H33-40 B1-9 C1-9 D1-6 | D7-9 E1-9 F1-9 G1-9 K1-2 | K3-9 | Z1");
    assert_eq!(modern(vec![header("H", 40), body("B", 40)]), "H1-32 | H33-40 B1-24 | B25-40 | Z1");
}

#[test]
fn each_cell_of_a_tall_header_row_goes_on_in_its_own_column() {
    let head = as_header(cells(vec![lines("H", 40), lines("I", 34)]));
    let rows = vec![head, cells(vec![lines("B", 20), lines("C", 30)]), cells(vec![lines("D", 9), lines("E", 1)])];
    let d = document(rows, 648.0, 15);
    let l = layout(&d, &mut LayoutCache::new(), &LayoutOptions::default());
    // Every line is drawn once, and the caret finds each of them on the page it is on.
    for (cell, n) in [(0u32, 40usize), (1, 34)] {
        for k in 0..n {
            let at = Pos { story: StoryRef::Body, path: Path(vec![0, 0, cell, k as u32]), off: 0 };
            let caret = l.caret(&at).unwrap_or_else(|| panic!("no caret in line {} of cell {cell}", k + 1));
            assert_eq!(caret.page, usize::from(k >= 32), "line {} of cell {cell}", k + 1);
            assert_eq!(l.hit(caret.page, caret.x, caret.top + 5.0, StoryRef::Body).map(|h| h.path), Some(at.path.clone()), "a click there");
        }
    }
}

#[test]
fn header_rows_taller_than_a_page_together_break_between_them_and_do_not_repeat() {
    let long = || then(vec![header("H", 20), header("I", 20)], "BCDEFGK", 9);
    assert_eq!(modern(long()), "H1-20 | I1-20 B1-9 C1-3 | C4-9 D1-9 E1-9 F1-8 | F9 G1-9 K1-9 | Z1");
    assert_eq!(legacy(long()), "H1-20 | I1-20 B1-9 C1-3 | C4-9 D1-9 E1-9 F1-8 | F9 G1-9 K1-9 Z1");
    // One of them taller than a page.
    assert_eq!(modern(vec![header("H", 2), header("I", 40), body("B", 2)]), "H1-2 | I1-32 | I33-40 B1-2 Z1");
    assert_eq!(modern(vec![header("H", 40), header("I", 2), body("B", 2)]), "H1-32 | H33-40 I1-2 B1-2 Z1");
    assert_eq!(modern(vec![header("H", 40), header("I", 40), body("B", 2)]), "H1-32 | H33-40 | I1-32 | I33-40 B1-2 Z1");
}

#[test]
fn header_rows_repeat_only_where_the_rows_go_on_under_them_in_word_2013_layout() {
    // Room for a line under them: they repeat on every page, as before.
    let rows = then(vec![header("H", 16), header("I", 15)], "B", 3);
    assert_eq!(modern(rows), "H1-16 I1-15 B1 | H1-16 I1-15 B2 | H1-16 I1-15 B3 | Z1");
    // No room for one.
    let full = || then(vec![header("H", 16), header("I", 16)], "BCDE", 3);
    assert_eq!(modern(full()), "H1-16 I1-16 | B1-3 C1-3 D1-3 E1-3 | Z1");
    // Rows that don't split and don't fit under them.
    let whole = |r: fn(Row) -> Row| {
        let mut rows = vec![header("H", 30)];
        rows.extend(["B", "C", "D"].map(|l| r(body(l, 4))));
        rows
    };
    assert_eq!(modern(whole(cant_split)), "H1-30 | B1-4 C1-4 D1-4 | Z1");
    assert_eq!(modern(whole(|r| high(r, 80.0, HeightRule::Exact))), "H1-30 | B1-4 C1-4 D1-4 | Z1");
    let least = |l| high(body(l, 4), 400.0, HeightRule::AtLeast);
    assert_eq!(modern(vec![header("H", 20), least("B"), least("C")]), "H1-20 | B1-4 | C1-4 | Z1");
    // They repeat again where the rows can go on under them.
    let mut rows = whole(cant_split);
    rows.push(body("E", 24));
    assert_eq!(modern(rows), "H1-30 | B1-4 C1-4 D1-4 E1-20 | H1-30 E21-22 | H1-30 E23-24 | Z1");
}

#[test]
fn widow_control_counts_for_whether_the_header_rows_repeat() {
    let para = |l: &str, n| cells(vec![vec![paragraph(&format!("{l}1"), 20.0, n)]]);
    // Room for two lines: neither three lines nor the last three of five go on under them.
    assert_eq!(modern(vec![header("H", 30), para("B", 3), para("C", 3)]), "H1-30 | B1-3 C1-3 | Z1");
    assert_eq!(modern(vec![header("H", 30), para("B", 5), para("C", 5)]), "H1-30 B1-2 | B3-5 C1-5 | Z1");
    assert_eq!(modern(vec![header("H", 30), para("B", 4)]), "H1-30 B1-2 | H1-30 B3-4 | Z1");
    assert_eq!(modern(vec![header("H", 31), para("B", 40)]), "H1-31 | B1-32 | B33-40 | Z1");
}

#[test]
fn a_page_without_the_header_rows_splits_the_rows_that_cant() {
    let short = |l: &str| cant_split(body(l, 5));
    let rows = vec![header("H", 10), cant_split(body("B", 30)), short("C"), short("D")];
    assert_eq!(modern(rows), "H1-10 | B1-30 C1-2 | H1-10 C3-5 D1-5 Z1");
    // What is left of such a row has to fit under them whole.
    let rows = vec![header("H", 25), cant_split(body("B", 20)), cant_split(body("C", 20))];
    assert_eq!(modern(rows), "H1-25 | B1-20 C1-12 | C13-20 | Z1");
    let rows = ["B", "C", "D"].map(|l| cant_split(body(l, 20)));
    let rows: Vec<Row> = std::iter::once(header("H", 20)).chain(rows).collect();
    assert_eq!(modern(rows), "H1-20 | B1-20 C1-12 | H1-20 C13-20 | D1-20 | Z1");
    // A row of an exact height still moves on.
    let rows = vec![header("H", 10), cant_split(body("B", 30)), high(body("C", 5), 100.0, HeightRule::Exact)];
    assert_eq!(modern(rows), "H1-10 | B1-30 | H1-10 C1-5 Z1");
}

#[test]
fn a_header_row_of_a_set_height_taller_than_a_page() {
    // An exact row never splits, as in the body.
    let exact = || vec![high(header("H", 4), 800.0, HeightRule::Exact), body("B", 2)];
    assert_eq!([modern(exact()), legacy(exact())], ["H1-4 | B1-2 | Z1", "H1-4 | B1-2 Z1"]);
    let least = || vec![high(header("H", 4), 800.0, HeightRule::AtLeast), body("B", 2)];
    assert_eq!([modern(least()), legacy(least())], ["H1-4 | B1-2 | Z1", "H1-4 | B1-2 Z1"]);
    let least = vec![high(header("H", 40), 200.0, HeightRule::AtLeast), body("B", 2)];
    assert_eq!(modern(least), "H1-32 | H33-40 B1-2 Z1");
}

#[test]
fn a_table_of_only_header_rows_goes_on_together_in_word_2013_layout() {
    let short = || ["H", "I", "J"].map(|l| header(l, 4)).to_vec();
    let at = |rows, mode| pages(&document(rows, 130.0, mode));
    assert_eq!([at(short(), 15), at(short(), 14)], ["X1 | H1-4 I1-4 J1-4 Z1", "X1 H1-4 | I1-4 J1-4 Z1"]);
    let tall = || vec![header("H", 4), header("I", 30)];
    assert_eq!([at(tall(), 15), at(tall(), 14)], ["X1 | H1-4 | I1-30 Z1", "X1 H1-4 | I1-30 Z1"], "more than a page");
    let fits = || ["H", "I", "J"].map(|l| header(l, 2)).to_vec();
    assert_eq!([at(fits(), 15), at(fits(), 14)], ["X1 H1-2 I1-2 J1-2 | Z1"; 2]);
    assert_eq!([modern(vec![header("H", 20), header("I", 20)]), legacy(vec![header("H", 20), header("I", 20)])], ["H1-20 | I1-20 Z1"; 2]);
}

#[test]
fn a_kept_row_stays_under_the_header_rows_that_start_a_page_in_word_2013_layout() {
    let kept = || {
        let mut b = body("B", 4);
        if let Some(Block::Para(p)) = b.cells[0].blocks.first_mut().map(Arc::make_mut) {
            p.props.keep_next = Some(true);
        }
        vec![header("H", 20), b, cant_split(body("C", 20)), body("D", 9)]
    };
    assert_eq!(modern(kept()), "H1-20 B1-4 | C1-20 D1-9 | Z1");
    assert!(legacy(kept()).starts_with("H1-20 | H1-20 B1-4 | "), "{}", legacy(kept()));
}

/// Before Word 2013 layout Word never breaks a header row: what doesn't fit the paper is lost
/// (`H1-36 | B1-2 Z1` here). It breaks here. Header rows that fit a page repeat even above a row
/// that then runs off the paper (`H1-32 | H1-32 B1-4 | Z1`). Here they don't.
#[test]
fn no_line_is_lost_before_word_2013_layout() {
    assert_eq!(legacy(vec![header("H", 40), body("B", 2)]), "H1-32 | H33-40 B1-2 Z1");
    assert_eq!(legacy(vec![header("H", 2), header("I", 40), body("B", 2)]), "H1-2 | I1-32 | I33-40 B1-2 Z1");
    assert_eq!(legacy(vec![header("H", 32), body("B", 9)]), "H1-32 | B1-9 Z1");
    let exact = |l| high(body(l, 20), 400.0, HeightRule::Exact);
    assert_eq!(legacy(vec![header("H", 20), exact("B"), exact("C")]), "H1-20 | B1-20 | C1-20 Z1");
}

/// What Word shows whole in the bottom margin is there here too.
#[test]
fn a_row_may_run_into_the_bottom_margin_before_word_2013_layout() {
    assert_eq!(legacy(vec![header("H", 33), body("B", 2)]), "H1-33 | B1-2 Z1");
    assert_eq!(legacy(vec![header("H", 32), body("B", 2)]), "H1-32 | H1-32 B1-2 | Z1");
    let rows = ["B", "C"].map(|l| cant_split(body(l, 4)));
    let rows: Vec<Row> = std::iter::once(header("H", 30)).chain(rows).collect();
    assert_eq!(legacy(rows), "H1-30 | H1-30 B1-4 | H1-30 C1-4 | Z1");
}

#[test]
fn a_row_marked_as_a_header_row_below_an_ordinary_one() {
    let rows = || vec![body("B", 25), header("H", 12), body("C", 2)];
    assert_eq!(modern(rows()), "B1-25 H1-7 | H8-12 C1-2 Z1", "like any row");
    assert_eq!(legacy(rows()), "B1-25 | H1-12 C1-2 Z1", "it stays whole");
    // It starts a page: the table's header row doesn't repeat above it.
    let rows = || then(vec![header("H", 2), body("B", 25), header("I", 12)], "CDEFG", 9);
    assert_eq!(modern(rows()), "H1-2 B1-25 I1-5 | H1-2 I6-12 C1-9 D1-9 E1-5 | H1-2 E6-9 F1-9 G1-9 Z1");
    assert_eq!(legacy(rows()), "H1-2 B1-25 | I1-12 C1-9 D1-9 E1-2 | H1-2 E3-9 F1-9 G1-9 Z1");
    // Taller than a page, Word runs it off the page before Word 2013 layout.
    let rows = vec![body("B", 1), header("H", 40), body("C", 2)];
    assert_eq!(legacy(rows), "B1 | H1-32 | H33-40 C1-2 Z1");
}

#[test]
fn a_paragraph_kept_with_the_table_needs_the_first_header_row_before_word_2013_layout() {
    let kept = |mode| {
        let mut d = document(vec![header("H", 4), header("I", 20)], 130.0, mode);
        d.body.insert(1, line("T1", 20.0));
        if let Block::Para(p) = Arc::make_mut(&mut d.body[1]) {
            p.props.keep_next = Some(true);
        }
        pages(&d)
    };
    assert_eq!([kept(15), kept(14)], ["X1 | T1 H1-4 I1-20 Z1", "X1 T1 H1-4 | I1-20 Z1"]);
}

/// In columns, Word 2013 layout goes on to a new page, not to the next column, where header rows
/// break or are left off.
#[test]
fn header_rows_that_break_in_columns_go_on_to_a_new_page() {
    let columns = |rows, room, mode| {
        let mut d = document(rows, room, mode);
        d.last_section.columns.count = 2;
        pages(&d)
    };
    assert_eq!(columns(vec![header("H", 40), body("B", 2)], 648.0, 15), "H1-32 | H33-40 B1-2 Z1");
    let two = || vec![header("H", 20), header("I", 20), body("B", 2)];
    assert_eq!([columns(two(), 648.0, 15), columns(two(), 648.0, 14)], ["H1-20 | I1-20 B1-2 Z1", "H1-20 / I1-20 B1-2 Z1"]);
    let whole = || vec![header("H", 30), cant_split(body("B", 4))];
    assert_eq!(columns(whole(), 648.0, 15), "H1-30 | B1-4 | Z1");
    assert_eq!(columns(whole(), 130.0, 15), "X1 | H1-30 | B1-4 | Z1");
    // Where the rows go on under them, the next column is used as before.
    let fits = then(vec![header("H", 10)], "BCDE", 9);
    assert_eq!(columns(fits, 648.0, 15), "H1-10 B1-9 C1-9 D1-4 / H1-10 D5-9 E1-9 Z1");
}

/// Two columns in a section that starts lower on the page, so the next column is shorter than a
/// page. Where the row after the header rows can't go on under them in that column, Word 2013
/// layout goes on to a new page, and repeats them there where the row goes on under them on it
/// (Word measured, modes 15 and 14).
#[test]
fn header_rows_repeat_on_the_new_page_after_a_column_too_short_for_them() {
    let columns = |rows: Vec<Row>, mode| {
        let mut d = document(rows, 348.0, mode);
        let mut one = d.last_section.clone();
        one.columns.count = 1;
        if let Some(Block::Para(p)) = d.body.first_mut().map(Arc::make_mut) {
            p.section = Some(Box::new(one));
        }
        d.last_section.columns.count = 2;
        d.last_section.start = SectionStart::Continuous;
        pages(&d)
    };
    let rows = |c: usize, more: &str| {
        let mut rows = vec![header("H", 5), cant_split(body("B", 10)), cant_split(body("C", c)), body("D", 2)];
        rows.extend(more.chars().map(|l| cant_split(body(&l.to_string(), 9))));
        rows
    };
    for mode in [15, 14] {
        assert_eq!(columns(rows(13, ""), mode), "X1 H1-5 B1-10 | H1-5 C1-13 D1-2 Z1", "mode {mode}");
        assert_eq!(columns(rows(13, "EFG"), mode), "X1 H1-5 B1-10 | H1-5 C1-13 D1-2 E1-9 / H1-5 F1-9 G1-9 Z1", "mode {mode}");
        let two = vec![header("H", 3), header("I", 2), cant_split(body("B", 10)), cant_split(body("C", 13)), body("D", 2)];
        assert_eq!(columns(two, mode), "X1 H1-3 I1-2 B1-10 | H1-3 I1-2 C1-13 D1-2 Z1", "mode {mode}");
        // Room for the row under them in the next column, as before.
        assert_eq!(columns(rows(12, ""), mode), "X1 H1-5 B1-10 / H1-5 C1-12 | H1-5 D1-2 Z1", "mode {mode}");
    }
    // Where the row doesn't go on under them on the new page either, they are left off it.
    assert_eq!(columns(rows(30, ""), 15), "X1 H1-5 B1-10 | C1-30 D1-2 | Z1");
    assert_eq!(columns(rows(30, ""), 14), "X1 H1-5 B1-10 | H1-5 C1-30 / H1-5 D1-2 Z1");
}

/// A drawing turned in a row that can't split, below the header rows: it can run into the bottom
/// margin before Word 2013 layout like text, but where it would run off the paper turned, the row
/// breaks.
#[test]
fn a_turned_drawing_in_a_row_that_cant_split_stays_on_the_paper() {
    use wordcraft_doc::para::{Anchor, Float, InlineObject, ShapeKind, Wrap};
    // 560 pt of text, more than the 548 pt under the header row, all of it on the paper (620 pt).
    let mut d = document(vec![header("H", 5), cant_split(body("B", 28)), body("C", 2)], 648.0, 14);
    // In front of the text 540 pt down, 150 × 50 turned a quarter: its box ends at 590 pt, turned
    // it ends at 640 pt, off the paper.
    let float = Float { wrap: Wrap::InFrontOfText, h_rel: Anchor::Column, v_rel: Anchor::Paragraph, y: 540.0, rot: 90.0, ..Default::default() };
    let shape = InlineObject::Shape {
        kind: ShapeKind::Rectangle,
        w: 150.0,
        h: 50.0,
        fill: None,
        stroke: None,
        stroke_width: 1.0,
        float,
        story: None,
        effects: Default::default(),
        freeform: None,
        extra: Default::default(),
    };
    let at = Pos { story: StoryRef::Body, path: Path(vec![0, 1, 0, 0]), off: 0 };
    d.insert_object(&at, shape, &Default::default()).unwrap();
    let l = layout(&d, &mut LayoutCache::new(), &LayoutOptions::default());
    let mut shapes = 0;
    for pg in &l.pages {
        for it in &pg.items {
            if let Placed::Shape { rect, spin, .. } = it {
                shapes += 1;
                let turned = spin.bounds(*rect);
                assert!(turned.bottom() <= pg.h + 0.01, "the turned shape ends at {} on a {} page (box to {})", turned.bottom(), pg.h, rect.bottom());
            }
        }
    }
    assert_eq!(shapes, 1);
}

/// Nothing fits on any page, or almost nothing: layout ends, with every row on a page.
#[test]
fn rows_that_never_fit_do_not_run_away() {
    for mode in [15, 14] {
        for header_height in [647.0, 648.0, 700.0, 5000.0] {
            for row_height in [1.0, 647.0, 700.0, 5000.0] {
                for rule in [HeightRule::Exact, HeightRule::AtLeast] {
                    let mut rows = vec![high(header("H", 1), header_height, rule), high(header("I", 1), header_height, rule)];
                    rows.extend(["B", "C", "D"].map(|l| high(cant_split(body(l, 1)), row_height, rule)));
                    let got = pages(&document(rows, 648.0, mode));
                    assert!(got.split(" | ").count() <= 7, "{got}");
                    for row in ["H1", "I1", "B1", "C1", "D1", "Z1"] {
                        assert_eq!(got.matches(row).count(), 1, "{row} once in {got} ({mode}, {header_height}, {row_height}, {rule:?})");
                    }
                }
            }
        }
    }
}
