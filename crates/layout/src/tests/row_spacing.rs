//! Paragraph spacing in the cells of a row that meets the end of a page. The rules were measured
//! in Word for Windows 16.0 (compatibility modes 14 and 15) and written down as a behaviour
//! specification; the tables here are our own.
use crate::*;
use wordcraft_doc::props::{LineSpacing, VMerge};
use wordcraft_doc::{Table, para_block};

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
    let mut t = Table::new(rows.len(), rows[0].len(), 400.0);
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
    let laid = layout(&d, &mut LayoutCache::new(), &LayoutOptions::default());
    let out: Pages = laid
        .pages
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
                        lines.push((name.to_string(), y + line.top - first - page.body.y));
                    }
                }
            }
            lines.sort_by(|a, b| a.0[..1].cmp(&b.0[..1]).then(a.1.total_cmp(&b.1)));
            lines
        })
        .collect();
    let mut names: Vec<&str> = out.iter().flatten().map(|(name, _)| name.as_str()).filter(|name| !name.starts_with('H')).collect();
    let placed = names.len();
    names.sort_unstable();
    names.dedup();
    let written = d.body.iter().map(|b| count_lines(b)).sum::<usize>();
    assert_eq!((placed, names.len()), (written, written), "each line once: {out:?}");
    for (name, y) in out.iter().flatten() {
        assert!(*y >= -0.01 && y + LINE <= height + 0.02, "{name} runs off the text area: {out:?}");
    }
    out
}

/// The lines of a block's text, a header's `H` left out.
fn count_lines(b: &Block) -> usize {
    match b {
        Block::Para(p) if p.text.is_empty() || p.text.starts_with('H') => 0,
        Block::Para(p) => p.text.split(wordcraft_doc::para::LINE_BREAK).count(),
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
