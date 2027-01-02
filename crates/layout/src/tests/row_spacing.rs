//! Paragraph spacing in the cells of a row that meets the end of a page. The rules were measured
//! in Word for Windows 16.0 (compatibility modes 14 and 15) and written down as a behaviour
//! specification; the tables here are our own. The specification says nothing about paragraph
//! borders and shading, exact rows of nested tables, what spacing past the end
//! of a page leaves for the next one, or text aligned beside such spacing: the tests of those pin
//! our own choices, not checked in Word.
use super::footnote;
use crate::*;
use wordcraft_doc::props::{Border, BorderStyle, Borders, CellPicture, HeightRule, LineSpacing, PictureRepeat, Rgb, TextDirection, VAlign, VMerge};
use wordcraft_doc::{Row, Table, para_block};

/// Every line is this tall, so 36 of them fill a page.
const LINE: f32 = 18.0;

/// A paragraph of `lines` lines named after it: `B1`, `B2`, …, from `from`.
#[derive(Clone)]
struct Para {
    name: &'static str,
    from: usize,
    lines: usize,
    before: f32,
    after: f32,
    widow: bool,
}

fn para(name: &'static str, from: usize) -> Para {
    Para { name, from, lines: 1, before: 0.0, after: 0.0, widow: false }
}

/// `n` one-line paragraphs.
fn paras(name: &'static str, n: usize) -> Vec<Para> {
    (1..=n).map(|i| para(name, i)).collect()
}

impl Para {
    fn before(self, before: f32) -> Para {
        Para { before, ..self }
    }

    fn after(self, after: f32) -> Para {
        Para { after, ..self }
    }

    fn block(&self) -> Arc<Block> {
        let text: Vec<String> = (self.from..self.from + self.lines).map(|i| format!("{}{i}", self.name)).collect();
        let mut p = Paragraph::with_text(&text.join(&wordcraft_doc::para::LINE_BREAK.to_string()), Default::default());
        p.props.line_spacing = Some(LineSpacing::Exactly(LINE));
        p.props.space_before = Some(self.before);
        p.props.space_after = Some(self.after);
        p.props.widow_control = Some(self.widow);
        para_block(p)
    }
}

/// A table without borders or cell margins, so a row is as tall as its text and its spacing.
fn table(rows: &[&[Vec<Para>]]) -> Table {
    table_of(400.0, rows)
}

fn table_of(width: f32, rows: &[&[Vec<Para>]]) -> Table {
    let mut t = Table::new(rows.len(), rows[0].len(), width);
    t.props.style = None;
    t.props.cell_margins = Some([0.0; 4]);
    for (row, cells) in t.rows.iter_mut().zip(rows) {
        for (cell, paras) in row.cells.iter_mut().zip(*cells) {
            cell.blocks = paras.iter().map(Para::block).collect();
        }
    }
    t
}

/// The lines on each page and how far below the top of the text they start.
type Pages = Vec<Vec<(String, f32)>>;

/// Lay out `t` with `room` points left below the text above it on the page (a whole page when
/// `None`) and the line `Z1` below it. Whatever the spacing, each line but a repeated header's
/// `H` is on one page only, and inside its text area.
fn pages(mode: u32, room: Option<f32>, t: Table) -> Pages {
    let (d, laid) = lay_table(mode, room, t);
    let height = d.last_section.text_height();
    let out = page_lines(&d, &laid);
    let mut names: Vec<&str> = out.iter().flatten().map(|(name, _)| name.as_str()).filter(|name| !name.starts_with('H')).collect();
    let placed = names.len();
    names.sort_unstable();
    names.dedup();
    let written = d.body.iter().map(|b| count_lines(b)).sum::<usize>();
    assert_eq!((placed, names.len()), (written, written), "each line once: {out:?}");
    for (name, y, line) in tall_lines(&d, &laid).iter().flatten() {
        assert!(*y >= -0.01 && y + line <= height + 0.02, "{name}, {line} tall, runs off the text area: {out:?}");
    }
    out
}

/// The lines `laid` has on each page.
fn page_lines(d: &Document, laid: &DocLayout) -> Pages {
    let lines = tall_lines(d, laid);
    lines.into_iter().map(|page| page.into_iter().map(|(name, y, _)| (name, y)).collect()).collect()
}

/// [`page_lines`] with how tall each line is.
fn tall_lines(d: &Document, laid: &DocLayout) -> Vec<Vec<(String, f32, f32)>> {
    laid.pages
        .iter()
        .map(|page| {
            let mut lines = Vec::new();
            for item in &page.items {
                let Placed::Lines { story, path, para, l0, l1, y, .. } = item else { continue };
                let text = &d.para(*story, path).expect("a paragraph").text;
                let first = para.lines[*l0].top;
                for line in &para.lines[*l0..*l1] {
                    let name = text[line.start..line.stop].trim_matches(|c: char| !c.is_alphanumeric());
                    if !name.is_empty() {
                        lines.push((name.to_string(), y + line.top - first - page.body.y, line.height));
                    }
                }
            }
            lines.sort_by(|a, b| a.0[..1].cmp(&b.0[..1]).then(a.1.total_cmp(&b.1)));
            lines
        })
        .collect()
}

fn lay_table(mode: u32, room: Option<f32>, t: Table) -> (Document, DocLayout) {
    lay_changed(mode, room, t, |_| {})
}

/// [`lay_table`] with the document changed by `f`.
fn lay_changed(mode: u32, room: Option<f32>, t: Table, f: impl FnOnce(&mut Document)) -> (Document, DocLayout) {
    crate::test_fonts();
    let mut d = Document::from_text("");
    d.settings.compat_mode = Some(mode);
    let height = d.last_section.text_height();
    d.body = vec![Arc::new(Block::Table(t)), para("Z", 1).block()];
    if let Some(room) = room {
        let mut filler = Paragraph::default();
        filler.props.line_spacing = Some(LineSpacing::Exactly(height - room));
        filler.props.space_after = Some(0.0);
        d.body.insert(0, para_block(filler));
    }
    f(&mut d);
    let laid = layout(&d, &mut LayoutCache::new(), &LayoutOptions::default());
    (d, laid)
}

/// The lines of a block's text, a header's `H` left out.
fn count_lines(b: &Block) -> usize {
    match b {
        Block::Para(p) if p.text.is_empty() || p.text.starts_with('H') => 0,
        Block::Para(p) => p.text.split(wordcraft_doc::para::LINE_BREAK).filter(|line| !line.is_empty()).count(),
        Block::Table(t) => t.rows.iter().flat_map(|r| &r.cells).flat_map(|c| &c.blocks).map(|b| count_lines(b)).sum(),
    }
}

/// The lines on each page, by cell.
fn names(pages: &Pages) -> Vec<String> {
    pages.iter().map(|p| p.iter().map(|(name, _)| name.as_str()).collect::<Vec<_>>().join(" ")).collect()
}

fn top(pages: &Pages, name: &str) -> f32 {
    pages.iter().flatten().find(|(n, _)| n == name).map(|(_, y)| *y).expect("a line")
}

fn near(a: f32, b: f32) -> bool {
    (a - b).abs() < 0.05
}

/// A paragraph's last line stays only with the space after it, also above another paragraph.
#[test]
fn a_line_stays_in_a_split_row_only_with_the_space_after_it() {
    for mode in [14, 15] {
        // Room for two lines and 14 pt.
        let split = |after: f32| {
            let b = vec![para("B", 1), para("B", 2).after(after), para("B", 3)];
            pages(mode, Some(2.0 * LINE + 14.0), table(&[&[b, paras("C", 5)]]))
        };
        assert_eq!(names(&split(10.0)), ["B1 B2 C1 C2", "B3 C3 C4 C5 Z1"], "mode {mode}: the space fits");
        let p = split(20.0);
        assert_eq!(names(&p), ["B1 C1 C2", "B2 B3 C3 C4 C5 Z1"], "mode {mode}: the space doesn't fit");
        assert!(near(top(&p, "B3"), LINE + 20.0), "mode {mode}: the space after goes on with its line: {p:?}");
    }
}

/// Spacing that leaves a cell nothing on the page moves its row on, the other cells' text and all.
#[test]
fn a_row_moves_on_whole_when_spacing_leaves_one_of_its_cells_nothing() {
    for mode in [14, 15] {
        for b in [para("B", 1).after(25.0), para("B", 1).before(25.0)] {
            let before = b.before;
            for swap in [false, true] {
                let mut row = [vec![b.clone(), para("B", 2)], paras("C", 4)];
                if swap {
                    row.swap(0, 1);
                }
                // Room for the row above, one line and 14 pt.
                let p = pages(mode, Some(2.0 * LINE + 14.0), table(&[&[paras("A", 1), Vec::new()], &row]));
                assert_eq!(names(&p), ["A1", "B1 B2 C1 C2 C3 C4 Z1"], "mode {mode}, before {before}, swapped {swap}");
                assert!(near(top(&p, "B1"), before) && near(top(&p, "C1"), 0.0), "mode {mode}, swapped {swap}: {p:?}");
            }
        }
        // An empty paragraph is content too.
        let empty = Para { lines: 0, ..para("", 1).after(25.0) };
        let p = pages(mode, Some(LINE + 14.0), table(&[&[vec![empty], paras("C", 3)]]));
        assert_eq!(names(&p), ["", "C1 C2 C3 Z1"], "mode {mode}: an empty paragraph");
    }
}

/// A paragraph that goes on to the next page takes the space before it along, less what the
/// space after the paragraph above already gave on the first page. One that breaks between its
/// lines goes on at the top.
#[test]
fn a_paragraph_moving_on_keeps_its_space_before_at_the_top_of_the_page() {
    for mode in [14, 15] {
        let b = vec![para("B", 1).after(6.0), para("B", 2).before(25.0)];
        let p = pages(mode, Some(LINE + 14.0), table(&[&[b, paras("C", 3)]]));
        assert_eq!(names(&p), ["B1 C1", "B2 C2 C3 Z1"], "mode {mode}");
        assert!(near(top(&p, "B2"), 25.0 - 6.0) && near(top(&p, "C2"), 0.0), "mode {mode}: {p:?}");
        assert!(near(top(&p, "Z1"), 25.0 - 6.0 + LINE), "mode {mode}: the row has room for the space too: {p:?}");

        let b = Para { lines: 3, ..para("B", 1).before(10.0) };
        let p = pages(mode, Some(2.0 * LINE + 14.0), table(&[&[vec![b], paras("C", 3)]]));
        assert_eq!(names(&p), ["B1 B2 C1 C2", "B3 C3 Z1"], "mode {mode}");
        assert!(near(top(&p, "B3"), 0.0), "mode {mode}: {p:?}");
    }
}

/// From compatibility mode 15 widow control takes a second line along with a last line whose
/// space after doesn't fit; before it, a row splits at any line.
#[test]
fn widow_control_counts_the_space_after_in_a_cell_from_mode_15() {
    for (mode, expected) in [(14, ["A1 B1 B2 B3 C1 C2 C3 C4", "B4 C5 Z1"]), (15, ["A1 B1 B2 C1 C2 C3 C4", "B3 B4 C5 Z1"])] {
        let b = Para { lines: 4, widow: true, ..para("B", 1).after(20.0) };
        let p = pages(mode, Some(5.0 * LINE + 14.0), table(&[&[paras("A", 1), Vec::new()], &[vec![b], paras("C", 5)]]));
        assert_eq!(names(&p), expected, "mode {mode}");
    }
    for (mode, expected) in [(14, ["A1 B1 C1 C2", "B2 C3 Z1"]), (15, ["A1", "B1 B2 C1 C2 C3 Z1"])] {
        let b = Para { lines: 2, widow: true, ..para("B", 1).after(20.0) };
        let p = pages(mode, Some(3.0 * LINE + 14.0), table(&[&[paras("A", 1), Vec::new()], &[vec![b], paras("C", 3)]]));
        assert_eq!(names(&p), expected, "mode {mode}: the paragraph starts its cell");
    }
}

/// The text of a cell merged down moves on by itself; an ordinary cell beside it takes the row.
#[test]
fn a_merged_cell_left_nothing_by_its_spacing_does_not_move_its_row() {
    for mode in [14, 15] {
        let split = |b: Para, c: Vec<Para>| {
            let mut t = table(&[&[paras("A", 1), Vec::new()], &[vec![b], c], &[Vec::new(), paras("D", 2)]]);
            t.rows[1].cells[0].props.vmerge = VMerge::Restart;
            t.rows[2].cells[0].props.vmerge = VMerge::Continue;
            names(&pages(mode, Some(2.0 * LINE + 14.0), t))
        };
        assert_eq!(split(para("B", 1).after(25.0), paras("C", 3)), ["A1 C1", "B1 C2 C3 D1 D2 Z1"], "mode {mode}");
        assert_eq!(split(para("B", 1).before(25.0), paras("C", 3)), ["A1 C1", "B1 C2 C3 D1 D2 Z1"], "mode {mode}");
        assert_eq!(split(para("B", 1), vec![para("C", 1).after(25.0)]), ["A1", "B1 C1 D1 D2 Z1"], "mode {mode}");
    }
}

/// At the top of a page a cell's first line stays whatever its spacing, and a space after that
/// runs past the page ends with it: the rest of the row is only the other cells' text.
#[test]
fn a_first_line_at_the_top_of_a_page_stays_whatever_its_spacing() {
    for mode in [14, 15] {
        for (b, room) in [
            (para("B", 1).after(700.0), None),
            (para("B", 1).before(700.0), None),
            (para("B", 1).after(700.0), Some(2.0 * LINE)),
            (para("B", 1).before(700.0), Some(2.0 * LINE)),
        ] {
            let what = format!("mode {mode}, before {}, after {}, room {room:?}", b.before, b.after);
            let p = pages(mode, room, table(&[&[vec![b], paras("C", 40)]]));
            let p = &p[usize::from(room.is_some())..];
            assert_eq!(p.len(), 2, "{what}: {p:?}");
            assert!(p[0].iter().any(|(name, _)| name == "B1") && p[0].iter().any(|(name, _)| name == "C36"), "{what}: {p:?}");
            assert_eq!(names(&p[1..].to_vec()), ["C37 C38 C39 C40 Z1"], "{what}");
        }
        // The next paragraph of the cell goes on, with its own space.
        let b = vec![para("B", 1), para("B", 2).before(700.0)];
        let p = pages(mode, None, table(&[&[b, paras("C", 40)]]));
        assert_eq!(p.len(), 3, "mode {mode}: {p:?}");
        assert!(p[0].iter().any(|(name, _)| name == "C36") && p[1].iter().any(|(name, _)| name == "B2"), "mode {mode}: {p:?}");
        assert!(top(&p, "B2") > 600.0, "mode {mode}: as far down as the page lets it: {p:?}");
    }
}

/// The same holds where a row goes on from the page before.
#[test]
fn a_line_starting_a_continued_cell_stays_whatever_its_spacing() {
    for mode in [14, 15] {
        for b2 in [para("B", 3).after(700.0), para("B", 3).before(700.0)] {
            let b = vec![para("B", 1), para("B", 2), b2];
            let p = pages(mode, Some(2.0 * LINE + 2.0), table(&[&[b, paras("C", 45)]]));
            assert_eq!(names(&p)[0], "B1 B2 C1 C2", "mode {mode}");
            assert_eq!(names(&p)[2], "C39 C40 C41 C42 C43 C44 C45 Z1", "mode {mode}");
        }
    }
}

