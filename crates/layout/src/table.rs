//! Table layout: column widths, cell boxes, row heights, merged cells, borders and shading,
//! table-style conditional formatting. Rows are laid out as free-standing boxes; pagination
//! moves whole rows or splits them between lines (`split_row`).

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;

use wordcraft_doc::numbering::Counters;
use wordcraft_doc::props::{Align, Border, BorderStyle, Borders, HeightRule, Rgb, TextDirection, VAlign, VMerge};
use wordcraft_doc::styles::{PartSet, TablePart, TableStyleProps};
use wordcraft_doc::{Block, Blocks, Paragraph, Row, StoryRef, Table};
use wordcraft_geom::Rect;

use crate::boxes::BoxContext;
use crate::para::{CellText, ClKind, ParaLayout};
use crate::{BoxInput, BoxLayout, Ctx, Placed, ViewMode, layout_box};

/// Largest preferred table width, as a share of the text column, that a file can ask for.
const MAX_WIDTH_SHARE: f32 = 10.0;

pub struct RowLayout {
    pub height: f32,
    /// Items relative to the table's top-left (x) and the row's top (y).
    pub items: Vec<Placed>,
    /// The room the row keeps below its text: the bottom cell margin and border band. Part of a
    /// row split across pages keeps it too.
    pub bottom: f32,
    /// The width of the border below a row that another row follows (it belongs to the next
    /// row's top band). Word wants it on the page too: the row fits only where its height and
    /// this border do.
    pub edge: f32,
    /// The row's cells: the items each one owns and where its content ends.
    pub cells: Vec<CellPart>,
    /// What a vertical merge running over a page break adds to this row.
    pub merge: MergeEdges,
}

/// Items of a row for vertical merges crossing a page break (#8872). Rows are laid out before
/// they meet a page, so these are placed only when the row starts or ends one.
#[derive(Clone, Default)]
pub struct MergeEdges {
    /// When the row is the first on a page: the continuing merge's fill and top border.
    pub top: Vec<Placed>,
    /// When the row is the last on a page: the closing bottom border of a merge running on.
    pub end: Vec<Placed>,
    /// `(x, w)` of each vertical merge in this row that continues onto the following row.
    pub spans: Vec<(f32, f32)>,
    /// `(x, w)` of each vertical merge that ends in this row: it too continues past the first part
    /// of the row when the row is split.
    pub ends: Vec<(f32, f32)>,
}

/// A cell of a [`RowLayout`].
#[derive(Clone)]
pub struct CellPart {
    /// Top cell margin and visible border band retained on a continuation.
    pub(crate) top: f32,
    /// Its items in the row's `items` (its fill, text, borders and cell area).
    pub items: std::ops::Range<usize>,
    /// Laid-out content, excluding this cell's background, borders and hit area.
    pub(crate) content: std::ops::Range<usize>,
    /// Where its content ends below the row's top, its last paragraph's space after included
    /// (what the part of the row left on a page must hold); `None` for turned text and a cell
    /// covered by a vertical merge.
    pub end: Option<f32>,
    /// How far a cell aligned to the middle or bottom of its row moved its content down, for
    /// splitting the row; `None` for a cell at the top.
    pub(crate) align: Option<CellAlign>,
}

/// The vertical alignment applied to a cell's content (see [`CellPart::align`]).
#[derive(Clone)]
pub(crate) struct CellAlign {
    pub valign: VAlign,
    /// How far the content moved down.
    pub dy: f32,
    /// The height it was aligned by: the content and the cell's margins.
    pub height: f32,
}

pub struct TableLayout {
    /// Table x offset within the column.
    pub x: f32,
    pub width: f32,
    /// Left and right limits of the painted grid, relative to its x.
    pub(crate) border_bounds: (f32, f32),
    pub rows: Vec<RowLayout>,
    /// Vertically merged restart cells whose alignment or turned text can change when a merge
    /// crosses a page break, sorted ascending by row index.
    merges: Vec<(usize, Vec<MergeRestart>)>,
    /// Table-style cell text formatting referenced by [`MergedTurned::region`].
    cell_text: Vec<(Region, CellText)>,
}

/// A vertically merged restart cell in a laid-out row whose placement depends on the height of
/// the merge visible on the page it starts on.
struct MergeRestart {
    /// Cell index in the row's `cells`.
    ci: usize,
    /// Full height of the merge across all rows it spans.
    span_h: f32,
    /// Present for turned text, which must be laid out again when `room` shortens its line
    /// length; horizontal cells only shift their existing items.
    turned: Option<MergedTurned>,
}

struct MergedTurned {
    /// The cell's turned items in the row's `items`.
    content: std::ops::Range<usize>,
    /// Line length the cell was laid out with in [`layout_table`].
    len: f32,
    /// Vertical margins and border bands subtracted from `align_span` to get the line length.
    insets: f32,
    frame: TurnedFrame,
    region: Region,
    start: CellStart,
}

#[derive(Clone, Copy)]
struct TurnedFrame {
    turn: TextDirection,
    valign: VAlign,
    x: f32,
    left_margin: f32,
    cw: f32,
    top: f32,
}

fn valign_offset(valign: VAlign, span: f32, align_h: f32) -> f32 {
    match valign {
        VAlign::Top => 0.0,
        VAlign::Center => ((span - align_h) / 2.0).max(0.0),
        VAlign::Bottom => (span - align_h).max(0.0),
    }
}

/// The across-cell reach of a turned cell's laid-out box, cutting at the hidden end-of-cell mark
/// when `w:hideMark` is set (matching the horizontal cell path).
fn turned_across(cell: &wordcraft_doc::table::Cell, layout: &BoxLayout) -> f32 {
    let mut height = layout.height;
    if cell.props.hide_mark {
        if cell.blocks.last().and_then(|b| b.as_para()).is_some_and(|p| p.text.is_empty()) {
            height = layout.last_top;
        } else if let Some(top) = layout.mark_top {
            height = top;
        }
    }
    height.max(layout.floats_bottom)
}

/// Rotate and position `items` inside a turned cell whose lines span `len` vertically and
/// `across` horizontally.
fn place_turned(items: &mut [Placed], frame: TurnedFrame, len: f32, across: f32) {
    let off = valign_offset(frame.valign, frame.cw, across);
    let (ox, oy) = match frame.turn {
        TextDirection::Up => (frame.x + frame.left_margin + off, frame.top + len),
        _ => (frame.x + frame.left_margin + frame.cw - off, frame.top),
    };
    for it in items {
        it.turn(frame.turn, ox, oy);
    }
}

const DEFAULT_MARGINS: [f32; 4] = [0.0, 5.4, 0.0, 5.4];

/// The longest line turned text gets when its row height isn't exact (a Letter page's body
/// height): longer text wraps.
const TURNED_MAX: f32 = 648.0;
/// The longest line turned text ever gets (Word's largest page, 22 inches).
const TURNED_LIMIT: f32 = 1584.0;

#[cfg(test)]
thread_local! {
    /// Rows measured for the text their cells need ([`ColumnNeeds::row_heights`]), for tests.
    pub(crate) static ROW_MEASURES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// Tables laid out, measuring layouts too, for tests.
    pub(crate) static TABLE_LAYOUTS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// The equation count each measurement of turned text for its column started from, for tests.
    pub(crate) static TURNED_MEASURED_EQ: std::cell::RefCell<Vec<u32>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// A cell whose text is turned, between the two passes of [`layout_table`].
struct Turned {
    turn: TextDirection,
    /// Line length it was laid out with, and how far its lines reach across the cell.
    len: f32,
    across: f32,
    /// The state its layout started in, to lay it out again the same way.
    start: CellStart,
    /// Its table style parts and cell index in the row.
    region: Region,
    ci: usize,
    /// Top margin plus top border band.
    top: f32,
}

/// The state a turned cell's first layout started in, to lay it out again the same way
/// ([`lay_out_again`]).
#[derive(Clone)]
struct CellStart {
    /// List counters (for the lists used in the cell) and the equation count before the cell.
    counts: (Counters, u32),
    /// The text boxes its layout showed, in order ([`crate::textbox::Takes`]).
    boxes: Vec<crate::textbox::Shown>,
}

/// Lay a turned cell's content (`input`, at another length) out again in place of its first
/// layout, as that layout did: from the list numbers and equation count it started with, showing
/// the text boxes it showed as it showed them, without laying them out (or counting them) again.
/// The state the layout carries on with stays as it is: the first layout counted the cell.
fn lay_out_again(ctx: &mut Ctx, start: &CellStart, input: BoxInput<'_>) -> BoxLayout {
    let now = ctx.retained(false);
    (ctx.counters, ctx.eq_count) = start.counts.clone();
    ctx.takes.start_play(start.boxes.clone());
    let b = layout_box(ctx, input);
    ctx.takes.end_play();
    ctx.rewind(now);
    b
}
/// The minimum height of the rows a vertically merged cell starting at row `ri`, grid column
/// `g`, spans, when it spans more than one and each has a minimum (`w:hRule="atLeast"`): Word
/// wraps the cell's turned text to it when the lines fit across the column.
fn merged_min_height(t: &Table, ri: usize, g: usize) -> Option<f32> {
    let starts = t.cell_at_grid(ri, g).and_then(|ci| t.rows.get(ri)?.cells.get(ci)).is_some_and(|c| c.props.vmerge == VMerge::Restart);
    if !starts {
        return None;
    }
    let min = |r: &Row| r.props.height.filter(|h| h.is_finite() && *h > 0.0 && r.props.height_rule == HeightRule::AtLeast);
    let mut total = min(t.rows.get(ri)?)?;
    let mut k = ri + 1;
    while let Some(r) = t.rows.get(k)
        && t.cell_at_grid(k, g).is_some_and(|ci| t.grid_col(k, ci) == g && r.cells.get(ci).is_some_and(|c| c.props.vmerge == VMerge::Continue))
    {
        total += min(r)?;
        k += 1;
    }
    (k > ri + 1).then_some(total)
}

/// The number of grid columns of `t` ([`Table::cols`]), which walks every row (each row counted
/// as a step of [`crate::work`]).
fn grid_cols(t: &Table) -> usize {
    crate::work::steps(t.rows.len());
    t.cols()
}

/// How long the lines laid out in `items` are without the room they didn't use: the length
/// turned text needs so that nothing wraps.
fn natural_length(items: &[Placed]) -> f32 {
    let mut len = 0.0f32;
    for it in items {
        let Placed::Lines { para, l0, l1, x, .. } = it else { continue };
        let indents = para.rp.indent_left.max(0.0) + para.rp.indent_right.max(0.0) + para.rp.indent_first.max(0.0);
        for l in para.lines.get(*l0..*l1).unwrap_or(&[]) {
            let (mut lo, mut hi) = (f32::MAX, f32::MIN);
            for v in &l.vis {
                lo = lo.min(v.x);
                hi = hi.max(v.x + v.w);
            }
            if l.vis.is_empty()
                && let (Some(a), Some(b)) = (l.xs.first(), l.xs.last())
            {
                (lo, hi) = (*a, *b);
            }
            let hy = l.hyphen.map_or(0.0, |h| h.2);
            if hi >= lo {
                len = len.max(x.max(0.0) + hi - lo + hy + indents);
            }
        }
    }
    // A little slack, so laying the text out again at this length doesn't wrap it.
    len + 0.5
}

/// The table's style with its based-on chain merged.
fn table_style(ctx: &Ctx, t: &Table) -> Option<TableStyleProps> {
    ctx.doc.styles.table_style(t.props.style.as_deref()?)
}

/// The table's default cell margins: its own, else its style's, else Word's.
fn default_margins(t: &Table, style: Option<&TableStyleProps>) -> [f32; 4] {
    t.props.cell_margins.or(style.and_then(|s| s.parts.cell_margins)).unwrap_or(DEFAULT_MARGINS)
}

/// The margins (top, left, bottom, right; points) of cell `cell` of row `row`: its own, else the
/// table's defaults. The layout uses the left and right ones as they are (the app's ruler
/// measures a cell's indents from them) but gives every cell in a row the row's largest top and
/// bottom margins.
pub fn cell_margins(doc: &wordcraft_doc::Document, t: &Table, row: usize, cell: usize) -> [f32; 4] {
    let style = t.props.style.as_deref().and_then(|id| doc.styles.table_style(id));
    let defaults = default_margins(t, style.as_ref());
    t.rows.get(row).and_then(|r| r.cells.get(cell)).map_or(defaults, |cell| cell.props.resolved_margins(defaults))
}

/// The most paragraphs [`measure_table_columns`] lays out: a huge table is measured by its first
/// rows only, so AutoFit stays quick.
const MEASURE_BUDGET: usize = 4000;
/// The line length paragraphs are measured at: wide enough that nothing real wraps.
pub(crate) const MEASURE_WIDE: f32 = 15_840.0;
/// What an empty cell's text needs (about a paragraph mark), points.
const EMPTY_TEXT: f32 = 12.0;

/// Paragraph indents alone take no content width in a cell. An empty list item still
/// has a label, including when its numbering comes from a paragraph style.
fn empty_unnumbered(p: &Paragraph, doc: &wordcraft_doc::Document) -> bool {
    p.text.is_empty() && p.props.numbering.or_else(|| doc.styles.resolve_para(&p.props).numbering).is_none_or(|n| n.num == 0)
}

/// What one paragraph needs: the longest run of text without a break opportunity (`min`) and
/// its longest line when nothing wraps (`max`), indents included.
fn measure_para(p: &wordcraft_doc::Paragraph, env: &crate::para::ParaEnv) -> (f32, f32) {
    use crate::para::ClKind;
    if empty_unnumbered(p, env.doc) {
        return (0.0, 0.0);
    }
    let pl = crate::para::layout_para(p, env);
    let rp = &pl.rp;
    let indents = rp.indent_left.max(0.0) + rp.indent_right.max(0.0) + rp.indent_first.max(0.0);
    let (mut word, mut min) = (0.0f32, 0.0f32);
    for c in &pl.clusters {
        match c.kind {
            ClKind::Text | ClKind::Object(_) => word += c.adv.max(0.0),
            ClKind::Marker => {}
            _ => {
                min = min.max(word);
                word = 0.0;
            }
        }
        if c.break_after {
            min = min.max(word);
            word = 0.0;
        }
    }
    min = min.max(word);
    let mut max = 0.0f32;
    for l in &pl.lines {
        let (mut lo, mut hi) = (f32::MAX, f32::MIN);
        for k in l.c0..l.c1 {
            let (Some(c), Some(a), Some(b)) = (pl.clusters.get(k), l.cl_left(k), l.cl_right(k)) else { continue };
            lo = lo.min(a.min(b));
            if !matches!(c.kind, ClKind::Space | ClKind::Marker | ClKind::LineBreak | ClKind::PageBreak | ClKind::ColumnBreak) {
                hi = hi.max(a.max(b));
            }
        }
        if hi > lo {
            max = max.max(hi - lo + l.hyphen.map_or(0.0, |h| h.2));
        }
    }
    let min = if min.is_finite() { min } else { 0.0 };
    let max = if max.is_finite() { max.max(min) } else { min };
    (min + indents, max + indents)
}

/// What each grid column of `t` needs for AutoFit to Contents, as (narrowest, widest) in points
/// with cell margins included: the narrowest fits each cell's longest word (text that can't
/// wrap), the widest fits every paragraph on one line. A cell spanning several columns spreads
/// what its columns lack over them. Paragraphs are laid out with the table style's formatting;
/// after [`MEASURE_BUDGET`] paragraphs the remaining rows are skipped.
pub fn measure_table_columns(doc: &wordcraft_doc::Document, t: &Table) -> Vec<(f32, f32)> {
    use wordcraft_doc::Block;
    let style = t.props.style.as_deref().and_then(|id| doc.styles.table_style(id));
    let margins_def = default_margins(t, style.as_ref());
    let ncols = grid_cols(t).clamp(1, wordcraft_doc::table::MAX_COLS);
    let fields = crate::FieldCtx::default();
    let mut cols = vec![(0.0f32, 0.0f32); ncols];
    // Cells spanning several columns: (first column, span, min, max), applied after the others.
    let mut spanned: Vec<(usize, usize, f32, f32)> = Vec::new();
    let mut budget = MEASURE_BUDGET;
    'rows: for (ri, row) in t.rows.iter().enumerate() {
        let mut g = row.first_grid();
        for cell in &row.cells {
            let span = cell.span();
            let margins = cell.props.resolved_margins(margins_def);
            let side = margins[1].max(0.0) + margins[3].max(0.0);
            let text = style.as_ref().map(|st| region_text(st, region_of(t, style.as_ref(), ri, g, span, ncols)));
            let env = crate::para::ParaEnv {
                doc,
                width: MEASURE_WIDE,
                label: None,
                fields: &fields,
                show_hidden: false,
                field_codes: false,
                hide_deleted: Default::default(),
                table: text.as_ref(),
                proofing: None,
                typing_word: None,
                // Measurement uses a fixed environment (like show_hidden/proofing above).
                numeral: crate::NumeralMode::default(),
                exclusions: &[],
                space_before: 0.0,
                eq_number: 0,
                read_line_spacing: None,
                grid: crate::para::Grid::default(),
                fit_objects: false,
                fitted: &[],
                joined: false,
            };
            let (mut min, mut max) = (EMPTY_TEXT, EMPTY_TEXT);
            if cell.props.vmerge != VMerge::Continue && !cell.props.text_direction.is_turned() {
                for b in &cell.blocks {
                    match &**b {
                        Block::Para(p) => {
                            if budget == 0 {
                                break 'rows;
                            }
                            budget -= 1;
                            let (a, b) = measure_para(p, &env);
                            min = min.max(a);
                            max = max.max(b);
                        }
                        // A nested table keeps its own column widths.
                        Block::Table(inner) => {
                            let w: f32 = inner.grid.iter().filter(|w| w.is_finite()).map(|w| w.clamp(0.0, 1584.0)).sum();
                            min = min.max(w);
                            max = max.max(w);
                        }
                    }
                }
            }
            let (min, max) = ((min + side).min(1584.0), (max + side).min(1584.0));
            if span == 1 {
                if let Some(c) = cols.get_mut(g) {
                    c.0 = c.0.max(min);
                    c.1 = c.1.max(max);
                }
            } else {
                spanned.push((g, span, min, max));
            }
            g += span;
        }
        spanned.extend(row_gaps(row, g).map(|(g, span, w)| (g, span, w, w)));
    }
    for (g, span, min, max) in spanned {
        let Some(cs) = cols.get_mut(g..(g + span).min(ncols)) else { continue };
        if cs.is_empty() {
            continue;
        }
        let n = cs.len() as f32;
        let (have_min, have_max) = cs.iter().fold((0.0, 0.0), |(a, b), c| (a + c.0, b + c.1));
        for c in cs.iter_mut() {
            c.0 += ((min - have_min) / n).max(0.0);
            c.1 += ((max - have_max) / n).max(0.0);
            c.1 = c.1.max(c.0);
        }
    }
    // A column no cell starts in still needs room for its margins.
    let floor = margins_def[1].max(0.0) + margins_def[3].max(0.0) + EMPTY_TEXT;
    cols.iter_mut().for_each(|c| {
        c.0 = c.0.max(floor);
        c.1 = c.1.max(c.0);
    });
    cols
}

/// Column widths for AutoFit to Contents, the way Word shares the room: every column gets its
/// widest content when that all fits in `avail`; otherwise each gets its narrowest plus a share
/// of the remaining room in proportion to how much wider its content would like to be. When
/// even the narrowest widths don't fit, the columns keep them (the table runs past the margin,
/// as in Word).
pub fn autofit_widths(cols: &[(f32, f32)], avail: f32) -> Vec<f32> {
    let clean = |v: f32| if v.is_finite() { v.clamp(0.0, 1584.0) } else { 0.0 };
    let cols: Vec<(f32, f32)> = cols.iter().map(|&(a, b)| (clean(a), clean(b).max(clean(a)))).collect();
    let avail = clean(avail);
    let (sum_min, sum_max) = cols.iter().fold((0.0f32, 0.0f32), |(a, b), c| (a + c.0, b + c.1));
    if sum_max <= avail {
        return cols.iter().map(|c| c.1).collect();
    }
    if sum_min >= avail || sum_max <= sum_min {
        return cols.iter().map(|c| c.0).collect();
    }
    let k = (avail - sum_min) / (sum_max - sum_min);
    cols.iter().map(|c| c.0 + (c.1 - c.0) * k).collect()
}

