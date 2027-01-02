//! Keep lines together and keep with next inside the cells of a row that splits across pages.
use crate::*;
use wordcraft_doc::props::{Border, BorderStyle, Borders};
use wordcraft_doc::{Block, Table, para_block};

/// The page of each line of cell 0 (paragraph, line) and of cell 1's only line, for a row pushed
/// `push` points down whose first cell holds a two-line paragraph and a one-line one.
fn pages(push: f32, mode: u32, keep: impl Fn(&mut Paragraph)) -> (Vec<usize>, usize) {
    let mut d = Document::from_text("Filler");
    d.settings.compat_mode = Some(mode);
    let para = |text: &str| {
        let mut p = Paragraph::with_text(text, Default::default());
        (p.props.space_before, p.props.space_after, p.props.widow_control) = (Some(0.0), Some(0.0), Some(false));
        p
    };
    if let Some(Block::Para(p)) = d.body.first_mut().map(Arc::make_mut) {
        p.props.space_before = Some(push);
    }
    let mut first = para(&format!("One{}two", wordcraft_doc::para::LINE_BREAK));
    keep(&mut first);
    let mut t = Table::new(1, 2, 440.0);
    t.rows[0].cells[0].blocks = vec![para_block(first), para_block(para("Three"))];
    t.rows[0].cells[1].blocks = vec![para_block(para("Beside"))];
    d.insert_block(StoryRef::Body, &Path::top(1), Block::Table(t)).unwrap();
    let l = layout(&d, &mut LayoutCache::new(), &LayoutOptions::default());
    let lines = |cell: u32| -> Vec<usize> {
        let on = |(n, pg): (usize, &Page)| -> Vec<usize> {
            let count = |it: &Placed| match it {
                Placed::Lines { path, l0, l1, .. } if path.0.len() == 4 && path.0[..3] == [1, 0, cell] => l1 - l0,
                _ => 0,
            };
            vec![n; pg.items.iter().map(count).sum()]
        };
        l.pages.iter().enumerate().flat_map(on).collect()
    };
    (lines(0), lines(1)[0])
}

/// Whether the row, moved down past the page's end a point at a time, ever splits after `kept`
/// lines of its first cell.
fn splits_after(kept: usize, mode: u32, keep: impl Fn(&mut Paragraph)) -> bool {
    (0..80).any(|step| {
        let (lines, beside) = pages(560.0 + step as f32, mode, &keep);
        assert_eq!(lines.len(), 3);
        let split = lines[kept - 1] != lines[kept];
        assert!(!split || beside == lines[0], "the row's cells start on one page");
        split
    })
}

#[test]
fn a_split_row_keeps_a_cells_lines_and_paragraphs_together_from_word_2013() {
    let plain = |_: &mut Paragraph| {};
    let keep_lines = |p: &mut Paragraph| p.props.keep_lines = Some(true);
    let keep_next = |p: &mut Paragraph| p.props.keep_next = Some(true);
    assert!(splits_after(1, 15, plain) && splits_after(2, 15, plain));
    assert!(!splits_after(1, 15, keep_lines), "the paragraph goes on whole");
    assert!(splits_after(2, 15, keep_lines), "the row still splits between paragraphs");
    assert!(!splits_after(2, 15, keep_next), "the paragraph goes on with the next");
    assert!(splits_after(1, 15, keep_next), "one that doesn't fit breaks, as in the body");
    assert!(splits_after(1, 14, keep_lines) && splits_after(2, 14, keep_next), "older layouts split anywhere");
}

