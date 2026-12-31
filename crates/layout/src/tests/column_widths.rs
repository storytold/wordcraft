//! How a table's columns share its width when the saved grid doesn't fit its cells, checked against
//! Word's PDFs of the docxide-pdf `autofit-saved-grid-*`, `case61` and `case111` fixtures.

use crate::{Arc, Block, Document, LayoutCache, LayoutOptions, Placed, layout};
use wordcraft_doc::{Paragraph, Table, para_block};

/// A table with one row per slice in `rows`: each cell holds its column's word and asks for the slice's width.
fn table(words: &[&str], rows: &[&[f32]]) -> Table {
    let mut t = Table::new(rows.len(), words.len(), 300.0);
    t.props.style = None;
    for (row, widths) in t.rows.iter_mut().zip(rows) {
        for ((cell, w), word) in row.cells.iter_mut().zip(*widths).zip(words) {
            cell.props.width = Some(*w);
            cell.blocks = vec![para_block(Paragraph::with_text(word, Default::default()))];
        }
    }
    t
}

/// The columns' widths as laid out, and their longest words' with the cell margins.
fn columns(t: Table) -> (Vec<f32>, Vec<f32>) {
    let mut d = Document::from_text("After");
    let words = crate::measure_table_columns(&d, &t).iter().map(|c| c.0).collect();
    d.body.insert(0, Arc::new(Block::Table(t)));
    let l = layout(&d, &mut LayoutCache::new(), &LayoutOptions::default());
    let cells = l.pages[0].items.iter().filter_map(|i| if let Placed::Cell { rect, .. } = i { Some(*rect) } else { None });
    let top = cells.clone().map(|r| r.y).fold(f32::MAX, f32::min);
    (cells.filter(|r| r.y == top).map(|r| r.w).collect(), words)
}

const WORDS: [&str; 3] = ["Representatives", "together", "Unbreakableword"];

#[test]
fn columns_make_room_for_a_long_word_in_proportion_to_their_own_room() {
    crate::test_fonts();
    let asked = [150.0, 130.0, 20.0];
    let mut t = table(&WORDS, &[&asked]);
    t.props.width = Some(300.0);
    let mut shares = t.clone();
    let (got, words) = columns(t);
    let part = |i: usize| (asked[i] - got[i]) / (asked[i] - words[i]);
    assert!((got[2] - words[2]).abs() < 0.1, "the last column is {} wide for a word of {}", got[2], words[2]);
    assert!(part(0) > 0.1 && (part(0) - part(1)).abs() < 0.01, "{got:?} for words of {words:?}");
    assert!((got.iter().sum::<f32>() - 300.0).abs() < 0.1, "{got:?}");
    // Columns sized by percentages give equal widths instead.
    for (cell, w) in shares.rows[0].cells.iter_mut().zip(asked) {
        (cell.props.width, cell.props.width_pct) = (None, Some(w / 3.0));
    }
    let (got, _) = columns(shares);
    assert!((asked[0] - got[0] - (asked[1] - got[1])).abs() < 0.1, "percentages: {got:?}");
}

#[test]
fn cells_asking_for_more_than_the_tables_width_shrink_towards_their_longest_words() {
    crate::test_fonts();
    // Each column asks for its widest cell's width, whichever row that is in.
    let mut t = table(&WORDS, &[&[100.0, 90.0, 140.0], &[220.0, 60.0, 20.0]]);
    t.props.width = Some(300.0);
    let asked = [220.0, 90.0, 140.0];
    let (got, words) = columns(t);
    let kept = |i: usize| (got[i] - words[i]) / (asked[i] - words[i]);
    assert!(kept(0) < 0.9 && (kept(0) - kept(1)).abs() < 0.01 && (kept(0) - kept(2)).abs() < 0.01, "{got:?} for words of {words:?}");
    assert!((got.iter().sum::<f32>() - 300.0).abs() < 0.1, "{got:?}");
}

#[test]
fn a_fixed_table_without_a_width_takes_its_cells_widths_over_its_grid() {
    crate::test_fonts();
    let asked = [140.0, 90.0, 110.0];
    let mut t = table(&WORDS, &[&asked, &asked]);
    t.props.fixed = true;
    assert_ne!(t.grid, asked);
    let (got, _) = columns(t);
    assert_eq!(got.len(), asked.len());
    assert!(got.iter().zip(asked).all(|(w, a)| (w - a).abs() < 0.01), "{got:?}");
}

#[test]
fn a_nested_fixed_tables_cells_widths_size_the_column_around_it() {
    crate::test_fonts();
    for grid in [vec![50.0, 50.0], vec![]] {
        let mut nested = table(&["a", "b"], &[&[100.0, 100.0]]);
        nested.props.fixed = true;
        nested.grid = grid.clone();
        let mut outer = Table::new(1, 1, 80.0);
        outer.rows[0].cells[0].blocks = vec![Arc::new(Block::Table(nested)), para_block(Paragraph::default())];
        let mut d = Document::from_text("After");
        let contents = crate::measure_table_columns(&d, &outer)[0].0;
        assert!(contents >= 200.0, "AutoFit to Contents gives {contents} for a grid of {grid:?}");
        d.body.insert(0, Arc::new(Block::Table(outer)));
        let l = layout(&d, &mut LayoutCache::new(), &LayoutOptions::default());
        let right = |depth: usize| {
            let cells = l.pages[0].items.iter().filter_map(|i| match i {
                Placed::Cell { rect, table, .. } if table.0.len() == depth => Some(rect.right()),
                _ => None,
            });
            cells.fold(0.0, f32::max)
        };
        assert!(right(4) > 200.0 && right(4) <= right(1), "grid {grid:?}: the nested table ends at {}, its cell at {}", right(4), right(1));
    }
}

#[test]
fn empty_cells_asking_for_more_than_the_tables_width_shrink_like_ones_with_text() {
    crate::test_fonts();
    let mut t = table(&["", ""], &[&[150.0, 150.0]]);
    (t.props.width, t.grid) = (Some(200.0), vec![60.0, 140.0]);
    let (got, _) = columns(t);
    assert!((got[0] - got[1]).abs() < 0.1 && (got[0] + got[1] - 200.0).abs() < 0.1, "{got:?}");
}

#[test]
fn a_fixed_tables_cells_too_wide_to_add_up_keep_its_grid() {
    let mut t = table(&["a", "b"], &[&[f32::MAX, f32::MAX]]);
    (t.props.fixed, t.grid) = (true, vec![60.0, 140.0]);
    assert_eq!(columns(t).0, [60.0, 140.0]);
}