/// A repeated header doesn't stay alone from mode 15 when spacing moves the row under it on.
#[test]
fn a_header_goes_on_with_a_row_its_spacing_moves_from_mode_15() {
    for (mode, first) in [(14, "H1"), (15, "")] {
        let mut t = table(&[&[paras("H", 1), Vec::new()], &[vec![para("B", 1).after(25.0)], paras("C", 3)]]);
        t.rows[0].props.header = true;
        let p = pages(mode, Some(2.0 * LINE + 14.0), t);
        assert_eq!(names(&p), [first, "B1 C1 C2 C3 H1 Z1"], "mode {mode}");
    }
}

/// `row` and the row of `D1` below it, under `headers` lines of repeated header rows.
fn under_headers(headers: usize, row: &[Vec<Para>]) -> Table {
    let header = |n: usize| (0..row.len()).map(|c| if c == 0 { vec![para("H", n)] } else { Vec::new() }).collect::<Vec<_>>();
    let next = (0..row.len()).map(|c| if c == 1 { paras("D", 1) } else { Vec::new() }).collect::<Vec<_>>();
    let mut rows: Vec<Vec<Vec<Para>>> = (1..=headers).map(header).collect();
    rows.extend([row.to_vec(), next]);
    let mut t = table(&rows.iter().map(Vec::as_slice).collect::<Vec<_>>());
    t.rows.iter_mut().take(headers).for_each(|row| row.props.header = true);
    t
}

/// A row that fits under the table's header once the space before its first line ends with the page
/// stays there: the header isn't left alone, on the page the table starts or on the next one.
#[test]
fn a_header_keeps_a_row_that_fits_under_it_with_its_first_line_raised() {
    let row = [vec![para("B", 1).before(700.0)], paras("C", 1), Vec::new()];
    let changes: [(&str, fn(&mut Row)); 5] = [
        ("as it is", |_| {}),
        ("Can't Split", |row| row.props.cant_split = true),
        ("kept with the next", |row| row.cells[0].blocks = vec![with_para(row.cells[0].blocks[0].clone(), |p| p.props.keep_next = Some(true))]),
        ("a small minimum height", |row| (row.props.height, row.props.height_rule) = (Some(100.0), HeightRule::AtLeast)),
        ("a merge", |row| {
            row.cells[2].props.vmerge = VMerge::Restart;
            row.cells[2].blocks = vec![para("M", 1).block()];
        }),
    ];
    for mode in [14, 15] {
        for headers in [1, 2] {
            for room in [None, Some(100.0)] {
                for (what, change) in changes {
                    let mut t = under_headers(headers, &row);
                    change(&mut t.rows[headers]);
                    let merged = t.rows[headers].cells[2].props.vmerge == VMerge::Restart;
                    if merged {
                        t.rows[headers + 1].cells[2].props.vmerge = VMerge::Continue;
                    }
                    let what = format!("mode {mode}, {headers} headers, room {room:?}, {what}");
                    let p = pages(mode, room, t);
                    let (page, under) = (usize::from(room.is_some()), headers as f32 * LINE);
                    assert_eq!(p.len(), page + 2, "{what}: {p:?}");
                    assert!(at(&p, page, &[("H1", 0.0), ("B1", 648.0 - LINE), ("C1", under)]), "{what}: {p:?}");
                    assert!(!merged || at(&p, page, &[("M1", under)]), "{what}: {p:?}");
                    // What follows starts below the row as it was placed.
                    assert!(at(&p, page + 1, &[("H1", 0.0), ("D1", under), ("Z1", under + LINE)]), "{what}: {p:?}");
                }
            }
        }
    }
}

/// So does one with all of its text under the header, whose space after ends with the page. A
/// minimum height that doesn't fit there goes on whole and leaves the header alone, as in Word.
#[test]
fn a_header_keeps_a_row_whose_space_after_ends_with_the_page() {
    for mode in [14, 15] {
        for b in [para("B", 1).after(700.0), para("B", 1).before(300.0).after(700.0)] {
            for cant_split in [false, true] {
                let what = format!("mode {mode}, {} before, Can't Split {cant_split}", b.before);
                let y = LINE + b.before;
                let mut t = under_headers(1, &[vec![b.clone()], paras("C", 1)]);
                t.rows[1].props.cant_split = cant_split;
                let p = pages(mode, None, t);
                assert!(p.len() == 2 && at(&p, 0, &[("H1", 0.0), ("B1", y), ("C1", LINE)]), "{what}: {p:?}");
                assert!(at(&p, 1, &[("H1", 0.0), ("D1", LINE), ("Z1", 2.0 * LINE)]), "{what}: {p:?}");
            }
        }
        for b in [para("B", 1), para("B", 1).before(700.0)] {
            let mut t = under_headers(1, &[vec![b], paras("C", 1)]);
            (t.rows[1].props.height, t.rows[1].props.height_rule) = (Some(1000.0), HeightRule::AtLeast);
            assert_eq!(names(&pages(mode, None, t)), ["H1", "B1 C1 H1", "D1 H1 Z1"], "mode {mode}: a minimum height");
        }
    }
}

/// A note in such a row is on the page its reference is on.
#[test]
fn a_note_in_a_row_a_header_keeps_is_on_its_page() {
    for mode in [14, 15] {
        for b in [para("B", 1).before(700.0), para("B", 1).after(700.0)] {
            let mut note = 0;
            let (d, laid) = lay_changed(mode, None, under_headers(1, &[vec![b], paras("C", 1)]), |d| {
                let c1 = wordcraft_doc::Pos { story: StoryRef::Body, path: Path(vec![0, 1, 1, 0]), off: 2 };
                note = footnote(d, &c1, "Note");
            });
            let notes: Vec<usize> = laid
                .pages
                .iter()
                .map(|page| page.items.iter().filter(|it| matches!(it, Placed::Lines { story: StoryRef::Part(id), .. } if *id == note)).count())
                .collect();
            assert_eq!(notes, [1, 0], "mode {mode}: {:?}", page_lines(&d, &laid));
        }
    }
}

/// The border below a row that another follows needs room, but no page has more of it under the
/// header, so the row stays there without.
#[test]
fn a_header_keeps_a_row_that_fits_under_it_but_for_the_border_below() {
    const WIDTH: f32 = 3.0;
    let line = Some(Border { style: BorderStyle::Single, width: WIDTH, color: None, space: 0.0 });
    let bordered = |b: Arc<Block>| {
        let mut t = under_headers(1, &[Vec::new(), paras("C", 1)]);
        t.props.borders = Some(Borders { top: line, bottom: line, left: line, right: line, between: line, inside_v: line });
        t.rows[1].cells[0].blocks = vec![b];
        t
    };
    for mode in [14, 15] {
        let p = pages(mode, None, bordered(para("B", 1).before(700.0).block()));
        assert!(p.len() == 2 && names(&p)[0] == "B1 C1 H1", "mode {mode}: a raised line: {p:?}");
        // One line ever taller, until no page with the header holds it.
        let (mut kept, mut height) = (0, 600.0);
        while height < 648.0 - LINE {
            let (d, laid) = lay_table(mode, None, bordered(with_height(&para("B", 1), height)));
            let lines = tall_lines(&d, &laid);
            let (page, y) = lines.iter().enumerate().find_map(|(i, p)| p.iter().find(|(name, ..)| name == "B1").map(|(_, y, _)| (i, *y))).unwrap();
            if y + height <= 648.0 - WIDTH {
                assert_eq!(page, 0, "mode {mode}, {height} tall: {lines:?}");
                kept += 1;
            }
            height += 0.5;
        }
        assert!(kept > 10, "mode {mode}: {kept}");
    }
}
/// A row of a nested table moves on whole as one of the page's does, under the text above it in
/// its cell; the cell beside the nested table still fills the page.
#[test]
fn spacing_moves_a_nested_row_on_whole() {
    for mode in [14, 15] {
        for b in [para("B", 1).after(25.0), para("B", 1).before(25.0)] {
            let before = b.before;
            let mut t = table(&[&[paras("T", 1), paras("D", 5)]]);
            t.rows[0].cells[0].blocks.push(Arc::new(Block::Table(table(&[&[vec![b, para("B", 2)], paras("C", 3)]]))));
            t.rows[0].cells[0].blocks.push(para("E", 1).block());
            let p = pages(mode, Some(3.0 * LINE + 4.0), t);
            assert_eq!(names(&p), ["D1 D2 D3 T1", "B1 B2 C1 C2 C3 D4 D5 E1 Z1"], "mode {mode}, before {before}");
            assert!(near(top(&p, "B1"), before) && near(top(&p, "C1"), 0.0), "mode {mode}: {p:?}");
        }
    }
}

/// Spacing no page can hold, in a nested table, still leaves every line on a page (`pages`
/// checks them) and doesn't keep the row going round.
#[test]
fn nested_spacing_taller_than_a_page_loses_no_line() {
    for mode in [14, 15] {
        for b in [para("B", 2).after(700.0), para("B", 2).before(700.0)] {
            let mut t = table(&[&[paras("T", 1), paras("D", 40)]]);
            let nested = table(&[&[vec![para("B", 1).before(700.0), b, para("B", 3)], paras("C", 40)]]);
            t.rows[0].cells[0].blocks = vec![Arc::new(Block::Table(nested)), para("E", 1).block()];
            let p = pages(mode, Some(3.0 * LINE), t);
            assert!(p.len() <= 8, "mode {mode}: {} pages", p.len());
        }
    }
}

/// `block`, a paragraph, changed by `f`.
fn with_para(mut block: Arc<Block>, f: impl FnOnce(&mut Paragraph)) -> Arc<Block> {
    if let Block::Para(p) = Arc::make_mut(&mut block) {
        f(p);
    }
    block
}

/// The room a [`boxed`] paragraph's border takes above and below its lines.
const EDGE: f32 = 3.0;

/// `p` with shading and a 1 pt border on every side, 2 pt from its text.
fn boxed(p: &Para) -> Arc<Block> {
    with_para(p.block(), |p| {
        let line = Some(Border { style: BorderStyle::Single, width: 1.0, color: None, space: 2.0 });
        p.props.borders = Some(Borders { top: line, left: line, bottom: line, right: line, ..Default::default() });
        p.props.shading = Some(Rgb(200, 0, 0));
    })
}

/// What a page shows of the boxes of [`boxed`] paragraphs, from the top of the text area: the top
/// and bottom of each shading, the place of each line across and the reach of each line down.
#[derive(Debug, Default)]
struct Boxes {
    shades: Vec<(f32, f32)>,
    across: Vec<f32>,
    down: Vec<(f32, f32)>,
}

impl Boxes {
    fn is_empty(&self) -> bool {
        self.shades.is_empty() && self.across.is_empty() && self.down.is_empty()
    }

    /// Whether these are just one paragraph's: its shading from `top` to `bottom`, its lines
    /// across there where `closed` and its two sides.
    fn is_box(&self, (top, bottom): (f32, f32), closed: [bool; 2]) -> bool {
        let across: Vec<f32> = [(closed[0], top + 0.5), (closed[1], bottom - 0.5)].iter().filter(|(shown, _)| *shown).map(|(_, y)| *y).collect();
        let reaches = |(a, b): (f32, f32), slack: f32| (a - top).abs() <= slack && (b - bottom).abs() <= slack;
        self.shades.len() == 1
            && reaches(self.shades[0], 0.05)
            && self.down.len() == 2
            && self.down.iter().all(|&side| reaches(side, 0.55))
            && self.across.len() == across.len()
            && self.across.iter().zip(&across).all(|(a, b)| (a - b).abs() < 0.55)
    }
}

fn boxes(laid: &DocLayout) -> Vec<Boxes> {
    boxes_between(laid, f32::MIN, f32::MAX)
}

/// The [`boxes`] from `left` to `right` on the page.
fn boxes_between(laid: &DocLayout, left: f32, right: f32) -> Vec<Boxes> {
    let page_boxes = |page: &Page| {
        let mut found = Boxes::default();
        for item in &page.items {
            let x = match item {
                Placed::Fill { rect, .. } => rect.x,
                Placed::Rule { x0, .. } => *x0,
                _ => continue,
            };
            if x < left || x >= right {
                continue;
            }
            match item {
                Placed::Fill { rect, color: Rgb(200, 0, 0) } => found.shades.push((rect.y - page.body.y, rect.bottom() - page.body.y)),
                Placed::Rule { y0, y1, .. } if near(*y0, *y1) => found.across.push(y0 - page.body.y),
                Placed::Rule { y0, y1, .. } => found.down.push((y0 - page.body.y, y1 - page.body.y)),
                _ => {}
            }
        }
        found
    };
    laid.pages.iter().map(page_boxes).collect()
}

/// A first line raised into the room of one page isn't raised on the next, where the row goes when
/// nothing of it can stay after all.
#[test]
fn a_first_line_is_raised_only_for_the_page_it_is_on() {
    let header = |n: usize| paras("H", n);
    let row_under = |headers: usize, b: Arc<Block>| {
        let mut t = table(&[&[header(headers)], &[Vec::new()]]);
        t.rows[0].props.header = true;
        t.rows[1].cells[0].blocks = vec![b];
        t
    };
    for mode in [14, 15] {
        // Taller than the room under the header: raised as far as its space before goes, once. No
        // page with the header has room for it, so it runs past the end of the text.
        let tall = with_para(para("B", 1).before(30.0).block(), |p| p.props.line_spacing = Some(LineSpacing::Exactly(640.0)));
        let (d, laid) = lay_table(mode, None, row_under(1, tall));
        let lines = tall_lines(&d, &laid);
        let b: Vec<_> = lines.iter().flatten().filter(|(name, ..)| name == "B1").collect();
        assert!(b.len() == 1 && near(b[0].1, LINE) && near(b[0].2, 640.0), "mode {mode}: once, right under the header: {lines:?}");
        // The header isn't repeated on the next page (its cost is over the limit), so the line has
        // room for all of its space there.
        crate::headers::HEADER_ITEMS_CAP.with(|c| c.set(0));
        let p = pages(mode, None, row_under(3, para("B", 1).before(600.0).block()));
        crate::headers::HEADER_ITEMS_CAP.with(|c| c.set(crate::headers::MAX_HEADER_ITEMS));
        assert!(near(top(&p, "B1"), 600.0), "mode {mode}: {p:?}");
    }
}

/// A raised paragraph takes its shading and its borders along, over all of its lines; those of a
/// nested table around it stay.
#[test]
fn a_raised_paragraph_keeps_its_box() {
    for mode in [14, 15] {
        for lines in [1, 3] {
            for nested in [false, true] {
                let what = format!("mode {mode}, {lines} lines, nested {nested}");
                let b = boxed(&Para { lines, ..para("B", 1).before(700.0) });
                let mut t = table(&[&[Vec::new(), paras("C", 40)]]);
                if nested {
                    let mut inner = table(&[&[Vec::new()]]);
                    inner.rows[0].cells[0].blocks = vec![b];
                    t.rows[0].cells[0].blocks = vec![Arc::new(Block::Table(inner)), para("E", 1).block()];
                } else {
                    t.rows[0].cells[0].blocks = vec![b];
                }
                let (_, laid) = lay_table(mode, None, t);
                let found = boxes(&laid);
                // The first line ends with the page, so the box is open there unless that's all of it.
                let first = 648.0 - LINE;
                assert!(found[0].is_box((first - EDGE, 648.0), [true, lines == 1]), "{what}: {found:?}");
                if lines == 1 {
                    assert!(found[1..].iter().all(Boxes::is_empty), "{what}: {found:?}");
                } else {
                    assert!(found[1].is_box((0.0, 2.0 * LINE + EDGE), [false, true]), "{what}: {found:?}");
                }
            }
        }
    }
}

