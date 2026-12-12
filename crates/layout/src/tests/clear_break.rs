//! Text-wrapping breaks that clear floats (`w:br w:clear`, ECMA-376 §17.18.3): the line after
//! the break starts below the floating objects on the cleared side.

use crate::{Arc, Block, Document, LayoutCache, LayoutOptions, Placed, StoryRef, layout};
use wordcraft_doc::para::Anchor;
use wordcraft_doc::props::{BreakClear, HeightRule, TableFloat};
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