/// How far left of its offset (`w:tblpX`) a floating table placed by one has its edge. Before
/// Word 2013 layout the first cell's text is at the offset, moved by the table's indent; from it
/// the edge is, moved in by half its left border, the indent ignored (measured in Word for
/// Windows). A right-to-left table (`w:bidiVisual`) has its left edge at the offset before Word
/// 2013 layout: Word moves it by neither a cell margin nor the indent nor a border (#8517). From
/// it Word moves it by the `w:left` borders of its first row's first and last cells, as XML names
/// them (the first cell's is drawn on the table's right). It moves it out by half the last cell's,
/// and in by 0.72 pt when the first cell has none (#8949).
pub(crate) fn float_offset_shift(ctx: &Ctx, t: &Table) -> f32 {
    let style = table_style(ctx, t);
    if t.props.bidi_visual {
        if ctx.doc.settings.effective_compat_mode() < 15 {
            return 0.0;
        }
        let borders = table_borders(t, style.as_ref());
        let last = t.rows.first().map_or(0, |r| r.cells.len().saturating_sub(1));
        let start = if first_row_left_border(t, &borders, 0) > 0.0 { 0.0 } else { RTL_FLOAT_BARE_START };
        return first_row_left_border(t, &borders, last) / 2.0 - start;
    }
    if ctx.doc.settings.effective_compat_mode() < 15 {
        first_cell_left_margin_in(t, default_margins(t, style.as_ref())) - t.props.indent.unwrap_or(0.0)
    } else {
        -first_row_left_border(t, &table_borders(t, style.as_ref()), 0) / 2.0
    }
}

/// How far in Word (from mode 15) moves a floating right-to-left table whose first cell has no
/// `w:left` border, in points (measured in Word for Windows, #8949).
const RTL_FLOAT_BARE_START: f32 = 0.72;

/// The width of the `w:left` border of cell `cell` in a table's first row: the cell's own border,
/// else its row's `w:tblPrEx`, else the table's (`borders`, with its style's). The table's is its
/// left border for the first cell and its inside vertical one for the others. Word (from mode 15)
/// moves a floating table in by half the first cell's.
fn first_row_left_border(t: &Table, borders: &Borders, cell: usize) -> f32 {
    let row = t.rows.first();
    let table_side = |b: Borders| if cell == 0 { b.left } else { b.inside_v };
    let own = row.and_then(|r| r.cells.get(cell)).and_then(|c| c.props.borders.and_then(|b| b.left));
    let exception = row.and_then(|r| r.props.exceptions.as_ref()).and_then(|e| e.borders).and_then(table_side);
    own.or(exception).or(table_side(*borders)).filter(Border::is_visible).map_or(0.0, |b| b.width.clamp(0.0, 12.0))
}

fn first_cell_left_margin_in(t: &Table, def: [f32; 4]) -> f32 {
    t.rows.first().and_then(|r| r.cells.first()).map_or(def, |cell| cell.props.resolved_margins(def))[1]
}

/// The right margin of the first row's last cell (the table's default without a row).
fn last_cell_right_margin_in(t: &Table, def: [f32; 4]) -> f32 {
    t.rows.first().and_then(|r| r.cells.last()).map_or(def, |cell| cell.props.resolved_margins(def))[3]
}

/// How far an older-mode document (compatibility mode below 15) moves a table in the text out
/// past its indent. With an explicit indent (`w:tblInd`, even 0) Word lines the first cell's text
/// up with the text around the table, so the distance is the first cell's own left margin
/// (`w:tcMar`, else the table's default). Without one Word doesn't move the table out at all: its
/// edge stays on the margin and the text is in by the cell's margin (#3407). The indent can also
/// come from the table's style (older-mode files often leave it to the default table style), and
/// the model doesn't keep a style's indent, so a table with a style can't be told from one with
/// an indent: it moves out as before. Only a table with no style, and no indent of its own, is
/// known to have none.
fn legacy_outdent(t: &Table, style: Option<&TableStyleProps>, def: [f32; 4]) -> f32 {
    if t.props.indent.is_some() || style.is_some() { first_cell_left_margin_in(t, def) } else { 0.0 }
}

/// What a table style gives the cells in one set of parts: shading, vertical alignment and each
/// part's cell borders, lowest precedence first.
struct RegionLook {
    fill: Option<Rgb>,
    v_align: Option<VAlign>,
    borders: Vec<(TablePart, Borders)>,
}

fn region_look(st: &TableStyleProps, region: Region) -> RegionLook {
    let mut out = RegionLook { fill: None, v_align: None, borders: Vec::new() };
    for part in region.iter() {
        let f = st.part(part);
        out.fill = f.fill.or(out.fill);
        out.v_align = f.v_align.or(out.v_align);
        // The whole table's borders are the table borders, applied on their own.
        if part != TablePart::WholeTable
            && let Some(b) = f.borders
        {
            out.borders.push((part, b));
        }
    }
    out
}

/// A cell's borders from the table style's parts it is in ([`wordcraft_doc::styles::part_borders`]).
fn region_borders(parts: &[(TablePart, Borders)], rows: (usize, usize), edges: (bool, bool)) -> Borders {
    wordcraft_doc::styles::part_borders(parts, rows, edges)
}

/// The table's outer and inside borders: the style's, overlaid by the table's own side by side.
fn table_borders(t: &Table, style: Option<&TableStyleProps>) -> Borders {
    let mut tborders = style.and_then(|s| s.parts.borders).unwrap_or_default();
    if let Some(own) = t.props.borders {
        tborders.overlay(&own);
    }
    tborders
}

/// The borders the layout draws for cell `ci` of row `ri`, before a right-to-left table mirrors
/// them: the cell's own, then its row's table property exceptions, then the table style's
/// conditional parts it is in, then the table's outer or inside borders. Home › Borders toggles
/// on these, so a line the table style shows counts as shown (#7874). For many cells of one
/// table, [`CellBorders`] resolves the table's part once.
pub fn cell_borders(doc: &wordcraft_doc::Document, t: &Table, ri: usize, ci: usize) -> Borders {
    CellBorders::new(doc, t).of(ri, ci)
}

/// [`cell_borders`] for the cells of one table: its style, borders and grid width resolved once.
pub struct CellBorders<'a> {
    t: &'a Table,
    style: Option<TableStyleProps>,
    tborders: Borders,
    ncols: usize,
}

impl<'a> CellBorders<'a> {
    pub fn new(doc: &wordcraft_doc::Document, t: &'a Table) -> Self {
        let style = t.props.style.as_deref().and_then(|id| doc.styles.table_style(id));
        let tborders = table_borders(t, style.as_ref());
        CellBorders { t, style, tborders, ncols: grid_cols(t).max(1) }
    }

    /// The borders cell `ci` of row `ri` draws, as [`cell_borders`] gives them.
    pub fn of(&self, ri: usize, ci: usize) -> Borders {
        let t = self.t;
        let Some(cell) = t.rows.get(ri).and_then(|row| row.cells.get(ci)) else { return Borders::default() };
        let (g, span) = (t.grid_col(ri, ci), cell.span());
        let look = self.style.as_ref().map(|st| region_look(st, region_of(t, Some(st), ri, g, span, self.ncols)));
        resolved_cell_borders(t, ri, ci, (g, span, self.ncols), look.as_ref().map(|l| l.borders.as_slice()), self.tborders)
    }
}

/// [`cell_borders`] for cell `ci` of row `ri`, which starts at grid column `g` and is `span`
/// columns wide in a table of `ncols`, given its style `parts` and the table borders `tb`.
fn resolved_cell_borders(
    t: &Table,
    ri: usize,
    ci: usize,
    (g, span, ncols): (usize, usize, usize),
    parts: Option<&[(TablePart, Borders)]>,
    tb: Borders,
) -> Borders {
    let nrows = t.rows.len();
    let Some(row) = t.rows.get(ri) else { return Borders::default() };
    // Effective borders: cell > table (outer vs inside).
    let edge = |own: Option<Border>, outer: bool, outer_b: Option<Border>, inner_b: Option<Border>| own.or(if outer { outer_b } else { inner_b });
    let cb = row.cells.get(ci).and_then(|c| c.props.borders).unwrap_or_default();
    // A row's table property exceptions (`w:tblPrEx`) override the table's borders for its cells.
    let row_borders = row.props.exceptions.as_ref().and_then(|e| e.borders).unwrap_or_default();
    // A row that skips grid columns (`w:gridBefore`/`w:gridAfter`) has its edge at its own
    // first and last cell.
    let (first_g, last_g) = (g == row.first_grid(), g + span >= ncols.saturating_sub(row.grid_after()));
    let rb = parts.map(|p| region_borders(p, (ri, nrows), (first_g, last_g))).unwrap_or_default();
    Borders {
        top: edge(cb.top.or(if ri == 0 { row_borders.top } else { row_borders.between }).or(rb.top), ri == 0, tb.top, tb.between),
        bottom: edge(
            cb.bottom.or(if ri + 1 == nrows { row_borders.bottom } else { row_borders.between }).or(rb.bottom),
            ri + 1 == nrows,
            tb.bottom,
            tb.between,
        ),
        left: edge(
            cb.left.or(if first_g { row_borders.left } else { row_borders.inside_v }).or(if first_g { rb.left } else { rb.inside_v }),
            first_g,
            tb.left,
            tb.inside_v,
        ),
        right: edge(
            cb.right.or(if last_g { row_borders.right } else { row_borders.inside_v }).or(if last_g { rb.right } else { rb.inside_v }),
            last_g,
            tb.right,
            tb.inside_v,
        ),
        between: None,
        inside_v: None,
    }
}

struct CellBox {
    items: Vec<Placed>,
    h: f32,
    x: f32,
    w: f32,
    valign: VAlign,
    fill: Option<Rgb>,
    borders: Borders,
    vmerge: VMerge,
    margins: [f32; 4],
    g: usize,
    span: usize,
    /// Turned text: `items` are still in the turned frame (placed in the second pass).
    turned: Option<Turned>,
    /// Where the content ends below the cell's top (before vertical alignment).
    end: f32,
}

struct TableFrame {
    ncols: usize,
    colx: Vec<f32>,
    acc: f32,
    total: f32,
    margins_def: [f32; 4],
    tborders: Borders,
    rtl: bool,
    x: f32,
}

/// The table's column widths before autofit: its grid, or equal shares of `avail` without one,
/// then the cells' absolute and percentage widths. Nested measurement needs the same preferred
/// weights as layout before sharing span minima.
fn preferred_grid(t: &Table, avail: f32) -> Vec<f32> {
    let ncols = grid_cols(t).max(1);
    let mut grid: Vec<f32> = if t.grid.len() == ncols {
        // Grid units can be narrower than a text box, including omitted row-end columns.
        t.grid
            .iter()
            .map(|&w| match w {
                w if !w.is_finite() => 72.0,
                w if w <= 0.0 => 4.0,
                w => w,
            })
            .collect()
    } else {
        vec![avail / ncols as f32; ncols]
    };
    apply_cell_widths(t, &mut grid);
    apply_pct_widths(t, &mut grid, avail);
    grid
}

fn table_frame(ctx: &mut Ctx, story: StoryRef, t: &Table, avail: f32, depth: usize, in_cell: bool, style: Option<&TableStyleProps>) -> TableFrame {
    let ncols = grid_cols(t).max(1);
    let mut grid = preferred_grid(t, avail);
    let mut total: f32 = grid.iter().sum();
    // A top-level table in an inherited header or footer takes its share of the defining
    // section's width (`Ctx::pct_base`).
    let pct_base = if depth <= 1 { ctx.pct_base.unwrap_or(avail) } else { avail };
    let margins_def = default_margins(t, style);
    // Before Word 2013 (compatibility mode 14 and earlier) a table's edges stand outside the text
    // by its outer cells' margins, and a percentage is a share of the text width with those
    // margins added: 100% with 3.75pt margins is the text width plus 7.5pt (measured in Word for
    // Windows). From mode 15 it is a share of the text width alone, as it is in a cell in every
    // mode, where the table's edges don't stand out.
    let pct_base = if ctx.doc.settings.effective_compat_mode() >= 15 || in_cell {
        pct_base
    } else {
        pct_base + (first_cell_left_margin_in(t, margins_def) + last_cell_right_margin_in(t, margins_def)).max(0.0)
    };
    let target = match (t.props.width_pct, t.props.width) {
        // Word keeps a percentage past 100%; the cap only bounds hostile input.
        (Some(p), _) if p > 0.0 => Some(pct_base * (p / 100.0).min(MAX_WIDTH_SHARE)),
        (_, Some(w)) if w > 0.0 => Some(w),
        _ => None,
    };
    if let Some(tw) = target {
        if total > 0.0 && total < 1.0 {
            // Divide first: a tiny positive total can overflow the scale factor.
            grid.iter_mut().for_each(|w| *w = (*w / total) * tw);
        } else {
            let k = tw / total.max(1.0);
            grid.iter_mut().for_each(|w| *w *= k);
        }
        total = tw;
    }
    // A table with its own width keeps it, however far it runs past the margins (as in Word).
    if target.is_none() && total > avail * 1.5 && !t.props.fixed {
        let k = avail / total.max(1.0);
        grid.iter_mut().for_each(|w| *w *= k);
        total = avail;
    }
    // The reading view reflows to its column, so even a table with its own width fits it (#7988).
    if ctx.opts.view == ViewMode::Read && total > avail && avail > 0.0 {
        let k = avail / total;
        grid.iter_mut().for_each(|w| *w *= k);
        total = avail;
    }
    if !t.props.fixed {
        // Measuring lays paragraphs out once more; it mustn't count their equations twice.
        let eq_count = ctx.eq_count;
        let key = FittedColumns::key(t, story, depth, &grid, (avail, total));
        let state = FitState::of(ctx);
        let fitted = match ctx.fitted_columns.as_ref().and_then(|f| f.get(&key, t, &state)) {
            Some(fitted) => fitted,
            None => {
                let fitted = fit_columns(ctx, Sizing::new(story, t, style, depth), &grid, |content| {
                    let mut fitted = grid.clone();
                    autofit(&mut fitted, content, t, avail);
                    // Never wider than the room it had, however long an unbreakable word.
                    let sum: f32 = fitted.iter().sum();
                    let cap = avail.max(total);
                    if sum > cap {
                        fitted.iter_mut().for_each(|w| *w *= cap / sum);
                    }
                    fitted
                });
                if let Some(f) = ctx.fitted_columns.as_mut() {
                    f.insert(key, t, state, fitted.clone());
                }
                fitted
            }
        };
        ctx.eq_count = eq_count;
        if let Some(fitted) = fitted {
            grid = fitted;
            total = grid.iter().sum();
        }
    }
    let mut colx = Vec::with_capacity(ncols + 1);
    let mut acc = 0.0;
    for w in &grid {
        colx.push(acc);
        acc += w;
    }
    colx.push(acc);
    // Word 2013 and later (compatibility mode 15) put the table's border at the margin (plus its
    // indent); earlier modes line the first cell's text up with it instead, outside cells.
    let margins_def = default_margins(t, style);
    let indent = t.props.indent.unwrap_or(0.0);
    let tborders = table_borders(t, style);
    // A right-to-left table (`w:bidiVisual`) mirrors: its first column stands at the right, its
    // start alignment and indent are measured from the right margin, and each cell's start
    // (left) border is drawn on its right (cell margins stay on the sides they name).
    let rtl = t.props.bidi_visual;
    // How far in from the start margin the table's edge sits when it is start-aligned.
    // Mode 15 puts every table's edge at the margin, and in every mode a table nested in a cell
    // keeps its edge at the cell's text, so its own margin insets its text (Word's PDFs of
    // documents in mode 12). Before mode 15 a table outside cells, or floating in one, moves out by
    // its margin.
    let start_offset = if ctx.doc.settings.effective_compat_mode() >= 15 || (in_cell && t.props.float.is_none()) {
        // The border is centred on the edge, so half of it sits outside: Word moves the table in
        // by that half. Word moves a right-to-left table in by half its first row's last cell's
        // `w:left` border too, drawn between that cell and the one before it (#8949, measured in
        // Word for Windows). Word for Windows, Nov 2026: a nested table's 1.5pt left line sits
        // 0.75pt right of its cell's text in mode 14 and in mode 15, whatever its own margins.
        let last = t.rows.first().map_or(0, |r| r.cells.len().saturating_sub(1));
        let last_half = if rtl { first_row_left_border(t, &tborders, last) / 2.0 } else { 0.0 };
        indent + first_row_left_border(t, &tborders, 0) / 2.0 + last_half
    } else {
        // A right-to-left table too, though its first cell's left margin is on the cell's far
        // side: with a left margin of 10 pt and a right one of 2 pt its text ends 8 pt past the
        // right margin, as in Word (#8517, measured in Word for Windows). A floating one isn't
        // moved ([`float_offset_shift`]).
        indent - legacy_outdent(t, style, margins_def)
    };
    // The reading view fits the table into what the start offset leaves of the column, mirrored or not (#7988).
    // Keep at least half the fitted width so the position clamp can reduce an excessive indent (#8063).
    let room = (avail - start_offset.max(0.0)).max(acc.min(avail) / 2.0).max(1.0);
    if ctx.opts.view == ViewMode::Read && acc > room && !matches!(t.props.align, Some(Align::Center | Align::Right)) {
        let k = room / acc;
        colx.iter_mut().for_each(|c| *c *= k);
        acc = room;
        total = room;
    }
    let x = match (t.props.align, rtl) {
        (Some(Align::Center), _) => (avail - total) / 2.0,
        // End alignment: the right margin, or the left one in a right-to-left table.
        (Some(Align::Right), false) => avail - total,
        (Some(Align::Right), true) => 0.0,
        (_, true) => avail - total - start_offset,
        (_, false) => start_offset,
    };
    // The reading view has no margin to hang a negative indent into: keep the table inside the column (#8020).
    // The clamp also pulls in an over-large positive indent. A table wider than the column keeps its start edge.
    let x = if ctx.opts.view == crate::ViewMode::Read {
        if total > avail { if rtl { avail - total } else { 0.0 } } else { x.clamp(0.0, avail - total) }
    } else {
        x
    };
    TableFrame { ncols, colx, acc, total, margins_def, tborders, rtl, x }
}

pub fn layout_table(ctx: &mut Ctx, story: StoryRef, t: &Table, path: &[u32], avail: f32, depth: usize, in_cell: bool) -> TableLayout {
    layout_table_rows(ctx, story, t, path, avail, depth, RowScope::All { in_cell })
}

/// Lay out only the first `count` rows of `t`, keeping column widths, borders, and vertical-merge
/// boundaries true to the whole table (for look-ahead checks like `table_start_need`).
pub(crate) fn layout_table_prefix(ctx: &mut Ctx, story: StoryRef, t: &Table, path: &[u32], avail: f32, depth: usize, count: usize) -> TableLayout {
    layout_table_rows(ctx, story, t, path, avail, depth, RowScope::Prefix(count))
}

#[derive(Clone, Copy)]
enum RowScope {
    /// Every row; `in_cell` when the table is nested in a table cell.
    All {
        in_cell: bool,
    },
    Prefix(usize),
}

fn row_continues_vmerge(row: &Row, g: usize) -> bool {
    let mut gx = row.first_grid();
    row.cells.iter().any(|x| {
        let at = gx;
        gx += x.span();
        at == g && x.props.vmerge == VMerge::Continue
    })
}

/// How many rows after row `ri` the merged cells starting in it run on (0 without any).
pub(crate) fn merge_rows_after(t: &Table, ri: usize) -> usize {
    let Some(row) = t.rows.get(ri) else { return 0 };
    let mut gx = row.first_grid();
    let mut most = 0;
    for c in &row.cells {
        let g = gx;
        gx += c.span();
        if c.props.vmerge != VMerge::Restart {
            continue;
        }
        let mut k = ri + 1;
        while t.rows.get(k).is_some_and(|r| row_continues_vmerge(r, g)) {
            k += 1;
        }
        most = most.max(k - ri - 1);
    }
    most
}

impl TableLayout {
    /// Whether row `ri` has any vertically merged restart cell whose alignment or turned text
    /// can change when the merge runs past the bottom of the page it starts on.
    pub(crate) fn has_adjustable_merge(&self, ri: usize) -> bool {
        self.merges.binary_search_by_key(&ri, |(r, _)| *r).is_ok()
    }