/// Lays out `d` and checks that every line of the body is on one page, inside its text area.
fn assert_no_line_lost(d: &Document, what: &str) -> DocLayout {
    let l = layout(d, &mut LayoutCache::new(), &LayoutOptions::default());
    let mut shown: std::collections::HashMap<&Path, Vec<usize>> = Default::default();
    for (n, page) in l.pages.iter().enumerate() {
        for it in &page.items {
            let Placed::Lines { story: StoryRef::Body, path, para, l0, l1, y, .. } = it else { continue };
            shown.entry(path).or_insert_with(|| vec![0; para.lines.len()])[*l0..*l1].iter_mut().for_each(|k| *k += 1);
            let bottom = item_bottom(*y, para, *l0, *l1).unwrap();
            assert!(bottom <= page.body.bottom() + 0.1, "{what}: {path:?} runs to {bottom} on page {n}, below {}", page.body.bottom());
        }
    }
    for path in d.para_paths(StoryRef::Body) {
        assert!(shown.get(&path).is_some_and(|lines| lines.iter().all(|&k| k == 1)), "{what}: {path:?} shows {:?}", shown.get(&path));
    }
    l
}

/// A paragraph of `lines` lines, each 20 points high.
fn lines(lines: usize, keep: impl Fn(&mut Paragraph)) -> Arc<Block> {
    let mut p = Paragraph::with_text(&vec!["line"; lines].join(&wordcraft_doc::para::LINE_BREAK.to_string()), Default::default());
    (p.props.space_before, p.props.space_after) = (Some(0.0), Some(0.0));
    p.props.line_spacing = Some(wordcraft_doc::props::LineSpacing::Exactly(20.0));
    keep(&mut p);
    para_block(p)
}

/// A one-row table with `cells` below a filler paragraph `above` points high.
fn row_doc(above: f32, cells: Vec<Vec<Arc<Block>>>) -> Document {
    let mut d = Document::new();
    d.settings.compat_mode = Some(15);
    let filler = lines(1, |p| p.props.line_spacing = Some(wordcraft_doc::props::LineSpacing::Exactly(above)));
    let mut t = Table::new(1, cells.len(), 440.0);
    for (cell, blocks) in t.rows[0].cells.iter_mut().zip(cells) {
        cell.blocks = blocks;
    }
    d.body = vec![filler, Arc::new(Block::Table(t)), para_block(Paragraph::default())];
    d
}

#[test]
fn kept_paragraphs_taller_than_a_page_lose_no_line() {
    let keep_lines = |p: &mut Paragraph| p.props.keep_lines = Some(true);
    let keep_next = |p: &mut Paragraph| p.props.keep_next = Some(true);
    let tall_after_short = || [vec![lines(1, |_| {}); 3], vec![lines(50, keep_lines)]].concat();
    let long_chain = || vec![lines(1, keep_next); 100];
    for above in [20.0, 400.0] {
        assert_no_line_lost(&row_doc(above, vec![tall_after_short()]), "a paragraph taller than a page");
        assert_no_line_lost(&row_doc(above, vec![long_chain()]), "a chain over three pages");
        assert_no_line_lost(&row_doc(above, vec![long_chain(), tall_after_short(), vec![lines(3, keep_next); 40]]), "cells with different keeps");
    }
}

#[test]
fn a_kept_chain_too_long_for_a_page_starts_where_it_falls() {
    let keep_next = |p: &mut Paragraph| p.props.keep_next = Some(true);
    let table_starts = |chain: usize| {
        let l = assert_no_line_lost(&row_doc(400.0, vec![vec![lines(1, keep_next); chain]]), "a chain");
        l.pages.iter().position(|p| p.items.iter().any(|it| matches!(it, Placed::Lines { path, .. } if path.0[0] == 1)))
    };
    assert_eq!(table_starts(20), Some(1), "one that fits on a page goes on whole");
    assert_eq!(table_starts(60), Some(0), "like one in the body, moving on gains nothing");
}

