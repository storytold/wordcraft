//! Where a page ends in a table nested in a cell, its header rows aren't cut, and in Word 2013
//! layout they don't stay without the start of the row below them, as for a table in the body.
//! Every expected page here is Word's own (Word for Windows 16.0.20625, exported to PDF, the
//! same tables with lines of exactly 20 pt and borders of 0.5 pt).
use crate::*;
use wordcraft_doc::props::{LineSpacing, TextDirection};
use wordcraft_doc::{Row, Table, para_block};

/// One-line paragraphs `{label}1`, `{label}2`, … each exactly 20 pt high.
fn lines(label: &str, n: usize) -> Vec<Arc<Block>> {
    (1..=n).map(|i| line(&format!("{label}{i}"), 20.0)).collect()
}

fn line(text: &str, height: f32) -> Arc<Block> {
    let mut p = Paragraph::with_text(text, Default::default());
    p.props.space_before = Some(0.0);
    p.props.space_after = Some(0.0);
    p.props.line_spacing = Some(LineSpacing::Exactly(height));
    para_block(p)
}

/// A one-cell row.
fn row(blocks: Vec<Arc<Block>>) -> Row {
    let mut t = Table::new(1, 1, 200.0);
    t.rows[0].cells[0].blocks = blocks;
    t.rows.remove(0)
}

fn header(blocks: Vec<Arc<Block>>) -> Row {
    let mut r = row(blocks);
    r.props.header = true;
    r
}

fn cant_split(mut r: Row) -> Row {
    r.props.cant_split = true;
    r
}

fn table(rows: Vec<Row>) -> Table {
    let mut t = Table::new(1, rows[0].cells.len(), 200.0);
    t.rows = rows;
    t
}

/// A row holding `before`, the table of `rows` and a line `E1`.
fn nest(before: Vec<Arc<Block>>, rows: Vec<Row>) -> Row {
    let mut blocks = before;
    blocks.push(Arc::new(Block::Table(table(rows))));
    blocks.extend(lines("E", 1));
    row(blocks)
}

/// The table of `rows` with `room` points left above the page's end, in compatibility mode
/// `mode`: each page's lines in reading order, a run of them as `H1-6`. Turned text isn't
/// listed: Word wraps it again to the part of its row on each page, which WordCraft doesn't.
fn pages(rows: Vec<Row>, room: f32, mode: u32) -> String {
    let mut d = Document::new();
    d.body.clear();
    d.settings.compat_mode = Some(mode);
    let fill = d.last_section.text_height() - room;
    if fill > 0.0 {
        d.body.push(line("X1", fill));
    }
    d.body.push(Arc::new(Block::Table(table(rows))));
    d.body.push(line("Z1", 20.0));
    let mut c = LayoutCache::new();
    let l = layout(&d, &mut c, &LayoutOptions::default());
    let page = |pg: &Page| {
        let mut on: Vec<(f32, f32, String)> = pg
            .items
            .iter()
            .filter_map(|it| match it {
                Placed::Lines { story: StoryRef::Body, path, x, y, turn, .. } if !turn.is_turned() => {
                    d.para(StoryRef::Body, path).map(|p| (*y, *x, p.plain_text())).filter(|(_, _, t)| !t.is_empty())
                }
                _ => None,
            })
            .collect();
        on.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.total_cmp(&b.1)));
        let mut runs: Vec<(String, usize, usize)> = Vec::new();
        for (_, _, text) in on {
            let (label, n) = text.split_at(1);
            let n: usize = n.parse().unwrap();
            match runs.iter_mut().find(|(l, _, last)| l == label && *last + 1 == n) {
                Some(run) => run.2 = n,
                None => runs.push((label.to_string(), n, n)),
            }
        }
        runs.iter().map(|(l, a, b)| if a == b { format!("{l}{a}") } else { format!("{l}{a}-{b}") }).collect::<Vec<_>>().join(" ")
    };
    l.pages.iter().map(page).collect::<Vec<_>>().join(" | ")
}

/// [`pages`] with 130 pt of room, six lines, in Word 2013 layout and the one before it.
fn both(rows: impl Fn() -> Vec<Row>) -> [String; 2] {
    [15, 14].map(|mode| pages(rows(), 130.0, mode))
}