    /// Row `ri` of the body table adjusted for where it lands on a page, `room` points above the
    /// bottom of the page body: each merged cell starting in it that runs on past `room` is
    /// aligned (and its turned text laid out) within `room`, as its text is drawn with this row.
    /// Returns `None` when nothing in row `ri` changes for `room`.
    pub(crate) fn align_row_in(&self, ctx: &mut Ctx, t: &Table, path: &[u32], ri: usize, room: f32) -> Option<RowLayout> {
        let idx = self.merges.binary_search_by_key(&ri, |(r, _)| *r).ok()?;
        let (_, restarts) = self.merges.get(idx)?;
        let row = self.rows.get(ri)?;
        let room = room.max(0.0);

        let mut any_horiz = false;
        let mut any_turned = false;
        for m in restarts {
            if m.span_h <= room + 0.01 {
                continue;
            }
            if let Some(tn) = &m.turned {
                let new_len = (room - tn.insets).clamp(4.0, TURNED_LIMIT);
                if (new_len - tn.len).abs() > 0.01 {
                    any_turned = true;
                }
            } else if let Some(al) = row.cells.get(m.ci).and_then(|c| c.align.as_ref()) {
                let new_dy = valign_offset(al.valign, room, al.height);
                if (new_dy - al.dy).abs() > 0.0 {
                    any_horiz = true;
                }
            }
        }
        if !any_horiz && !any_turned {
            return None;
        }

        if !any_turned {
            let mut items = row.items.clone();
            let mut cells = row.cells.clone();
            for m in restarts {
                if m.turned.is_some() || m.span_h <= room + 0.01 {
                    continue;
                }
                let Some(part) = cells.get_mut(m.ci) else { continue };
                let Some(al) = part.align.as_ref() else { continue };
                let new_dy = valign_offset(al.valign, room, al.height);
                let delta = new_dy - al.dy;
                if delta.abs() <= 0.0 {
                    continue;
                }
                if let Some(slice) = items.get_mut(part.content.clone()) {
                    for it in slice {
                        it.translate(0.0, delta);
                    }
                }
                part.end = part.end.map(|e| e + delta);
                part.align = (new_dy > 0.0).then_some(CellAlign { valign: al.valign, dy: new_dy, height: al.height });
            }
            return Some(RowLayout { height: row.height, items, bottom: row.bottom, edge: row.edge, cells, merge: row.merge.clone() });
        }

        // At least one turned restart cell needs re-layout at the shorter line length; rebuild
        // the row's item list in one pass so cell ranges stay consistent.
        let mut items = Vec::with_capacity(row.items.len());
        let mut cells = Vec::with_capacity(row.cells.len());
        for (ci, part) in row.cells.iter().enumerate() {
            let first = items.len();
            let restart = restarts.iter().find(|m| m.ci == ci && m.span_h > room + 0.01);
            if let Some(m) = restart
                && let Some(tn) = &m.turned
            {
                let new_len = (room - tn.insets).clamp(4.0, TURNED_LIMIT);
                if (new_len - tn.len).abs() > 0.01 {
                    if let Some(prefix) = row.items.get(part.items.start..tn.content.start) {
                        items.extend(prefix.iter().cloned());
                    }
                    let content_start = items.len();
                    let mut content_end = content_start;
                    let mut clip = false;
                    if let Some(cell) = t.rows.get(ri).and_then(|r| r.cells.get(ci)) {
                        let mut cpath = path.to_vec();
                        cpath.extend([ri as u32, ci as u32]);
                        let text = self.cell_text.iter().find(|(r, _)| *r == tn.region).map(|(_, c)| c);
                        let mut b = lay_out_again(ctx, &tn.start, BoxInput::cell(StoryRef::Body, &cell.blocks, &cpath, new_len, text, 1));
                        let across = turned_across(cell, &b);
                        // The column was sized for the merge's whole length: shorter lines that
                        // stack past it are cut off at the cell's edge, as Word does, rather than
                        // run across the next column.
                        clip = across > tn.frame.cw + 0.01;
                        place_turned(&mut b.items, tn.frame, new_len, across);
                        items.extend(b.items);
                        content_end = items.len();
                    }
                    if let Some(suffix) = row.items.get(tn.content.end..part.items.end) {
                        items.extend(suffix.iter().cloned().map(|mut it| {
                            if let Placed::Cell { row: r, cell: c, clip: cut, .. } = &mut it
                                && (*r, *c) == (ri, ci)
                            {
                                *cut |= clip;
                            }
                            it
                        }));
                    }
                    cells.push(CellPart { top: part.top, items: first..items.len(), content: content_start..content_end, end: None, align: None });
                    continue;
                }
            }
            if let Some(slice) = row.items.get(part.items.clone()) {
                items.extend(slice.iter().cloned());
            }
            let content = (first + part.content.start.saturating_sub(part.items.start))..(first + part.content.end.saturating_sub(part.items.start));
            let mut end = part.end;
            let align = part.align.as_ref().and_then(|al| {
                let rel_start = part.content.start.saturating_sub(part.items.start);
                let rel_end = part.content.end.saturating_sub(part.items.start);
                let content = (first + rel_start)..(first + rel_end);
                if restart.is_some_and(|m| m.turned.is_none()) {
                    let new_dy = valign_offset(al.valign, room, al.height);
                    let delta = new_dy - al.dy;
                    if delta.abs() > 0.0 {
                        if let Some(slice) = items.get_mut(content.clone()) {
                            for it in slice {
                                it.translate(0.0, delta);
                            }
                        }
                        end = end.map(|e| e + delta);
                    }
                    (new_dy > 0.0).then_some(CellAlign { valign: al.valign, dy: new_dy, height: al.height })
                } else {
                    Some(CellAlign { valign: al.valign, dy: al.dy, height: al.height })
                }
            });
            cells.push(CellPart { top: part.top, items: first..items.len(), content, end, align });
        }
        Some(RowLayout { height: row.height, items, bottom: row.bottom, edge: row.edge, cells, merge: row.merge.clone() })
    }
}

/// [`layout_table`], or with `RowScope::Prefix(n)` only the first `n` rows.
fn layout_table_rows(ctx: &mut Ctx, story: StoryRef, t: &Table, path: &[u32], avail: f32, depth: usize, scope: RowScope) -> TableLayout {
    #[cfg(test)]
    TABLE_LAYOUTS.with(|c| c.set(c.get() + 1));
    // The outermost table keeps the column widths fitted while it is laid out.
    let outermost = ctx.fitted_columns.is_none();
    if outermost {
        ctx.fitted_columns = Some(FittedColumns::default());
    }
    let l = layout_table_rows_in(ctx, story, t, path, avail, depth, scope);
    if outermost {
        ctx.fitted_columns = None;
    }
    l
}

/// Column widths autofit gave the tables laid out inside the outermost table being laid out, and
/// it ([`fit_columns`]), by table, the widths it started from and the state it was measured in
/// ([`FitState`]). Measuring turned text lays its cell out several times (twice for its column,
/// then for its row, and the row's layout), and each time its nested tables are fitted again:
/// nested tables of turned text would multiply the work by about four a level. Fitted once for
/// each width and state it is laid out in, a table nested in turned text costs about what its
/// layouts cost.
#[derive(Default)]
pub(crate) struct FittedColumns(HashMap<FitKey, Vec<Fitted>>);

/// Which table [`FittedColumns`] keeps widths for: its address, story and depth, and the widths
/// it started from with its room and width.
type FitKey = (usize, StoryRef, usize, Vec<u32>);

/// Widths fitted for a table in a state.
struct Fitted {
    /// The table (whose cells' blocks it holds, so no other block takes their place).
    table: Table,
    state: FitState,
    widths: Option<Vec<f32>>,
}

/// What a table's fitted widths depend on besides the table and its room: the list numbers and
/// the equation count it is measured with (a label or an equation number in turned text can
/// change how many lines it takes), and inside a text box which nested boxes the budget still
/// lets in.
#[derive(PartialEq)]
struct FitState {
    counters: Counters,
    eq_count: u32,
    boxes: (Vec<u32>, usize, Option<usize>),
}

impl FitState {
    fn of(ctx: &Ctx) -> Self {
        FitState { counters: ctx.counters.clone(), eq_count: ctx.eq_count, boxes: ctx.boxes.admission() }
    }
}

impl FittedColumns {
    /// The key for table `t` in `story` at `depth`, fitted from `grid` in `room` ((the room it
    /// has, its width)).
    fn key(t: &Table, story: StoryRef, depth: usize, grid: &[f32], room: (f32, f32)) -> FitKey {
        let from = grid.iter().chain([&room.0, &room.1]).map(|w| w.to_bits()).collect();
        (std::ptr::from_ref(t) as usize, story, depth, from)
    }

    /// The widths fitted for `t` under `key` in `state`. The address only finds the entries: the
    /// table kept with one must be `t`.
    fn get(&self, key: &FitKey, t: &Table, state: &FitState) -> Option<Option<Vec<f32>>> {
        self.0.get(key)?.iter().find(|f| f.state == *state && same_table(&f.table, t)).map(|f| f.widths.clone())
    }

    fn insert(&mut self, key: FitKey, t: &Table, state: FitState, widths: Option<Vec<f32>>) {
        self.0.entry(key).or_default().push(Fitted { table: t.clone(), state, widths });
    }
}
/// Whether `a` and `b` are the same table: the same properties and grid, rows and cells, with the
/// same blocks in each cell (the same shared blocks, not equal ones).
fn same_table(a: &Table, b: &Table) -> bool {
    let same_cell = |c: &wordcraft_doc::Cell, d: &wordcraft_doc::Cell| {
        c.props == d.props
            && c.controls == d.controls
            && c.blocks.len() == d.blocks.len()
            && c.blocks.iter().zip(&d.blocks).all(|(p, q)| Arc::ptr_eq(p, q))
    };
    let same_row = |r: &Row, s: &Row| {
        r.props == s.props && r.controls == s.controls && r.cells.len() == s.cells.len() && r.cells.iter().zip(&s.cells).all(|(c, d)| same_cell(c, d))
    };
    a.props == b.props
        && a.grid == b.grid
        && a.controls == b.controls
        && a.rows.len() == b.rows.len()
        && a.rows.iter().zip(&b.rows).all(|(r, s)| same_row(r, s))
}

/// [`layout_table_rows`] within the outermost table's [`FittedColumns`].
fn layout_table_rows_in(ctx: &mut Ctx, story: StoryRef, t: &Table, path: &[u32], avail: f32, depth: usize, scope: RowScope) -> TableLayout {
    let in_cell = matches!(scope, RowScope::All { in_cell: true });
    let style = table_style(ctx, t);
    // Cell text formatting and looks per set of style parts, built once per table.
    let mut cell_text: Vec<(Region, CellText)> = Vec::new();
    let mut looks: Vec<(Region, RegionLook)> = Vec::new();
    let TableFrame { ncols, colx, acc, total, margins_def, tborders, rtl, x } = table_frame(ctx, story, t, avail, depth, in_cell, style.as_ref());
    let nrows = t.rows.len();
    let layout_count = match scope {
        RowScope::Prefix(n) => n.min(nrows),
        RowScope::All { .. } => nrows,
    };
    // First pass: lay out every cell's content.

    let mut rows: Vec<Vec<CellBox>> = Vec::with_capacity(layout_count);
    let mut heights: Vec<f32> = Vec::with_capacity(layout_count);
    let mut bottoms: Vec<f32> = Vec::with_capacity(layout_count);
    let mut edges: Vec<f32> = Vec::with_capacity(layout_count);
    for (ri, row) in t.rows.iter().take(layout_count).enumerate() {
        crate::work::steps(1);
        let mut g = row.first_grid();
        let mut cells = Vec::with_capacity(row.cells.len());
        let mut rh = 0.0f32;
        // The tallest cell margins plus border bands in the row.
        let mut row_insets = 0.0f32;
        let mut row_below = 0.0f32;
        let mut row_edge = 0.0f32;
        // Every cell an empty one with a hidden end-of-cell mark: the row is only its borders.
        let mut collapsed = true;
        // Word gives every cell in a row the row's largest top and bottom margins: a cell without
        // its own lines up with a neighbour that has 5.65pt ones.
        let (row_top, row_bottom) = row
            .cells
            .iter()
            .map(|c| c.props.resolved_margins(margins_def))
            .fold((0.0f32, 0.0f32), |(top, bottom), m| (top.max(m[0]), bottom.max(m[2])));
        for (ci, cell) in row.cells.iter().enumerate() {
            let span = cell.span();
            let x0 = colx.get(g).copied().unwrap_or(acc);
            let x1 = colx.get((g + span).min(ncols)).copied().unwrap_or(acc);
            // Right to left: grid columns run from the right edge. The margins stay on the sides
            // they name: Word for Windows keeps a cell's `w:left` (or `w:start`) margin on its
            // left in a right-to-left table, the cell's and the table's alike, though it draws the
            // cell's `w:left` border on its right.
            let (x0, x1) = if rtl { ((acc - x1).max(0.0), (acc - x0).max(0.0)) } else { (x0, x1) };
            let m = cell.props.resolved_margins(margins_def);
            let margins = [row_top, m[1], row_bottom, m[3]];
            let cw = (x1 - x0 - margins[1] - margins[3]).max(4.0);
            let region = region_of(t, style.as_ref(), ri, g, span, ncols);
            // Conditional formatting, later parts winning (ECMA-376 §17.7.6): whole table, column
            // bands, row bands, first/last column, header/total row, corner cells.
            if let Some(st) = &style
                && !cell_text.iter().any(|(r, _)| *r == region)
            {
                cell_text.push((region, region_text(st, region)));
                looks.push((region, region_look(st, region)));
            }
            let look = looks.iter().find(|(r, _)| *r == region).map(|(_, l)| l);
            let fill = cell.props.shading.or(look.and_then(|l| l.fill));
            let text = cell_text.iter().find(|(r, _)| *r == region).map(|(_, c)| c);
            let mut cpath = path.to_vec();
            cpath.push(ri as u32);
            cpath.push(ci as u32);
            let parts = look.map(|l| l.borders.as_slice());
            let mut borders = resolved_cell_borders(t, ri, ci, (g, span, ncols), parts, tborders);
            // The logical start (left) and end (right) borders, drawn mirrored in an RTL table.
            if rtl {
                std::mem::swap(&mut borders.left, &mut borders.right);
            }
            // Word keeps the cell's text clear of its top border (and the last row's of its bottom
            // border): the border's width sits on top of the cell margin.
            let (band_t, band_b) = (border_band(borders.top), if ri + 1 == nrows { border_band(borders.bottom) } else { 0.0 });
            // A shared edge painted by the row above still clears this cell's text and minimum.
            let band_t = if band_t > 0.0 || cell.props.vmerge == VMerge::Continue {
                band_t
            } else {
                rows.last()
                    .into_iter()
                    .flatten()
                    .filter(|above| above.g < g + span && g < above.g + above.span)
                    .filter(|above| paints_edge_below(t, ri, above.g, above.vmerge))
                    .map(|above| border_band(above.borders.bottom))
                    .fold(0.0, f32::max)
            };
            let insets = margins[0] + margins[2] + band_t + band_b;
            let turn = cell.props.text_direction;
            let mut turned = None;
            let (items, h) = if cell.props.vmerge == VMerge::Continue {
                (Vec::new(), 0.0)
            } else if turn.is_turned() {
                collapsed = false;
                // Turned text: its lines run along the cell's height. An exact row height sets
                // their length, and a minimum height (`AtLeast`, or the combined minimum of a
                // vertical merge) does when the lines fit across the column; otherwise they get
                // the length the text needs unwrapped and the row grows to fit (the second pass
                // lays them out again if the row ends up taller). Checked in Word (#6528): in an
                // "At least" row, turned text wraps to the minimum height instead of growing the
                // row, and a word longer than that minimum runs past the row (tested at 0.3 cm)
                // without growing it.
                let snap = (ctx.counters.clone(), ctx.eq_count);
                let merged = merged_min_height(t, ri, g);
                let preferred = merged.or(row.props.height.filter(|h| h.is_finite() && *h > 0.0)).map(|h| h.clamp(4.0, TURNED_LIMIT));
                let at_least = merged.is_some() || row.props.height_rule == HeightRule::AtLeast;
                let wrapped = preferred.filter(|_| !ctx.boxes.inside() && at_least).filter(|h| {
                    let probe = measure_box(ctx, BoxInput::cell(story, &cell.blocks, &cpath, *h, text, depth));
                    turned_across(cell, &probe) <= cw + 0.01
                });
                let len = match (row.props.height, row.props.height_rule, wrapped) {
                    (Some(h), HeightRule::Exact, _) if h > 0.0 => (h + row_bottom - insets).clamp(4.0, TURNED_LIMIT),
                    (_, _, Some(h)) => h,
                    _ => {
                        let probe = measure_box(ctx, BoxInput::cell(story, &cell.blocks, &cpath, TURNED_MAX, text, depth)).items;
                        natural_length(&probe).clamp(4.0, TURNED_MAX)
                    }
                };
                let prev_nums = ctx.num_log.replace(Vec::new());
                ctx.takes.start_record();
                let layout = layout_box(ctx, BoxInput::cell(story, &cell.blocks, &cpath, len, text, depth));
                let boxes = ctx.takes.end_record();
                let nums = ctx.num_log.take().unwrap_or_default();
                ctx.num_log = prev_nums.map(|mut prev| {
                    for &num in &nums {
                        if !prev.contains(&num) {
                            prev.push(num);
                        }
                    }
                    prev
                });
                let across = turned_across(cell, &layout);
                let items = layout.items;
                let start = CellStart { counts: (snap.0.subset(&ctx.numbering, &nums), snap.1), boxes };
                turned = Some(Turned { turn, len, across, start, region, ci, top: margins[0] + band_t });
                (items, len)
            } else {
                let BoxLayout { mut items, mut height, floats_bottom, last_top, mark_top, table_areas, .. } = layout_box(
                    ctx,
                    BoxInput {
                        context: BoxContext::Cell { text, left: -margins[1], right: x1 - x0 - margins[1], clamp: true },
                        ..BoxInput::cell(story, &cell.blocks, &cpath, cw, text, depth)
                    },
                );
                // A hidden end-of-cell mark: an empty last paragraph takes no room (Word for
                // Windows: a row of empty such cells is only its borders).
                if cell.props.hide_mark && cell.blocks.last().and_then(|b| b.as_para()).is_some_and(|p| p.text.is_empty()) {
                    height = last_top;
                } else {
                    collapsed = false;
                    // Nor does the mark's own line after a closing line break, with the space
                    // after (Word: "text<w:br/>¶" rows are as tall as their text, 0 or 12pt after).
                    if let Some(top) = mark_top.filter(|_| cell.props.hide_mark) {
                        height = top;
                    } else if hide_end_mark_below_float(&cell.blocks, &mut items, EndMark { depth: cpath.len(), last_top, areas: &table_areas }) {
                        height = last_top;
                    }
                }
                for it in &mut items {
                    it.translate(x0 + margins[1], margins[0] + band_t);
                }
                // The cell grows to hold its floating tables.
                (items, height.max(floats_bottom))
            };
            let h = h + insets;
            let end = h - margins[2] - band_b;
            if cell.props.vmerge != VMerge::Restart {
                rh = rh.max(h);
            }
            row_insets = row_insets.max(insets);
            row_below = row_below.max(margins[2] + band_b);
            if ri + 1 < nrows {
                row_edge = row_edge.max(border_band(borders.bottom));
            }
            cells.push(CellBox {
                items,
                h,
                x: x0,
                w: x1 - x0,
                // The style's vertical alignment unless the cell has its own.
                // The cell's own alignment, even Top, beats the table style's.
                valign: cell.props.valign.or_else(|| look.and_then(|l| l.v_align)).unwrap_or_default(),
                fill,
                borders,
                vmerge: cell.props.vmerge,
                margins,
                g,
                span,
                turned,
                end,
            });
            g += span;
        }
        // Word adds the cells' top and bottom margins and border bands to an at-least row height:
        // a 30pt row with 5pt margins and 0.5pt borders is 40.5pt tall even when its text needs less.
        // An exact height gains only the bottom margin: it runs from the top border to the bottom
        // of the text area (a 35pt row with 4pt margins steps 39pt).
        let rh = match (row.props.height, row.props.height_rule) {
            (Some(h), HeightRule::Exact) if h > 0.0 => h + row_bottom,
            (Some(h), _) if h > 0.0 => rh.max(h + row_insets),
            _ => rh,
        };
        bottoms.push(row_below);
        edges.push(row_edge);
        heights.push(
            if (collapsed && !cells.is_empty()) || matches!((row.props.height, row.props.height_rule), (Some(h), HeightRule::Exact) if h > 0.0) {
                rh.max(0.0)
            } else {
                rh.max(4.0)
            },
        );
        rows.push(cells);
    }
    grow_vertical_merges(t, &rows, &mut heights);
    finish_table_rows(ctx, TableRows { story, table: t, path, depth, cell_text, rows, heights, bottoms, edges, x, total })
}

/// Where a cell's end mark stands: its path depth, its top and the areas of the cell's
/// floating tables (see [`hide_end_mark_below_float`]).
struct EndMark<'a> {
    depth: usize,
    last_top: f32,
    areas: &'a [Rect],
}