/// So does one in a cell aligned to the middle or bottom, and one that starts its cell's part of a
/// page the row goes on to.
#[test]
fn a_raised_paragraph_keeps_its_box_in_aligned_and_continued_cells() {
    let first = 648.0 - LINE;
    for mode in [14, 15] {
        for valign in [VAlign::Center, VAlign::Bottom] {
            let mut t = table(&[&[Vec::new(), paras("C", 45)]]);
            t.rows[0].cells[0].blocks = vec![boxed(&para("B", 1).before(700.0))];
            t.rows[0].cells[0].props.valign = Some(valign);
            let found = boxes(&lay_table(mode, None, t).1);
            assert!(found[0].is_box((first - EDGE, 648.0), [true, true]) && found[1].is_empty(), "mode {mode}, {valign:?}: {found:?}");
        }
        let mut t = table(&[&[paras("B", 1), paras("C", 45)]]);
        t.rows[0].cells[0].blocks.push(boxed(&para("B", 2).before(700.0)));
        let found = boxes(&lay_table(mode, Some(2.0 * LINE), t).1);
        assert!(found[1].is_box((first - EDGE, 648.0), [true, true]), "mode {mode}: {found:?}");
        assert!(found[0].is_empty() && found[2].is_empty(), "mode {mode}: {found:?}");
    }
}

/// A paragraph's shading and borders go to the next page with its lines, also the part of them
/// that had room on the page before.
#[test]
fn a_paragraph_moving_on_takes_its_box_along() {
    for mode in [14, 15] {
        let split = |blocks: Vec<Arc<Block>>, room: f32| {
            let mut t = table(&[&[Vec::new(), paras("C", 9)]]);
            t.rows[0].cells[0].blocks = blocks;
            boxes(&lay_table(mode, Some(room), t).1).split_off(0)
        };
        // Its line and its box fit, the space after them doesn't.
        let found = split(vec![para("B", 1).block(), boxed(&para("B", 2).after(20.0))], 3.0 * LINE + 6.0);
        assert!(found[0].is_empty() && found[1].is_box((0.0, LINE + 2.0 * EDGE), [true, true]), "mode {mode}: {found:?}");
        // The space before it and its top border fit, its line doesn't.
        let found = split(vec![para("B", 1).block(), boxed(&para("B", 2).before(10.0))], 2.0 * LINE + 10.0);
        assert!(found[0].is_empty() && found[1].is_box((10.0, 10.0 + LINE + 2.0 * EDGE), [true, true]), "mode {mode}: {found:?}");
        // Two of its three lines stay: the box stays open below them and closes on the next page.
        let found = split(vec![boxed(&Para { lines: 3, ..para("B", 1).after(20.0) })], 4.0 * LINE);
        let above = 648.0 - 4.0 * LINE;
        assert!(found[0].is_box((above, above + EDGE + 2.0 * LINE), [true, false]), "mode {mode}: {found:?}");
        assert!(found[1].is_box((0.0, LINE + EDGE), [false, true]), "mode {mode}: {found:?}");
        // The second of two paragraphs in one box: nothing of it is left behind.
        let found = split(vec![boxed(&para("B", 1).after(8.0)), boxed(&para("B", 2).after(26.0))], 4.0 * LINE);
        let above = 648.0 - 4.0 * LINE;
        assert!(found[0].is_box((above, above + EDGE + LINE), [true, false]), "mode {mode}: {found:?}");
        assert!(found[1].is_box((0.0, LINE + EDGE), [false, true]), "mode {mode}: {found:?}");
    }
}

/// Beside lines kept in the next cell of a nested table, below where the space before it starts,
/// it still goes on with all of its box.
#[test]
fn a_box_moving_on_beside_kept_lines_is_whole() {
    for mode in [14, 15] {
        let mut inner = table(&[&[Vec::new(), paras("K", 4)]]);
        inner.rows[0].cells[0].blocks = vec![para("B", 1).block(), boxed(&para("B", 2).before(10.0))];
        let mut t = table(&[&[Vec::new()]]);
        t.rows[0].cells[0].blocks = vec![Arc::new(Block::Table(inner)), para("E", 1).block()];
        let (d, laid) = lay_table(mode, Some(2.0 * LINE + 4.0), t);
        assert_eq!(names(&page_lines(&d, &laid))[0], "B1 K1 K2", "mode {mode}");
        let found = boxes(&laid);
        assert!(found[0].is_empty() && found[1].is_box((0.0, LINE + 2.0 * EDGE), [true, true]), "mode {mode}: {found:?}");
    }
}

/// Turned text goes on as a whole, its shading and borders with it.
#[test]
fn turned_text_moving_on_takes_its_box_along() {
    for mode in [14, 15] {
        // As long as a page, under the table's header.
        let text = "Turned text ".repeat(100);
        let mut p = Paragraph::with_text(&text, Default::default());
        if let Block::Para(like) = &*boxed(&para("B", 1)) {
            p.props = like.props.clone();
        }
        let mut t = table(&[&[paras("H", 1), Vec::new()], &[Vec::new(), paras("C", 40)]]);
        t.rows[0].props.header = true;
        t.rows[1].cells[0].blocks = vec![para_block(p)];
        t.rows[1].cells[0].props.text_direction = TextDirection::Down;
        let (d, laid) = lay_table(mode, None, t);
        assert!(names(&page_lines(&d, &laid))[0].contains("C35"), "mode {mode}: the row splits");
        let turned = laid.pages.iter().position(|page| page.items.iter().any(|it| it.turned_bounds().is_some())).expect("turned text");
        assert!(turned > 0, "mode {mode}: it goes on");
        for (i, found) in boxes(&laid).iter().enumerate() {
            let parts = (found.shades.len(), found.across.len() + found.down.len());
            assert_eq!(parts, if i == turned { (1, 4) } else { (0, 0) }, "mode {mode}, page {i} (the text is on {turned}): {found:?}");
        }
    }
}

/// A table of one cell with `blocks`, its row exactly one line tall.
fn one_line_table(blocks: Vec<Arc<Block>>) -> Table {
    let mut t = table(&[&[Vec::new()]]);
    t.rows[0].props.height = Some(LINE);
    t.rows[0].props.height_rule = HeightRule::Exact;
    t.rows[0].cells[0].blocks = blocks;
    t
}

/// What an exact row of a nested table cuts off needs no room at the end of the page: neither the
/// spacing nor the lines of its text take it to the next page without its cell.
#[test]
fn text_an_exact_nested_row_cuts_off_stays_with_its_cell() {
    for mode in [14, 15] {
        for (what, b) in [
            ("spacing", para("B", 1).after(100.0)),
            ("lines", Para { lines: 3, ..para("B", 1) }),
            ("lines kept together", Para { lines: 3, widow: true, ..para("B", 1) }),
        ] {
            // Room for the paragraph after the nested table too, and not.
            for room in [100.0, 2.0 * LINE + 4.0] {
                let what = format!("mode {mode}, {what}, room {room}");
                let mut t = table(&[&[paras("T", 1), paras("D", 40), paras("V", 1)]]);
                t.rows[0].cells[0].blocks.push(Arc::new(Block::Table(one_line_table(vec![b.block()]))));
                t.rows[0].cells[0].blocks.push(para("E", 1).before(10.0).block());
                t.rows[0].cells[2].props.valign = Some(VAlign::Center);
                let (d, laid) = lay_table(mode, Some(room), t);
                let p = page_lines(&d, &laid);
                let on_first = |name: &str| p[0].iter().any(|(n, _)| n == name);
                assert!(on_first("T1") && on_first("B1") && (b.lines == 1 || on_first("B3")), "{what}: {p:?}");
                assert_eq!(on_first("E1"), room == 100.0, "{what}: {p:?}");
                if !on_first("E1") {
                    assert!(near(top(&p, "E1"), 10.0), "{what}: it keeps its space before: {p:?}");
                    // Centred in what the other cells show there, two lines.
                    assert!(near(top(&p, "V1"), 648.0 - room + LINE / 2.0), "{what}: {p:?}");
                }
            }
        }
    }
}

/// So does a table inside such a cell, its rows, borders and shading, can't-split rows too.
#[test]
fn a_table_an_exact_nested_row_cuts_off_stays_with_its_cell() {
    for mode in [14, 15] {
        // The cut through its second row, and through its first, a line taller than the room.
        for (cant_split, first_line, room) in
            [(false, LINE, 3.0 * LINE + 4.0), (true, LINE, 3.0 * LINE + 4.0), (false, 40.0, 2.0 * LINE), (true, 40.0, 2.0 * LINE)]
        {
            let what = format!("mode {mode}, can't split {cant_split}, first line {first_line}");
            let mut deep = table(&[&[paras("G", 1)], &[paras("K", 2)], &[paras("M", 1)]]);
            let tall = |p: &mut Paragraph| p.props.line_spacing = Some(LineSpacing::Exactly(first_line));
            deep.rows[0].cells[0].blocks = vec![with_para(para("G", 1).block(), tall)];
            let line = Some(Border { style: BorderStyle::Single, width: 0.5, color: None, space: 0.0 });
            deep.props.borders = Some(Borders { top: line, left: line, bottom: line, right: line, inside_v: line, between: line });
            for row in &mut deep.rows {
                row.props.cant_split = cant_split;
                row.cells[0].props.shading = Some(Rgb(200, 0, 0));
            }
            let mut t = table(&[&[paras("T", 1), paras("D", 40)]]);
            let empty = Para { lines: 0, ..para("", 1) }.block();
            t.rows[0].cells[0].blocks.push(Arc::new(Block::Table(one_line_table(vec![Arc::new(Block::Table(deep)), empty]))));
            t.rows[0].cells[0].blocks.push(para("E", 1).block());
            let (_, laid) = lay_table(mode, Some(room), t);
            let (deep_cells, found) =
                (|page: &Page| page.items.iter().filter(|it| matches!(it, Placed::Cell { table, .. } if table.0.len() > 4)).count(), boxes(&laid));
            assert_eq!((deep_cells(&laid.pages[0]), deep_cells(&laid.pages[1])), (3, 0), "{what}");
            assert!(found[0].shades.len() == 3 && found[1].is_empty(), "{what}: {found:?}");
        }
    }
}

/// How tall `t`'s first cell is on each page.
fn cell_heights(t: Table) -> Vec<f32> {
    let (_, laid) = lay_table(15, None, t);
    let cell = |page: &Page| page.items.iter().find_map(|it| if let Placed::Cell { rect, .. } = it { Some(rect.h) } else { None });
    laid.pages.iter().filter_map(cell).collect()
}

/// What its spacing alone adds to a row past the end of the page doesn't go on. Beside text that
/// does, the rest of the row has its "at least" height again, up to a page.
#[test]
fn an_at_least_height_holds_again_beside_spacing_that_ends_with_the_page() {
    const PAGE: f32 = 648.0;
    let height = |least: Option<f32>, after: f32| {
        let mut t = table(&[&[vec![para("B", 1).after(after)], paras("C", 37)]]);
        t.rows[0].props.height = least;
        t.rows[0].props.height_rule = HeightRule::AtLeast;
        cell_heights(t)
    };
    let is = |parts: Vec<f32>, expected: &[f32]| {
        assert!(parts.len() == expected.len() && parts.iter().zip(expected).all(|(a, b)| near(*a, *b)), "{parts:?}, not {expected:?}");
    };
    for least in [800.0, 1000.0, 1400.0] {
        is(height(Some(least), 1000.0 - LINE), &[PAGE, PAGE]);
    }
    // One that fits on the page, whatever the first page already has of it.
    is(height(Some(300.0), 1000.0 - LINE), &[PAGE, 300.0]);
    // The spacing starts on the second page: the minimum holds again on the third.
    let mut d = paras("D", 37);
    d[36].after = 1000.0;
    let mut t = table(&[&[d, paras("C", 74)]]);
    t.rows[0].props.height = Some(1400.0);
    t.rows[0].props.height_rule = HeightRule::AtLeast;
    is(cell_heights(t), &[PAGE; 3]);
    // No minimum, or a smaller one: the other cell's last line.
    is(height(None, 1000.0 - LINE), &[PAGE, LINE]);
    is(height(Some(LINE / 2.0), 1000.0 - LINE), &[PAGE, LINE]);
}

/// A row whose "at least" height is taller than the page and whose text fits is one full page, with
/// its text aligned in that. Nothing of the rest goes on: what follows starts the next page.
#[test]
fn an_at_least_height_taller_than_the_page_ends_with_it() {
    let height = 648.0;
    for mode in [14, 15] {
        for (valign, y) in [(VAlign::Top, 0.0), (VAlign::Center, (height - LINE) / 2.0), (VAlign::Bottom, height - LINE)] {
            // At the top of the page, and moved there from below other text.
            for room in [None, Some(100.0)] {
                let mut t = tall(table(&[&[paras("B", 1)]]), 1000.0, HeightRule::AtLeast);
                t.rows[0].cells[0].props.valign = Some(valign);
                t.rows[0].cells[0].props.shading = Some(Rgb(200, 0, 0));
                let (what, page) = (format!("mode {mode}, {valign:?}, room {room:?}"), usize::from(room.is_some()));
                let (d, laid) = lay_table(mode, room, t);
                let (p, found) = (page_lines(&d, &laid), boxes(&laid));
                assert!(p.len() == page + 2 && at(&p, page, &[("B1", y)]) && at(&p, page + 1, &[("Z1", 0.0)]), "{what}: {p:?}");
                assert_eq!(found[page].shades, [(0.0, height)], "{what}: it ends with the page");
                assert!(found[page + 1].is_empty(), "{what}: nothing of it goes on: {found:?}");
            }
        }
    }
}

/// A hidden end-of-cell mark on the line after a closing break drops its paragraph's space after,
/// not the space before.
#[test]
fn a_paragraph_with_a_hidden_cell_mark_keeps_its_space_before() {
    let ending = |p: Para| {
        let mut ending = Paragraph::with_text(&format!("{}{}{}", p.name, p.from, wordcraft_doc::para::LINE_BREAK), Default::default());
        if let Block::Para(like) = &*p.block() {
            ending.props = like.props.clone();
        }
        para_block(ending)
    };
    for mode in [14, 15] {
        let mut t = table(&[&[paras("B", 1), paras("C", 3)]]);
        t.rows[0].cells[0].blocks.push(ending(para("B", 2).before(25.0).after(30.0)));
        t.rows[0].cells[0].props.hide_mark = true;
        let p = pages(mode, Some(LINE + 14.0), t);
        assert_eq!(names(&p), ["B1 C1", "B2 C2 C3 Z1"], "mode {mode}");
        assert!(near(top(&p, "B2"), 25.0) && near(top(&p, "C2"), 0.0), "mode {mode}: {p:?}");
        assert!(near(top(&p, "Z1"), 25.0 + LINE), "mode {mode}: no room for the mark or the space after: {p:?}");
        // At the top of a page it is raised into it.
        let mut t = table(&[&[Vec::new(), paras("C", 40)]]);
        t.rows[0].cells[0].blocks = vec![ending(para("B", 1).before(700.0))];
        t.rows[0].cells[0].props.hide_mark = true;
        let p = pages(mode, None, t);
        assert!(p[0].iter().any(|(name, _)| name == "B1"), "mode {mode}: {p:?}");
    }
}

/// `t` with a table nested in its first cell, above the line `E1`.
fn nesting(mut t: Table, inner: Table) -> Table {
    t.rows[0].cells[0].blocks = vec![Arc::new(Block::Table(inner)), para("E", 1).block()];
    t
}