#[test]
fn a_nested_header_row_moves_on_whole() {
    let plain = both(|| vec![nest(vec![], vec![row(lines("H", 12)), row(lines("B", 2))])]);
    assert_eq!(plain, ["X1 H1-6 | H7-12 B1-2 E1 Z1"; 2], "a row that isn't a header row splits");
    let headed = || vec![header(lines("H", 12)), row(lines("B", 2))];
    assert_eq!(both(|| vec![nest(vec![], headed())]), ["X1 | H1-12 B1-2 E1 Z1"; 2]);
    assert_eq!(both(headed), ["X1 | H1-12 B1-2 Z1"; 2], "as in the body");
    assert_eq!(both(|| vec![nest(vec![], vec![header(lines("H", 12))])]), ["X1 | H1-12 E1 Z1"; 2], "a table's only row");
}

#[test]
fn what_is_above_a_nested_header_row_stays() {
    let headed = || vec![header(lines("H", 12)), row(lines("B", 2))];
    assert_eq!(both(|| vec![nest(lines("T", 2), headed())]), ["X1 T1-2 | H1-12 B1-2 E1 Z1"; 2], "text in its cell");
    assert_eq!(both(|| vec![row(lines("A", 2)), nest(vec![], headed())]), ["X1 A1-2 | H1-12 B1-2 E1 Z1"; 2], "the outer table's rows");
}

#[test]
fn a_header_row_two_tables_deep_moves_on_whole() {
    let deep = || vec![nest(vec![], vec![nest(vec![], vec![header(lines("H", 12)), row(lines("B", 2))])])];
    // Both cells around the tables end in a line `E1`.
    assert_eq!(both(deep), ["X1 | H1-12 B1-2 E1 E1 Z1"; 2]);
    // The header row itself holds a table, whose rows would split.
    let holding = || {
        let mut r = nest(vec![], vec![row(lines("H", 12)), row(lines("B", 2))]);
        r.props.header = true;
        vec![nest(vec![], vec![r, row(lines("C", 1))])]
    };
    assert_eq!(both(holding), ["X1 | H1-12 B1-2 E1 C1 E1 Z1"; 2]);
}

#[test]
fn nested_header_rows_go_on_together_in_word_2013_layout() {
    // The page ends in the second of three. Before Word 2013 layout each goes by itself.
    let three = || vec![nest(vec![], vec![header(lines("H", 4)), header(lines("I", 4)), header(lines("J", 4)), row(lines("B", 2))])];
    assert_eq!(both(three), ["X1 | H1-4 I1-4 J1-4 B1-2 E1 Z1", "X1 H1-4 | I1-4 J1-4 B1-2 E1 Z1"]);
}

#[test]
fn nested_header_rows_dont_stay_without_the_row_below_them() {
    let under = |n: usize, body: fn() -> Row| both(move || vec![nest(vec![], vec![header(lines("H", n)), body()])]);
    let goes_on = |rest: &str| [format!("X1 | {rest} E1 Z1"), format!("X1 {}", rest.replacen(" B", " | B", 1)) + " E1 Z1"];
    assert_eq!(under(2, || cant_split(row(lines("B", 12)))), goes_on("H1-2 B1-12"), "one that can't split");
    assert_eq!(under(6, || row(lines("B", 3))), goes_on("H1-6 B1-3"), "no room for its first line");
    let part = under(2, || row(lines("B", 12)));
    assert_eq!(part, ["X1 H1-2 B1-4 | B5-12 E1 Z1"; 2], "the header rows stay with a part of it");
    // The text above the nested table stays, and only the row right below the header rows counts.
    let text = both(|| vec![nest(lines("T", 2), vec![header(lines("H", 2)), cant_split(row(lines("B", 12)))])]);
    assert_eq!(text, ["X1 T1-2 | H1-2 B1-12 E1 Z1", "X1 T1-2 H1-2 | B1-12 E1 Z1"]);
    let second = both(|| vec![nest(vec![], vec![header(lines("H", 1)), row(lines("B", 1)), cant_split(row(lines("C", 12)))])]);
    assert_eq!(second, ["X1 H1 B1 | C1-12 E1 Z1"; 2]);
}