#[test]
fn a_kept_chain_that_fits_the_next_page_goes_on_from_one_shortened_by_notes() {
    let keep_next = |p: &mut Paragraph| p.props.keep_next = Some(true);
    // 500 points of 648, with 200 of notes on the first page.
    let mut d = row_doc(20.0, vec![vec![lines(1, keep_next); 25]]);
    let id = d.add_part(wordcraft_doc::PartKind::Footnote, vec![lines(10, |_| {})]);
    let Block::Para(filler) = Arc::make_mut(&mut d.body[0]) else { panic!("paragraph") };
    let note = InlineObject::NoteRef { kind: wordcraft_doc::para::NoteKind::Footnote, id, custom: String::new() };
    filler.insert_object(0, note, &Default::default()).unwrap();
    // A row kept with the chain's row goes on with it.
    let Block::Table(t) = Arc::make_mut(&mut d.body[1]) else { panic!("table") };
    let mut above = Table::new(1, 1, 440.0).rows.remove(0);
    above.cells[0].blocks = vec![lines(1, keep_next)];
    t.rows.insert(0, above);
    let l = assert_no_line_lost(&d, "a chain below notes");
    let in_table = |p: &Page| p.items.iter().filter(|it| matches!(it, Placed::Lines { path, .. } if path.0[0] == 1)).count();
    assert_eq!(l.pages.iter().map(in_table).collect::<Vec<_>>(), [0, 26]);
}

#[test]
fn a_kept_caption_goes_over_with_a_table_whose_kept_paragraph_is_taller_than_a_page() {
    // 48 points are left of the page: the caption fits, but not the table's first lines below it.
    let mut d = row_doc(600.0, vec![vec![lines(50, |p| p.props.keep_lines = Some(true))]]);
    d.body.insert(1, lines(1, |p| p.props.keep_next = Some(true)));
    let l = assert_no_line_lost(&d, "a caption above a table");
    let starts = |block: u32| l.pages.iter().position(|p| p.items.iter().any(|it| matches!(it, Placed::Lines { path, .. } if path.0[0] == block)));
    assert_eq!((starts(1), starts(2)), (Some(1), Some(1)));
}

#[test]
fn a_kept_paragraph_takes_its_shading_and_borders_along() {
    let shade = wordcraft_doc::props::Rgb(1, 2, 3);
    let side = Some(Border { style: BorderStyle::Single, width: 3.0, color: None, space: 1.0 });
    let boxed = |p: &mut Paragraph| {
        p.props.keep_lines = Some(true);
        p.props.shading = Some(shade);
        p.props.borders = Some(Borders { top: side, bottom: side, left: side, right: side, ..Default::default() });
    };
    // Room for the first paragraph and two lines of the boxed one.
    let l = assert_no_line_lost(&row_doc(580.0, vec![vec![lines(1, |_| {}), lines(4, boxed)]]), "a boxed paragraph");
    let of_box = |it: &&Placed| match it {
        Placed::Fill { color, .. } => *color == shade,
        Placed::Rule { border, .. } => border.width == 3.0,
        _ => false,
    };
    assert_eq!(l.pages[0].items.iter().filter(of_box).count(), 0, "nothing of the box stays behind");
    let (top, bottom) = l.pages[1]
        .items
        .iter()
        .find_map(|it| match it {
            Placed::Lines { path, para, l0, l1, y, .. } if path.0[0] == 1 => Some((*y, item_bottom(*y, para, *l0, *l1)?)),
            _ => None,
        })
        .expect("the boxed paragraph's lines");
    let spans: Vec<_> = l.pages[1].items.iter().filter(of_box).map(Placed::vertical_span).collect();
    assert_eq!(spans.len(), 5, "its shading and four borders");
    assert!(spans[0].0 <= top && spans[0].1 >= bottom, "the shading {:?} covers the lines {top}..{bottom}", spans[0]);
}