/// `t` with its first row that tall.
fn tall(mut t: Table, height: f32, rule: HeightRule) -> Table {
    t.rows[0].props.height = Some(height);
    t.rows[0].props.height_rule = rule;
    t
}

/// The space after a line that ends with the page doesn't go on in a nested table's row either: what
/// follows the row starts where the text still in it, or its own height, ends.
#[test]
fn spacing_past_the_page_in_a_nested_row_ends_with_it() {
    let b = || vec![para("B", 1).after(900.0)];
    let one = || table(&[&[Vec::new()]]);
    let cases: Vec<(&str, Table, usize, &[(&str, f32)])> = vec![
        ("alone in its row", nesting(one(), table(&[&[b()]])), 1, &[("E1", 0.0), ("Z1", LINE)]),
        ("beside text that goes on", nesting(one(), table(&[&[b(), paras("C", 38), paras("D", 3)]])), 1, &[("C37", 0.0), ("E1", 36.0), ("Z1", 54.0)]),
        (
            "beside spacing that goes on",
            nesting(one(), table(&[&[b(), vec![para("C", 1), Para { lines: 36, ..para("C", 2) }.after(50.0)]]])),
            1,
            &[("C37", 0.0), ("E1", LINE + 50.0)],
        ),
        ("above the table's next row", nesting(one(), table(&[&[b()], &[paras("C", 2)]])), 1, &[("C1", 0.0), ("E1", 36.0), ("Z1", 54.0)]),
        (
            "in a table nested twice",
            nesting(one(), {
                let mut t = nesting(table(&[&[Vec::new(), paras("C", 38)]]), table(&[&[b()]]));
                t.rows[0].cells[0].blocks[1] = para("F", 1).block();
                t
            }),
            1,
            &[("F1", 0.0), ("C37", 0.0), ("E1", 36.0), ("Z1", 54.0)],
        ),
        (
            "in a deeper row of a minimum height",
            nesting(one(), {
                let mut t = nesting(table(&[&[Vec::new(), paras("C", 38)]]), tall(table(&[&[b()]]), 700.0, HeightRule::AtLeast));
                t.rows[0].cells[0].blocks[1] = para("F", 1).block();
                t
            }),
            1,
            &[("F1", 52.0), ("C37", 0.0), ("E1", 70.0)],
        ),
        (
            "beside the page's own text",
            nesting(table(&[&[Vec::new(), paras("D", 40)]]), table(&[&[b()]])),
            1,
            &[("E1", 0.0), ("D37", 0.0), ("Z1", 72.0)],
        ),
        ("in a row of a minimum height", nesting(one(), tall(table(&[&[b()]]), 800.0, HeightRule::AtLeast)), 1, &[("E1", 152.0), ("Z1", 170.0)]),
        ("in a row of a minimum height on this page", nesting(one(), tall(table(&[&[b()]]), 300.0, HeightRule::AtLeast)), 1, &[("E1", 0.0)]),
        (
            "in a row whose minimum height runs over two pages",
            nesting(one(), tall(table(&[&[b()]]), 1400.0, HeightRule::AtLeast)),
            2,
            &[("E1", 104.0)],
        ),
        (
            "in a taller row whose minimum height runs over two pages",
            nesting(one(), tall(table(&[&[vec![para("B", 1).after(1600.0)]]]), 1400.0, HeightRule::AtLeast)),
            2,
            &[("E1", 104.0)],
        ),
        (
            "on the row's second page",
            nesting(one(), {
                let mut t = table(&[&[paras("B", 37), paras("C", 74)]]);
                t.rows[0].cells[0].blocks[36] = para("B", 37).after(900.0).block();
                t
            }),
            2,
            &[("C73", 0.0), ("E1", 36.0), ("Z1", 54.0)],
        ),
    ];
    for (what, t, page, expected) in cases {
        for mode in [14, 15] {
            let p = pages(mode, None, t.clone());
            for (name, y) in expected {
                let found = p.get(page).and_then(|p| p.iter().find(|(n, _)| n == name));
                assert!(found.is_some_and(|(_, at)| near(*at, *y)), "mode {mode}, {what}: {name} at {y} on page {page}: {p:?}");
            }
        }
    }
    // One of an exact height keeps it.
    for mode in [14, 15] {
        let p = pages(mode, None, nesting(one(), tall(table(&[&[b()]]), 800.0, HeightRule::Exact)));
        assert!(near(top(&p, "E1"), 152.0), "mode {mode}: {p:?}");
    }
}

/// So does the outer cell's part of the next page, wherever its text is aligned, and a cell of the
/// nested row aligned to its middle or bottom lines up with what is on the page.
#[test]
fn a_nested_row_its_spacing_ends_is_that_much_shorter_beside_aligned_text() {
    for mode in [14, 15] {
        for valign in [VAlign::Center, VAlign::Bottom] {
            let inner = table(&[&[vec![para("B", 1).after(900.0)]]]);
            let mut t = nesting(table(&[&[Vec::new(), paras("D", 60)]]), inner);
            t.rows[0].cells[0].props.valign = Some(valign);
            let p = pages(mode, None, t);
            assert!(near(top(&p, "B1"), 0.0) && near(top(&p, "E1"), 0.0) && p[1].iter().any(|(n, _)| n == "E1"), "mode {mode}, {valign:?}: {p:?}");

            let mut inner = table(&[&[vec![para("B", 1).after(900.0)], paras("V", 2)]]);
            inner.rows[0].cells[1].props.valign = Some(valign);
            let p = pages(mode, None, nesting(table(&[&[Vec::new()]]), inner));
            let v = if valign == VAlign::Center { (648.0 - 2.0 * LINE) / 2.0 } else { 648.0 - 2.0 * LINE };
            assert!(near(top(&p, "V1"), v) && near(top(&p, "E1"), 0.0), "mode {mode}, {valign:?} in the nested row: {p:?}");
        }
    }
}

/// The cells, shading and borders of such a row, and of the row around it, end where it does.
#[test]
fn a_nested_row_its_spacing_ends_takes_its_borders_along() {
    let line = Some(Border { style: BorderStyle::Single, width: 0.5, color: None, space: 0.0 });
    // The bottom border takes half a point below the text.
    for (c, rest) in [(38, 36.5), (3, 0.0)] {
        let mut inner = table(&[&[vec![para("B", 1).after(900.0)], paras("C", c)]]);
        inner.props.borders = Some(Borders { left: line, bottom: line, right: line, ..Default::default() });
        for cell in &mut inner.rows[0].cells {
            cell.props.shading = Some(Rgb(200, 0, 0));
        }
        let (_, laid) = lay_table(15, None, nesting(table(&[&[Vec::new()]]), inner));
        let cells = |page: &Page| -> Vec<(usize, f32)> {
            let areas =
                page.items.iter().filter_map(|it| if let Placed::Cell { table, rect, .. } = it { Some((table.0.len(), rect.h)) } else { None });
            areas.collect()
        };
        let found = boxes(&laid);
        let nested: Vec<(usize, f32)> = if rest > 0.0 { vec![(4, rest); 2] } else { Vec::new() };
        assert_eq!(cells(&laid.pages[1]), [nested, vec![(1, rest + LINE)]].concat(), "{c} lines beside it");
        let shades = if rest > 0.0 { vec![(0.0, rest); 2] } else { Vec::new() };
        assert_eq!(found[1].shades, shades, "{c} lines beside it: {found:?}");
        assert!(found[1].down.iter().all(|&side| side == (0.0, rest)), "{c} lines beside it: {found:?}");
        let closing = if rest > 0.0 { &found[1] } else { &found[0] };
        let bottom = if rest > 0.0 { rest } else { 648.0 };
        assert!(closing.across.iter().any(|&y| near(y, bottom)), "{c} lines beside it: closed at its end: {found:?}");
    }
}

/// Nor does the space before a raised first line leave the next page its room.
#[test]
fn a_raised_line_takes_the_height_it_gave_its_row_along() {
    for mode in [14, 15] {
        let heights = cell_heights(table(&[&[vec![para("B", 1).before(700.0)], paras("C", 37)]]));
        assert!(heights.len() == 2 && near(heights[1], LINE), "{heights:?}");
        let raised = || table(&[&[vec![para("B", 1).before(700.0)]]]);
        for (what, inner, e) in [
            ("text", raised(), 0.0),
            ("a minimum height", tall(raised(), 800.0, HeightRule::AtLeast), 152.0),
            ("a minimum height the text passes", tall(raised(), 690.0, HeightRule::AtLeast), 42.0),
            ("an exact height", tall(raised(), 800.0, HeightRule::Exact), 152.0),
        ] {
            let p = pages(mode, None, nesting(table(&[&[Vec::new()]]), inner));
            assert!(near(top(&p, "B1"), 648.0 - LINE), "mode {mode}, {what}: {p:?}");
            assert!(p.len() == 2 && near(top(&p, "E1"), e) && near(top(&p, "Z1"), e + LINE), "mode {mode}, {what}: {p:?}");
        }
    }
}

/// In columns a raised line's box stays in its column, and one that moves on goes to the next.
#[test]
fn boxes_in_columns_go_with_their_text() {
    let lay_columns = |mode: u32, room: Option<f32>, blocks: Vec<Arc<Block>>, c: usize| {
        let mut t = table_of(200.0, &[&[Vec::new(), paras("C", c)]]);
        t.rows[0].cells[0].blocks = blocks;
        let (d, laid) = lay_changed(mode, room, t, |d| d.last_section.columns.count = 2);
        let middle = d.last_section.page_w / 2.0;
        let (mut first, mut second) = (boxes_between(&laid, f32::MIN, middle), boxes_between(&laid, middle, f32::MAX));
        assert_eq!(laid.pages.len(), 1, "mode {mode}");
        (first.remove(0), second.remove(0))
    };
    for mode in [14, 15] {
        let (first, second) = lay_columns(mode, None, vec![boxed(&para("B", 1).before(700.0))], 40);
        assert!(first.is_box((648.0 - LINE - EDGE, 648.0), [true, true]) && second.is_empty(), "mode {mode}: {first:?} {second:?}");
        let (first, second) = lay_columns(mode, None, vec![boxed(&Para { lines: 3, ..para("B", 1).before(700.0) })], 40);
        assert!(first.is_box((648.0 - LINE - EDGE, 648.0), [true, false]), "mode {mode}: {first:?} {second:?}");
        assert!(second.is_box((0.0, 2.0 * LINE + EDGE), [false, true]), "mode {mode}: {first:?} {second:?}");
        // The space after the box doesn't fit in the first column.
        let blocks = vec![para("B", 1).block(), boxed(&para("B", 2).after(20.0))];
        let (first, second) = lay_columns(mode, Some(3.0 * LINE + 6.0), blocks, 9);
        assert!(first.is_empty() && second.is_box((0.0, LINE + 2.0 * EDGE), [true, true]), "mode {mode}: {first:?} {second:?}");
    }
}

/// So do pictures, shapes and text boxes in such a cell, however far they run past it.
#[test]
fn objects_an_exact_nested_row_cuts_off_stay_with_its_cell() {
    use wordcraft_doc::para::{Float, Wrap};
    let hanging = || Float { wrap: Wrap::Square, y: 4.0, ..Default::default() };
    let image = InlineObject::Image {
        media: "picture".into(),
        w: 60.0,
        h: 90.0,
        alt: String::new(),
        float: hanging(),
        crop: [0.0; 4],
        ole: None,
        fx: Default::default(),
    };
    let graphic = InlineObject::Graphic { w: 60.0, h: 90.0, alt: String::new(), float: hanging(), graphic: Arc::new(Default::default()) };
    let shape = crate::tests::picture(60.0, 90.0, hanging());
    for (what, object) in [("picture", Some(image)), ("graphic", Some(graphic)), ("shape", Some(shape)), ("text box", None)] {
        for mode in [14, 15] {
            let mut t = table(&[&[paras("T", 1), paras("D", 40)]]);
            t.rows[0].cells[0].blocks.push(Arc::new(Block::Table(one_line_table(vec![para("B", 1).block()]))));
            t.rows[0].cells[0].blocks.push(para("E", 1).block());
            let mut text = None;
            let (d, laid) = lay_changed(mode, Some(3.0 * LINE + 4.0), t, |d| {
                let at = wordcraft_doc::Pos::new(StoryRef::Body, Path(vec![1, 0, 0, 1, 0, 0, 0]), 0);
                match object.clone() {
                    Some(object) => d.insert_object(&at, object, &Default::default()).map(|_| ()).expect("inserted"),
                    None => text = Some(crate::tests::text_box_at(d, &at, &"Box text ".repeat(6), 60.0, 90.0, hanging())),
                }
            });
            assert!(page_lines(&d, &laid)[0].iter().any(|(name, _)| name == "E1"), "{what}, mode {mode}: the line below the cell has room");
            let shown = |page: &Page| {
                let drawn = |it: &&Placed| match it {
                    Placed::Image { .. } | Placed::Graphic { .. } | Placed::Shape { .. } | Placed::Object { .. } => true,
                    Placed::Lines { story: StoryRef::Part(id), .. } => text == Some(*id),
                    _ => false,
                };
                page.items.iter().filter(drawn).count()
            };
            assert!(shown(&laid.pages[0]) > usize::from(text.is_some()), "{what}, mode {mode}: with its cell");
            assert_eq!(laid.pages[1..].iter().map(shown).sum::<usize>(), 0, "{what}, mode {mode}: nothing of it goes on");
        }
    }
}

/// A row whose text all fits ends with the page too, with its text aligned to its middle or bottom
/// in sight.
#[test]
fn text_beside_spacing_past_the_page_is_aligned_on_it() {
    for mode in [14, 15] {
        for (valign, y) in [(VAlign::Center, 306.0), (VAlign::Bottom, 612.0)] {
            let mut t = table(&[&[vec![para("B", 1).after(900.0)], paras("V", 2)]]);
            t.rows[0].cells[1].props.valign = Some(valign);
            assert_eq!(cell_heights(t.clone()), [648.0], "{valign:?}");
            for (what, t) in [
                ("spacing", t),
                ("a minimum height", {
                    let mut t = tall(table(&[&[paras("B", 1), paras("V", 2)]]), 900.0, HeightRule::AtLeast);
                    t.rows[0].cells[1].props.valign = Some(valign);
                    t
                }),
            ] {
                let p = pages(mode, None, t);
                assert!(near(top(&p, "V1"), y) && names(&p)[1..] == ["Z1"], "mode {mode}, {what}, {valign:?}: {p:?}");
            }
        }
    }
}

/// Text far down a nested row, aligned to the bottom of its minimum height, waits for its page.
#[test]
fn text_below_empty_pages_of_a_nested_row_is_on_a_page() {
    for mode in [14, 15] {
        // Its space before starts below the first page too: it keeps all of it.
        let mut inner = tall(table(&[&[vec![Para { lines: 5, ..para("B", 1).before(10.0) }]]]), 1400.0, HeightRule::AtLeast);
        inner.rows[0].cells[0].props.valign = Some(VAlign::Bottom);
        let p = pages(mode, None, nesting(table(&[&[Vec::new()]]), inner));
        assert!(p.len() == 3 && near(top(&p, "B1"), 14.0) && near(top(&p, "E1"), 104.0), "mode {mode}: {p:?}");
    }
}