#[test]
fn the_row_below_nested_header_rows_starts_as_a_split_row_does() {
    let two_cells = |a: Vec<Arc<Block>>, b: Vec<Arc<Block>>| {
        let mut t = Table::new(1, 2, 200.0);
        t.rows[0].cells[0].blocks = a;
        t.rows[0].cells[1].blocks = b;
        t.rows.remove(0)
    };
    let mode_15 = |body: Row| {
        let mut head = two_cells(lines("H", 2), lines("I", 1));
        head.props.header = true;
        pages(vec![nest(vec![], vec![head, body])], 130.0, 15)
    };
    // The second cell's only line is taller than the room, and no cell is left empty.
    assert_eq!(mode_15(two_cells(lines("B", 12), vec![line("C1", 100.0)])), "X1 | H1-2 I1 B1-12 C1 E1 Z1");
    assert_eq!(mode_15(two_cells(lines("B", 12), lines("C", 1))), "X1 H1-2 I1 B1-4 C1 | B5-12 E1 Z1");
    // Set heights that don't fit.
    for rule in [HeightRule::AtLeast, HeightRule::Exact] {
        let mut body = row(lines("B", 2));
        (body.props.height, body.props.height_rule) = (Some(240.0), rule);
        let l = pages(vec![nest(vec![], vec![header(lines("H", 2)), body])], 130.0, 15);
        assert_eq!(l, "X1 | H1-2 B1-2 E1 Z1", "{rule:?}");
    }
}

#[test]
fn turned_text_in_the_row_below_nested_header_rows_has_no_say() {
    let two_cells = |a: Vec<Arc<Block>>, b: Vec<Arc<Block>>| {
        let mut t = Table::new(1, 2, 200.0);
        t.rows[0].cells[0].blocks = a;
        t.rows[0].cells[1].blocks = b;
        t.rows.remove(0)
    };
    // Turned text of `words` words beside `other`.
    let body = |dir: TextDirection, words: usize, other: Vec<Arc<Block>>| {
        let mut r = two_cells(vec![line(&vec!["Vertical"; words].join(" "), 20.0)], other);
        r.cells[0].props.text_direction = dir;
        r
    };
    let rows = |b: Row| {
        let mut head = two_cells(lines("H", 1), lines("I", 1));
        head.props.header = true;
        vec![nest(lines("T", 2), vec![head, b])]
    };
    // Turned text that fits doesn't keep the row on the page when the other cell's first line,
    // below its space before, runs past the page's end.
    let low = || {
        let mut p = Paragraph::with_text("B1", Default::default());
        (p.props.space_before, p.props.space_after, p.props.line_spacing) = (Some(200.0), Some(0.0), Some(LineSpacing::Exactly(20.0)));
        vec![para_block(p)]
    };
    for dir in [TextDirection::Down, TextDirection::Up] {
        assert_eq!(both(|| rows(body(dir, 1, low()))), ["X1 T1-2 | H1 I1 B1 E1 Z1", "X1 T1-2 H1 I1 | B1 E1 Z1"], "{dir:?}");
    }
    // Turned text running past the page's end doesn't stop the row starting: the text above
    // the nested table stays too.
    for dir in [TextDirection::Down, TextDirection::Up] {
        assert_eq!(both(|| rows(body(dir, 6, lines("B", 12)))), ["X1 T1-2 H1 I1 B1-3 | B4-12 E1 Z1"; 2], "{dir:?}");
    }
}