/// A cell ending with an empty paragraph right after the floating table it anchors, pushed
/// below the table because it left no room beside or above it: Word gives that end-of-cell
/// mark no line there, the cell ends with the table. Moves the mark's line up to its anchor,
/// inside the cell (the caret and the end-of-cell marker stay off the next row), and says
/// whether the cell drops it. A mark that shows something (a number, shading, a border) keeps
/// its line.
/// A table raised above text before it in the cell keeps the line in Word. One first in its
/// cell counts as not raised: Word keeps it at the cell's top (WordCraft still draws it a
/// little above).
fn hide_end_mark_below_float(blocks: &Blocks, items: &mut [Placed], at: EndMark<'_>) -> bool {
    let EndMark { depth, last_top, areas } = at;
    let n = blocks.len();
    if !blocks.last().and_then(|b| b.as_para()).is_some_and(|p| crate::flow::only_markers(p, 0..p.text.len())) {
        return false;
    }
    let Some(Block::Table(t)) = n.checked_sub(2).and_then(|i| blocks.get(i)).map(|b| &**b) else { return false };
    let (Some(f), Some(area)) = (t.props.float, areas.last()) else { return false };
    // The table as placed (its area less its distance from the text) starts at the mark's top.
    if (area.y + f.dist_from_text()[1]).max(0.0) < last_top - 0.01 {
        return false;
    }
    let last = u32::try_from(n.saturating_sub(1)).unwrap_or(u32::MAX);
    // Pushed below the floats: a line moved past an exclusion starts below its paragraph's top.
    let Some(y) = items.iter_mut().find_map(|it| match it {
        Placed::Lines { path, para, y, .. }
            if path.0.len() == depth + 1
                && path.0.last() == Some(&last)
                && para.lines.first().is_some_and(|l| l.top > 0.01)
                && para.label.is_none()
                && para.rp.shading.is_none()
                && !para.rp.borders.is_some_and(|b| b.any_visible()) =>
        {
            Some(y)
        }
        _ => None,
    }) else {
        return false;
    };
    *y = last_top;
    true
}

fn grow_vertical_merges(t: &Table, rows: &[Vec<CellBox>], heights: &mut [f32]) {
    // Vertically merged cells: grow the last row of the merge if the content is taller.
    for ri in 0..rows.len() {
        let restarts: Vec<(usize, f32, usize)> =
            rows.get(ri).map(|r| r.iter().filter(|c| c.vmerge == VMerge::Restart).map(|c| (c.g, c.h, c.span)).collect()).unwrap_or_default();
        for (g, h, _) in restarts {
            let mut end = ri;
            while rows.get(end + 1).is_some_and(|r| r.iter().any(|c| c.g == g && c.vmerge == VMerge::Continue)) {
                end += 1;
            }
            // When laying out only a prefix of the table, a merge that continues past it ends in
            // a later row, not on the prefix's last row.
            if end + 1 == rows.len() && t.rows.get(end + 1).is_some_and(|r| row_continues_vmerge(r, g)) {
                continue;
            }
            let have: f32 = heights.get(ri..=end).map(|s| s.iter().sum()).unwrap_or(0.0);
            if h > have
                && let Some(last) = heights.get_mut(end)
            {
                *last += h - have;
            }
        }
    }
}

/// Append a cell's clipped background picture to `items` if it produces any placed images.
fn push_cell_picture(items: &mut Vec<Placed>, pic: Option<&wordcraft_doc::props::CellPicture>, rect: Rect, story: StoryRef, path: &[u32]) {
    if let Some(pic) = pic {
        let images = cell_picture(pic, rect, story, path);
        if !images.is_empty() {
            items.push(Placed::Clip { rect, spin: wordcraft_geom::Spin::default(), items: images });
        }
    }
}

struct TableRows<'a> {
    story: StoryRef,
    table: &'a Table,
    path: &'a [u32],
    depth: usize,
    cell_text: Vec<(Region, CellText)>,
    rows: Vec<Vec<CellBox>>,
    heights: Vec<f32>,
    bottoms: Vec<f32>,
    edges: Vec<f32>,
    x: f32,
    total: f32,
}

/// Total height of a vertical merge from row `ri` (starting at `rh`) through its continuing rows.
fn cont_height(cont: &[Vec<usize>], heights: &[f32], ri: usize, g: usize, rh: f32) -> f32 {
    let mut total = rh;
    let mut k = ri + 1;
    while cont.get(k).is_some_and(|v| v.contains(&g)) {
        total += heights.get(k).copied().unwrap_or(0.0);
        k += 1;
    }
    total
}

/// Reach perpendicular to a centred rule, including the outer strokes of compound styles.
pub(crate) fn border_outset(border: Option<Border>) -> f32 {
    border.filter(Border::is_visible).map_or(0.0, |b| border_axis_outset(&b, 1.0))
}

/// Reach along an axis. Only the perpendicular envelope is projected onto it.
/// The Wave's round stroke reaches the same distance on either axis.
pub(crate) fn border_axis_outset(border: &Border, perpendicular: f32) -> f32 {
    let width = crate::display::rule_width(border);
    let envelope = match border.style {
        BorderStyle::Double => 1.2 * width,
        BorderStyle::Triple => 2.1 * width,
        BorderStyle::Wave => (width * 1.2).max(0.8) / 2.0,
        _ => width / 2.0,
    };
    envelope * perpendicular + border_cap_radius(border)
}

fn border_cap_radius(border: &Border) -> f32 {
    // Both renderers stroke Wave with round caps at 0.8 times the rule width.
    if border.style == BorderStyle::Wave { 0.4 * crate::display::rule_width(border) } else { 0.0 }
}

/// Place the laid-out cells of every row: vertical alignment, turned text, borders and the cell
/// rectangles, clipped where the row's exact height or a fixed table's column is too small for
/// the cell's text.
fn finish_table_rows(ctx: &mut Ctx, input: TableRows<'_>) -> TableLayout {
    let TableRows { story, table: t, path, depth, cell_text, rows, heights, bottoms, edges, x, total } = input;
    // Only top-level body tables paginate across pages and re-align crossing vertical merges.
    let record_merges = story == StoryRef::Body && depth == 1;
    // Grid columns holding a vertical-merge continuation, per row.
    let cont: Vec<Vec<usize>> = t
        .rows
        .iter()
        .take((rows.len() + 1).min(t.rows.len()))
        .map(|r| {
            let mut gx = r.first_grid();
            r.cells
                .iter()
                .filter_map(|x| {
                    let g = gx;
                    gx += x.span();
                    (x.props.vmerge == VMerge::Continue).then_some(g)
                })
                .collect()
        })
        .collect();
    // Second pass: place cells with their row height, fills and borders.
    let mut out = Vec::with_capacity(rows.len());
    let mut border_bounds = (0.0f32, total);
    let mut merge_fill: std::collections::HashMap<usize, Rgb> = std::collections::HashMap::new();
    let mut merge_picture: std::collections::HashMap<usize, &wordcraft_doc::props::CellPicture> = std::collections::HashMap::new();
    let mut merges: Vec<(usize, Vec<MergeRestart>)> = Vec::new();
    for (ri, cells) in rows.into_iter().enumerate() {
        let rh = heights.get(ri).copied().unwrap_or(0.0);
        let exact = t.rows.get(ri).is_some_and(|r| r.props.height_rule == HeightRule::Exact && r.props.height.is_some_and(|h| h > 0.0));
        let mut items = Vec::new();
        let mut merge = MergeEdges::default();
        let mut parts = Vec::with_capacity(cells.len());
        let mut row_has_merge = false;
        let mut row_merges: Vec<MergeRestart> = Vec::new();
        for (ci, c) in cells.into_iter().enumerate() {
            let first = items.len();
            // A restart cell spans several rows: its height is their sum.
            let span_h = if c.vmerge == VMerge::Restart {
                if cont.get(ri + 1).is_some_and(|v| v.contains(&c.g)) {
                    row_has_merge = true;
                }
                cont_height(&cont, &heights, ri, c.g, rh)
            } else {
                rh
            };
            let rect = Rect::new(c.x, 0.0, c.w, span_h);
            if c.vmerge != VMerge::Continue
                && let Some(f) = c.fill
            {
                items.push(Placed::Fill { rect, color: f });
            }
            // Its background picture, over the shading and under the text, cut off at its edges.
            if c.vmerge != VMerge::Continue {
                push_cell_picture(
                    &mut items,
                    t.rows.get(ri).and_then(|r| r.cells.get(ci)).and_then(|cell| cell.props.picture.as_deref()),
                    rect,
                    story,
                    path,
                );
            }
            // Frames text doesn't wrap around, behind it (#1871) or in front of it (#6939), count
            // towards vertical alignment even without inline content: Word centres down to their
            // bottom. They do not increase the row's flow height.
            let align_h = c
                .items
                .iter()
                .filter_map(|item| match item {
                    Placed::Object { rect, wrap: wordcraft_doc::para::Wrap::BehindText | wordcraft_doc::para::Wrap::InFrontOfText, .. } => {
                        Some(rect.bottom())
                    }
                    _ => None,
                })
                .fold(c.h, f32::max);
            let mut dy = valign_offset(c.valign, span_h, align_h);
            let end = (c.vmerge != VMerge::Continue && c.turned.is_none()).then_some(c.end + dy);
            let mut cell_items = c.items;
            let mut turned_meta = None;
            if let Some(tn) = c.turned {
                dy = 0.0;
                let m = c.margins;
                let insets = c.h - tn.len;
                // The lines run the cell's whole height (laid out again if the row grew).
                let len = (span_h - insets).clamp(4.0, TURNED_LIMIT);
                let mut across = tn.across;
                if (len - tn.len).abs() > 0.01
                    && let Some(cell) = t.rows.get(ri).and_then(|r| r.cells.get(tn.ci))
                {
                    let mut cpath = path.to_vec();
                    cpath.extend([ri as u32, tn.ci as u32]);
                    let text = cell_text.iter().find(|(r, _)| *r == tn.region).map(|(_, c)| c);
                    let b = lay_out_again(ctx, &tn.start, BoxInput::cell(story, &cell.blocks, &cpath, len, text, depth));
                    across = turned_across(cell, &b);
                    cell_items = b.items;
                }
                let snap = (record_merges && c.vmerge == VMerge::Restart).then_some(tn.start);
                // Lines stack across the cell from its start edge (right for top-to-bottom text,
                // left for bottom-to-top); the vertical alignment moves them across it.
                let cw = (c.w - m[1] - m[3]).max(0.0);
                let frame = TurnedFrame { turn: tn.turn, valign: c.valign, x: c.x, left_margin: m[1], cw, top: tn.top };
                place_turned(&mut cell_items, frame, len, across);
                if let Some(snap) = snap {
                    turned_meta = Some(MergedTurned { content: 0..0, len, insets, frame, region: tn.region, start: snap });
                }
            }
            let content = items.len();
            for mut it in cell_items {
                it.translate(0.0, dy);
                items.push(it);
            }
            let content_range = content..items.len();
            if record_merges && c.vmerge == VMerge::Restart {
                if let Some(mut tm) = turned_meta {
                    tm.content = content_range.clone();
                    row_merges.push(MergeRestart { ci, span_h, turned: Some(tm) });
                } else if dy > 0.0 {
                    row_merges.push(MergeRestart { ci, span_h, turned: None });
                }
            }
            let align = (dy > 0.0).then_some(CellAlign { valign: c.valign, dy, height: align_h });
            let content = content_range.clone();
            let b = c.borders;
            let (x0, x1, y0, y1) = (c.x, c.x + c.w, 0.0, rh);
            // Horizontal edges run on over half of each visible vertical edge, so the corners
            // close the way Word draws them instead of leaving a notch at thick borders.
            let half = |o: Option<Border>| o.filter(Border::is_visible).map_or(0.0, |e| crate::display::rule_width(&e) / 2.0);
            let (hx0, hx1) = (x0 - half(b.left), x1 + half(b.right));
            let top = b.top.filter(Border::is_visible);
            let bottom = b.bottom.filter(Border::is_visible);
            // Each visible horizontal edge uses these endpoints, including merge continuations.
            let cap = top.iter().chain(bottom.iter()).map(border_cap_radius).fold(0.0, f32::max);
            border_bounds.0 = border_bounds.0.min(x0 - border_outset(b.left)).min(hx0 - cap);
            border_bounds.1 = border_bounds.1.max(x1 + border_outset(b.right)).max(hx1 + cap);
            let top_vis = c.vmerge != VMerge::Continue;
            if top_vis && let Some(e) = top {
                items.push(Placed::Rule { x0: hx0, y0, x1: hx1, y1: y0, border: e });
            }
            let last_of_merge = c.vmerge == VMerge::None || !cont.get(ri + 1).is_some_and(|v| v.contains(&c.g));
            if c.vmerge == VMerge::Restart {
                match c.fill {
                    Some(f) => merge_fill.insert(c.g, f),
                    None => merge_fill.remove(&c.g),
                };
                match t.rows.get(ri).and_then(|r| r.cells.get(ci)).and_then(|cell| cell.props.picture.as_deref()) {
                    Some(pic) => merge_picture.insert(c.g, pic),
                    None => merge_picture.remove(&c.g),
                };
            }
            if !last_of_merge {
                merge.spans.push((c.x, c.w));
                if let Some(e) = bottom {
                    merge.end.push(Placed::Rule { x0: hx0, y0: y1, x1: hx1, y1, border: e });
                }
            } else {
                if c.vmerge == VMerge::Continue {
                    merge.ends.push((c.x, c.w));
                }
                if let Some(e) = bottom {
                    items.push(Placed::Rule { x0: hx0, y0: y1, x1: hx1, y1, border: e });
                }
            }
            if c.vmerge == VMerge::Continue {
                let left = cont_height(&cont, &heights, ri, c.g, rh);
                let cont_rect = Rect::new(c.x, 0.0, c.w, left);
                if let Some(color) = merge_fill.get(&c.g) {
                    merge.top.push(Placed::Fill { rect: cont_rect, color: *color });
                }
                push_cell_picture(&mut merge.top, merge_picture.get(&c.g).copied(), cont_rect, story, path);
                if let Some(e) = top {
                    merge.top.push(Placed::Rule { x0: hx0, y0, x1: hx1, y1: y0, border: e });
                }
            }
            if let Some(e) = b.left.filter(Border::is_visible) {
                items.push(Placed::Rule { x0, y0, x1: x0, y1, border: e });
            }
            if let Some(e) = b.right.filter(Border::is_visible) {
                items.push(Placed::Rule { x0: x1, y0, x1, y1, border: e });
            }
            items.push(Placed::Cell {
                rect: Rect::new(c.x, 0.0, c.w, if c.vmerge == VMerge::Continue { rh } else { span_h }),
                covered: c.vmerge == VMerge::Continue,
                table: wordcraft_doc::Path(path.to_vec()),
                row: ri,
                cell: ci,
                story,
                // A fixed table's cell too narrow for any text (its lines are laid out 4 pt wide)
                // clips them, as Word does, rather than letting them run past its edges.
                clip: (exact && c.h > span_h + 0.01) || (t.props.fixed && c.w - c.margins[1] - c.margins[3] < 4.0),
            });
            let top = c.margins[0] + top.map_or(0.0, |b| b.width.clamp(0.0, 12.0));
            parts.push(CellPart { top, items: first..items.len(), content, end, align });
        }
        if row_has_merge && !row_merges.is_empty() {
            merges.push((ri, row_merges));
        }
        out.push(RowLayout {
            height: rh,
            items,
            bottom: bottoms.get(ri).copied().unwrap_or(0.0),
            edge: edges.get(ri).copied().unwrap_or(0.0),
            cells: parts,
            merge,
        });
    }
    let has_turned_merge = merges.iter().any(|(_, ms)| ms.iter().any(|m| m.turned.is_some()));
    let cell_text = if has_turned_merge { cell_text } else { Vec::new() };
    TableLayout { x, width: total, border_bounds, rows: out, merges, cell_text }
}

/// Split a row at `cut` (points below the row's top) so the part above fits on this page.
/// Paragraph lines break between lines; fills, vertical rules and cell areas are cut; the
/// rest moves up to the top of the continuation. `None` when no line fits above the cut.
///
/// Like Word, the part left on the page keeps the cells' bottom margin and border below its
/// text and a cell's last paragraph its space after (a row only that much taller than the room
/// left splits rather than moving on whole), and widow control keeps two lines of a paragraph on
/// either side of the break. A cell aligned to the middle or bottom of the row is aligned within
/// the part left on the page when all its text fits there, and starts at the top of the cell
/// otherwise. Each cell's text goes on at the top of the continuation, and the
/// continuation is as tall as the cell needing the most room, and at least the rest of the row
/// (a minimum height holds over the pages).
pub fn split_row(row: &RowLayout, cut: f32) -> Option<(RowLayout, RowLayout)> {
    split_row_with(row, cut, false)
}

/// [`split_row`] for the first part of a row on a page that already holds something: `None`
/// also when a cell would be left empty on this page because its first line, starting above the
/// cut, runs below it (#4272). A line is never split, and an inline picture is one line, so a
/// cell holding only a picture taller than the room keeps nothing there; rather than leave the
/// other cells' text beside an empty cell, the row moves on whole (see `docs/layout-parity.md`,
/// Tables). Content of a cell aligned below the cut doesn't count.
pub fn split_row_keeping_cells(row: &RowLayout, cut: f32) -> Option<(RowLayout, RowLayout)> {
    split_row_with(row, cut, true)
}