/// A nested row that can't start on the page doesn't take along the text beside the table around it.
#[test]
fn text_beside_a_nested_row_moving_on_fills_the_page() {
    for mode in [14, 15] {
        for (low, a) in [(0.0, paras("A", 40)), (7.0, paras("A", 40)), (0.0, vec![Para { lines: 40, ..para("A", 1) }])] {
            let deep = table(&[&[vec![para("C", 1).after(900.0)]]]);
            let mut inner = table(&[&[a, Vec::new()]]);
            let small = with_para(para("S", 1).block(), |p| p.props.line_spacing = Some(LineSpacing::Exactly(7.0)));
            inner.rows[0].cells[1].blocks = vec![small, Arc::new(Block::Table(deep)), para("F", 1).block()];
            inner.props.cell_margins = Some([low, 0.0, 0.0, 0.0]);
            let p = pages(mode, None, nesting(table(&[&[Vec::new()]]), inner));
            assert!(p[0].iter().any(|(name, _)| name == "A35"), "mode {mode}, {low}: {p:?}");
            assert!(p.len() <= 3, "mode {mode}, {low}: {p:?}");
        }
    }
}

/// Below a floating nested table whose spacing ends with the page, the cell is as tall as the text
/// beside it.
#[test]
fn text_beside_a_floating_nested_table_ends_the_cell() {
    let mut inner = table_of(100.0, &[&[vec![para("B", 1).after(900.0)]]]);
    inner.props.float = Some(TableFloat { h_rel: Anchor::Column, v_rel: Anchor::Paragraph, ..Default::default() });
    let mut t = table(&[&[Vec::new()]]);
    t.rows[0].cells[0].blocks = vec![Arc::new(Block::Table(inner)), Para { lines: 40, ..para("E", 1) }.block()];
    let heights = cell_heights(t.clone());
    assert!(heights.len() == 2 && near(heights[1], 4.0 * LINE), "{heights:?}");
    for mode in [14, 15] {
        let p = pages(mode, None, t.clone());
        assert!(near(top(&p, "E1"), 0.0) && near(top(&p, "E37"), 0.0) && near(top(&p, "Z1"), 4.0 * LINE), "mode {mode}: {p:?}");
    }
}

/// Of the first lines of nested cells beside each other, one that fits without its space before is
/// raised; the text in the others keeps its place in its cell.
#[test]
fn a_nested_line_is_raised_beside_text_that_cant_be() {
    for mode in [14, 15] {
        for n in [2, 6] {
            // The text in the middle of the row starts just above the line below the page.
            let mut inner = table(&[&[paras("A", n), vec![para("B", 1).before(700.0).after(682.0)]]]);
            inner.rows[0].cells[0].props.valign = Some(VAlign::Center);
            for (i, block) in inner.rows[0].cells[0].blocks.iter_mut().enumerate() {
                *block = boxed(&para("A", i + 1));
            }
            let p = pages(mode, None, nesting(table(&[&[Vec::new()]]), inner));
            assert!(near(top(&p, "B1"), 630.0), "mode {mode}, {n}: {p:?}");
            let first = top(&p, "A1");
            for i in 2..=n {
                assert!(near(top(&p, &format!("A{i}")), first + LINE * (i - 1) as f32), "mode {mode}, {n}: {p:?}");
            }
        }
    }
}

/// A raised line in a nested cell merged beside, in the row below the merge's first.
#[test]
fn a_nested_line_beside_a_merged_cell_is_raised() {
    for mode in [14, 15] {
        let mut inner = table(&[&[Vec::new(), paras("A", 1)], &[Vec::new(), vec![para("B", 1).before(682.0)]], &[Vec::new(), paras("C", 1)]]);
        inner.rows[0].cells[0].props.vmerge = VMerge::Restart;
        inner.rows[1].cells[0].props.vmerge = VMerge::Continue;
        let p = pages(mode, None, nesting(table(&[&[Vec::new()]]), inner));
        assert!(p.len() == 3 && names(&p[..2].to_vec()) == ["A1", "B1"] && near(top(&p, "B1"), 630.0), "mode {mode}: {p:?}");
        assert!(near(top(&p, "C1"), 0.0) && near(top(&p, "E1"), LINE), "mode {mode}: {p:?}");
    }
}

/// A line that doesn't fit below the rest of a nested row even without its space before goes on.
#[test]
fn a_line_with_no_room_below_a_nested_rows_rest_goes_on() {
    for mode in [14, 15] {
        let mut t = nesting(table(&[&[Vec::new()]]), tall(table(&[&[paras("B", 1)]]), 1290.0, HeightRule::Exact));
        t.rows[0].cells[0].blocks[1] = para("E", 1).before(700.0).block();
        let p = pages(mode, None, t);
        assert!(p.len() == 4 && p[1].is_empty() && near(top(&p, "E1"), 630.0) && near(top(&p, "Z1"), 0.0), "mode {mode}: {p:?}");
    }
}

/// What follows an exact nested row keeps its place when a line the row cuts off is raised.
#[test]
fn text_below_an_exact_nested_row_stays_there_when_its_line_is_raised() {
    for mode in [14, 15] {
        let mut t = nesting(table(&[&[Vec::new()]]), tall(table(&[&[vec![para("B", 1).before(700.0)]]]), 690.0, HeightRule::Exact));
        t.rows[0].cells[0].blocks.extend([para("F", 1).block(), para("G", 1).block()]);
        let p = pages(mode, None, t);
        let y = 690.0 - 648.0;
        assert!(p.len() == 2 && near(top(&p, "B1"), 630.0), "mode {mode}: {p:?}");
        assert!(near(top(&p, "E1"), y) && near(top(&p, "F1"), y + LINE) && near(top(&p, "G1"), y + 2.0 * LINE), "mode {mode}: {p:?}");
        assert!(near(top(&p, "Z1"), y + 3.0 * LINE), "mode {mode}: {p:?}");
    }
}

/// The rest of a nested cell merged down is on the page beside a row whose own text can't start
/// there, and a line raised in such a cell leaves the text beside it in place.
#[test]
fn text_in_a_nested_cell_merged_down_goes_on_beside_the_next_row() {
    let merged = |c: Vec<Para>, b: Vec<Para>| {
        let mut inner = table(&[&[paras("A", 1), c], &[b, Vec::new()]]);
        inner.rows[0].cells[1].props.vmerge = VMerge::Restart;
        inner.rows[1].cells[1].props.vmerge = VMerge::Continue;
        inner.rows[1].cells[0].props.valign = Some(VAlign::Center);
        nesting(table(&[&[Vec::new()]]), inner)
    };
    for mode in [14, 15] {
        let mut t = merged(paras("C", 5), paras("B", 1));
        if let Block::Table(inner) = Arc::make_mut(&mut t.rows[0].cells[0].blocks[0]) {
            inner.props.cell_margins = Some([5.0, 0.0, 5.0, 0.0]);
            (inner.rows[1].props.height, inner.rows[1].props.height_rule) = (Some(1900.0), HeightRule::AtLeast);
        }
        let p = pages(mode, Some(60.0), t);
        let (c, at) = p.iter().enumerate().find_map(|(i, p)| p.iter().find(|(name, _)| name == "C5").map(|(_, y)| (i, *y))).unwrap();
        assert!(c == 1 && at < 100.0, "mode {mode}: {p:?}");
        let p = pages(mode, None, merged(vec![para("C", 1).before(700.0).after(700.0)], paras("B", 6)));
        assert!(near(top(&p, "C1"), 630.0), "mode {mode}: {p:?}");
        for i in 2..=6 {
            assert!(near(top(&p, &format!("B{i}")), top(&p, "B1") + LINE * (i - 1) as f32), "mode {mode}: {p:?}");
        }
    }
}

/// A row that is never split keeps its height where that is taller than the page: only a row that
/// goes on ends with the page.
#[test]
fn a_row_that_is_never_split_keeps_its_height_past_the_page() {
    // How tall the cells of the table's row `r` are, on whatever page.
    let heights = |mode: u32, r: usize, t: &Table| -> Vec<f32> {
        let (_, laid) = lay_table(mode, None, t.clone());
        let cell = |it: &Placed| if let Placed::Cell { rect, row, .. } = it { (*row == r).then_some(rect.h) } else { None };
        laid.pages.iter().flat_map(|page| &page.items).filter_map(cell).collect()
    };
    for mode in [14, 15] {
        for (valign, y) in [(VAlign::Top, 0.0), (VAlign::Center, (900.0 - LINE) / 2.0)] {
            let mut t = tall(table(&[&[paras("B", 1)]]), 900.0, HeightRule::Exact);
            t.rows[0].cells[0].props.valign = Some(valign);
            t.rows[0].cells[0].props.shading = Some(Rgb(200, 0, 0));
            assert_eq!(heights(mode, 0, &t), [900.0], "mode {mode}, {valign:?}");
            assert_eq!(boxes(&lay_table(mode, None, t.clone()).1)[0].shades, [(0.0, 900.0)], "mode {mode}, {valign:?}");
            let p = pages(mode, None, t);
            assert!(near(top(&p, "B1"), y) && names(&p) == ["B1", "Z1"], "mode {mode}, {valign:?}: {p:?}");
        }
        // Under a repeated header.
        let mut t = table(&[&[paras("H", 1)], &[paras("B", 1)]]);
        t.rows[0].props.header = true;
        (t.rows[1].props.height, t.rows[1].props.height_rule) = (Some(640.0), HeightRule::Exact);
        assert_eq!(heights(mode, 1, &t), [640.0], "mode {mode}: under a header");
        assert!(near(top(&pages(mode, None, t), "B1"), LINE), "mode {mode}: under a header");
        // A header itself, as tall where it stands first as where it is repeated.
        for rule in [HeightRule::Exact, HeightRule::AtLeast] {
            let mut t = tall(table(&[&[paras("H", 1)], &[paras("B", 1)]]), 900.0, rule);
            t.rows[0].props.header = true;
            assert_eq!(heights(mode, 0, &t), [900.0; 2], "mode {mode}, {rule:?}: a header");
        }
    }
}

/// No row gets a height below zero where a header leaves the page no room.
#[test]
fn a_row_under_a_header_as_tall_as_the_page_has_a_height() {
    for mode in [14, 15] {
        let mut t = tall(table(&[&[paras("H", 1)], &[paras("B", 1)], &[Vec::new()]]), 700.0, HeightRule::AtLeast);
        t.rows[0].props.header = true;
        t.rows[1].cells[0].props.vmerge = VMerge::Restart;
        t.rows[2].cells[0].props.vmerge = VMerge::Continue;
        let (_, laid) = lay_table(mode, None, t);
        let short = |it: &&Placed| matches!(it, Placed::Cell { rect, .. } if rect.h < 0.0);
        assert_eq!(laid.pages.iter().flat_map(|page| &page.items).filter(short).count(), 0, "mode {mode}");
    }
}

/// The rest of a paragraph's box starts below the cell's top margin, as its lines do, also in a
/// nested table.
#[test]
fn the_rest_of_a_box_stays_below_the_top_margin() {
    const MARGIN: f32 = 5.0;
    for mode in [14, 15] {
        for nested in [false, true] {
            let b = boxed(&Para { lines: 3, ..para("B", 1) });
            let mut t = table(&[&[Vec::new(), paras("C", 9)]]);
            t.props.cell_margins = Some([MARGIN, 0.0, 0.0, 0.0]);
            if nested {
                let mut inner = table(&[&[Vec::new()]]);
                inner.rows[0].cells[0].blocks = vec![b];
                t = nesting(t, inner);
            } else {
                t.rows[0].cells[0].blocks = vec![b];
            }
            // Room for two of the lines.
            let (d, laid) = lay_table(mode, Some(MARGIN + EDGE + 2.0 * LINE + 8.0), t);
            let (p, found) = (page_lines(&d, &laid), boxes(&laid));
            assert!(near(top(&p, "B3"), MARGIN) && p[1].iter().any(|(name, _)| name == "B3"), "mode {mode}, nested {nested}: {p:?}");
            assert!(found[1].is_box((MARGIN, MARGIN + LINE + EDGE), [false, true]), "mode {mode}, nested {nested}: {found:?}");
        }
    }
}

/// So do the shading, pictures, borders and cells of a nested table that goes on; those of the page's
/// own row start at its top.
#[test]
fn the_rest_of_a_nested_table_stays_below_the_top_margin() {
    const MARGIN: f32 = 5.0;
    let line = Some(Border { style: BorderStyle::Single, width: 0.5, color: None, space: 0.0 });
    for mode in [14, 15] {
        for own in [false, true] {
            let mut inner = table(&[&[paras("B", 3)]]);
            let mut t = table(&[&[Vec::new(), paras("C", 9)]]);
            let shaded = if own { &mut t } else { &mut inner };
            shaded.props.borders = Some(Borders { left: line, right: line, ..Default::default() });
            shaded.rows[0].cells[0].props.shading = Some(Rgb(200, 0, 0));
            shaded.rows[0].cells[0].props.picture =
                Some(Box::new(CellPicture { media: "picture".into(), size: [10.0, 10.0], repeat: PictureRepeat::Stretch, align: [0.0; 2] }));
            t.props.cell_margins = Some([MARGIN, 0.0, 0.0, 0.0]);
            let (_, laid) = lay_table(mode, Some(MARGIN + 2.0 * LINE + 8.0), nesting(t, inner));
            let found = &boxes(&laid)[1];
            let from = if own { 0.0 } else { MARGIN };
            assert!(found.shades.len() == 1 && near(found.shades[0].0, from), "mode {mode}, own {own}: {found:?}");
            assert!(found.down.len() == 2 && found.down.iter().all(|side| near(side.0, from)), "mode {mode}, own {own}: {found:?}");
            let clip =
                laid.pages[1].items.iter().find_map(|it| if let Placed::Clip { rect, .. } = it { Some(rect.y - laid.pages[1].body.y) } else { None });
            assert!(clip.is_some_and(|y| near(y, from)), "mode {mode}, own {own}: {clip:?}");
            let nested = |it: &&Placed| matches!(it, Placed::Cell { table, .. } if table.0.len() == 4);
            let area = laid.pages[1].items.iter().find(nested).map(|it| it.vertical_span().0 - laid.pages[1].body.y);
            assert!(area.is_some_and(|y| near(y, MARGIN)), "mode {mode}, own {own}: {area:?}");
        }
    }
}

/// `p` with its lines `height` tall.
fn with_height(p: &Para, height: f32) -> Arc<Block> {
    with_para(p.block(), |p| p.props.line_spacing = Some(LineSpacing::Exactly(height)))
}

/// A table of one row with a cell for each of `cells`.
fn row_of(cells: Vec<Vec<Arc<Block>>>) -> Table {
    let mut t = Table::new(1, cells.len(), 400.0);
    (t.props.style, t.props.cell_margins) = (None, Some([0.0; 4]));
    for (cell, blocks) in t.rows[0].cells.iter_mut().zip(cells) {
        cell.blocks = blocks;
    }
    t
}

/// Whether each of `expected` is on that page, that far down.
fn at(p: &Pages, page: usize, expected: &[(&str, f32)]) -> bool {
    expected.iter().all(|(name, y)| p.get(page).is_some_and(|p| p.iter().any(|(n, found)| n == name && near(*found, *y))))
}

