//! Footnotes cited in table rows: they are laid out about once each however many pages the row
//! runs over, and rows that must stay together stay together with their notes (#5935 review).
//! The expectations follow from the rows without notes; they were not measured in Word.
use super::footnote;
use crate::notes::TABLE_NOTE_LAYOUTS;
use crate::*;
use wordcraft_doc::{Pos, Table, para_block};

fn lay(doc: &Document) -> DocLayout {
    layout(doc, &mut LayoutCache::new(), &LayoutOptions::default())
}

fn line(text: &str) -> Arc<Block> {
    let mut p = Paragraph::with_text(text, Default::default());
    p.props.space_after = Some(0.0);
    para_block(p)
}

/// The body rows of the first cell on each page.
fn rows_by_page(l: &DocLayout) -> Vec<Vec<usize>> {
    let row = |i: &Placed| if let Placed::Cell { row, cell: 0, .. } = i { Some(*row) } else { None };
    l.pages.iter().map(|p| p.items.iter().filter_map(row).collect()).collect()
}

fn note_page(l: &DocLayout, id: u32) -> Option<usize> {
    l.pages.iter().position(|p| p.items.iter().any(|i| matches!(i, Placed::Lines { story: StoryRef::Part(n), .. } if *n == id)))
}

/// `fillers` lines, then a table with a line in each row and a footnote in those listed.
fn noted_table(fillers: usize, rows: usize, notes: &[(usize, usize)], set: impl Fn(usize, &mut wordcraft_doc::Row)) -> (Document, Vec<u32>) {
    let mut d = Document::new();
    d.body = (0..fillers).map(|i| line(&format!("Filler {i}"))).collect();
    let mut t = Table::new(rows, 1, 468.0);
    for (ri, row) in t.rows.iter_mut().enumerate() {
        row.cells[0].blocks = vec![line(&format!("Row {ri}"))];
        set(ri, row);
    }
    d.body.push(Arc::new(Block::Table(t)));
    let ids = notes
        .iter()
        .map(|&(row, lines)| {
            let text = vec!["Note."; lines].join(&wordcraft_doc::para::LINE_BREAK.to_string());
            footnote(&mut d, &Pos { story: StoryRef::Body, path: Path(vec![fillers as u32, row as u32, 0, 0]), off: 3 }, &text)
        })
        .collect();
    (d, ids)
}

#[test]
fn the_notes_of_a_row_many_pages_tall_are_laid_out_about_once_each() {
    crate::test_fonts();
    let layouts = |n: usize| {
        let mut d = Document::new();
        let mut t = Table::new(1, 1, 468.0);
        t.rows[0].cells[0].blocks = (0..n).map(|i| line(&format!("Paragraph {i}"))).collect();
        d.body = vec![Arc::new(Block::Table(t))];
        let ids: Vec<u32> =
            (0..n).map(|i| footnote(&mut d, &Pos { story: StoryRef::Body, path: Path(vec![0, 0, 0, i as u32]), off: 4 }, "A note.")).collect();
        TABLE_NOTE_LAYOUTS.with(|c| c.set(0));
        let l = lay(&d);
        assert!(l.pages.len() > n / 60, "{n} notes: the row runs over many pages");
        assert!(ids.iter().all(|id| note_page(&l, *id).is_some()), "{n} notes: every note is placed");
        TABLE_NOTE_LAYOUTS.with(std::cell::Cell::get)
    };
    let (small, large) = (layouts(100), layouts(400));
    // Four times the notes, about four times the work: laying out the rest of the row's notes on
    // each page would take about sixteen times.
    assert!(large <= small * 6, "{small} note layouts for 100 notes, {large} for 400");
}

#[test]
fn a_header_row_moves_on_with_a_first_row_whose_note_needs_the_next_page() {
    crate::test_fonts();
    let mut moved = 0;
    for fillers in 1..60 {
        let (d, ids) = noted_table(fillers, 3, &[(1, 12)], |ri, row| row.props.header = ri == 0);
        let l = lay(&d);
        let pages = rows_by_page(&l);
        for (n, rows) in pages.iter().enumerate() {
            assert!(rows.is_empty() || rows.iter().any(|r| *r != 0), "{fillers} fillers: page {} holds only the header row: {pages:?}", n + 1);
        }
        let row = pages.iter().position(|r| r.contains(&1));
        assert_eq!(note_page(&l, ids[0]), row, "{fillers} fillers: the note starts on its row's page");
        // The table without its note stays: the note alone moved it.
        let plain = rows_by_page(&lay(&noted_table(fillers, 3, &[], |ri, row| row.props.header = ri == 0).0));
        moved += usize::from(plain.first().is_some_and(|r| r.contains(&1)) && pages.first().is_some_and(Vec::is_empty));
    }
    assert!(moved > 0, "the sweep has a table moved on by its note");
}

#[test]
fn a_kept_row_moves_on_with_a_next_row_whose_note_needs_the_next_page() {
    crate::test_fonts();
    for header in [false, true] {
        let kept = usize::from(header);
        let mut moved = 0;
        for fillers in 1..60 {
            let set = |ri: usize, row: &mut wordcraft_doc::Row| {
                row.props.header = header && ri == 0;
                row.props.cant_split = true;
                if ri == kept {
                    let mut p = Paragraph::with_text("Kept", Default::default());
                    p.props.space_after = Some(0.0);
                    p.props.keep_next = Some(true);
                    row.cells[0].blocks = vec![para_block(p)];
                }
            };
            let page_of = |pages: &[Vec<usize>], row| pages.iter().position(|r| r.contains(&row));
            let pages = rows_by_page(&lay(&noted_table(fillers, kept + 3, &[(kept + 1, 12)], set).0));
            assert_eq!(page_of(&pages, kept), page_of(&pages, kept + 1), "header {header}, {fillers} fillers: kept rows part: {pages:?}");
            let plain = rows_by_page(&lay(&noted_table(fillers, kept + 3, &[], set).0));
            moved += usize::from(page_of(&plain, kept + 1) == Some(0) && page_of(&pages, kept) == Some(1));
        }
        assert!(moved > 0, "header {header}: the sweep has rows moved on by the note");
    }
}