fn split_row_with(row: &RowLayout, cut: f32, whole_cells: bool) -> Option<(RowLayout, RowLayout)> {
    // Also rejects a NaN cut.
    if !(cut > 0.0 && cut < row.height) {
        return None;
    }
    let limit = cut - row.bottom.clamp(0.0, cut);
    let fits = |bottom: f32| bottom <= limit + 0.01;
    // A cell's background picture (a clip as big as the cell's area): split with the area like
    // shading, not moved on like a picture in the text.
    let areas: Vec<Rect> =
        row.items.iter().filter_map(|it| if let Placed::Cell { rect, covered: false, .. } = it { Some(*rect) } else { None }).collect();
    let background = |it: &Placed| matches!(it, Placed::Clip { rect, .. } if areas.contains(rect));
    // Each cell's items: every item of a row is in one of its cells.
    let (mut cells, mut ends, realign) = cells_from_top(row, limit);
    // A nested table's cell is deeper than the row's own.
    let own_depth = row.items.iter().filter_map(|it| if let Placed::Cell { table, .. } = it { Some(table.0.len()) } else { None }).min();
    // The first line of each paragraph that moves on (`l1` when all of them stay), by cell and
    // item.
    // The top of a cell's text on this page decides which paragraph starts the cell's part of the
    // page. Only text in the flow counts: a floating picture or shape anchored in the cell can sit
    // above it without the text being any less the first.
    let content_top = |it: &Placed| -> Option<f32> {
        if background(it) {
            return None;
        }
        if let Some((_, _, _, y)) = text_lines(it) {
            return Some(y);
        }
        it.turned_bounds().map(|r| r.y)
    };
    let splits: Vec<Vec<usize>> = cells
        .iter()
        .zip(&ends)
        .map(|(items, end)| {
            // Where the cell's text ends: the paragraph ending lowest is the cell's last.
            let lowest =
                items.iter().filter_map(|it| text_lines(it).and_then(|(p, l0, l1, y)| crate::item_bottom(y, p, l0, l1))).fold(f32::MIN, f32::max);
            // The top of what the cell holds on this page: a paragraph there starts the cell's
            // part of the page, so a row that doesn't start below other content has nowhere to
            // move it to (see `line_split`).
            let cell_top = items.iter().filter_map(&content_top).fold(f32::MAX, f32::min);
            items
                .iter()
                .map(|it| {
                    let Some((para, l0, l1, y)) = text_lines(it) else { return 0 };
                    // The cell's last paragraph ends with the cell's content (its space after).
                    let last = l1 == para.lines.len() && crate::item_bottom(y, para, l0, l1).is_some_and(|b| b >= lowest - 0.01);
                    let first = !whole_cells && y <= cell_top + 0.01;
                    line_split(para, (l0, l1), y, limit, end.filter(|_| last), first)
                })
                .collect()
        })
        .collect();
    // A cell that widow/orphan control leaves with nothing on this page, though its first line
    // would fit there, takes the whole row on with it: Word doesn't leave the other cells behind
    // beside an empty one (observed with synthetic documents). Trailing space alone can move
    // the last paragraph without deferring the whole row.
    for (items, splits) in cells.iter().zip(&splits) {
        let first = items.iter().zip(splits).find_map(|(it, &split)| text_lines(it).map(|t| (t, split)));
        if let Some(((para, l0, l1, y), split)) = first
            && split == l0
            && para.rp.widow_control
            && l1.saturating_sub(l0) > 1
            && crate::item_bottom(y, para, l0, l1).is_some_and(|bottom| !fits(bottom))
            && para.lines.get(l0).is_some_and(|l| fits(y + l.top - para.lines.get(l0).map_or(0.0, |f| f.top) + l.height))
        {
            return None;
        }
    }
    align_in_part(row, &mut cells, &splits, &realign, &mut ends, cut);
    // The top of the first thing that moves on in each cell.
    let mut moved = vec![f32::MAX; cells.len()];
    // Whether each cell keeps anything on this page, and whether a line or picture of it that
    // moves on starts above the cut but runs below it (its space after aside).
    let mut kept_cells = vec![false; cells.len()];
    let mut cut_through = vec![false; cells.len()];
    for ((((items, splits), m), kept), through) in cells.iter().zip(&splits).zip(&mut moved).zip(&mut kept_cells).zip(&mut cut_through) {
        for (it, &split) in items.iter().zip(splits) {
            if background(it) {
                continue;
            }
            let mut runs_over = |top: f32, bottom: f32| *through |= top < limit - 0.01 && bottom > limit + 0.01;
            let top = if let Some(r) = it.turned_bounds() {
                // Turned text moves as a whole, like a picture.
                if fits(r.bottom()) {
                    *kept = true;
                    None
                } else {
                    runs_over(r.y, r.bottom());
                    Some(r.y)
                }
            } else {
                match it {
                    Placed::Lines { para, l0, l1, y, .. } => {
                        *kept |= split > *l0;
                        let base = para.lines.get(*l0).map(|l| l.top).unwrap_or(0.0);
                        (split < *l1).then(|| {
                            let Some(l) = para.lines.get(split) else { return *y };
                            runs_over(y + l.top - base, y + l.top - base + l.height);
                            y + l.top - base
                        })
                    }
                    Placed::Image { rect, .. } | Placed::Shape { rect, .. } | Placed::Graphic { rect, .. } | Placed::Clip { rect, .. } => {
                        if fits(rect.bottom()) {
                            *kept = true;
                            None
                        } else {
                            runs_over(rect.y, rect.bottom());
                            Some(rect.y)
                        }
                    }
                    // A nested table's cell the cut runs through goes on from the cut, so what is
                    // below the cut keeps its size and the text after it stays below it (a
                    // floating table's fixed-height row in an otherwise fitting cell splits the
                    // row there). A row that is just taller than its text (a minimum height)
                    // moves on whole, as in Word.
                    Placed::Cell { rect, table, .. } if Some(table.0.len()) > own_depth && rect.y < cut && rect.bottom() > cut + 0.01 => Some(cut),
                    _ => None,
                }
            };
            if let Some(top) = top {
                *m = m.min(top);
            }
        }
    }
    let kept_any = kept_cells.iter().any(|&k| k);
    let first_moved = moved.iter().copied().fold(f32::MAX, f32::min);
    if !kept_any || first_moved == f32::MAX {
        return None;
    }
    // A cell left with nothing here because its first line or picture runs below the cut.
    if whole_cells && kept_cells.iter().zip(&cut_through).any(|(&kept, &through)| !kept && through) {
        return None;
    }
    // Each cell resumes below its own top margin and border band.
    let shifts: Vec<f32> = moved.iter().zip(&row.cells).map(|(&m, c)| ((if m < f32::MAX { m } else { first_moved }) - c.top).max(0.0)).collect();
    // The continuation is as tall as the cell needing the most room (what it moves on and the
    // bottom margin, the rest of the row for turned text), and at least the rest of the row.
    let full = (row.height - shifts.iter().copied().fold(f32::MAX, f32::min)).max(4.0);
    let mut need = row.height - cut;
    for ((end, &m), &s) in ends.iter().zip(&moved).zip(&shifts) {
        if m < f32::MAX {
            need = need.max(end.map_or(row.height, |e| e + row.bottom) - s);
        }
    }
    let height = need.clamp(4.0, full);
    // What runs to the row's bottom (cell areas, shading, side borders) ends at the
    // continuation's.
    let rest = (row.height - height).max(0.0);
    let geo_shift = |bottom: f32, shift: f32| if bottom >= row.height - 0.01 { rest } else { shift };
    let (mut a, mut b) = (Vec::new(), Vec::new());
    let mut parts = Vec::with_capacity(cells.len());
    for ((((c, items), splits), &shift), end) in row.cells.iter().zip(&cells).zip(&splits).zip(&shifts).zip(&ends) {
        let start = b.len();
        let mut content = start..start;
        for (index, (it, &split)) in (c.items.start..).zip(items.iter().zip(splits)) {
            record_split_content_boundary(&c.content, &mut content, index, b.len());
            // A background picture: the part above the cut stays, and the continuation's area
            // shows the rest of it, from the cut down.
            if let Placed::Clip { rect, spin, items: pictures } = it
                && background(it)
            {
                let (above, below) = split_rect(*rect, cut, geo_shift(rect.bottom(), shift));
                a.extend(above.map(|rect| Placed::Clip { rect, spin: *spin, items: pictures.clone() }));
                b.extend(below.map(|r| {
                    let mut pictures = pictures.clone();
                    for p in &mut pictures {
                        p.translate(0.0, r.y - rect.y.max(cut));
                    }
                    Placed::Clip { rect: r, spin: *spin, items: pictures }
                }));
                continue;
            }
            if let Some(r) = it.turned_bounds() {
                let mut it = it.clone();
                if fits(r.bottom()) {
                    a.push(it);
                } else {
                    it.translate(0.0, -shift);
                    b.push(it);
                }
                continue;
            }
            match it {
                Placed::Lines { story, path, para, l0, l1, x, y, turn } => {
                    let base = para.lines.get(*l0).map(|l| l.top).unwrap_or(0.0);
                    if split > *l0 {
                        a.push(Placed::Lines {
                            story: *story,
                            path: path.clone(),
                            para: para.clone(),
                            l0: *l0,
                            l1: split,
                            x: *x,
                            y: *y,
                            turn: *turn,
                        });
                    }
                    if split < *l1 {
                        let top = para.lines.get(split).map(|l| y + l.top - base).unwrap_or(*y);
                        b.push(Placed::Lines {
                            story: *story,
                            path: path.clone(),
                            para: para.clone(),
                            l0: split,
                            l1: *l1,
                            x: *x,
                            y: top - shift,
                            turn: *turn,
                        });
                    }
                }
                Placed::Image { rect, .. }
                | Placed::Shape { rect, .. }
                | Placed::Graphic { rect, .. }
                | Placed::Clip { rect, .. }
                | Placed::Object { rect, .. } => {
                    if fits(rect.bottom()) {
                        a.push(it.clone());
                    } else {
                        let mut it = it.clone();
                        it.translate(0.0, -shift);
                        b.push(it);
                    }
                }
                // Shading and cell areas: the part above the cut stays, the rest moves up with the
                // continuation (a nested table's cell below the cut moves whole).
                Placed::Fill { rect, color } => {
                    let (above, below) = split_rect(*rect, cut, geo_shift(rect.bottom(), shift));
                    a.extend(above.map(|rect| Placed::Fill { rect, color: *color }));
                    b.extend(below.map(|rect| Placed::Fill { rect, color: *color }));
                }
                Placed::Cell { rect, covered, table, row: r, cell, story, clip } => {
                    let (above, below) = split_rect(*rect, cut, geo_shift(rect.bottom(), shift));
                    let cell_at =
                        |rect| Placed::Cell { rect, covered: *covered, table: table.clone(), row: *r, cell: *cell, story: *story, clip: *clip };
                    a.extend(above.map(cell_at));
                    b.extend(below.map(cell_at));
                }
                Placed::Rule { x0, y0, x1, y1, border } => {
                    if (y0 - y1).abs() < 0.01 {
                        // Horizontal: the top edge stays, the bottom edge moves; both fragments close.
                        if *y0 <= 0.01 {
                            a.push(it.clone());
                            b.push(Placed::Rule { x0: *x0, y0: 0.0, x1: *x1, y1: 0.0, border: *border });
                        } else if *y0 >= row.height - 0.01 {
                            a.push(Placed::Rule { x0: *x0, y0: cut, x1: *x1, y1: cut, border: *border });
                            b.push(Placed::Rule { x0: *x0, y0: y0 - rest, x1: *x1, y1: y1 - rest, border: *border });
                        } else if *y0 <= cut {
                            a.push(it.clone());
                        } else {
                            b.push(Placed::Rule { x0: *x0, y0: y0 - shift, x1: *x1, y1: y1 - shift, border: *border });
                        }
                    } else {
                        let (t, bt) = (y0.min(*y1), y0.max(*y1));
                        if t < cut {
                            a.push(Placed::Rule { x0: *x0, y0: t, x1: *x1, y1: bt.min(cut), border: *border });
                        }
                        if bt > cut {
                            let shift = geo_shift(bt, shift);
                            b.push(Placed::Rule { x0: *x0, y0: (t - shift).max(0.0), x1: *x1, y1: bt - shift, border: *border });
                        }
                    }
                }
            }
        }
        record_split_content_boundary(&c.content, &mut content, c.items.end, b.len());
        parts.push(CellPart { top: c.top, items: start..b.len(), content, end: end.map(|e| e - shift), align: None });
    }
    // The part left on the page is placed and never split again.
    Some((
        RowLayout {
            height: cut,
            items: a,
            bottom: row.bottom,
            edge: 0.0,
            cells: Vec::new(),
            // Every merge in the row runs on from this part, those ending in the row too.
            merge: MergeEdges {
                top: row.merge.top.clone(),
                end: at_y(&row.merge.end, cut),
                spans: [row.merge.spans.as_slice(), &row.merge.ends].concat(),
                ends: Vec::new(),
            },
        },
        RowLayout {
            height,
            items: b,
            bottom: row.bottom,
            edge: row.edge,
            cells: parts,
            merge: MergeEdges {
                top: shorter(&row.merge.top, row.height - height),
                end: at_y(&row.merge.end, height),
                spans: row.merge.spans.clone(),
                ends: row.merge.ends.clone(),
            },
        },
    ))
}

/// Horizontal rules of a merge's edge moved to `y`.
fn at_y(items: &[Placed], y: f32) -> Vec<Placed> {
    items
        .iter()
        .map(
            |it| {
                if let Placed::Rule { x0, x1, border, .. } = it {
                    Placed::Rule { x0: *x0, y0: y, x1: *x1, y1: y, border: *border }
                } else {
                    it.clone()
                }
            },
        )
        .collect()
}

/// Shorten a merge's continuation backgrounds by the height removed from its first row.
fn shorter(items: &[Placed], by: f32) -> Vec<Placed> {
    let shorten = |rect: &Rect| Rect::new(rect.x, rect.y, rect.w, rect.h - by);
    items
        .iter()
        .map(|it| match it {
            Placed::Fill { rect, color } => Placed::Fill { rect: shorten(rect), color: *color },
            Placed::Clip { rect, spin, items } => {
                let orig = *rect;
                let rect = shorten(rect);
                // A single image covering the original clip is a stretched picture (or the
                // too-many-tiles fallback), so refit it to the shortened clip; tiles keep their
                // original geometry and only drop any that no longer intersect.
                let items = match items.as_slice() {
                    [Placed::Image { rect: image, media, crop, story, path, off, spin: img_spin, fx }] if *image == orig => {
                        vec![Placed::Image {
                            rect,
                            media: media.clone(),
                            crop: *crop,
                            story: *story,
                            path: path.clone(),
                            off: *off,
                            spin: *img_spin,
                            fx: *fx,
                        }]
                    }
                    _ => items.iter().filter(|it| !matches!(it, Placed::Image { rect: image, .. } if !rect.intersects(image))).cloned().collect(),
                };
                Placed::Clip { rect, spin: *spin, items }
            }
            other => other.clone(),
        })
        .collect()
}

/// Record where an original content boundary lands among the continuation items.
/// An empty range records both ends at the same boundary.
fn record_split_content_boundary(source: &std::ops::Range<usize>, tail: &mut std::ops::Range<usize>, index: usize, items: usize) {
    if index == source.start {
        tail.start = items;
    }
    if index == source.end {
        tail.end = items;
    }
}

type CellItems<'a> = Vec<std::borrow::Cow<'a, [Placed]>>;

/// The items of each cell of a row being split, with each cell's content end, and the cells
/// aligned to the middle or bottom that fit above `limit`. Those cells go back to the top first:
/// Word runs such a cell from its top when its text doesn't all fit above the cut, and lines it
/// up within the part left on the page (in [`align_in_part`]) when it does.
fn cells_from_top(row: &RowLayout, limit: f32) -> (CellItems<'_>, Vec<Option<f32>>, Vec<Option<&CellAlign>>) {
    let mut ends = Vec::with_capacity(row.cells.len());
    let mut realign = Vec::with_capacity(row.cells.len());
    let cells = row
        .cells
        .iter()
        .map(|c| {
            let items = row.items.get(c.items.clone()).unwrap_or(&[]);
            let Some(al) = c.align.as_ref() else {
                ends.push(c.end);
                realign.push(None);
                return std::borrow::Cow::Borrowed(items);
            };
            let mut items = std::borrow::Cow::Borrowed(items);
            shift_content(&mut items, c, -al.dy);
            let end = c.end.map(|e| e - al.dy);
            ends.push(end);
            realign.push(end.is_some_and(|e| e <= limit + 0.01).then_some(al));
            items
        })
        .collect();
    (cells, ends, realign)
}

/// Line up the middle and bottom cells marked in `realign` within the part of the row left on the
/// page: as tall as the other cells' text kept there (by `splits`) and the bottom margin.
fn align_in_part(
    row: &RowLayout,
    cells: &mut [std::borrow::Cow<[Placed]>],
    splits: &[Vec<usize>],
    realign: &[Option<&CellAlign>],
    ends: &mut [Option<f32>],
    cut: f32,
) {
    if realign.iter().all(Option::is_none) {
        return;
    }
    let limit = cut - row.bottom.clamp(0.0, cut);
    let mut kept = f32::MIN;
    for (((items, splits), _), end) in cells.iter().zip(splits).zip(realign).zip(ends.iter()).filter(|((_, al), _)| al.is_none()) {
        // No further than the cell's content: its last paragraph may have dropped its space after.
        let stop = end.unwrap_or(f32::MAX);
        for (it, &split) in items.iter().zip(splits) {
            let bottom = match (it.turned_bounds(), it) {
                (Some(r), _) => Some(r.bottom()),
                // A hidden end-of-cell mark kept with its paragraph ends at the cell's content end.
                (None, Placed::Lines { para, l0, y, .. })
                    if split > *l0 && split == para.lines.len() && end.is_some_and(|e| hidden_mark(para, (*l0, split - 1), *y, e)) =>
                {
                    *end
                }
                // A paragraph kept whole ends with its space after.
                (None, Placed::Lines { para, l0, y, .. }) if split > *l0 => crate::item_bottom(*y, para, *l0, split)
                    .filter(|&b| b <= limit + 0.01)
                    .map(|b| if split == para.lines.len() { (b + para.rp.space_after).min(stop.max(b)).min(limit) } else { b }),
                (None, Placed::Image { rect, .. } | Placed::Shape { rect, .. } | Placed::Graphic { rect, .. } | Placed::Clip { rect, .. }) => {
                    Some(rect.bottom())
                }
                _ => None,
            };
            if let Some(b) = bottom.filter(|&b| b <= limit + 0.01) {
                kept = kept.max(b);
            }
        }
    }
    let part = if kept > f32::MIN { kept + row.bottom } else { cut };
    for (((items, al), c), end) in cells.iter_mut().zip(realign).zip(&row.cells).zip(ends) {
        let (Some(al), Some(e)) = (al, *end) else { continue };
        let room = (part - al.height).max(0.0);
        let dy = if al.valign == VAlign::Center { room / 2.0 } else { room };
        let dy = dy.min((limit - e).max(0.0));
        shift_content(items, c, dy);
        *end = Some(e + dy);
    }
}

/// Move the content of cell `c` (its items `items`) down by `dy`.
fn shift_content(items: &mut std::borrow::Cow<[Placed]>, c: &CellPart, dy: f32) {
    for k in c.content.clone() {
        if let Some(it) = k.checked_sub(c.items.start).and_then(|k| items.to_mut().get_mut(k)) {
            it.translate(0.0, dy);
        }
    }
}

/// A cell paragraph's placed lines (not turned text): the paragraph, its lines `l0..l1` and the
/// top of line `l0`.
fn text_lines(it: &Placed) -> Option<(&ParaLayout, usize, usize, f32)> {
    match it {
        Placed::Lines { para, l0, l1, y, .. } if it.turned_bounds().is_none() => Some((para, *l0, *l1, *y)),
        _ => None,
    }
}

/// The first of lines `l0..l1` of `para` (placed with line `l0`'s top at `y`) that does not fit
/// above `limit`: the last line of a cell's last paragraph needs room down to the cell's content
/// `end`, its space after. Widow control keeps two lines on either side of the break, or moves
/// the paragraph on whole.
///
/// `first`: the paragraph is the topmost content of its cell on a page the row doesn't start
/// below other content on (the row continues from the page before, or starts the page). Moving
/// it whole would gain nothing, and Word then splits it where the lines fall (measured with
/// synthetic documents, Word for Windows 16.0, compatibility mode 15): a lone first line stays,
/// and a three-line paragraph with room for two splits two and one, not leaving the first line
/// alone (a continuation's lone line stays too). A paragraph of four lines or more still takes
/// one more line along with its widow.
/// Without this, nothing was kept and the row ran off the bottom of the page (#6823).
fn line_split(para: &ParaLayout, (l0, l1): (usize, usize), y: f32, limit: f32, end: Option<f32>, first: bool) -> usize {
    let n = para.lines.len();
    let mut k = l0;
    while k < l1 {
        let Some(bottom) = crate::item_bottom(y, para, l0, k + 1) else { break };
        let bottom = match end {
            Some(e) if hidden_mark(para, (l0, k), y, e) => e,
            Some(e) if k + 1 == n => e.max(bottom),
            _ => bottom,
        };
        if bottom > limit + 0.01 {
            break;
        }
        k += 1;
    }
    // The body's rule differs: there a widow takes a line along only when three or more lines are
    // on the page (`place_para_in_flow`).
    if para.rp.widow_control && k > l0 && k < l1 {
        // A widow: take one more line along, unless that leaves nothing of a paragraph that
        // starts the page on it, or its first line alone.
        if n - k == 1 {
            let taken = k - 1;
            if !(first && (taken <= l0 || (l0 == 0 && taken == 1))) {
                k = taken;
            }
        }
        // An orphan (the first line alone): the paragraph moves on whole.
        if l0 == 0 && k == 1 && !first {
            k = 0;
        }
    }
    k
}

/// Most copies of a tiled cell picture drawn.
const MAX_TILES: usize = 400;

/// A cell's background picture in `rect` (the cell's area): once at its own size where its
/// alignment puts it, tiled from the cell's top left, or stretched over the cell.
fn cell_picture(pic: &wordcraft_doc::props::CellPicture, rect: Rect, story: StoryRef, path: &[u32]) -> Vec<Placed> {
    use wordcraft_doc::props::PictureRepeat;
    let [w, h] = pic.size;
    let image = |r: Rect| Placed::Image {
        rect: r,
        media: pic.media.clone(),
        crop: [0.0; 4],
        story,
        path: wordcraft_doc::Path(path.to_vec()),
        off: usize::MAX,
        spin: wordcraft_geom::Spin::default(),
        fx: Default::default(),
    };
    let sized = w.is_finite() && h.is_finite() && w > 0.1 && h > 0.1;
    match pic.repeat {
        PictureRepeat::Stretch => vec![image(rect)],
        PictureRepeat::Tile if sized => {
            let (cols, rows) = ((rect.w / w).ceil().max(1.0), (rect.h / h).ceil().max(1.0));
            // Too many tiles to draw (or a cell of no finite size): one picture stretched over
            // the cell, as a page's picture is, so the cell is always covered.
            let tiles = cols * rows;
            if !tiles.is_finite() || tiles > MAX_TILES as f32 {
                return vec![image(rect)];
            }
            let (cols, rows) = (cols as usize, rows as usize);
            (0..rows)
                .flat_map(|r| (0..cols).map(move |c| (r, c)))
                .map(|(r, c)| image(Rect::new(rect.x + c as f32 * w, rect.y + r as f32 * h, w, h)))
                .collect()
        }
        _ if sized => {
            let at = |a: f32| if a.is_finite() { a.clamp(0.0, 1.0) } else { 0.0 };
            let x = rect.x + (rect.w - w) * at(pic.align[0]);
            let y = rect.y + (rect.h - h) * at(pic.align[1]);
            vec![image(Rect::new(x, y, w, h))]
        }
        _ => Vec::new(),
    }
}