/// The first line of a nested cell stays whatever the space after it, also when the text beside it
/// starts higher and goes on: the page would keep nothing otherwise, and the row would run off it.
#[test]
fn a_nested_first_line_stays_beside_a_higher_one_that_goes_on() {
    for mode in [14, 15] {
        // In the middle of the row, 12 pt too low, beside a line with 20 pt left below it.
        let mut inner = row_of(vec![vec![with_height(&para("A", 1), 60.0)], vec![para("B", 1).before(610.0).after(700.0).block()]]);
        inner = tall(inner, 1260.0, HeightRule::AtLeast);
        inner.rows[0].cells[0].props.valign = Some(VAlign::Center);
        let height = 610.0 + LINE + 700.0;
        let p = pages(mode, None, nesting(table(&[&[Vec::new()]]), inner));
        let a = (height - 60.0) / 2.0;
        assert!(a < 648.0 && at(&p, 0, &[("B1", 610.0)]) && at(&p, 1, &[("A1", 0.0)]), "mode {mode}: {p:?}");
        // A raised one, whose space after has no room either, on the row's second page.
        let b = vec![para("B", 1).block(), para("B", 2).before(640.0).after(20.0).block()];
        let mut inner = row_of(vec![vec![with_height(&para("A", 1), 60.0)], b]);
        inner.rows[0].cells[0].props.valign = Some(VAlign::Bottom);
        let p = pages(mode, None, nesting(table(&[&[Vec::new()]]), inner));
        assert!(at(&p, 0, &[("B1", 0.0)]) && at(&p, 1, &[("B2", 630.0)]) && at(&p, 2, &[("A1", 0.0)]), "mode {mode}: {p:?}");
    }
}

/// Only a line that ends below the page is raised: text in the nested cells beside it that fits
/// stays where it is, and none moves down.
#[test]
fn a_nested_line_that_fits_stays_beside_one_that_does_not() {
    let b = || Para { lines: 2, ..para("B", 1).before(610.0) }.block();
    for mode in [14, 15] {
        // In the middle of the row, without space before it: 12 pt too low, it goes on.
        for c in [None, Some(para("C", 1).before(640.0).block())] {
            let (three, a) = (c.is_some(), with_height(&para("A", 1), 60.0));
            let mut inner = tall(row_of([a, b()].into_iter().chain(c).map(|b| vec![b]).collect()), 1260.0, HeightRule::AtLeast);
            inner.rows[0].cells[0].props.valign = Some(VAlign::Center);
            let p = pages(mode, None, nesting(table(&[&[Vec::new()]]), inner));
            assert!(at(&p, 0, &[("B1", 610.0), ("B2", 628.0)]) && at(&p, 1, &[("A1", 0.0)]), "mode {mode}, {three}: {p:?}");
            assert!(!three || at(&p, 0, &[("C1", 630.0)]), "mode {mode}: the one that then fits is raised: {p:?}");
        }
        // With space before it, it is raised, the others not, as low as it or lower.
        let a = with_height(&para("A", 1).before(600.0), 60.0);
        let p = pages(mode, None, nesting(table(&[&[Vec::new()]]), row_of(vec![vec![a], vec![b()], vec![para("C", 1).before(600.0).block()]])));
        assert!(at(&p, 0, &[("A1", 588.0), ("B1", 610.0), ("B2", 628.0), ("C1", 600.0)]), "mode {mode}: {p:?}");
        // Two as low, one taller: each ends with the page, in either order.
        for swap in [false, true] {
            let mut cells = vec![vec![para("A", 1).before(700.0).block()], vec![with_height(&para("B", 1).before(700.0), 60.0)]];
            if swap {
                cells.swap(0, 1);
            }
            let p = pages(mode, None, nesting(table(&[&[Vec::new()]]), row_of(cells)));
            assert!(at(&p, 0, &[("A1", 630.0), ("B1", 588.0)]) && near(top(&p, "E1"), 0.0), "mode {mode}, swapped {swap}: {p:?}");
        }
    }
}

/// Of nested cells beside each other each first line that ends below the page is raised, also where
/// a higher one fits, and each by what it needs. A later paragraph isn't: it goes on whole.
#[test]
fn every_low_first_line_of_nested_cells_is_raised() {
    let one = || table(&[&[Vec::new()]]);
    for mode in [14, 15] {
        let a = || para("A", 1).before(100.0);
        // Its line is from 640 to 658 pt down, 10 too low.
        let p = pages(mode, None, nesting(one(), table(&[&[vec![a()], vec![para("B", 1).before(640.0)]]])));
        assert!(at(&p, 0, &[("A1", 100.0), ("B1", 630.0)]) && at(&p, 1, &[("E1", 0.0), ("Z1", LINE)]), "mode {mode}: {p:?}");
        // So it is with only 20 pt before it, at the bottom of its cell.
        let mut inner = tall(table(&[&[vec![a()], vec![para("B", 1).before(20.0)]]]), 658.0, HeightRule::AtLeast);
        inner.rows[0].cells[1].props.valign = Some(VAlign::Bottom);
        let p = pages(mode, None, nesting(one(), inner));
        assert!(at(&p, 0, &[("A1", 100.0), ("B1", 630.0)]) && at(&p, 1, &[("E1", 10.0)]), "mode {mode}, at the bottom: {p:?}");
        // Three cells, and none that fits, in any order.
        for first in [100.0, 635.0] {
            for turn in 0..3 {
                let mut cells = [vec![para("A", 1).before(first)], vec![para("B", 1).before(640.0)], vec![para("C", 1).before(700.0)]];
                cells.rotate_left(turn);
                let p = pages(mode, None, nesting(one(), table(&[&cells])));
                let a = f32::min(first, 630.0);
                assert!(at(&p, 0, &[("A1", a), ("B1", 630.0), ("C1", 630.0)]) && at(&p, 1, &[("E1", 0.0)]), "mode {mode}, {first}, {turn}: {p:?}");
            }
        }
        // Not the second paragraph of a nested cell, nor that of the page's own.
        let b = || vec![para("B", 1), para("B", 2).before(622.0)];
        // In the nested cell the lines kept beside its space take their part of that.
        for (t, y) in [(nesting(one(), table(&[&[vec![a()], b()]])), 622.0 - 100.0), (table(&[&[vec![a()], b()]]), 622.0)] {
            let p = pages(mode, None, t);
            assert!(at(&p, 0, &[("A1", 100.0), ("B1", 0.0)]) && at(&p, 1, &[("B2", y)]), "mode {mode}: {p:?}");
        }
        // On the page the row goes on to: 660 pt before it, 18 of them beside `A2` on the first.
        let inner = table(&[&[paras("A", 5), vec![para("B", 1), para("B", 2).before(660.0)]]]);
        let p = pages(mode, Some(2.0 * LINE + 2.0), nesting(one(), inner));
        assert!(at(&p, 1, &[("A3", 0.0), ("A5", 2.0 * LINE), ("B2", 630.0)]) && at(&p, 2, &[("E1", 0.0)]), "mode {mode}, goes on: {p:?}");
    }
}

/// `t` floating at the left of the text it stands in.
fn floating(mut t: Table) -> Table {
    t.props.float = Some(TableFloat { h_rel: Anchor::Column, v_rel: Anchor::Paragraph, ..Default::default() });
    t
}

/// A low first line in a floating nested table is raised, and one beside such a table: neither takes
/// along the other's text.
#[test]
fn a_line_is_raised_alone_beside_a_floating_nested_table() {
    for mode in [14, 15] {
        let beside = |inner: Table, blocks: Vec<Arc<Block>>| {
            let mut t = table(&[&[Vec::new()]]);
            t.rows[0].cells[0].blocks = [vec![Arc::new(Block::Table(floating(inner)))], blocks].concat();
            t
        };
        // A tall line: raised above where the last lines beside it start.
        for n in [36, 40] {
            let inner = table_of(100.0, &[&[Vec::new()]]);
            let mut t = beside(inner, paras("E", n).iter().map(Para::block).collect());
            if let Block::Table(inner) = Arc::make_mut(&mut t.rows[0].cells[0].blocks[0]) {
                inner.rows[0].cells[0].blocks = vec![with_height(&para("B", 1).before(640.0), 60.0)];
            }
            let p = pages(mode, None, t);
            assert!(at(&p, 0, &[("B1", 588.0)]), "mode {mode}, {n}: {p:?}");
            for i in 1..=n {
                assert!(at(&p, (i - 1) / 36, &[(&format!("E{i}"), LINE * ((i - 1) % 36) as f32)]), "mode {mode}, {n}: {p:?}");
            }
            assert!(at(&p, 1, &[("Z1", LINE * (n - 36) as f32)]), "mode {mode}, {n}: {p:?}");
        }
        // The text beside the table is what is raised, its own line fits.
        let small = |n: usize| with_height(&para("B", n).before(if n == 1 { 635.0 } else { 0.0 }), 10.0);
        let mut inner = table_of(100.0, &[&[Vec::new()]]);
        inner.rows[0].cells[0].blocks = vec![small(1), small(2), small(3)];
        let p = page_lines_of(mode, beside(inner, vec![para("E", 1).before(634.0).block()]));
        assert!(at(&p, 0, &[("B1", 635.0), ("E1", 630.0)]) && at(&p, 1, &[("B2", 0.0), ("B3", 10.0), ("Z1", 20.0)]), "mode {mode}: {p:?}");
    }
}

fn page_lines_of(mode: u32, t: Table) -> Pages {
    let (d, laid) = lay_table(mode, None, t);
    page_lines(&d, &laid)
}

/// What an exact nested row on the page cuts off doesn't keep the line below that row from being
/// raised.
#[test]
fn a_line_below_text_an_exact_nested_row_cuts_off_is_raised() {
    for mode in [14, 15] {
        let mut t = nesting(table(&[&[Vec::new()]]), tall(table(&[&[vec![para("B", 1).before(700.0)]]]), 100.0, HeightRule::Exact));
        t.rows[0].cells[0].blocks[1] = para("E", 1).before(640.0).block();
        let p = page_lines_of(mode, t);
        assert!(at(&p, 0, &[("B1", 700.0), ("E1", 630.0)]) && at(&p, 1, &[("Z1", 0.0)]), "mode {mode}: {p:?}");
    }
}

/// The rows of tables nested in a cell that goes on, `depth` tables deep in all, each alone in the
/// one around it: the innermost has the line `N1` and, shaded, a height of 100 pt.
fn deep_shaded(depth: usize) -> Table {
    let line = Some(Border { style: BorderStyle::Single, width: 0.5, color: None, space: 0.0 });
    let mut inner = tall(table(&[&[paras("N", 1)]]), 100.0, HeightRule::AtLeast);
    inner.props.borders = Some(Borders { left: line, right: line, ..Default::default() });
    inner.rows[0].cells[0].props.shading = Some(Rgb(200, 0, 0));
    inner.rows[0].cells[0].props.picture = Some(Box::new(stretched()));
    for _ in 1..depth {
        inner = row_of(vec![vec![Arc::new(Block::Table(inner))]]);
    }
    inner
}

/// A cell's background picture as big as the cell.
fn stretched() -> CellPicture {
    CellPicture { media: "picture".into(), size: [10.0, 10.0], repeat: PictureRepeat::Stretch, align: [0.0; 2] }
}

/// Where each cell area of `page` is, with how deep its table's path is, and where its cells'
/// background pictures are.
fn areas(page: &Page) -> (Vec<(usize, f32, f32)>, Vec<(f32, f32)>) {
    let span = |it: &Placed| (it.vertical_span().0 - page.body.y, it.vertical_span().1 - page.body.y);
    let cell = |it: &Placed| if let Placed::Cell { table, .. } = it { Some((table.0.len(), span(it).0, span(it).1)) } else { None };
    let pictures = page.items.iter().filter(|it| matches!(it, Placed::Clip { .. })).map(span).collect();
    (page.items.iter().filter_map(cell).collect(), pictures)
}

/// A nested table that goes on whole beside spacing that ends with the page keeps its cells, shading,
/// picture and borders around its text, also where the row's minimum height makes the rest taller.
#[test]
fn a_nested_table_moving_on_whole_keeps_its_cells_around_its_text() {
    for mode in [14, 15] {
        for depth in [1, 2, 3] {
            let what = format!("mode {mode}, {depth} deep");
            let nested = Arc::new(Block::Table(deep_shaded(depth)));
            let b = vec![para("B", 1).after(1000.0 - 100.0 - LINE).block(), nested];
            let t = tall(row_of(vec![vec![para("A", 1).after(1000.0 - LINE).block()], b]), 300.0, HeightRule::AtLeast);
            let (d, laid) = lay_table(mode, None, t);
            let p = page_lines(&d, &laid);
            assert!(at(&p, 0, &[("A1", 0.0), ("B1", 0.0)]) && at(&p, 1, &[("N1", 0.0), ("Z1", 300.0)]), "{what}: {p:?}");
            let (cells, pictures) = areas(&laid.pages[1]);
            for (table, top, bottom) in cells {
                assert!(near(top, 0.0) && near(bottom, if table == 1 { 300.0 } else { 100.0 }), "{what}: {table}: {top} to {bottom}");
            }
            assert_eq!(pictures, [(0.0, 100.0)], "{what}");
            let found = boxes(&laid);
            assert!(found[0].is_empty(), "{what}: {found:?}");
            assert!(found[1].shades == [(0.0, 100.0)] && found[1].down == [(0.0, 100.0); 2], "{what}: {found:?}");
        }
    }
}

/// So does one the page's end cuts through: its part on the next page is what is left of it.
#[test]
fn the_rest_of_a_nested_row_is_no_shorter_beside_spacing() {
    for mode in [14, 15] {
        let mut inner = deep_shaded(1);
        inner.rows[0].props.height = Some(1000.0);
        inner.rows[0].cells[0].blocks = paras("N", 40).iter().map(Para::block).collect();
        let cells = vec![vec![para("A", 1).after(1000.0 - LINE).block()], vec![Arc::new(Block::Table(inner))]];
        let (_, laid) = lay_table(mode, None, tall(row_of(cells), 400.0, HeightRule::AtLeast));
        let (cells, pictures) = areas(&laid.pages[1]);
        assert_eq!(cells, [(1, 0.0, 400.0), (4, 0.0, 352.0), (1, 0.0, 400.0)], "mode {mode}");
        assert_eq!((pictures, boxes(&laid)[1].shades.clone()), (vec![(0.0, 352.0)], vec![(0.0, 352.0)]), "mode {mode}");
    }
}

/// The border below a nested table goes on with it: nothing of it is left where the table was.
#[test]
fn a_nested_table_moving_on_whole_leaves_no_border() {
    let line = Some(Border { style: BorderStyle::Single, width: 0.5, color: None, space: 0.0 });
    for mode in [14, 15] {
        // Without room for the line, and for the space after it only.
        for (room, after) in [(LINE + 8.0, 0.0), (2.0 * LINE + 8.0, 30.0)] {
            let mut inner = table(&[&[vec![para("N", 1).after(after)]]]);
            inner.props.borders = Some(Borders { left: line, bottom: line, right: line, ..Default::default() });
            let t = row_of(vec![vec![para("B", 1).block(), Arc::new(Block::Table(inner))], vec![para("C", 1).block()]]);
            let (d, laid) = lay_table(mode, Some(room), t);
            let (p, found) = (page_lines(&d, &laid), boxes(&laid));
            assert!(at(&p, 0, &[("B1", 648.0 - room)]) && at(&p, 1, &[("N1", 0.0)]), "mode {mode}, {after}: {p:?}");
            assert!(found[0].is_empty(), "mode {mode}, {after}: {found:?}");
            assert!(found[1].across.len() == 1 && found[1].down.len() == 2, "mode {mode}, {after}: {found:?}");
        }
    }
}

