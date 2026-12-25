//! Text-wrapping breaks that clear floats (`w:br w:clear`, ECMA-376 §17.18.3): the line after
//! the break starts below the floating objects on the cleared side.

use crate::{Arc, Block, Document, LayoutCache, LayoutOptions, Placed, StoryRef, layout};
use wordcraft_doc::para::Anchor;
use wordcraft_doc::props::{BreakClear, HeightRule, LineSpacing, TableFloat};
use wordcraft_doc::{Paragraph, Table};

const TABLE_TOP: f32 = 72.0;
const TABLE_H: f32 = 100.0;

/// A 200 pt floating table at the top left of the margin, then "Beside\nAfter" whose break
/// clears `clear`. Returns each line's left edge and top on the page.
fn lines(clear: Option<BreakClear>) -> Vec<(f32, f32)> {
    lines_of("Beside\nAfter", clear)
}

fn lines_of(text: &str, clear: Option<BreakClear>) -> Vec<(f32, f32)> {
    let mut d = Document::new();
    let mut t = Table::new(1, 1, 200.0);
    t.props.float = Some(TableFloat { h_rel: Anchor::Page, v_rel: Anchor::Page, x: 72.0, y: TABLE_TOP, overlap: false, ..Default::default() });
    t.rows[0].props.height = Some(TABLE_H);
    t.rows[0].props.height_rule = HeightRule::Exact;
    let mut p = Paragraph::with_text(text, Default::default());
    p.format(6, 7, &|c| c.break_clear = clear).unwrap();
    d.body = vec![Arc::new(Block::Table(t)), wordcraft_doc::para_block(p)];
    let l = layout(&d, &mut LayoutCache::new(), &LayoutOptions::default());
    l.pages[0]
        .items
        .iter()
        .filter_map(|i| match i {
            Placed::Lines { path, x, y, para, story: StoryRef::Body, .. } if path.0 == [1] => Some((x, y, para)),
            _ => None,
        })
        .flat_map(|(x, y, para)| {
            let top = para.lines.first().map_or(0.0, |l| l.top);
            para.lines.iter().map(move |l| (x + l.left, y + l.top - top))
        })
        .collect()
}

#[test]
fn a_clearing_break_moves_the_next_line_below_the_float() {
    let plain = lines(None);
    let [(bx, by), (ax, ay)] = plain.as_slice() else { panic!("{plain:?}") };
    // Control: both lines run beside the table.
    assert!(*bx >= 272.0 && *ax >= 272.0 && *ay < TABLE_TOP + TABLE_H, "{plain:?}");
    for clear in [BreakClear::All, BreakClear::Left] {
        let got = lines(Some(clear));
        let [(bx2, by2), (ax2, ay2)] = got.as_slice() else { panic!("{got:?}") };
        // The break's own line stays beside the table; the next one starts below it, at the margin.
        assert_eq!((bx2, by2), (bx, by), "{clear:?}");
        assert!(*ay2 >= TABLE_TOP + TABLE_H && *ay2 < TABLE_TOP + TABLE_H + 1.0, "{clear:?}: {got:?}");
        assert!((ax2 - 72.0).abs() < 0.01, "{clear:?}: {got:?}");
    }
    // The table is on the left: clearing the right side, or nothing, leaves the line beside it.
    for clear in [BreakClear::Right, BreakClear::None] {
        assert_eq!(lines(Some(clear)), plain, "{clear:?}");
    }
}

#[test]
fn a_clearing_break_at_the_paragraph_end_moves_the_mark_line_below_the_float() {
    let got = lines_of("Beside\n", Some(BreakClear::All));
    let [(bx, _), (mx, my)] = got.as_slice() else { panic!("{got:?}") };
    assert!(*bx >= 272.0, "{got:?}");
    assert!(*my >= TABLE_TOP + TABLE_H && *my < TABLE_TOP + TABLE_H + 1.0 && (mx - 72.0).abs() < 0.01, "{got:?}");
}