/// Whether line `k` of `para` (placed with line `l0`'s top at `y`) is a hidden end-of-cell mark
/// alone on its line after a closing break: it starts at or below the cell's content `end`, so it
/// ends there, above it, and takes no room.
fn hidden_mark(para: &ParaLayout, (l0, k): (usize, usize), y: f32, end: f32) -> bool {
    crate::boxes::mark_alone(para, k) && para.lines.get(k).zip(para.lines.get(l0)).is_some_and(|(l, f)| y + l.top - f.top >= end - 0.01)
}

/// The parts of `r` above `cut` and below it, the latter moved up by `shift` (onto the
/// continuation of a row split at `cut`).
fn split_rect(r: Rect, cut: f32, shift: f32) -> (Option<Rect>, Option<Rect>) {
    let above = (r.y < cut).then(|| Rect::new(r.x, r.y, r.w, (r.bottom().min(cut) - r.y).max(0.0)));
    let top = (r.y - shift).max(0.0);
    let below = (r.bottom() > cut).then(|| Rect::new(r.x, top, r.w, (r.bottom() - shift - top).max(0.0)));
    (above, below)
}

/// A cell's table style parts.
type Region = PartSet;

/// The parts of the cell at grid column `g` spanning `span` of `ncols` columns in row `ri`.
fn region_of(t: &Table, style: Option<&TableStyleProps>, ri: usize, g: usize, span: usize, ncols: usize) -> Region {
    let rows = style.and_then(|s| s.parts.band_size).unwrap_or(0);
    let cols = style.and_then(|s| s.parts.col_band_size).unwrap_or(0);
    PartSet::of_cell(&t.props.look, (rows, cols), (ri, t.rows.len()), (g, span, ncols))
}

/// The table style's text formatting in `region`: each part's character formatting and paragraph
/// alignment over the last, lowest precedence first (ECMA-376 §17.7.6).
fn region_text(st: &TableStyleProps, region: Region) -> CellText {
    let mut chr = wordcraft_doc::CharProps::default();
    let mut para = st.para.clone();
    for part in region.iter() {
        let f = st.part(part);
        chr.overlay(&f.chr);
        if f.align.is_some() {
            para.align = f.align;
        }
    }
    CellText { para, chr }
}

/// Each column's narrowest and widest content, cell margins included: its longest word and its
/// longest line. A cell spanning columns shares what they lack between them; nested tables count
/// with their own. `None` when every cell is empty. Turned text over rows that follow their other
/// cells' text ([`TurnedMerge`]) is measured with those rows as short as they can be: their text
/// laid out as wide as a page can be ([`fit_columns`] measures it again at the columns' widths).
fn column_content(ctx: &mut Ctx, story: StoryRef, t: &Table, style: Option<&TableStyleProps>, depth: usize, grid: &[f32]) -> Option<Vec<(f32, f32)>> {
    let s = Sizing::new(story, t, style, depth);
    let (mut needs, heights) = ColumnNeeds::measure(ctx, s);
    needs.measure_merges(ctx, s, &heights);
    needs.content(s, grid)
}

/// Most rounds [`fit_columns`] fits the columns in: each measures merged turned text again over
/// the rows' heights at the widths the round before gave.
const MAX_FIT_ROUNDS: usize = 4;

/// The widths autofit gives `s`'s columns (`fit` fitting them from what they need,
/// [`column_content`]), or `None` when every cell is empty. Turned text starting a vertical merge
/// over rows whose height follows their other cells' text ([`TurnedMerge`]) runs as long as those
/// rows end up, and they end up as tall as that text wraps at the widths the columns get. So the
/// columns are fitted with those rows as short as they can be, then again with the rows as tall as
/// their text is at the widths fitted, until the merges' lengths stand (or [`MAX_FIT_ROUNDS`]).
/// The widths kept are the last whose merges end at least as long as their text was measured
/// over: the turned lines are no longer than the merge, so they fit across their column.
fn fit_columns(ctx: &mut Ctx, s: Sizing<'_>, grid: &[f32], fit: impl Fn(&[(f32, f32)]) -> Vec<f32>) -> Option<Vec<f32>> {
    let (mut needs, mut heights) = ColumnNeeds::measure(ctx, s);
    let mut kept = None;
    for _ in 0..MAX_FIT_ROUNDS {
        needs.measure_merges(ctx, s, &heights);
        let fitted = fit(&needs.content(s, grid)?);
        if needs.merges.is_empty() {
            return Some(fitted);
        }
        let next = needs.row_heights(ctx, s, &fitted);
        // Each merge as a whole: rows a hair shorter each can add up to a shorter merge.
        let (was, now): (Vec<f32>, Vec<f32>) = needs.merges.iter().map(|m| (m.len.with(&heights), m.len.with(&next))).unzip();
        let at_least = was.iter().zip(&now).all(|(w, n)| n >= w);
        if at_least || kept.is_none() {
            kept = Some(fitted);
        }
        if at_least && was == now {
            break;
        }
        heights = next;
    }
    kept
}

/// A table whose columns autofit measures.
#[derive(Clone, Copy)]
struct Sizing<'a> {
    story: StoryRef,
    t: &'a Table,
    style: Option<&'a TableStyleProps>,
    depth: usize,
    margins_def: [f32; 4],
    /// The grid's width, counted once: counting it walks every row.
    ncols: usize,
}

impl<'a> Sizing<'a> {
    fn new(story: StoryRef, t: &'a Table, style: Option<&'a TableStyleProps>, depth: usize) -> Self {
        Sizing { story, t, style, depth, margins_def: default_margins(t, style), ncols: grid_cols(t) }
    }

    /// The table style's text formatting for the cell at grid column `g` spanning `span` columns
    /// in row `ri`.
    fn text(&self, ri: usize, g: usize, span: usize) -> Option<CellText> {
        self.style.map(|st| region_text(st, region_of(self.t, self.style, ri, g, span, self.ncols.max(1))))
    }

    /// The cells that hold content (all but vertical merges' continuations), in the order the
    /// table's layout lays them out.
    fn cells(&self) -> impl Iterator<Item = At<'a>> {
        self.t.rows.iter().enumerate().flat_map(|(ri, row)| row_cells(ri, row))
    }
}

/// The cells of row `ri` that hold content, in order ([`Sizing::cells`]).
fn row_cells(ri: usize, row: &Row) -> impl Iterator<Item = At<'_>> {
    let mut g = row.first_grid();
    row.cells.iter().enumerate().filter_map(move |(ci, cell)| {
        let at = At { ri, ci, g, span: cell.span(), cell };
        g += at.span;
        (cell.props.vmerge != VMerge::Continue).then_some(at)
    })
}

/// A cell holding content: its row, its index in the row, its grid column and columns.
#[derive(Clone, Copy)]
struct At<'a> {
    ri: usize,
    ci: usize,
    g: usize,
    span: usize,
    cell: &'a wordcraft_doc::table::Cell,
}

/// What a cell (or a row's empty grid columns at its ends) needs across the columns it covers.
struct Need {
    /// First grid column and how many.
    g: usize,
    span: usize,
    /// Narrowest and widest, margins included.
    need: (f32, f32),
    /// A cell (not a row's empty grid columns), and whether it holds anything.
    cell: bool,
    filled: bool,
}

/// What each cell of a table needs across its columns, in the table's order, with the turned
/// text whose length waits on the columns' widths ([`TurnedMerge`]).
///
/// Measuring goes through the cells in the order the table's layout lays them out, as a layout
/// made only to measure ([`Ctx::measure`]): the cells before turned text are laid out in turn,
/// so the turned text is measured with the list numbers, equation count, text boxes and linked
/// chains they leave, as it is laid out ([`counted_cells`], [`count_cell`]). Each measurement of
/// a cell is a layout made only to measure inside that one, and at the end everything goes back
/// to how the table found it, for its own layout to count.
struct ColumnNeeds {
    needs: Vec<Need>,
    merges: Vec<TurnedMerge>,
    /// The cells before this one (as `(row, cell)`) are laid out to count.
    counted: Option<(usize, usize)>,
    /// The rows merges go on through, measured for their height ([`row_cell_height`]).
    again: BTreeSet<usize>,
}

/// Turned text starting a vertical merge in a row of an exact height, going on through rows
/// whose height follows their other cells' text: its lines run as long as those rows end up.
struct TurnedMerge {
    /// Its entry in [`ColumnNeeds::needs`].
    need: usize,
    /// Its row and cell.
    at: (usize, usize),
    /// Its left and right margins.
    side: f32,
    /// The rest of its length ([`exact_turned_len`]), and the rows: (row, least height, top and
    /// bottom margins).
    len: TurnedLen,
    /// The length it was measured at last, and what it needed there.
    last: Option<(f32, (f32, f32))>,
}

impl ColumnNeeds {
    /// Measure every cell of `s` but the turned text of [`TurnedMerge`]s
    /// ([`ColumnNeeds::measure_merges`]), and the rows those go on through, as wide as a page can
    /// be ([`row_cell_height`]).
    fn measure(ctx: &mut Ctx, s: Sizing<'_>) -> (Self, BTreeMap<usize, f32>) {
        let (counted, again) = counted_cells(s);
        let mut out = ColumnNeeds { needs: Vec::new(), merges: Vec::new(), counted, again };
        let mut heights = BTreeMap::new();
        ctx.measure(|ctx| {
            for (ri, row) in s.t.rows.iter().enumerate() {
                for at in row_cells(ri, row) {
                    let m = at.cell.props.resolved_margins(s.margins_def);
                    let side = m[1] + m[3];
                    let counts = out.counts(at);
                    let (lo, hi) = match at.cell.props.text_direction.is_turned().then(|| exact_turned_len(s, (at.ri, at.ci, at.g, at.span))) {
                        Some(Some(len)) if !len.rows.is_empty() => {
                            out.merges.push(TurnedMerge { need: out.needs.len(), at: (at.ri, at.ci), side, len, last: None });
                            if counts {
                                count_cell(ctx, s, at);
                            }
                            (0.0, 0.0)
                        }
                        Some(len) => turned_content(ctx, s, at, len.map(|l| l.with(&BTreeMap::new())), counts),
                        None => {
                            let text = s.text(at.ri, at.g, at.span);
                            let need = ctx.measure(|ctx| blocks_content(ctx, s.story, &at.cell.blocks, text.as_ref(), s.depth));
                            out.walk_past(ctx, s, at, None, &mut heights);
                            need
                        }
                    };
                    out.needs.push(Need { g: at.g, span: at.span, need: (lo + side, hi + side), cell: true, filled: hi > 0.0 });
                }
                let end = row.cells.iter().map(|c| c.span()).sum::<usize>() + row.first_grid();
                out.needs.extend(row_gaps(row, end).map(|(g, span, w)| Need { g, span, need: (w, w), cell: false, filled: false }));
            }
        });
        (out, heights)
    }

    /// Whether the cells after `at` need the counts it leaves.
    fn counts(&self, at: At<'_>) -> bool {
        self.counted.is_some_and(|u| (at.ri, at.ci) < u)
    }

    /// Go past cell `at` (not turned text measured on its own) in a walk through the cells: in a
    /// row a merge goes on through, lay it out for the row's height at `widths` (or as wide as a
    /// page can be) into `heights`, else to count, if the cells after it need it.
    fn walk_past(&self, ctx: &mut Ctx, s: Sizing<'_>, at: At<'_>, widths: Option<&[f32]>, heights: &mut BTreeMap<usize, f32>) {
        let measured = self.again.contains(&at.ri).then(|| row_cell_height(ctx, s, at, widths)).flatten();
        match measured {
            Some(h) => {
                let most = heights.entry(at.ri).or_insert(0.0);
                *most = most.max(h);
            }
            None if self.counts(at) => count_cell(ctx, s, at),
            None => {}
        }
    }

    /// The least height the text of the rows the merges wait on needs, laid out at the columns'
    /// widths `widths` ([`row_cell_height`]): each row once, however many merges go on through it.
    fn row_heights(&self, ctx: &mut Ctx, s: Sizing<'_>, widths: &[f32]) -> BTreeMap<usize, f32> {
        let mut heights = BTreeMap::new();
        let Some(&last) = self.again.last() else { return heights };
        ctx.measure(|ctx| {
            for at in s.cells().take_while(|at| at.ri <= last) {
                self.walk_past(ctx, s, at, Some(widths), &mut heights);
            }
        });
        #[cfg(test)]
        ROW_MEASURES.with(|c| c.set(c.get() + heights.len()));
        heights
    }

    /// Measure the merges' turned text over the rows' content `heights` ([`ColumnNeeds::row_heights`]):
    /// again only when a length changed.
    fn measure_merges(&mut self, ctx: &mut Ctx, s: Sizing<'_>, heights: &BTreeMap<usize, f32>) {
        let lens: Vec<f32> = self.merges.iter().map(|m| m.len.with(heights)).collect();
        if self.merges.iter().zip(&lens).all(|(m, len)| m.last.is_some_and(|(at, _)| (at - len).abs() < 0.005)) {
            return;
        }
        let Some(last) = self.merges.last().map(|m| m.at) else { return };
        ctx.measure(|ctx| {
            for at in s.cells().take_while(|at| (at.ri, at.ci) <= last) {
                match self.merges.iter().position(|m| m.at == (at.ri, at.ci)) {
                    Some(k) => {
                        let need = turned_content(ctx, s, at, Some(lens[k]), self.counts(at));
                        let m = &mut self.merges[k];
                        m.last = Some((lens[k], need));
                        if let Some(n) = self.needs.get_mut(m.need) {
                            (n.need, n.filled) = ((need.0 + m.side, need.1 + m.side), need.1 > 0.0);
                        }
                    }
                    None if self.counts(at) => count_cell(ctx, s, at),
                    None => {}
                }
            }
        });
    }

    /// Each column's narrowest and widest content ([`column_content`]); `grid` has the preferred
    /// widths a spanning cell shares its extra minimum by.
    fn content(&self, s: Sizing<'_>, grid: &[f32]) -> Option<Vec<(f32, f32)>> {
        let mut cols = vec![(0.0f32, 0.0f32); s.ncols.max(1)];
        let mut spanning = Vec::new();
        for n in &self.needs {
            match cols.get_mut(n.g) {
                Some(col) if n.cell && n.span == 1 => *col = (col.0.max(n.need.0), col.1.max(n.need.1)),
                _ => spanning.push((n.g, n.span, n.need)),
            }
        }
        for (g, span, need) in spanning {
            let Some(cs) = cols.get_mut(g..g.saturating_add(span).min(s.ncols)) else { continue };
            let n = cs.len().max(1) as f32;
            let have_hi: f32 = cs.iter().map(|c| c.1).sum();
            let preferred = (!is_automatic(s.t)).then(|| grid.get(g..g + cs.len())).flatten();
            share_span_min(cs, preferred, need.0);
            for c in cs {
                c.1 += (need.1 - have_hi).max(0.0) / n;
            }
        }
        self.needs.iter().any(|n| n.filled).then_some(cols)
    }
}
// Share a span's extra minimum in preferred-column proportions. Each column keeps
// its own text minimum; automatic tables share the extra equally.
fn share_span_min(cols: &mut [(f32, f32)], grid: Option<&[f32]>, need: f32) {
    let extra = (need - cols.iter().map(|c| c.0).sum::<f32>()).max(0.0);
    let weight = |w: &f32| if w.is_finite() { w.clamp(0.0, UNBOUNDED) } else { 0.0 };
    let total = grid.map_or(0.0, |grid| grid.iter().take(cols.len()).map(weight).sum::<f32>());
    if total > 0.0 {
        if let Some(grid) = grid {
            for (c, w) in cols.iter_mut().zip(grid) {
                c.0 += extra * weight(w) / total;
            }
        }
        return;
    }
    let share = extra / cols.len().max(1) as f32;
    for c in cols {
        c.0 += share;
    }
}

/// The grid columns row `row` leaves empty before its first cell and after its last one (which
/// ends at grid column `end`) when it gives their width (`w:wBefore`, `w:wAfter`): (first column,
/// columns, width in points). Column widths make room for them like for an empty cell.
fn row_gaps(row: &Row, end: usize) -> impl Iterator<Item = (usize, usize, f32)> {
    let p = &row.props;
    [(0, row.first_grid(), p.w_before), (end, row.grid_after(), p.w_after)]
        .into_iter()
        .filter(|&(_, n, _)| n > 0)
        .filter_map(|(g, n, w)| w.filter(|w| w.is_finite() && *w > 0.0).map(|w| (g, n, w.min(1584.0))))
}

/// The narrowest and widest a block list can be laid out.
fn blocks_content(ctx: &mut Ctx, story: StoryRef, blocks: &Blocks, text: Option<&CellText>, depth: usize) -> (f32, f32) {
    let (mut lo, mut hi) = (0.0f32, 0.0f32);
    for b in blocks.iter() {
        let (l, h) = match &**b {
            Block::Para(p) if empty_unnumbered(p, ctx.doc) => (0.0, 0.0),
            Block::Para(p) => {
                let label = list_level(ctx, p).map(|l| (String::new(), l));
                ctx.para_measured(p, UNBOUNDED, text, label, para_content)
            }
            // A nested table: its fixed width, else its columns' but at least its preferred width
            // (its own, else its grid's when it has preferred widths at all).
            Block::Table(nt) if depth < 8 => {
                let grid = if is_automatic(nt) { 0.0 } else { nt.grid.iter().filter(|w| w.is_finite()).map(|w| w.max(0.0)).sum() };
                let width = nt.props.width.filter(|w| w.is_finite()).unwrap_or(grid).clamp(0.0, UNBOUNDED);
                if nt.props.fixed && width > 0.0 {
                    (width, width)
                } else {
                    let style = table_style(ctx, nt);
                    let weights = preferred_grid(nt, width);
                    let cols = column_content(ctx, story, nt, style.as_ref(), depth + 1, &weights).unwrap_or_default();
                    let (l, h) = cols.iter().fold((0.0, 0.0), |(l, h), c| (l + c.0, h + c.1));
                    (width.max(l), width.max(h))
                }
            }
            Block::Table(_) => (0.0, 0.0),
        };
        lo = lo.max(l);
        hi = hi.max(h);
    }
    (lo, hi)
}

/// What a cell of turned text needs across its column: its lines run along the cell's height, so
/// it takes the room its blocks take across, not the length of its words (#11191). Rotated
/// headers over narrow columns keep the columns' preferred widths. The cell is laid out as
/// [`layout_table_rows`] lays it out, at the length its lines get (`len`), so the room counts
/// their wrapping, the paragraphs' spacing and borders, and nested tables' rows just as the cell
/// will have them. A row without an exact height (`len` `None`) lays its turned text out at the
/// length the text needs unwrapped (at a minimum height only when it fits across the column, and
/// the second pass only makes the lines longer), so its cells are measured at that length too: a
/// nested table as wide as the cell wraps its own text to it. With `keep` the last layout counts
/// in the walk ([`ColumnNeeds`]), as [`count_cell`] does.
fn turned_content(ctx: &mut Ctx, s: Sizing<'_>, at: At<'_>, len: Option<f32>, keep: bool) -> (f32, f32) {
    #[cfg(test)]
    TURNED_MEASURED_EQ.with(|v| v.borrow_mut().push(ctx.eq_count));
    let text = s.text(at.ri, at.g, at.span);
    let input = |len| BoxInput::cell(s.story, &at.cell.blocks, &[], len, text.as_ref(), s.depth);
    let lay = |ctx: &mut Ctx, len| if keep { layout_box(ctx, input(len)) } else { measure_box(ctx, input(len)) };
    let b = match len {
        Some(len) => lay(ctx, len),
        None => {
            // The probe is the layout itself when the text needs the whole length.
            let then = ctx.retained(true);
            let probe = layout_box(ctx, input(TURNED_MAX));
            let len = natural_length(&probe.items).clamp(4.0, TURNED_MAX);
            if (len - TURNED_MAX).abs() > 0.01 {
                ctx.rewind(then);
                lay(ctx, len)
            } else {
                if keep {
                    ctx.keep(then)
                } else {
                    ctx.rewind(then)
                }
                probe
            }
        }
    };
    // Up to the far side of its lines, nested tables, paragraph borders and shading (and the
    // floating objects it grows to hold): the space before and between paragraphs counts, the
    // blank space after the last one doesn't (with the lines stacked from the cell's start edge
    // it runs past nothing).
    let across = b
        .items
        .iter()
        .filter_map(|it| match it {
            Placed::Lines { .. } | Placed::Cell { .. } | Placed::Fill { .. } => Some(it.vertical_span().1),
            // A border's line reaches half its width (more for double lines) past its centre.
            Placed::Rule { y0, y1, border, .. } => Some(y0.max(*y1) + border_outset(Some(*border))),
            _ => None,
        })
        .fold(b.floats_bottom, f32::max);
    // A hidden end-of-cell mark takes no room across the cell ([`turned_across`]).
    let across = if at.cell.props.hide_mark { across.min(turned_across(at.cell, &b)) } else { across };
    let across = if across.is_finite() { across.clamp(0.0, TURNED_LIMIT) } else { 0.0 };
    (across, across)
}