/// Shading and pictures end with their own cell where the one around it, or in it, is just as big.
#[test]
fn shading_of_a_nested_cell_as_big_as_its_outer_cell_ends_with_it() {
    let own = Rgb(1, 2, 3);
    for mode in [14, 15] {
        for depth in [1, 2, 3] {
            // Which of the cells is shaded, the outermost first, and which has a picture.
            for shaded in 0..1 << (depth + 1) {
                let is = |level: usize| shaded & (1 << level) != 0;
                for before in [false, true] {
                    let what = format!("mode {mode}, {depth} deep, shaded {shaded:b}, before {before}");
                    let b = if before { para("B", 1).before(700.0) } else { para("B", 1).after(900.0) };
                    let mut t = row_of(vec![vec![b.block()]]);
                    for level in (0..=depth).rev() {
                        if level < depth {
                            t = row_of(vec![vec![Arc::new(Block::Table(t))]]);
                        }
                        let props = &mut t.rows[0].cells[0].props;
                        props.shading = is(level).then_some(if level == 0 { own } else { Rgb(200, 0, 0) });
                        props.picture = is(level).then(|| Box::new(stretched()));
                    }
                    let (_, laid) = lay_table(mode, None, t);
                    let (cells, pictures) = areas(&laid.pages[0]);
                    assert!(cells.len() == depth + 1 && cells.iter().all(|c| near(c.1, 0.0) && near(c.2, 648.0)), "{what}: {cells:?}");
                    let fills = laid.pages[0].items.iter().filter(|it| matches!(it, Placed::Fill { .. }));
                    let fills: Vec<f32> = fills.map(|it| it.vertical_span().1 - laid.pages[0].body.y).collect();
                    let n = (0..=depth).filter(|&level| is(level)).count();
                    assert!(fills.len() == n && fills.iter().all(|&end| near(end, 648.0)), "{what}: {fills:?}");
                    assert!(pictures.len() == n && pictures.iter().all(|p| near(p.1, 648.0)), "{what}: {pictures:?}");
                    let (cells, pictures) = areas(&laid.pages[1]);
                    assert!(cells.is_empty() && pictures.is_empty() && boxes(&laid)[1].is_empty(), "{what}: {cells:?}");
                }
            }
        }
    }
}

/// A table in a text box in a nested cell that cuts it off stays with the box, its shading and
/// pictures too.
#[test]
fn a_shaded_table_in_a_text_box_stays_with_its_exact_nested_row() {
    use wordcraft_doc::para::{Float, Wrap};
    for mode in [14, 15] {
        let mut t = table(&[&[paras("T", 1), paras("D", 40)]]);
        t.rows[0].cells[0].blocks.push(Arc::new(Block::Table(one_line_table(vec![para("B", 1).block()]))));
        t.rows[0].cells[0].blocks.push(para("E", 1).block());
        let (_, laid) = lay_changed(mode, Some(3.0 * LINE + 4.0), t, |d| {
            let at = wordcraft_doc::Pos::new(StoryRef::Body, Path(vec![1, 0, 0, 1, 0, 0, 0]), 0);
            let float = Float { wrap: Wrap::Square, y: 4.0, ..Default::default() };
            let id = crate::tests::text_box_at(d, &at, "", 60.0, 90.0, float);
            let mut boxed = tall(table_of(40.0, &[&[paras("X", 1)]]), 70.0, HeightRule::AtLeast);
            boxed.rows[0].cells[0].props.shading = Some(Rgb(200, 0, 0));
            boxed.rows[0].cells[0].props.picture = Some(Box::new(stretched()));
            d.parts.get_mut(&id).expect("the box").blocks = vec![Arc::new(Block::Table(boxed)), para("Y", 1).block()];
        });
        let found = boxes(&laid);
        assert!(found[0].shades.len() == 1 && found[1].is_empty(), "mode {mode}: {found:?}");
        assert!(areas(&laid.pages[0]).1.len() == 1 && areas(&laid.pages[1]).1.is_empty(), "mode {mode}");
    }
}

/// A drawing canvas just as big as its cell isn't the cell's background: it goes on whole.
#[test]
fn a_canvas_as_big_as_its_cell_goes_on_whole() {
    use wordcraft_doc::para::{CanvasStyle, Float, GroupChild, Wrap};
    let member = crate::tests::picture(60.0, 40.0, Float::default());
    let canvas = InlineObject::Group {
        w: 200.0,
        h: 90.0,
        float: Float { wrap: Wrap::InFrontOfText, ..Default::default() },
        ch_w: 200.0,
        ch_h: 90.0,
        children: vec![GroupChild { x: 20.0, y: 10.0, obj: member }],
        canvas: Some(CanvasStyle { fill: None, stroke: None, stroke_width: 0.0 }),
    };
    for mode in [14, 15] {
        let (_, laid) = lay_changed(mode, Some(50.0), table(&[&[paras("B", 1), paras("C", 5)]]), |d| {
            let at = wordcraft_doc::Pos::new(StoryRef::Body, Path(vec![1, 0, 0, 0]), 0);
            d.insert_object(&at, canvas.clone(), &Default::default()).map(|_| ()).expect("inserted");
        });
        let cells = |page: &Page| page.items.iter().filter(|it| matches!(it, Placed::Cell { .. })).count();
        assert_eq!((cells(&laid.pages[0]), cells(&laid.pages[1])), (2, 2), "mode {mode}: the row splits");
        let clips: Vec<Vec<(f32, f32)>> = laid.pages.iter().map(|page| areas(page).1).collect();
        assert!(clips[0].is_empty() && clips[1].len() == 1 && near(clips[1][0].1 - clips[1][0].0, 90.0), "mode {mode}: {clips:?}");
    }
}

/// A continuous section that starts below other text changes none of this (#12250): its short part of
/// the page isn't the top of one, so a row whose first line doesn't fit there moves on, and is raised
/// or ends only with a whole page.
#[test]
fn a_row_at_the_top_of_a_continuous_section_moves_on_as_below_text() {
    for mode in [14, 15] {
        let low = tall(table(&[&[vec![para("B", 1).before(120.0)]]]), 900.0, HeightRule::AtLeast);
        for (what, t, y) in [
            ("space before that fits a page", table(&[&[vec![para("B", 1).before(120.0)]]]), 120.0),
            ("space before taller than a page", table(&[&[vec![para("B", 1).before(700.0)]]]), 648.0 - LINE),
            ("space after taller than a page", table(&[&[vec![para("B", 1).after(700.0)]]]), 0.0),
            ("a minimum height taller than a page", low, 120.0),
            ("a nested table", nesting(table(&[&[Vec::new()]]), table(&[&[vec![para("B", 1).before(700.0)]]])), 648.0 - LINE),
        ] {
            for columns in [0, 1, 2] {
                let what = format!("mode {mode}, {what}, columns {columns}");
                let (d, laid) = lay_changed(mode, Some(100.0), t.clone(), |d| {
                    if columns > 0 {
                        d.last_section.start = wordcraft_doc::section::SectionStart::Continuous;
                        let section = d.last_section.clone();
                        d.para_mut(StoryRef::Body, &Path::top(0)).expect("the text above").section = Some(Box::new(section));
                        d.last_section.columns.count = columns;
                    }
                });
                let p = page_lines(&d, &laid);
                assert!(p[0].is_empty() && at(&p, 1, &[("B1", y)]), "{what}: {p:?}");
                let short = |it: &&Placed| matches!(it, Placed::Cell { .. });
                assert_eq!(laid.pages[0].items.iter().filter(short).count(), 0, "{what}: nothing of the row is left");
            }
        }
    }
}

/// A floating text box in a cell stays on the page or goes on as a whole, with all that is in it: its
/// text and the cells, shading, borders and pictures of its tables, also where the page ends in them.
#[test]
fn a_text_box_in_a_split_row_keeps_all_that_is_in_it() {
    use wordcraft_doc::para::{Float, Wrap};
    let line = Some(Border { style: BorderStyle::Single, width: 0.5, color: None, space: 0.0 });
    let framed = |mut t: Table| {
        t.props.borders = Some(Borders { top: line, left: line, bottom: line, right: line, ..Default::default() });
        t.rows[0].cells[0].props.shading = Some(Rgb(200, 0, 0));
        t.rows[0].cells[0].props.picture = Some(Box::new(stretched()));
        t
    };
    // On each page, all that is of the box, from the box's top.
    let in_box = |d: &Document, laid: &DocLayout, id: u32| -> Vec<Vec<(String, f32, f32)>> {
        let item = |it: &Placed| match it {
            Placed::Lines { story, l0, l1, .. } if *story == StoryRef::Part(id) => Some(format!("lines {l0} to {l1}")),
            Placed::Cell { story, table, .. } if *story == StoryRef::Part(id) => Some(format!("cell {}", table.0.len())),
            Placed::Fill { .. } => Some("shading".into()),
            Placed::Rule { .. } => Some("border".into()),
            Placed::Clip { .. } => Some("picture".into()),
            Placed::Shape { .. } => Some("shape".into()),
            Placed::Object { .. } => Some("object".into()),
            _ => None,
        };
        let place = |page: &Page| {
            let top = page.items.iter().find(|it| matches!(it, Placed::Object { .. })).map_or(0.0, |it| it.vertical_span().0);
            let near = |y: f32| ((y - top) * 10.0).round() / 10.0;
            page.items.iter().filter_map(|it| item(it).map(|what| (what, near(it.vertical_span().0), near(it.vertical_span().1)))).collect()
        };
        assert!(d.parts.contains_key(&id));
        laid.pages.iter().map(place).collect()
    };
    for mode in [14, 15] {
        for wrap in [Wrap::Square, Wrap::TopAndBottom, Wrap::InFrontOfText, Wrap::BehindText] {
            for deep in [false, true] {
                let lay = |room: Option<f32>| {
                    let mut id = 0;
                    let mut t = table(&[&[paras("B", 3), paras("C", 12), Vec::new()]]);
                    // Beside a nested row that can get shorter, which one in the box never does.
                    t.rows[0].cells[2].blocks = vec![Arc::new(Block::Table(table(&[&[vec![para("D", 1).after(10.0)]]])))];
                    let (d, laid) = lay_changed(mode, room, t, |d| {
                        let at = wordcraft_doc::Pos::new(StoryRef::Body, Path(vec![usize::from(room.is_some()) as u32, 0, 0, 1]), 0);
                        let float = Float { wrap, y: 4.0, ..Default::default() };
                        id = crate::tests::text_box_at(d, &at, "", 90.0, 110.0, float);
                        let mut inner = framed(tall(table_of(60.0, &[&[vec![para("X", 1), para("X", 2)]]]), 60.0, HeightRule::AtLeast));
                        if deep {
                            inner = framed(row_of(vec![vec![Arc::new(Block::Table(inner)), para("W", 1).block()]]));
                        }
                        d.parts.get_mut(&id).expect("the box").blocks = vec![Arc::new(Block::Table(inner)), para("Y", 1).block()];
                    });
                    let found = in_box(&d, &laid, id);
                    (page_lines(&d, &laid), found)
                };
                let (_, whole) = lay(None);
                assert!(whole[0].len() > 8, "{whole:?}");
                // The box is from 22 to 132 pt down: the page ends above it, all through it and below it.
                for (room, on) in [
                    (29.0, 1),
                    (45.0, 1),
                    (62.0, 1),
                    (70.0, 1),
                    (75.0, 1),
                    (81.0, 1),
                    (86.0, 1),
                    (90.0, 1),
                    (100.0, 1),
                    (125.0, 1),
                    (140.0, 0),
                    (180.0, 0),
                ] {
                    let what = format!("mode {mode}, {wrap:?}, deep {deep}, room {room}");
                    let (p, found) = lay(Some(room));
                    assert!(
                        at(&p, 0, &[("B1", 648.0 - room), ("C1", 648.0 - room)]) && p[1].iter().any(|(name, _)| name == "C12"),
                        "{what}: it splits: {p:?}"
                    );
                    assert_eq!(found[on], whole[0], "{what}: {found:?}");
                    assert!(found[1 - on].is_empty(), "{what}: {found:?}");
                }
            }
        }
    }
}

/// Nor does a row of a table in such a box get shorter where the page ends in it: the text below the
/// box keeps its place under it on the next page.
#[test]
fn a_text_box_that_goes_on_keeps_its_room_in_the_cell() {
    use wordcraft_doc::para::{Float, Wrap};
    for mode in [14, 15] {
        for room in [45.0, 62.0, 70.0, 81.0] {
            let mut t = table(&[&[paras("B", 3), paras("C", 1), Vec::new()]]);
            t.rows[0].cells[2].blocks = vec![Arc::new(Block::Table(table(&[&[vec![para("D", 1).after(10.0)]]])))];
            let (d, laid) = lay_changed(mode, Some(room), t, |d| {
                let at = wordcraft_doc::Pos::new(StoryRef::Body, Path(vec![1, 0, 0, 1]), 0);
                let float = Float { wrap: Wrap::TopAndBottom, y: 4.0, ..Default::default() };
                let id = crate::tests::text_box_at(d, &at, "", 90.0, 110.0, float);
                let inner = tall(table_of(60.0, &[&[paras("X", 2)]]), 60.0, HeightRule::AtLeast);
                let outer = row_of(vec![vec![Arc::new(Block::Table(inner)), para("W", 1).block()]]);
                d.parts.get_mut(&id).expect("the box").blocks = vec![Arc::new(Block::Table(outer)), para("Y", 1).block()];
            });
            let p = page_lines(&d, &laid);
            assert!(at(&p, 0, &[("B1", 648.0 - room)]), "mode {mode}, room {room}: {p:?}");
            assert!(at(&p, 1, &[("B2", 110.0), ("B3", 110.0 + LINE), ("Z1", 110.0 + 2.0 * LINE)]), "mode {mode}, room {room}: {p:?}");
        }
    }
}

/// The lines in each frame of a text box on each page, the frames from the top down. Each frame's
/// shape is on its page, and each line named `X` in one frame only.
fn frames(d: &Document, laid: &DocLayout) -> Vec<Vec<String>> {
    let (mut shown, mut placed) = (Vec::new(), 0);
    let lines = page_lines(d, laid);
    for (page, lines) in laid.pages.iter().zip(&lines) {
        let mut rects: Vec<Rect> = Vec::new();
        for it in &page.items {
            let Placed::Object { rect, text_box, group_boxes, .. } = it else { continue };
            rects.extend(text_box.map(|_| *rect));
            rects.extend(group_boxes.iter().map(|(r, _)| Rect::new(rect.x + r.x, rect.y + r.y, r.w, r.h)));
        }
        rects.sort_by(|a, b| a.y.total_cmp(&b.y));
        let is_shape = |it: &Placed, frame: &Rect| matches!(it, Placed::Shape { rect, .. } if near(rect.x, frame.x) && near(rect.y, frame.y) && near(rect.h, frame.h));
        for frame in &rects {
            let drawn = |it: &&Placed| match it {
                Placed::Clip { items, .. } => items.iter().any(|it| is_shape(it, frame)),
                it => is_shape(it, frame),
            };
            assert_eq!(page.items.iter().filter(drawn).count(), 1, "the shape of the frame at {frame:?} is on its page");
        }
        let inside = |frame: &Rect| {
            let top = frame.y - page.body.y;
            let names = lines.iter().filter(|(_, y)| *y >= top && y + LINE <= top + frame.h).map(|(name, _)| name.as_str());
            names.filter(|name| name.starts_with(['N', 'X'])).collect::<Vec<_>>().join(" ")
        };
        shown.push(rects.iter().map(inside).collect::<Vec<_>>());
        placed += lines.iter().filter(|(name, _)| name.starts_with('X')).count();
    }
    let framed: usize = shown.iter().flatten().map(|names| names.matches('X').count()).sum();
    assert_eq!(framed, placed, "each line is in a frame: {shown:?}, {lines:?}");
    shown
}