#[test]
fn widow_control_keeps_a_nested_header_row_with_two_lines_below_it() {
    // One paragraph of `n` lines below header rows that leave room for `6 - headers` of them.
    let on_page_1 = |headers: usize, n: usize, widow: bool| {
        // Words too wide for two on a line.
        let mut p = Paragraph::with_text(&vec!["MMMMMMMMMMMM"; n].join(" "), Default::default());
        p.props.line_spacing = Some(LineSpacing::Exactly(20.0));
        (p.props.space_before, p.props.space_after, p.props.widow_control) = (Some(0.0), Some(0.0), Some(widow));
        let mut d = Document::new();
        d.settings.compat_mode = Some(15);
        let fill = d.last_section.text_height() - 130.0;
        d.body = vec![
            line("X1", fill),
            Arc::new(Block::Table(table(vec![nest(vec![], vec![header(lines("H", headers)), row(vec![para_block(p)])])]))),
            line("Z1", 20.0),
        ];
        let mut c = LayoutCache::new();
        let l = layout(&d, &mut c, &LayoutOptions::default());
        let of = |r: u32| -> usize {
            let hit = |path: &Path| path.0.len() == 7 && path.0[4] == r;
            l.pages[0]
                .items
                .iter()
                .map(|it| {
                    if let Placed::Lines { path, l0, l1, .. } = it
                        && hit(path)
                    {
                        l1 - l0
                    } else {
                        0
                    }
                })
                .sum()
        };
        (of(0), of(1))
    };
    assert_eq!(on_page_1(4, 4, true), (4, 2), "two lines stay");
    assert_eq!(on_page_1(5, 4, true), (0, 0), "one alone doesn't, and takes the header row along");
    assert_eq!(on_page_1(5, 4, false), (5, 1), "without widow control it stays");
}

#[test]
fn nested_header_rows_taller_than_a_page_break_on_a_page_of_their_own() {
    let mode_15 = |rows: Vec<Row>, room: f32| pages(vec![nest(vec![], rows)], room, 15);
    assert_eq!(mode_15(vec![header(lines("H", 40)), row(lines("B", 2))], 130.0), "X1 | H1-32 | H33-40 B1-2 E1 Z1");
    assert_eq!(mode_15(vec![header(lines("H", 40)), row(lines("B", 2))], 648.0), "H1-32 | H33-40 B1-2 E1 Z1", "at the top of a page");
    let two = || vec![header(lines("H", 20)), header(lines("I", 20)), row(lines("B", 2))];
    assert_eq!(mode_15(two(), 130.0), "X1 | H1-20 I1-12 | I13-20 B1-2 E1 Z1", "two of them together");
    // With a row below them that no page holds with them, they break inside that row.
    let tall = vec![header(lines("H", 2)), cant_split(row(lines("B", 40)))];
    assert_eq!(mode_15(tall, 130.0), "X1 | H1-2 B1-30 | B31-40 E1 Z1");
}

#[test]
fn a_nested_row_marked_as_a_header_below_other_rows() {
    let rows = || vec![nest(vec![], vec![row(lines("B", 1)), header(lines("H", 12)), row(lines("C", 2))])];
    assert_eq!(both(rows), ["X1 B1 H1-5 | H6-12 C1-2 E1 Z1", "X1 B1 | H1-12 C1-2 E1 Z1"], "only before Word 2013 layout");
}

#[test]
fn before_word_2013_layout_a_nested_header_rows_set_height_isnt_kept_whole() {
    let rows = |rule| {
        let mut r = header(lines("H", 4));
        (r.props.height, r.props.height_rule) = (Some(240.0), rule);
        vec![nest(vec![], vec![r, row(lines("B", 2))])]
    };
    for rule in [HeightRule::AtLeast, HeightRule::Exact] {
        assert_eq!(both(|| rows(rule)), ["X1 | H1-4 B1-2 E1 Z1", "X1 H1-4 | B1-2 E1 Z1"], "{rule:?}");
    }
}

#[test]
fn a_nested_table_s_header_rows_arent_repeated() {
    let mut rows = vec![header(lines("H", 1))];
    rows.extend(["B", "C", "D"].map(|l| row(lines(l, 20))));
    let l = pages(vec![nest(vec![], rows)], 130.0, 15);
    assert_eq!(l.matches("H1").count(), 1, "{l}");
}

#[test]
fn the_outer_tables_header_row_goes_on_with_a_nested_one() {
    let outer = |before| vec![header(lines("O", 1)), nest(before, vec![header(lines("H", 12)), row(lines("B", 2))])];
    assert_eq!(both(|| outer(vec![])), ["X1 | O1 H1-12 B1-2 E1 Z1", "X1 O1 | O1 H1-12 B1-2 E1 Z1"]);
    assert_eq!(both(|| outer(lines("T", 1))), ["X1 O1 T1 | O1 H1-12 B1-2 E1 Z1"; 2]);
}