/// Lay `input` out only to measure it ([`Ctx::measure`]): list numbers, the equation count, the
/// text boxes counted, linked boxes' chains split, fitted text-box heights and a header's floats
/// placed on the page are left as they were, for the layout kept to count, split, size and place
/// once. (The budget's work allowance stays spent: [`wordcraft_doc::BoxBudget`].)
fn measure_box(ctx: &mut Ctx, input: BoxInput<'_>) -> BoxLayout {
    ctx.measure(|ctx| layout_box(ctx, input))
}

/// Lay cell `at` out in a walk through the cells ([`ColumnNeeds`]) to count what it counts (list
/// numbers, equations, text boxes, linked chains) for the cells after it, when it can count
/// anything ([`may_count`]). Its width doesn't change what it counts.
fn count_cell(ctx: &mut Ctx, s: Sizing<'_>, at: At<'_>) {
    if may_count(ctx, &at.cell.blocks) {
        let text = s.text(at.ri, at.g, at.span);
        layout_box(ctx, BoxInput::cell(s.story, &at.cell.blocks, &[], TURNED_MAX, text.as_ref(), s.depth));
    }
}

/// Whether laying `blocks` out can count list numbers or equations: a numbered paragraph (by its
/// own numbering or its style's) or one holding objects (equations, text boxes), there or in
/// nested tables.
fn may_count(ctx: &Ctx, blocks: &Blocks) -> bool {
    blocks.iter().any(|b| match &**b {
        Block::Para(p) => !p.objects.is_empty() || list_level(ctx, p).is_some(),
        Block::Table(t) => t.rows.iter().flat_map(|r| &r.cells).any(|c| may_count(ctx, &c.blocks)),
    })
}

/// Which cells [`ColumnNeeds`] lays out to count: those before the last turned cell, or before
/// the end of the last row a turned merge goes on through (as `(row, cell)`, the first not
/// counted), and the rows merges go on through, measured for their height.
fn counted_cells(s: Sizing<'_>) -> (Option<(usize, usize)>, BTreeSet<usize>) {
    let mut until = None;
    let mut again = BTreeSet::new();
    for at in s.cells().filter(|at| at.cell.props.text_direction.is_turned()) {
        until = until.max(Some((at.ri, at.ci)));
        if let Some(len) = exact_turned_len(s, (at.ri, at.ci, at.g, at.span)) {
            again.extend(len.rows.iter().map(|r| r.0));
        }
    }
    let last_row = again.last().and_then(|&ri| s.t.rows.get(ri).map(|r| (ri, r.cells.len())));
    (until.max(last_row), again)
}
/// The length the lines of turned text in cell `ci` (at grid column `g`, `span` columns wide) of
/// row `ri` get when the row's height is exact, as [`layout_table_rows`] sets it: the height less
/// the row's top margin and the cell's border bands (an exact height leaves the bottom margin
/// out). A cell starting a vertical merge runs its lines over the rows it spans (the second pass
/// lays it out again at that length): their exact heights and bottom margins, and the rows without
/// an exact height as tall as they end up ([`merge_rest`], [`TurnedLen::with`]). `None` when the
/// row's height isn't exact.
fn exact_turned_len(s: Sizing<'_>, (ri, ci, g, span): (usize, usize, usize, usize)) -> Option<TurnedLen> {
    let (t, style, ncols) = (s.t, s.style, s.ncols);
    let row = t.rows.get(ri)?;
    let h = row.props.height.filter(|h| *h > 0.0 && row.props.height_rule == HeightRule::Exact)?;
    let row_top = row.cells.iter().map(|c| c.props.resolved_margins(s.margins_def)[0]).fold(0.0f32, f32::max);
    let tborders = table_borders(t, style);
    let borders = |ri: usize, ci: usize, g: usize, span: usize| {
        let look = style.map(|st| region_look(st, region_of(t, style, ri, g, span, ncols)));
        resolved_cell_borders(t, ri, ci, (g, span, ncols), look.as_ref().map(|l| l.borders.as_slice()), tborders)
    };
    let own = borders(ri, ci, g, span);
    let band_b = if ri + 1 == t.rows.len() { border_band(own.bottom) } else { 0.0 };
    let mut band_t = border_band(own.top);
    // A shared edge painted by the row above, as in the layout.
    if band_t <= 0.0
        && let Some(above) = ri.checked_sub(1).and_then(|r| t.rows.get(r))
    {
        let mut ag = above.first_grid();
        for (aci, a) in above.cells.iter().enumerate() {
            let aspan = a.span();
            if ag < g + span && g < ag + aspan && paints_edge_below(t, ri, ag, a.props.vmerge) {
                band_t = band_t.max(border_band(borders(ri - 1, aci, ag, aspan).bottom));
            }
            ag += aspan;
        }
    }
    // As in Word, also when the page cuts the merge short (Word keeps this width and cuts the
    // text off at the cell's edge: `TableLayout::align_row_in`).
    let (exact, rows) = if row.cells.get(ci).is_some_and(|c| c.props.vmerge == VMerge::Restart) { merge_rest(s, (ri, g)) } else { (0.0, Vec::new()) };
    Some(TurnedLen { exact: h - row_top - band_t - band_b + exact, rows })
}

/// The length of turned text in a row of an exact height ([`exact_turned_len`]): `exact` from the
/// rows of exact heights, and the rows of the merge that follow their other cells' text: (row,
/// least height, top and bottom margins).
struct TurnedLen {
    exact: f32,
    rows: Vec<(usize, f32, f32)>,
}

impl TurnedLen {
    /// The length with the rows as tall as their text needs in `heights` (or their least height).
    fn with(&self, heights: &BTreeMap<usize, f32>) -> f32 {
        let rest: f32 = self.rows.iter().map(|(k, least, margins)| least.max(heights.get(k).copied().unwrap_or(0.0)) + margins).sum();
        (self.exact + rest).clamp(4.0, TURNED_LIMIT)
    }
}

/// The rows after row `ri` that go on with the vertical merge at grid column `g`, as
/// [`layout_table_rows`] sizes them: what the rows of exact heights add to the merge (the height
/// and the row's bottom margin), and the other rows ([`TurnedLen`]), each at least its height and
/// as tall as its other cells' text needs ([`row_cell_height`]), with its top and bottom margins.
fn merge_rest(s: Sizing<'_>, (ri, g): (usize, usize)) -> (f32, Vec<(usize, f32, f32)>) {
    let t = s.t;
    let (mut exact, mut rows) = (0.0f32, Vec::new());
    let mut k = ri + 1;
    while let Some(r) = t.rows.get(k)
        && t.cell_at_grid(k, g).is_some_and(|ci| t.grid_col(k, ci) == g && r.cells.get(ci).is_some_and(|c| c.props.vmerge == VMerge::Continue))
    {
        let (top, bottom) =
            r.cells.iter().map(|c| c.props.resolved_margins(s.margins_def)).fold((0.0f32, 0.0f32), |(t, b), m| (t.max(m[0]), b.max(m[2])));
        match (r.props.height.filter(|h| h.is_finite() && *h > 0.0), r.props.height_rule) {
            (Some(h), HeightRule::Exact) => exact += h + bottom,
            (h, _) => rows.push((k, h.unwrap_or(0.0), top + bottom)),
        }
        k += 1;
    }
    (exact, rows)
}

/// The least height cell `at`'s text needs (margins and borders aside) for its row's height, laid
/// out in its column at `widths` (the grid's widths) as [`layout_table_rows`] lays it out, else as
/// wide as a page can be (its lines wrap less there than in the cell, if at all, however wide
/// autofit makes its column). It counts in the walk ([`ColumnNeeds`]) as the layout kept counts
/// it. `None` for cells the row's height doesn't follow, or not only (not laid out): merged ones,
/// turned ones and ones with a hidden end-of-cell mark.
fn row_cell_height(ctx: &mut Ctx, s: Sizing<'_>, at: At<'_>, widths: Option<&[f32]>) -> Option<f32> {
    let cell = at.cell;
    if cell.props.vmerge != VMerge::None || cell.props.text_direction.is_turned() || cell.props.hide_mark {
        return None;
    }
    let text = s.text(at.ri, at.g, at.span);
    let wide = TURNED_LIMIT.max(s.t.grid.iter().sum());
    let input = BoxInput::cell(s.story, &cell.blocks, &[], wide, text.as_ref(), s.depth);
    let input = match widths.and_then(|w| w.get(at.g..at.g.saturating_add(at.span).min(w.len()))) {
        Some(cols) => {
            let w: f32 = cols.iter().sum();
            let m = cell.props.resolved_margins(s.margins_def);
            let cw = (w - m[1] - m[3]).max(4.0);
            BoxInput { context: BoxContext::Cell { text: text.as_ref(), left: -m[1], right: w - m[1], clamp: true }, width: cw, ..input }
        }
        None => input,
    };
    let b = layout_box(ctx, input);
    // A cell ending with an empty paragraph right after a floating table may end with the
    // table ([`hide_end_mark_below_float`]).
    let n = cell.blocks.len();
    let below_float = n.checked_sub(2).and_then(|i| cell.blocks.get(i)).and_then(|b| b.as_table()).is_some_and(|t| t.props.float.is_some());
    let h = if below_float { b.last_top } else { b.height };
    Some(if h.is_finite() { h.max(b.floats_bottom) } else { 0.0 })
}
/// How far a cell's border keeps its text in from its edge: Word puts the border's width on top
/// of the cell margin.
fn border_band(b: Option<Border>) -> f32 {
    b.filter(Border::is_visible).map_or(0.0, |b| b.width.clamp(0.0, 12.0))
}

/// Whether the bottom border of a cell of the row above row `ri`, starting at grid column `g`
/// and merged as `vmerge`, is the top edge of the row's cells there: not when the row continues
/// that cell's vertical merge.
fn paints_edge_below(t: &Table, ri: usize, g: usize, vmerge: VMerge) -> bool {
    vmerge == VMerge::None
        || !t.cell_at_grid(ri, g).is_some_and(|ci| {
            t.grid_col(ri, ci) == g && t.rows.get(ri).and_then(|r| r.cells.get(ci)).is_some_and(|c| c.props.vmerge == VMerge::Continue)
        })
}

/// The list level `p` is in, for its indents (without counting it: measuring isn't laying out).
fn list_level(ctx: &Ctx, p: &Paragraph) -> Option<wordcraft_doc::numbering::Level> {
    let n = p.props.numbering.or_else(|| ctx.doc.styles.resolve_para(&p.props).numbering).filter(|n| n.num != 0)?;
    ctx.numbering.level(n.num, n.level).cloned()
}

/// A width to lay a paragraph out in so that only its own line breaks end lines.
const UNBOUNDED: f32 = 100_000.0;

/// A paragraph's longest word and longest line (between line breaks), indents included.
fn para_content(pl: &ParaLayout) -> (f32, f32) {
    let indents = pl.rp.indent_left.max(0.0) + pl.rp.indent_right.max(0.0) + pl.rp.indent_first.max(0.0);
    let (mut word, mut line, mut spaces) = (0.0f32, 0.0f32, 0.0f32);
    let (mut lo, mut hi) = (0.0f32, 0.0f32);
    for c in &pl.clusters {
        let adv = if c.adv.is_finite() { c.adv.clamp(0.0, UNBOUNDED) } else { 0.0 };
        match c.kind {
            ClKind::Space => {
                lo = lo.max(word);
                word = 0.0;
                spaces += adv;
            }
            ClKind::LineBreak | ClKind::PageBreak | ClKind::ColumnBreak => {
                lo = lo.max(word);
                hi = hi.max(line);
                (word, line, spaces) = (0.0, 0.0, 0.0);
            }
            _ => {
                word += adv;
                line += spaces + adv;
                spaces = 0.0;
                if c.break_after {
                    lo = lo.max(word);
                    word = 0.0;
                }
            }
        }
    }
    (lo.max(word) + indents, hi.max(line) + indents)
}

/// Whether nothing in `t` asks for a width (its own or any cell's): its columns then follow
/// their content alone.
fn is_automatic(t: &Table) -> bool {
    t.props.width.is_none()
        && t.props.width_pct.is_none()
        && t.rows.iter().all(|r| r.cells.iter().all(|c| c.props.width.is_none() && c.props.width_pct.is_none()))
}

/// Consistent cell boundaries replace a stale grid without changing its total width.
/// Every boundary must be declared; missing or conflicting preferences keep the grid.
fn apply_cell_widths(t: &Table, grid: &mut [f32]) {
    if let Some(widths) = stale_grid_widths(t, grid) {
        grid.copy_from_slice(&widths);
        return;
    }
    const WIDTH_EPSILON: f32 = 0.01;
    let total: f32 = grid.iter().sum();
    if grid.is_empty() || !total.is_finite() {
        return;
    }
    let mut edges = vec![None; grid.len() + 1];
    edges[0] = Some(0.0);
    edges[grid.len()] = Some(total);
    for row in &t.rows {
        let Some(pct_total) = rounded_pct_total(row, grid.len()) else { return };
        let (mut g, mut x) = (0usize, 0.0f32);
        for cell in &row.cells {
            let width = match (cell.props.width_pct, cell.props.width) {
                (Some(pct), _) => total * pct / pct_total,
                (_, Some(width)) => width,
                _ => return,
            };
            if !width.is_finite() || width <= 0.0 {
                return;
            }
            if cell.props.width_pct.is_some()
                && cell.props.width.is_some_and(|absolute| !absolute.is_finite() || (absolute - width).abs() > WIDTH_EPSILON)
            {
                return;
            }
            g = g.saturating_add(cell.span());
            x += width;
            let Some(edge) = edges.get_mut(g) else { return };
            if !x.is_finite() || edge.is_some_and(|previous: f32| (previous - x).abs() > WIDTH_EPSILON) {
                return;
            }
            if edge.is_none() {
                *edge = Some(x);
            }
        }
        if g != grid.len() {
            return;
        }
    }
    let widths: Option<Vec<f32>> = edges.windows(2).map(|pair| Some(pair[1]? - pair[0]?)).collect();
    if let Some(widths) = widths.filter(|widths| widths.iter().all(|w| *w > 0.0)) {
        grid.copy_from_slice(&widths);
    }
}

// Word retains a complete percentage row rounded down by one OOXML fiftieth-percent unit.
// Normalize that remainder before solving shared boundaries; real conflicts still reject the row.
fn rounded_pct_total(row: &Row, columns: usize) -> Option<f32> {
    const PERCENT_TOTAL: f64 = 100.0;
    const OOXML_PCT_UNIT: f64 = 1.0 / 50.0;
    if row.cells.iter().fold(0usize, |n, c| n.saturating_add(c.span())) != columns {
        return Some(PERCENT_TOTAL as f32);
    }
    let total = row.cells.iter().try_fold((0.0, 0.0), |(sum, error), cell| {
        let pct = cell.props.width_pct.filter(|p| p.is_finite() && *p > 0.0)?;
        // Only the representation error of the supplied f32 values may cross the unit bound.
        let step = if pct.next_up().is_finite() { f64::from(pct.next_up()) - f64::from(pct) } else { f64::from(pct) - f64::from(pct.next_down()) };
        Some((sum + f64::from(pct), error + step / 2.0))
    });
    match total {
        Some((sum, error)) if PERCENT_TOTAL - sum > error && PERCENT_TOTAL - sum <= OOXML_PCT_UNIT + error => Some(sum as f32),
        Some((sum, error)) if (PERCENT_TOTAL - sum).abs() > error => None,
        _ => Some(PERCENT_TOTAL as f32),
    }
}

/// An autofit table whose width matches its complete point-width rows but not its grid takes the
/// rows. Because `preferred_grid` fills in equal shares of `avail` when `tblGrid` is missing or
/// has the wrong column count, this also covers tables with no usable grid whose width differs
/// from `avail`: they take their column widths from the cells instead of equal shares.
fn stale_grid_widths(t: &Table, grid: &[f32]) -> Option<Vec<f32>> {
    const WIDTH_EPSILON: f32 = 0.5;
    const EDGE_EPSILON: f32 = 0.01;
    let width = t.props.width.filter(|w| w.is_finite() && (w - grid.iter().sum::<f32>()).abs() > WIDTH_EPSILON)?;
    if t.props.fixed || t.props.width_pct.is_some() || t.rows.is_empty() {
        return None;
    }
    let mut edges = vec![None; grid.len() + 1];
    edges[0] = Some(0.0);
    for row in &t.rows {
        if row.first_grid() != 0 || row.grid_after() != 0 {
            return None;
        }
        let (mut g, mut x) = (0usize, 0.0f32);
        for cell in &row.cells {
            x += cell.props.width.filter(|w| w.is_finite() && *w > 0.0 && cell.props.width_pct.is_none())?;
            g = g.saturating_add(cell.span());
            let edge = edges.get_mut(g)?;
            if edge.is_some_and(|previous: f32| (previous - x).abs() > EDGE_EPSILON) {
                return None;
            }
            edge.get_or_insert(x);
        }
        if g != grid.len() {
            return None;
        }
    }
    if (edges[grid.len()]? - width).abs() > WIDTH_EPSILON {
        return None;
    }
    let widths: Option<Vec<f32>> = edges.windows(2).map(|pair| Some(pair[1]? - pair[0]?)).collect();
    widths.filter(|widths| widths.iter().all(|w| *w > 0.0))
}

/// Word sizes each column by the percentage its cells ask for, whichever rows ask: cells without a
/// preferred width take no part, so a header row of percentages sizes the automatic rows below it.
/// The percentages are shares of the table's width, scaled up when they come short of 100%; past
/// 100% the columns take their shares left to right until the width runs out
/// (`overfull_shares`). A table without a
/// width of its own takes `avail` when autofit and its grid's width when fixed. Where rows ask
/// different percentages of a column it takes the largest. A merged cell's percentage is shared
/// by the columns under it that ask none of their own, in their grid proportions (Word shares it
/// by their content), and makes no column narrower than it asks. Measured in Word. Columns no cell
/// sizes and absolute widths keep the grid.
fn apply_pct_widths(t: &Table, grid: &mut [f32], avail: f32) {
    let mut pcts: Vec<Option<f32>> = vec![None; grid.len()];
    let mut merged: Vec<(usize, usize, f32)> = Vec::new();
    for row in &t.rows {
        let mut g = row.first_grid();
        for cell in &row.cells {
            if cell.props.width.is_some() {
                return;
            }
            if let Some(p) = cell.props.width_pct {
                if !p.is_finite() || p <= 0.0 {
                    return;
                }
                if cell.span() == 1 {
                    let Some(slot) = pcts.get_mut(g) else { return };
                    *slot = Some(slot.map_or(p, |q| q.max(p)));
                } else {
                    merged.push((g, cell.span(), p));
                }
            }
            g = g.saturating_add(cell.span());
        }
    }
    for (g, span, p) in merged {
        let Some(cols) = pcts.get_mut(g..g.saturating_add(span)) else { return };
        let Some(weights) = grid.get(g..g.saturating_add(span)) else { return };
        let own: f32 = cols.iter().flatten().sum();
        let free: f32 = cols.iter().zip(weights).filter(|(c, _)| c.is_none()).map(|(_, w)| *w).sum();
        let rest = (p - own).max(0.0);
        if free > 0.0 {
            for (c, w) in cols.iter_mut().zip(weights) {
                if c.is_none() {
                    *c = Some(rest * w / free);
                }
            }
        } else if own > 0.0 && rest > 0.0 {
            // Every column asks its own, short of the merged cell's: they grow to it together.
            cols.iter_mut().flatten().for_each(|c| *c *= p / own);
        }
    }
    let Some(pcts) = pcts.into_iter().collect::<Option<Vec<f32>>>() else { return };
    if pcts.iter().any(|p| *p <= 0.0) {
        return;
    }
    let sum: f32 = pcts.iter().sum();
    let own_width = t.props.width_pct.is_some_and(|p| p > 0.0) || t.props.width.is_some_and(|w| w > 0.0);
    // A table with its own width is scaled to it afterwards; any positive total will do. A fixed
    // table without one keeps its grid's width.
    let total = if own_width || t.props.fixed { grid.iter().sum() } else { avail };
    if !sum.is_finite() || sum <= 0.0 || !total.is_finite() || total <= 0.0 {
        return;
    }
    if sum <= 100.0 {
        let shares: Vec<f32> = pcts.iter().map(|p| total * (p / sum)).collect();
        // A grid Word wrote from these same percentages is within its rounding of them (whole
        // twips, and percentages in fiftieths): it is kept exactly. Rebuilt, a column could come
        // out a few hundredths of a point narrower and wrap its text differently (#6575).
        let rounding = 0.05 + total * 0.0002;
        if grid.iter().zip(&shares).all(|(g, s)| (g - s).abs() <= rounding) {
            return;
        }
        grid.copy_from_slice(&shares);
        return;
    }
    // A grid too narrow for the floor in every column shares its width out instead, so the table
    // keeps it.
    let floor = if t.props.fixed { FIXED_PCT_MIN_COLUMN.min(total / pcts.len() as f32) } else { 0.0 };
    grid.copy_from_slice(&overfull_shares(&pcts, total, floor));
}