const WRAPS: [wordcraft_doc::para::Wrap; 4] = {
    use wordcraft_doc::para::Wrap;
    [Wrap::Square, Wrap::TopAndBottom, Wrap::InFrontOfText, Wrap::BehindText]
};

/// A row with text boxes, put by `f` in the second paragraph of its first cell, that has `room` on
/// the first page: what is in each frame of them on each page.
fn frames_in_split_row(mode: u32, room: f32, f: impl FnOnce(&mut Document, &wordcraft_doc::Pos)) -> (DocLayout, Vec<Vec<String>>) {
    let (d, laid) = lay_changed(mode, Some(room), table(&[&[paras("B", 3), paras("C", 16)]]), |d| {
        f(d, &wordcraft_doc::Pos::new(StoryRef::Body, Path(vec![1, 0, 0, 1]), 0));
    });
    let p = page_lines(&d, &laid);
    assert!(p.len() == 2 && at(&p, 0, &[("B1", 648.0 - room), ("C1", 648.0 - room)]) && !p[1].is_empty(), "the row splits: {p:?}");
    let shown = frames(&d, &laid);
    (laid, shown)
}

/// Two lines and the frame's own margins, with a little to spare.
const FRAME: f32 = 2.0 * LINE + 8.0;

/// Linked text boxes show one story, each a part of it. Each frame stays on the page or goes on with
/// its own part, whichever comes first and also where they overlap.
#[test]
fn linked_text_boxes_in_a_split_row_keep_their_own_text() {
    use wordcraft_doc::para::Float;
    for mode in [14, 15] {
        for wrap in WRAPS {
            // How far down each frame of the chain is.
            for ys in [[4.0, 104.0], [104.0, 4.0], [4.0, 40.0], [40.0, 4.0]] {
                // Both go on, the page ends between their ends, both stay.
                for (room, higher, lower) in [(40.0, 1, 1), (80.0, 0, 1), (180.0, 0, 0)] {
                    let (_, shown) = frames_in_split_row(mode, room, |d, at| {
                        let ids = ys.map(|y| crate::tests::text_box_at(d, at, "", 60.0, FRAME, Float { wrap, y, ..Default::default() }));
                        d.parts.get_mut(&ids[0]).expect("the first box").blocks = paras("X", 4).iter().map(Para::block).collect();
                        d.parts.get_mut(&ids[0]).expect("the first box").body.next = Some(ids[1]);
                    });
                    let mut parts = ["X1 X2", "X3 X4"];
                    if ys[0] > ys[1] {
                        parts.swap(0, 1);
                    }
                    let mut expected = vec![Vec::new(), Vec::new()];
                    expected[higher].push(parts[0]);
                    expected[lower].push(parts[1]);
                    assert_eq!(shown, expected, "mode {mode}, {wrap:?}, at {ys:?}, room {room}");
                }
            }
        }
    }
}

/// So does a text box in a linked one, also one that starts in the room the first frame has left below
/// its text, so that both frames show its shape.
#[test]
fn a_text_box_in_linked_ones_goes_with_the_frame_around_it() {
    use wordcraft_doc::para::{Float, Wrap};
    for mode in [14, 15] {
        for wrap in WRAPS {
            for inner in [Wrap::InFrontOfText, Wrap::BehindText] {
                // Its line has no room of its own in the first frame, where only one that comes before the frame's text shows.
                let cut = if inner == Wrap::BehindText { "N1" } else { "" };
                for (anchor, expected) in [(0, [vec!["N1 X1 X2", "N1"], vec!["X3 X4"]]), (2, [vec!["X1 X2", cut], vec!["N1 X3 X4", "N1"]])] {
                    let (_, shown) = frames_in_split_row(mode, 100.0, |d, at| {
                        let ids = [(4.0, FRAME + 9.0), (104.0, FRAME)]
                            .map(|(y, h)| crate::tests::text_box_at(d, at, "", 60.0, h, Float { wrap, y, ..Default::default() }));
                        let head = d.parts.get_mut(&ids[0]).expect("the first box");
                        head.blocks = paras("X", 4).iter().map(Para::block).collect();
                        head.body.next = Some(ids[1]);
                        let at = wordcraft_doc::Pos::new(StoryRef::Part(ids[0]), Path(vec![anchor]), 0);
                        let id = crate::tests::text_box_at(d, &at, "", 40.0, LINE + 8.0, Float { wrap: inner, y: 6.0, ..Default::default() });
                        d.parts.get_mut(&id).expect("the box in it").blocks = vec![para("N", 1).block()];
                    });
                    assert_eq!(shown, expected, "mode {mode}, {wrap:?}, {inner:?} in {anchor}");
                }
            }
        }
    }
}

/// A group stays or goes on whole, with the text of its text boxes and its pictures, on a drawing
/// canvas too; so it does when they are linked to each other and to one outside the group.
#[test]
fn a_group_with_text_boxes_in_a_split_row_keeps_all_that_is_in_it() {
    use wordcraft_doc::para::{CanvasStyle, Float, GroupChild, ShapeKind};
    let text_box = |d: &mut Document, blocks: Vec<Para>| {
        let id = d.add_part(wordcraft_doc::PartKind::TextBox, blocks.iter().map(Para::block).collect());
        let mut shape = crate::tests::picture(60.0, LINE + 8.0, Float::default());
        if let InlineObject::Shape { kind, story, .. } = &mut shape {
            (*kind, *story) = (ShapeKind::TextBox, Some(id));
        }
        (id, shape)
    };
    let picture = InlineObject::Image {
        media: "picture".into(),
        w: 60.0,
        h: 10.0,
        alt: String::new(),
        float: Float::default(),
        crop: [0.0; 4],
        ole: None,
        fx: Default::default(),
    };
    for mode in [14, 15] {
        for wrap in WRAPS {
            for (linked, canvas) in [(false, false), (false, true), (true, false), (true, true)] {
                // The group is from 22 to 102 pt down, the frame outside it from 122 to 166.
                for (room, group, other) in [(40.0, 1, 1), (80.0, 1, 1), (110.0, 0, 1), (180.0, 0, 0)] {
                    let what = format!("mode {mode}, {wrap:?}, linked {linked}, canvas {canvas}, room {room}");
                    let (laid, shown) = frames_in_split_row(mode, room, |d, at| {
                        let (first, a) = text_box(d, paras("X", if linked { 4 } else { 1 }));
                        let (second, b) = text_box(d, if linked { Vec::new() } else { vec![para("X", 2)] });
                        let child = |y: f32, obj: InlineObject| GroupChild { x: 0.0, y, obj };
                        let group = InlineObject::Group {
                            w: 60.0,
                            h: 80.0,
                            float: Float { wrap, y: 4.0, ..Default::default() },
                            ch_w: 60.0,
                            ch_h: 80.0,
                            children: vec![child(0.0, a), child(30.0, picture.clone()), child(50.0, b)],
                            canvas: canvas.then_some(CanvasStyle { fill: None, stroke: None, stroke_width: 0.0 }),
                        };
                        d.insert_object(at, group, &Default::default()).map(|_| ()).expect("inserted");
                        let third = crate::tests::text_box_at(d, at, "", 60.0, FRAME, Float { wrap, y: 104.0, ..Default::default() });
                        if linked {
                            d.parts.get_mut(&first).expect("the first box").body.next = Some(second);
                            d.parts.get_mut(&second).expect("the second box").body.next = Some(third);
                        } else {
                            d.parts.get_mut(&third).expect("the third box").blocks = vec![para("X", 3).block(), para("X", 4).block()];
                        }
                    });
                    let mut expected = vec![Vec::new(), Vec::new()];
                    expected[group].extend(["X1", "X2"]);
                    expected[other].push("X3 X4");
                    assert_eq!(shown, expected, "{what}");
                    let pictures = |page: &Page| {
                        let is = |it: &Placed| matches!(it, Placed::Image { .. });
                        page.items.iter().filter(|it| is(it) || matches!(it, Placed::Clip { items, .. } if items.iter().any(is))).count()
                    };
                    assert_eq!((pictures(&laid.pages[group]), pictures(&laid.pages[1 - group])), (1, 0), "{what}: its picture");
                }
            }
        }
    }
}

/// The rows below a raised line in a nested table move up with it, whatever a table in a text box
/// beside them has at the same place in its own text.
#[test]
fn a_table_in_a_text_box_does_not_hold_back_the_rows_below_a_raised_line() {
    use wordcraft_doc::para::{Float, Wrap};
    for mode in [14, 15] {
        let lay = |with_box: bool| {
            let t = nesting(table(&[&[Vec::new()]]), table(&[&[vec![para("B", 1).before(700.0)]], &[paras("A", 1)]]));
            let (d, laid) = lay_changed(mode, None, t, |d| {
                if with_box {
                    let at = wordcraft_doc::Pos::new(StoryRef::Body, Path(vec![0, 0, 0, 1]), 0);
                    let id = crate::tests::text_box_at(d, &at, "", 90.0, 110.0, Float { wrap: Wrap::InFrontOfText, y: -86.0, ..Default::default() });
                    // Its second row is beside the raised line.
                    let mut deep = table_of(60.0, &[&[paras("X", 1)], &[vec![para("X", 2)]]]);
                    (deep.rows[1].props.height, deep.rows[1].props.height_rule) = (Some(80.0), HeightRule::AtLeast);
                    let outer = row_of(vec![vec![Arc::new(Block::Table(deep)), para("X", 3).block()]]);
                    d.parts.get_mut(&id).expect("the box").blocks = vec![Arc::new(Block::Table(outer)), para("X", 4).block()];
                }
            });
            let mut p = page_lines(&d, &laid);
            p.iter_mut().for_each(|lines| lines.retain(|(name, _)| !name.starts_with('X')));
            p
        };
        let alone = lay(false);
        assert!(at(&alone, 0, &[("B1", 630.0)]) && at(&alone, 1, &[("A1", 0.0), ("E1", LINE)]), "mode {mode}: {alone:?}");
        let beside = lay(true);
        assert!(at(&beside, 0, &[("B1", 630.0)]) && at(&beside, 1, &[("A1", 0.0), ("E1", LINE)]), "mode {mode}: {beside:?}");
    }
}

/// The text of a floating text box isn't the first of its cell, nor does it take part of the space
/// before a paragraph: the cell's own lines are where they are with a shape as big in its place, above
/// them or beside them or above the cell's top, also in a nested table.
#[test]
fn text_in_a_text_box_is_not_the_first_text_of_its_cell() {
    use wordcraft_doc::para::{Float, Wrap};
    // What the cell has, the paragraph the box is in, the room on the first page, and where the lines
    // that tell are.
    type Case = (&'static str, Vec<Para>, u32, Option<f32>, &'static [(usize, &'static str, f32)]);
    let cases: [Case; 5] = [
        ("space before", vec![para("B", 1).before(700.0)], 0, None, &[(0, "B1", 630.0)]),
        ("space after", vec![para("B", 1).after(700.0)], 0, None, &[(0, "B1", 0.0)]),
        ("widow control", vec![Para { lines: 3, widow: true, ..para("B", 1).before(605.0) }], 0, None, &[(0, "B1", 605.0), (0, "B2", 623.0)]),
        ("where the row goes on", vec![para("B", 1), para("B", 2).before(700.0)], 1, Some(LINE + 2.0), &[(1, "B2", 630.0)]),
        ("space before that goes on", vec![para("B", 1), para("B", 2).before(100.0)], 0, Some(110.0), &[(1, "B2", 100.0)]),
    ];
    let mut wrong = Vec::new();
    for mode in [14, 15] {
        for (what, b, anchor, room, expected) in &cases {
            for wrap in [Wrap::Square, Wrap::InFrontOfText, Wrap::BehindText] {
                for nested in [false, true] {
                    for y in [-20.0, 4.0, 20.0, 50.0, 300.0, 600.0] {
                        let lay = |text: bool| {
                            let mut t = table(&[&[b.clone(), paras("C", 40)]]);
                            if nested {
                                t = nesting(table(&[&[Vec::new()]]), t);
                            }
                            let (d, laid) = lay_changed(mode, *room, t, |d| {
                                let cell = [0, 0, 0].repeat(if nested { 2 } else { 1 });
                                let path = [vec![u32::from(room.is_some())], cell[1..].to_vec(), vec![*anchor]].concat();
                                let at = wordcraft_doc::Pos::new(StoryRef::Body, Path(path), 0);
                                let float = Float { wrap, y, ..Default::default() };
                                if text {
                                    let id = crate::tests::text_box_at(d, &at, "", 40.0, LINE + 8.0, float);
                                    d.parts.get_mut(&id).expect("the box").blocks = vec![para("X", 1).block()];
                                } else {
                                    let shape = crate::tests::picture(40.0, LINE + 8.0, float);
                                    d.insert_object(&at, shape, &Default::default()).map(|_| ()).expect("inserted");
                                }
                            });
                            let mut p = page_lines(&d, &laid);
                            p.iter_mut().for_each(|lines| lines.retain(|(name, _)| !name.starts_with('X')));
                            p
                        };
                        let (shape, text) = (lay(false), lay(true));
                        // Text in the way of the box moves, and in a nested table the lines kept beside a space
                        // that goes on take their part of it: then only the same as with the shape.
                        let moved = wrap == Wrap::Square || (nested && *room == Some(110.0));
                        let placed = moved || expected.iter().all(|&(page, name, y)| at(&text, page, &[(name, y)]));
                        if shape != text || !placed {
                            wrong.push(format!("mode {mode}, {what}, {wrap:?}, nested {nested}, {y}: {text:?}, with a shape {shape:?}"));
                        }
                    }
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{} wrong:\n{}", wrong.len(), wrong.join("\n"));
}

/// A nested table's row in a text box that goes on doesn't take along what else the cell has beside it.
#[test]
fn a_table_in_a_text_box_that_goes_on_leaves_a_shape_beside_it() {
    use wordcraft_doc::para::{Float, Wrap};
    for mode in [14, 15] {
        let (_, laid) = lay_changed(mode, Some(42.0), table(&[&[paras("B", 1), paras("C", 5)]]), |d| {
            let at = wordcraft_doc::Pos::new(StoryRef::Body, Path(vec![1, 0, 0, 0]), 0);
            // From 22 pt down, its line from 25.6 to 43.6.
            let id = crate::tests::text_box_at(d, &at, "", 60.0, 60.0, Float { wrap: Wrap::InFrontOfText, y: 22.0, ..Default::default() });
            let outer = row_of(vec![vec![Arc::new(Block::Table(table_of(40.0, &[&[paras("X", 1)]]))), para("X", 2).block()]]);
            d.parts.get_mut(&id).expect("the box").blocks = vec![Arc::new(Block::Table(outer)), para("X", 3).block()];
            let shape = crate::tests::picture(20.0, 10.0, Float { wrap: Wrap::InFrontOfText, x: 80.0, y: 30.0, ..Default::default() });
            d.insert_object(&at, shape, &Default::default()).map(|_| ()).expect("inserted");
        });
        let shapes = |page: &Page, h: f32| page.items.iter().filter(|it| matches!(it, Placed::Shape { rect, .. } if near(rect.h, h))).count();
        let on = |h: f32| laid.pages.iter().map(|page| shapes(page, h)).collect::<Vec<_>>();
        assert_eq!((on(60.0), on(10.0)), (vec![0, 1], vec![1, 0]), "mode {mode}: the box goes on, the shape stays");
    }
}