#[test]
fn a_nested_cells_borders_stay_beside_the_text_left_when_its_last_paragraph_moves_on() {
    let side = Some(Border { style: BorderStyle::Single, width: 3.0, color: None, space: 0.0 });
    let mut nested = Table::new(1, 1, 200.0);
    nested.props.borders = Some(Borders { left: side, right: side, ..Default::default() });
    // Room for the first paragraph and one line of the second, which widow control moves on whole.
    nested.rows[0].cells[0].blocks = vec![lines(1, |_| {}), lines(4, |_| {})];
    let l = layout(&row_doc(600.0, vec![vec![Arc::new(Block::Table(nested)), lines(1, |_| {})]]), &mut LayoutCache::new(), &LayoutOptions::default());
    let sides = |p: &Page| p.items.iter().filter(|it| matches!(it, Placed::Rule { border, .. } if border.width == 3.0)).count();
    assert_eq!((sides(&l.pages[0]), sides(&l.pages[1])), (2, 2));
}

#[test]
fn a_box_starting_a_continued_cell_stays_inside_it() {
    let edge = Some(Border { style: BorderStyle::Single, width: 3.0, color: None, space: 10.0 });
    let boxed = |p: &mut Paragraph| {
        p.props.keep_lines = Some(true);
        p.props.borders = Some(Borders { top: edge, bottom: edge, left: edge, right: edge, ..Default::default() });
    };
    // The page ends in the boxed paragraph, or right above it.
    for above in [570.0, 622.0] {
        let l = assert_no_line_lost(&row_doc(above, vec![vec![lines(1, |_| {}), lines(4, boxed)]]), "a boxed paragraph");
        let page = &l.pages[1];
        let cell = page.items.iter().find_map(|it| if let Placed::Cell { rect, .. } = it { Some(*rect) } else { None }).expect("the cell");
        for it in &page.items {
            let Placed::Rule { border, .. } = it else { continue };
            let (top, bottom) = it.vertical_span();
            assert!(border.width != 3.0 || (top >= cell.y && bottom <= cell.bottom()), "{above}: a border at {top}..{bottom}, the cell {cell:?}");
        }
    }
}

/// Its drawings split from it as they fall, so keeping its text would part the two.
#[test]
fn a_cell_paragraph_with_a_drawing_splits_as_without_its_keeps() {
    use wordcraft_doc::para::{Anchor, Float, Wrap};
    let parts = |above: f32, wrap: Wrap, text_box: bool, keep: bool| {
        let mut d = row_doc(above, vec![vec![lines(2, |_| {}), lines(4, |_| {}), lines(2, |_| {})]]);
        let float = Float { wrap, h_rel: Anchor::Column, v_rel: Anchor::Paragraph, x: 200.0, ..Default::default() };
        let mut shape = tests::rect_shape(40.0, 10.0, float);
        if let InlineObject::Shape { story, .. } = &mut shape
            && text_box
        {
            *story = Some(d.add_part(wordcraft_doc::PartKind::TextBox, vec![lines(1, |_| {})]));
        }
        let Block::Table(t) = Arc::make_mut(&mut d.body[1]) else { panic!("table") };
        let Block::Para(p) = Arc::make_mut(&mut t.rows[0].cells[0].blocks[1]) else { panic!("paragraph") };
        (p.props.keep_lines, p.props.keep_next) = (Some(keep), Some(keep));
        p.insert_object(0, shape, &Default::default()).unwrap();
        let part = |it: &Placed| match it {
            Placed::Lines { path, l0, l1, .. } => (Some((path.clone(), *l0, *l1)), it.vertical_span()),
            _ => (None, it.vertical_span()),
        };
        let l = assert_no_line_lost(&d, "a paragraph with a drawing");
        l.pages.iter().map(|p| p.items.iter().map(part).collect::<Vec<_>>()).collect::<Vec<_>>()
    };
    for wrap in [Wrap::InFrontOfText, Wrap::BehindText, Wrap::Inline] {
        for text_box in [false, true] {
            for above in (500..640).step_by(10).map(|above| above as f32) {
                let (kept, plain) = (parts(above, wrap, text_box, true), parts(above, wrap, text_box, false));
                assert_eq!(kept, plain, "{wrap:?}, text box {text_box}, {above} points above");
            }
        }
    }
}