/// Over 100%, as Word lays it out: the columns take their shares left to right until the table's
/// width runs out; the column it runs out in takes what is left, and those after it nothing. In an
/// autofit table autofit then widens them to their longest words at the others' expense. In a
/// fixed table they keep `floor` each, their text clipped, and the shares are of what is left
/// once those are set aside.
fn overfull_shares(pcts: &[f32], total: f32, floor: f32) -> Vec<f32> {
    let mut starved = 0;
    loop {
        let room = (total - floor * starved as f32).max(0.0);
        let mut used = 0.0;
        let mut short = 0;
        let widths: Vec<f32> = pcts
            .iter()
            .map(|p| {
                let w = (room * p / 100.0).min(room - used);
                if w < floor || w <= 0.0 {
                    short += 1;
                    return floor;
                }
                used += w;
                w
            })
            .collect();
        // More columns starved than were set aside for: set aside for them and share again.
        if short <= starved || starved >= pcts.len() {
            return widths;
        }
        starved = short;
    }
}

/// The narrowest a fixed table's columns get when the percentages before them fill the table
/// (measured in Word: 2 pt, with or without a table width).
const FIXED_PCT_MIN_COLUMN: f32 = 2.0;

/// Word's autofit for a table whose widths may follow its content (`tblLayout` not fixed).
/// - With no preferred width anywhere (the table's and every cell's automatic) the columns come
///   from their content alone: each its widest line if they all fit in `avail`, else shared out
///   between narrowest and widest in proportion to how much each can give.
/// - Otherwise the grid stands, but no column is narrower than its longest word: the columns with
///   room to spare give up the difference.
fn autofit(grid: &mut [f32], content: &[(f32, f32)], t: &Table, avail: f32) {
    if grid.len() != content.len() || !avail.is_finite() {
        return;
    }
    if is_automatic(t) {
        let (lo, hi) = content.iter().fold((0.0f32, 0.0f32), |(l, h), c| (l + c.0, h + c.1.max(c.0)));
        let k = if hi <= avail {
            1.0
        } else if lo >= avail || hi - lo < 0.01 {
            0.0
        } else {
            (avail - lo) / (hi - lo)
        };
        for (w, c) in grid.iter_mut().zip(content) {
            *w = (c.0 + (c.1.max(c.0) - c.0) * k).max(4.0);
        }
        return;
    }
    let short: f32 = grid.iter().zip(content).map(|(w, c)| (c.0 - *w).max(0.0)).sum();
    if short < 0.01 {
        return;
    }
    // Donors give equal widths until they reach their own content minimum.
    let mut rooms: Vec<_> = grid.iter().zip(content).map(|(w, c)| *w - c.0).filter(|room| *room > 0.0).collect();
    rooms.sort_by(f32::total_cmp);
    let mut remaining = short;
    let mut share = 0.0;
    for (i, room) in rooms.iter().enumerate() {
        share = remaining / (rooms.len() - i) as f32;
        if share <= *room {
            break;
        }
        remaining -= room;
    }
    for (w, c) in grid.iter_mut().zip(content) {
        *w = if *w < c.0 { c.0 } else { *w - (*w - c.0).min(share) };
    }
}

#[cfg(test)]
mod merged_min_height_tests {
    use super::*;

    // The vertical merge used by turned-text layout in #6529, with three rows
    // in the right-hand column and a fourth row outside the merge.
    fn three_row_merge() -> Table {
        let mut table = Table::new(4, 2, 100.0);
        for (row, (merge, height)) in
            table.rows.iter_mut().zip([(VMerge::Restart, 24.0), (VMerge::Continue, 32.0), (VMerge::Continue, 40.0), (VMerge::None, 64.0)])
        {
            row.cells[1].props.vmerge = merge;
            row.props.height_rule = HeightRule::AtLeast;
            row.props.height = Some(height);
        }
        table
    }

    #[test]
    fn merged_min_height_sums_all_three_rows() {
        assert_eq!(merged_min_height(&three_row_merge(), 0, 1), Some(96.0));
    }

    #[test]
    fn merged_min_height_requires_a_restart_followed_by_a_continuation() {
        let mut table = three_row_merge();
        assert_eq!(merged_min_height(&table, 1, 1), None, "a continuation is not a restart");
        table.rows[1].cells[1].props.vmerge = VMerge::None;
        assert_eq!(merged_min_height(&table, 0, 1), None, "a continuation below a gap does not count");
    }

    #[test]
    fn merged_min_height_requires_valid_at_least_heights_throughout() {
        let mut table = three_row_merge();
        for i in 0..3 {
            let original = table.rows[i].props.clone();
            for (rule, height) in [
                (HeightRule::Auto, Some(32.0)),
                (HeightRule::Exact, Some(32.0)),
                (HeightRule::AtLeast, None),
                (HeightRule::AtLeast, Some(0.0)),
                (HeightRule::AtLeast, Some(-1.0)),
                (HeightRule::AtLeast, Some(f32::INFINITY)),
                (HeightRule::AtLeast, Some(f32::NAN)),
            ] {
                table.rows[i].props.height_rule = rule;
                table.rows[i].props.height = height;
                assert_eq!(merged_min_height(&table, 0, 1), None, "row {i}: {rule:?}, {height:?}");
            }
            table.rows[i].props = original;
        }
    }
}

#[cfg(test)]
mod width_tests {
    use super::*;

    #[test]
    fn autofit_shares_donor_loss() {
        crate::test_fonts();
        let table = Table::new(1, 4, 260.0);
        let mut grid = [30.0, 120.0, 20.0, 90.0];
        let content = [(28.0, 28.0), (40.0, 120.0), (40.0, 40.0), (30.0, 90.0)];
        autofit(&mut grid, &content, &table, 260.0);
        assert_eq!(grid, [28.0, 111.0, 40.0, 81.0]);
    }

    /// #5074 review (and #6575): a grid Word wrote from the cells' percentages is kept exactly,
    /// while one that is off by more than Word's rounding is rebuilt from them.
    #[test]
    fn a_grid_matching_its_percentages_is_kept() {
        let mut t = Table::new(1, 3, 300.0);
        t.props.width = Some(300.0);
        for (cell, p) in t.rows[0].cells.iter_mut().zip([33.32, 33.34, 33.34]) {
            cell.props.width = None;
            cell.props.width_pct = Some(p);
        }
        let mut grid = [99.95, 100.05, 100.0];
        apply_pct_widths(&t, &mut grid, 468.0);
        assert_eq!(grid, [99.95, 100.05, 100.0], "kept");
        let mut stale = [90.0, 110.0, 100.0];
        apply_pct_widths(&t, &mut stale, 468.0);
        assert!(stale.iter().zip([99.96, 100.02, 100.02]).all(|(g, w)| (g - w).abs() < 0.01), "rebuilt: {stale:?}");
    }

    #[test]
    fn autofit_exhausts_donors() {
        crate::test_fonts();
        let table = Table::new(1, 2, 50.0);
        let mut grid = [30.0, 20.0];
        autofit(&mut grid, &[(25.0, 25.0), (40.0, 40.0)], &table, 50.0);
        assert_eq!(grid, [25.0, 40.0]);
    }

    #[test]
    fn rows_outrank_grid_total() {
        let mut table = Table::new(3, 4, 400.0);
        let rows = [vec![(4, 400.0)], vec![(2, 150.0), (1, 200.0), (1, 50.0)], vec![(1, 60.0), (1, 90.0), (2, 250.0)]];
        for (row, widths) in table.rows.iter_mut().zip(rows) {
            row.cells.truncate(widths.len());
            for (cell, (span, width)) in row.cells.iter_mut().zip(widths) {
                cell.props.span = span;
                cell.props.width = Some(width);
            }
        }
        table.grid = vec![100.0, 200.0, 250.0, 100.0];
        table.props.width = Some(400.0);
        let mut grid = table.grid.clone();

        apply_cell_widths(&table, &mut grid);
        assert_eq!(grid, [60.0, 90.0, 200.0, 50.0]);

        table.props.fixed = true;
        grid.copy_from_slice(&table.grid);
        apply_cell_widths(&table, &mut grid);
        assert_eq!(grid, [100.0, 200.0, 250.0, 100.0], "a fixed table keeps its grid");
    }

    // #9142: at exactly half a point the grid is not stale, but a complete
    // row is also close enough to replace a grid that is farther out.
    // This tests only the stale-grid branch; consistent cell boundaries are
    // handled by `apply_cell_widths`.
    #[test]
    fn stale_grid_and_row_totals_have_opposite_half_point_boundaries() {
        let mut table = Table::new(1, 2, 200.0);
        table.props.width = Some(200.0);
        for sign in [-1.0, 1.0] {
            for (grid_delta, row_delta, use_row) in [(0.5, 0.0, false), (0.75, 0.5, true), (0.75, 0.75, false)] {
                let grid = [100.0, 100.0 + sign * grid_delta];
                let widths = [80.0, 120.0 + sign * row_delta];
                for (cell, width) in table.rows[0].cells.iter_mut().zip(widths) {
                    cell.props.width = Some(width);
                }
                assert_eq!(stale_grid_widths(&table, &grid).as_deref(), use_row.then_some(widths.as_slice()), "grid {grid:?}, row {widths:?}");
            }
        }
    }

    #[test]
    fn grid_before_row_keeps_grid() {
        let mut table = Table::new(2, 3, 300.0);
        let cell_widths = [80.0, 100.0, 120.0];
        for row in &mut table.rows {
            for (cell, width) in row.cells.iter_mut().zip(cell_widths) {
                cell.props.width = Some(width);
            }
        }
        table.grid = vec![150.0, 150.0, 150.0];
        table.props.width = Some(300.0);
        assert_eq!(stale_grid_widths(&table, &table.grid).as_deref(), Some(cell_widths.as_slice()));

        // Skip the first grid column but keep all three cells. Counted from column 0, as
        // `stale_grid_widths` counts, this row's edges match row one and fill the grid, so only
        // the gridBefore refusal keeps the grid.
        let mut overfilled = table.clone();
        overfilled.rows[1].props.grid_before = 1;
        assert_eq!(stale_grid_widths(&overfilled, &overfilled.grid), None, "overfilled gridBefore row");

        // Omit the first grid column. The cells still end at the same two edges as row one.
        let row = &mut table.rows[1];
        row.cells.remove(0);
        row.props.grid_before = 1;
        row.props.w_before = Some(cell_widths[0]);
        assert_eq!(stale_grid_widths(&table, &table.grid), None);
    }

    #[test]
    fn grid_after_row_keeps_grid() {
        let mut table = Table::new(2, 3, 300.0);
        for row in &mut table.rows {
            for cell in &mut row.cells {
                cell.props.width = Some(100.0);
            }
        }
        table.rows[1].props.grid_after = 1;
        table.grid = vec![150.0, 150.0, 150.0];
        table.props.width = Some(300.0);
        let mut grid = table.grid.clone();

        apply_cell_widths(&table, &mut grid);
        assert_eq!(grid, [150.0, 150.0, 150.0]);
    }

    #[test]
    fn disagreeing_row_edges_keep_grid() {
        let mut table = Table::new(2, 3, 300.0);
        for (cell, width) in table.rows[0].cells.iter_mut().zip([100.0, 100.0, 100.0]) {
            cell.props.width = Some(width);
        }
        for (cell, width) in table.rows[1].cells.iter_mut().zip([120.0, 80.0, 100.0]) {
            cell.props.width = Some(width);
        }
        table.grid = vec![150.0, 150.0, 150.0];
        table.props.width = Some(300.0);
        let mut grid = table.grid.clone();

        apply_cell_widths(&table, &mut grid);
        assert_eq!(grid, [150.0, 150.0, 150.0]);
    }

    #[test]
    fn autofit_keeps_fitting_widths() {
        crate::test_fonts();
        let table = Table::new(1, 3, 120.0);
        let mut grid = [30.0, 40.0, 50.0];
        autofit(&mut grid, &[(10.0, 10.0), (20.0, 20.0), (30.0, 30.0)], &table, 120.0);
        assert_eq!(grid, [30.0, 40.0, 50.0]);
    }
}

#[cfg(test)]
mod cell_width_tests {
    use super::*;

    fn merged_width_table() -> Table {
        let mut table = Table::new(3, 4, 400.0);
        let rows = [vec![(4, 400.0)], vec![(2, 150.0), (1, 200.0), (1, 50.0)], vec![(1, 60.0), (1, 90.0), (2, 250.0)]];
        for (row, widths) in table.rows.iter_mut().zip(rows) {
            row.cells.truncate(widths.len());
            for (cell, (span, width)) in row.cells.iter_mut().zip(widths) {
                cell.props.span = span;
                cell.props.width = Some(width);
            }
        }
        table
    }

    #[test]
    fn merged_rows_replace_stale_grid() {
        let table = merged_width_table();
        let mut grid = table.grid.clone();
        apply_cell_widths(&table, &mut grid);
        assert_eq!(grid, [60.0, 90.0, 200.0, 50.0]);
    }

    #[test]
    fn percent_rows_replace_grid() {
        let mut table = merged_width_table();
        for cell in table.rows.iter_mut().flat_map(|row| &mut row.cells) {
            cell.props.width_pct = cell.props.width.map(|width| width / 4.0);
            cell.props.width = None;
        }
        let mut grid = table.grid.clone();
        apply_cell_widths(&table, &mut grid);
        assert_eq!(grid, [60.0, 90.0, 200.0, 50.0]);

        table.rows[1].cells[0].props.width_pct = None;
        table.rows[1].cells[0].props.width = Some(150.0);
        grid.copy_from_slice(&table.grid);
        apply_cell_widths(&table, &mut grid);
        assert_eq!(grid, [60.0, 90.0, 200.0, 50.0]);
    }

    fn rounded_width_table() -> Table {
        let mut table = Table::new(3, 6, 468.0);
        table.grid = vec![25.0, 25.0, 30.0, 300.0, 44.0, 44.0];
        for row in &mut table.rows {
            for (cell, pct) in row.cells.iter_mut().zip([18.58, 7.28, 16.04, 18.36, 17.38, 22.34]) {
                cell.props.width = None;
                cell.props.width_pct = Some(pct);
            }
        }
        table
    }

    #[test]
    fn rounded_percent_rows_fit() {
        for total in [468.0, 422.05, 1584.0] {
            let table = rounded_width_table();
            let mut grid: Vec<_> = table.grid.iter().map(|width| width * total / 468.0).collect();
            apply_cell_widths(&table, &mut grid);
            for (width, pct) in grid.iter().zip([18.58, 7.28, 16.04, 18.36, 17.38, 22.34]) {
                assert!((width - total * pct / 99.98).abs() < 0.01, "{grid:?}");
            }
            assert!((grid.iter().sum::<f32>() - total).abs() < 0.01);
        }
    }

    #[test]
    fn rounded_spans_share_edges() {
        let mut table = rounded_width_table();
        table.rows[0].cells.remove(1);
        table.rows[0].cells[0].props.span = 2;
        table.rows[0].cells[0].props.width_pct = Some(25.86);
        let mut grid = table.grid.clone();
        apply_cell_widths(&table, &mut grid);
        assert!((grid[0] - 468.0 * 18.58 / 99.98).abs() < 0.01);
        assert!((grid[1] - 468.0 * 7.28 / 99.98).abs() < 0.01);
    }

    #[test]
    fn rounding_has_one_unit_limit() {
        for (first, expected) in [
            (18.58, Some(99.98)),
            (18.5801, Some(99.9801)),
            (18.599998, Some(100.0)),
            (18.57999, None),
            (18.5799, None),
            (18.56, None),
            (18.62, None),
        ] {
            let mut table = rounded_width_table();
            table.rows[0].cells[0].props.width_pct = Some(first);
            let total = rounded_pct_total(&table.rows[0], 6);
            assert_eq!(total.is_some(), expected.is_some(), "first {first}: {total:?}");
            if let (Some(actual), Some(expected)) = (total, expected) {
                assert!((actual - expected).abs() < 0.00002, "first {first}: {actual} != {expected}");
            }
        }
    }

    #[test]
    fn mixed_preferences_must_agree() {
        for offset in [0.0, 2.0, f32::NAN] {
            let mut table = rounded_width_table();
            table.rows[0].cells[0].props.width = Some(468.0 * 18.58 / 99.98 + offset);
            let mut grid = table.grid.clone();
            apply_cell_widths(&table, &mut grid);
            if offset == 0.0 {
                assert!((grid[0] - 468.0 * 18.58 / 99.98).abs() < 0.01);
            } else {
                assert_eq!(grid, table.grid, "conflicting or invalid absolute width keeps the grid");
            }
        }
    }

    #[test]
    fn overfull_percent_rows_keep_grid() {
        for total in [1.0, 100.0, 468.0, 1000.0] {
            let mut table = Table::new(2, 2, total);
            for cell in table.rows.iter_mut().flat_map(|row| &mut row.cells) {
                cell.props.width = None;
                cell.props.width_pct = Some(50.001);
            }
            let mut grid = table.grid.clone();
            apply_cell_widths(&table, &mut grid);
            assert_eq!(grid, table.grid, "width {total}");
        }
    }

    #[test]
    fn percent_roundoff_keeps_widths() {
        let mut table = Table::new(2, 3, 468.0);
        let percentages = [33.34, 33.32, 33.34];
        for row in &mut table.rows {
            for (cell, pct) in row.cells.iter_mut().zip(percentages) {
                cell.props.width = None;
                cell.props.width_pct = Some(pct);
            }
        }
        let mut grid = table.grid.clone();
        apply_cell_widths(&table, &mut grid);
        for (width, pct) in grid.iter().zip(percentages) {
            assert!((width - 468.0 * pct / 100.0).abs() < 0.0001, "{grid:?}");
        }
        assert_ne!(grid, table.grid);
    }

    #[test]
    fn rounding_keeps_conflict_guard() {
        for case in 0..8 {
            let mut table = rounded_width_table();
            match case {
                0 => table.rows[1].cells[0].props.width_pct = Some(18.56),
                1 => table.rows[1].cells[0].props.width_pct = Some(18.60),
                2 => table.rows[1].cells[0].props.width_pct = Some(f32::NAN),
                3 => table.rows[1].cells[0].props.width_pct = None,
                4 => table.rows[1].cells[0].props.width_pct = Some(0.0),
                5 => table.rows[1].cells[0].props.span = 2,
                6 => {
                    table.rows[1].cells[0].props.width_pct = Some(19.58);
                    table.rows[1].cells[3].props.width_pct = Some(17.36);
                }
                _ => table.rows.iter_mut().for_each(|row| row.cells[0].props.width_pct = Some(18.5799)),
            }
            let mut grid = table.grid.clone();
            apply_cell_widths(&table, &mut grid);
            assert_eq!(grid, table.grid, "case {case}");
        }
    }

    #[test]
    fn uncertain_widths_keep_grid() {
        for case in 0..7 {
            let mut table = merged_width_table();
            match case {
                0 => {
                    table.rows[2].cells[1].props.width = Some(95.0);
                    table.rows[2].cells[2].props.width = Some(245.0);
                }
                1 => table.rows[2].cells[1].props.width = None,
                2 => table.rows[2].cells[1].props.width_pct = Some(20.0),
                3 => table.rows.truncate(2),
                4 => table.rows[2].cells[1].props.span = 2,
                5 => table.rows[2].cells[1].props.width = Some(0.0),
                _ => table.rows[2].cells[1].props.width = Some(f32::NAN),
            }
            let mut grid = table.grid.clone();
            apply_cell_widths(&table, &mut grid);
            assert_eq!(grid, table.grid, "case {case}");
        }
    }
}