/// The tops of the lines of `text`, whose break at `at` clears `clear`, in a 468 pt column around
/// the areas `around`: (left, right, top, bottom).
fn tops_around(text: &str, (at, clear): (usize, BreakClear), around: &[(f32, f32, f32, f32)], change: fn(&mut Paragraph)) -> Vec<f32> {
    use crate::NumeralMode;
    use crate::para::{Exclusion, Grid, ParaEnv, layout_para};
    let areas: Vec<Exclusion> = around
        .iter()
        .map(|&(left, right, top, bottom)| Exclusion {
            top,
            bottom,
            left,
            right,
            top_bottom: false,
            contour: None,
            side: Default::default(),
            table: false,
            tight: false,
            joint: false,
        })
        .collect();
    let mut p = Paragraph::with_text(text, Default::default());
    p.format(at, at + 1, &|c| c.break_clear = Some(clear)).unwrap();
    change(&mut p);
    let env = ParaEnv {
        doc: &Document::new(),
        width: 468.0,
        label: None,
        fields: &Default::default(),
        show_hidden: false,
        field_codes: false,
        hide_deleted: Default::default(),
        table: None,
        proofing: None,
        typing_word: None,
        numeral: NumeralMode::default(),
        exclusions: &areas,
        space_before: 0.0,
        eq_number: 0,
        read_line_spacing: None,
        grid: Grid::default(),
        fit_objects: false,
        fitted: &[],
        joined: false,
    };
    layout_para(&p, &env).lines.iter().map(|l| l.top).collect()
}

/// A float is left or right by its centre in the text column, not between the paragraph's indents.
#[test]
fn the_cleared_side_is_judged_in_the_column() {
    let indented: fn(&mut Paragraph) = |p| p.props.indent_right = Some(288.0);
    let float = [(60.0, 160.0, 0.0, 100.0)];
    let left = tops_around("A\nB", (1, BreakClear::Left), &float, indented);
    assert!(left.len() == 2 && left[1] >= 100.0, "{left:?}");
    let right = tops_around("A\nB", (1, BreakClear::Right), &float, indented);
    assert!(right.len() == 2 && right[1] < 100.0, "{right:?}");
}

/// Every float the next line would meet is cleared, however many follow one another.
#[test]
fn a_long_run_of_floats_is_cleared() {
    let floats: Vec<_> = (0..80).map(|i| (0.0, 100.0, 20.0 * i as f32, 20.0 * (i + 1) as f32)).collect();
    let tops = tops_around("A\nB", (1, BreakClear::All), &floats, |_| {});
    assert!(tops.len() == 2 && tops[1] >= 1600.0, "{tops:?}");
}

/// The paragraph mark's line after a clearing break clears the floats its whole height meets.
#[test]
fn a_tall_mark_line_clears_the_float_below_its_text() {
    let spaced: [fn(&mut Paragraph); 2] =
        [|p| p.props.line_spacing = Some(LineSpacing::Exactly(40.0)), |p| p.props.line_spacing = Some(LineSpacing::AtLeast(40.0))];
    for change in spaced {
        // Without the clear the mark's line would take 40 to 80.
        assert_eq!(tops_around("A\n", (1, BreakClear::All), &[(0.0, 100.0, 60.0, 160.0)], change), [0.0, 160.0]);
    }
}

/// Wrapping that moves the next line down past another float still clears the cleared side's
/// floats it meets there.
#[test]
fn a_line_moved_down_by_wrapping_still_clears() {
    let exact: fn(&mut Paragraph) = |p| p.props.line_spacing = Some(LineSpacing::Exactly(20.0));
    // Full width (judged right by its centre) from 20 to 100; on the left from 60 to 160.
    let tops = tops_around("A\nB", (1, BreakClear::Left), &[(0.0, 468.0, 20.0, 100.0), (0.0, 100.0, 60.0, 160.0)], exact);
    assert_eq!(tops, [0.0, 160.0]);
}

/// So does a line whose first word doesn't fit beside a float and moves down to the next row.
#[test]
fn a_word_moved_down_past_a_float_still_clears() {
    let exact: fn(&mut Paragraph) = |p| p.props.line_spacing = Some(LineSpacing::Exactly(20.0));
    // Right of 50 (judged right by its centre) from 20 to 100; on the left from 60 to 160.
    let tops = tops_around("A\nExtraordinarily", (1, BreakClear::Left), &[(50.0, 468.0, 20.0, 100.0), (0.0, 100.0, 60.0, 160.0)], exact);
    assert_eq!(tops, [0.0, 160.0]);
}
