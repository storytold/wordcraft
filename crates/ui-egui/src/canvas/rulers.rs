//! The rulers around the caret's page: the framework's `PageRulers` shows them, and this file feeds them the caret
//! paragraph, the page's margins, the caret table's borders and the section's column gaps, and turns what they report
//! into commands. Margins, indents and column gaps run on every step of a drag, joined into one undo step; tab stops
//! and table borders run once, on the commit. A cancelled drag takes back what it ran.

use craft::behavior::{CancelReason, EditEvent, EditEvents, GestureId, GesturePhase};
use craft::pages::Margins;
use craft::pages::ui::{PageEdges, PageRulers};
use craft::text::ui::DocUnit;
use craft::text::ui::ruler::{RulerValues, TabAlign as RulerAlign, TabLeader as RulerLeader, TabStop as RulerStop};
use craft::ui::contract::Bind;
use craft::ui::runtime::env::UnitKind;
use serde_json::{Map, Value};
use wordcraft_doc::props::{TAB_POS_EPS, TabAlign, TabLeader, TabStop};
use wordcraft_engine::cmd::table_resize::Edge;

use super::{DocLayout, Placed, Ui, WordApp, json};
use crate::table_resize::ruler_params;

/// The id a column gap drag runs under: the gap drag reports a phase and no gesture id, and one pointer drives one
/// drag at a time, so a single id keeps its steps in one undo step.
const GAP_GESTURE: GestureId = GestureId::new(u64::MAX);

/// The narrowest text column an indent drag leaves, points.
const MIN_INDENT_ROOM: f32 = 18.0;

/// Shows the rulers of the caret's page and applies what they report. The rulers follow the caret to another page;
/// a new paragraph is a new ruler, so an open gesture ends with the paragraph it began on.
pub(crate) fn page_rulers(app: &mut WordApp, ui: &mut Ui, out: &craft::pages::ui::PageViewOutput, layout: &DocLayout) {
    let Some(canvas_rect) = app.canvas.canvas_rect() else { return };
    let pi = app.session.page_hint.min(layout.pages.len().saturating_sub(1));
    let (Some(page), Some(placed)) = (layout.pages.get(pi), out.pages.iter().find(|p| p.page == pi)) else { return };
    let sect = app.session.doc.sections().get(page.section).map(|(_, s)| (*s).clone()).unwrap_or_default();
    let focus = app.session.sel.focus.clone();
    // As the page draws it: a list level's indents are in the layout's formatting, not in the styles' (#8135).
    let rp = layout
        .para_props_at(&focus, pi)
        .cloned()
        .or_else(|| app.session.doc.para_at(&focus).map(|para| app.session.doc.styles.resolve_para(&para.props)));
    let padding = rp.as_ref().map_or((0.0, 0.0), |rp| side_padding(&app.session.doc, rp));
    let rtl = rp.as_ref().is_some_and(|rp| rp.bidi);
    let cg = super::column_ruler::column_gaps(app, layout, pi);
    // The caret paragraph's column: in a table the cell's text, in a section of several columns the caret's column, else
    // the body.
    let (col_x, w) = text_column(app, layout, pi, cg.as_ref()).unwrap_or((page.body.x, page.body.w));
    let col_end = col_x + w;
    // The frame the ruler counts in: the caret's column, or through a column gap drag the one it began in.
    let shown = shown_frame(app, (col_x, col_end));
    let to_start = |x: f32| if rtl { shown.1 - x } else { x - shown.0 };
    let to_page = |d: f32| if rtl { shown.1 - d } else { shown.0 + d };

    let mut values = RulerValues::default();
    let mut doc_tabs: Vec<TabStop> = Vec::new();
    if let Some(rp) = &rp {
        values.stops = rp.tabs.iter().filter_map(|t| Some(RulerStop::new(t.pos, ruler_align(t.align)?, ruler_leader(t.leader)))).collect();
        values.stops.sort_by(|a, b| a.position.total_cmp(&b.position));
        values.left_indent = rp.indent_left;
        values.first_line_indent = rp.indent_first;
        values.right_indent = rp.indent_right;
        doc_tabs = rp.tabs.iter().filter(|t| t.align != TabAlign::Clear).copied().collect();
    }

    // The indent markers and tab stops stand where the caret's column puts them, counted in the shown frame.
    let shown_values = reframe(&values, (col_x, col_end), shown, rtl);
    let gaps = ruler_gaps(cg.as_ref(), shown, rtl);

    let row = crate::table_resize::ruler_row(app, layout, pi);
    // Both the ruler markers and Alt widths use the preview of the caret row's actual grid lines.
    let mods = crate::table_resize::mods_now(ui.ctx());
    let borders: Vec<f32> = row.as_ref().map(|r| r.positions(app, pi, mods).into_iter().map(to_start).collect()).unwrap_or_default();
    let bottoms = row_bottoms(app, layout, pi);
    let rows: Vec<f32> = bottoms.iter().map(|(_, b)| b.bottom()).collect();
    // A section whose columns `column_drag` refuses shows its gaps without grips.
    let gaps_draggable = cg.as_ref().is_none_or(|cg| super::column_ruler::draggable(&cg.sect));

    let edges = page_edges(&sect);
    let mirrored = app.session.doc.settings.mirror_margins && page.number.is_multiple_of(2);
    let unit = DocUnit::new(unit_kind(app.session.units()), 96.0);
    let kind = ruler_align(app.canvas.tab_kind).unwrap_or_default();

    let output = PageRulers::new(tl!("Rulers"), placed, Bind::given(edges), Bind::given(shown_values))
        .id_salt(("page_rulers", format!("{:?}{:?}", focus.story, focus.path)))
        .column(shown)
        .unit(unit)
        .kind(Some(kind))
        .right_to_left(Some(rtl))
        .columns(&borders)
        .gaps(&gaps)
        .gaps_draggable(gaps_draggable)
        .rows(&rows)
        .gutter(f64::from(sect.gutter))
        .mirrored_even(mirrored)
        .show_at(ui, canvas_rect);

    if crate::table_resize::measuring(app, ui.ctx(), pi) {
        let bar = output.ruler.edit.response.rect;
        let painter = ui.painter_at(bar);
        let t = ui.visuals();
        for (mid, w) in crate::table_resize::widths(app, ui.ctx(), layout, pi) {
            let at = egui::pos2(placed.rect.min.x + mid * placed.scale as f32, bar.center().y);
            let text = painter.layout_no_wrap(app.session.format_length(w), egui::FontId::proportional(9.5), t.text_color());
            painter.rect_filled(egui::Rect::from_center_size(at, text.size() + egui::vec2(4.0, 0.0)), 1.0, t.window_fill());
            painter.galley(at - text.size() / 2.0, text, t.text_color());
        }
    }

    if let Some(k) = output.ruler.kind {
        app.canvas.tab_kind = doc_align(k);
    }
    if output.ruler.open_tabs_dialog {
        let _ = app.run("para.tabs", json!({}));
    }
    drive(app, &output.ruler.edit.events, |app, id, v, last| {
        let v = &reframe(v, shown, (col_x, col_end), rtl);
        if let Some(p) = indent_params(&values, v, col_x, w, padding) {
            live(app, id, |a| {
                let _ = a.run("para.indents", p);
            });
        }
        if last && let Some(p) = tab_commands(&doc_tabs, &doc_stops(&v.stops)) {
            let _ = app.run("para.tabs", p);
        }
    });
    drive(app, &output.margins.edit.events, |app, id, v, _| {
        if let Some(p) = margin_params(&edges, v) {
            live(app, id, |a| {
                let _ = a.run_keep_view("layout.margins", p);
            });
        }
    });

    if let Some(g) = output.ruler.gap
        && let Some(cg) = &cg
    {
        gap_step(app, cg, GapStep { phase: g.phase, index: g.index, grip: g.edge.into(), position: g.position }, (col_x, col_end), rtl);
    }

    if let Some(d) = output.ruler.column
        && let Some(row) = &row
        && let Some(&(line, x)) = row.borders.get(d.border.index)
    {
        let at = Some((x, row.y));
        let to = (to_page(d.border.position), row.y);
        table_drag(app, layout, pi, BorderDrag { phase: d.phase, edge: Edge::Column(line), at, to, mods: d.mods });
    }
    if let Some(d) = output.row {
        let at = bottoms.get(d.index).map(|(_, b)| (b.x + b.w / 2.0, b.bottom()));
        let edge = bottoms.get(d.index).map(|(r, _)| Edge::Row(*r));
        if let (Some(edge), Some(at)) = (edge, at) {
            table_drag(app, layout, pi, BorderDrag { phase: d.phase, edge, at: Some(at), to: (at.0, d.position), mods: d.mods });
        }
    }
}

/// The (start, end) page x the ruler counts from: through a column gap drag the frame it began in, as the ruler counts
/// the drag's steps there and keeps the dragged edge within the gaps it is given, else the caret's `column`. A frame
/// saved in another paragraph is a drag whose ruler went away: it is dropped, so that it doesn't count again when the
/// caret comes back.
fn shown_frame(app: &mut WordApp, column: (f32, f32)) -> (f32, f32) {
    let focus = &app.session.sel.focus;
    match &app.canvas.gap_frame {
        Some((frame, story, path)) if *story == focus.story && *path == focus.path => *frame,
        _ => {
            app.canvas.gap_frame = None;
            column
        }
    }
}

/// The section's column gaps as the ruler takes them: (start, end) points from the start of `frame`.
fn ruler_gaps(cg: Option<&super::column_ruler::ColumnGaps>, frame: (f32, f32), rtl: bool) -> Vec<(f32, f32)> {
    let (x, end) = frame;
    cg.map(|cg| cg.gaps.iter().map(|&(l, r)| if rtl { (end - r, end - l) } else { (l - x, r - x) }).collect()).unwrap_or_default()
}

/// The indents and tab stops `values` counts from the column `from`, counted from the column `to` instead, both as
/// (start, end) page x: the same places on the page.
fn reframe(values: &RulerValues, from: (f32, f32), to: (f32, f32), rtl: bool) -> RulerValues {
    let (start, end) = if rtl { (to.1 - from.1, from.0 - to.0) } else { (from.0 - to.0, to.1 - from.1) };
    let mut v = values.clone();
    v.left_indent += start;
    v.right_indent += end;
    for stop in &mut v.stops {
        stop.position += start;
    }
    v
}

/// One step of a column gap drag as the ruler reports it: the gap, the edge, and the position the pointer gives the
/// edge, points from the ruler's column start.
struct GapStep {
    phase: GesturePhase,
    index: usize,
    grip: super::column_ruler::GapGrip,
    position: f32,
}

/// One step of a column gap drag shown in the ruler's `frame` (its column's start and end, page x). The ruler counts
/// every step from where the edge stood at the press, in that press's frame, and a step can move the caret's column (the
/// second column moves as the space before it widens), so the whole drag converts its positions with the frame it began
/// in.
fn gap_step(app: &mut WordApp, cg: &super::column_ruler::ColumnGaps, g: GapStep, frame: (f32, f32), rtl: bool) {
    match g.phase {
        GesturePhase::Begin => {
            settle(app, false);
            let focus = &app.session.sel.focus;
            app.canvas.gap_frame = Some((frame, focus.story, focus.path.clone()));
        }
        GesturePhase::Cancel => {
            settle(app, true);
            app.canvas.gap_frame = None;
        }
        phase => {
            let (col_x, col_end) = shown_frame(app, frame);
            let page_x = if rtl { col_end - g.position } else { col_x + g.position };
            let from_text_start = page_x - cg.origin;
            let at = if cg.sect.rtl { cg.sect.text_width() - from_text_start } else { from_text_start };
            if let Some(p) = super::column_ruler::column_drag(&cg.sect, g.index, g.grip, at) {
                live(app, Some(GAP_GESTURE), |a| {
                    let _ = a.run_keep_view("layout.columns", p);
                });
            }
            if phase == GesturePhase::Commit {
                settle(app, false);
                app.canvas.gap_frame = None;
            }
        }
    }
}

/// One step of a table border drag as the ruler reports it: the border's edge, where it was grabbed (`None` when the
/// border is no longer in the table) and where the pointer puts it.
struct BorderDrag {
    phase: GesturePhase,
    edge: Edge,
    at: Option<(f32, f32)>,
    to: (f32, f32),
    mods: craft::keymap::Mods,
}

/// One table border drag: the preview follows each step, and the commit runs `table.resizeDrag` once. A press and
/// release without a move changes nothing, and a cancel drops the preview.
fn table_drag(app: &mut WordApp, layout: &DocLayout, page: usize, drag: BorderDrag) {
    let BorderDrag { phase, edge, at, to, mods } = drag;
    let Some(at) = at else { return };
    match phase {
        GesturePhase::Begin => {}
        GesturePhase::Cancel => app.canvas.table_resize = None,
        phase => {
            // PLAN: assumed `ruler_params(app: &mut WordApp, layout: &DocLayout, page: usize, edge: Edge, at: (f32, f32), to: (f32, f32), mods: Mods) -> Option<Value>` (canvas-w13)
            let params = ruler_params(app, layout, page, edge, at, to, mods);
            if phase == GesturePhase::Commit {
                app.canvas.table_resize = None;
                let moved = (to.0 - at.0).abs() >= 0.5 || (to.1 - at.1).abs() >= 0.5;
                if moved
                    && let Some(p) = params
                    && let Err(e) = app.run_keep_view("table.resizeDrag", p)
                {
                    app.status(e);
                }
            }
        }
    }
}

/// Plays the events of a ruler's edit: a begin or cancel settles the drag (an Escape takes back what ran), any other
/// event is a step with its value and gesture, and `last` marks the one that ends the gesture (a commit or a single
/// set).
fn drive<T>(app: &mut WordApp, events: &EditEvents<T>, mut step: impl FnMut(&mut WordApp, Option<GestureId>, &T, bool)) {
    for ev in events.iter() {
        match ev.phase() {
            Some(GesturePhase::Begin) => settle(app, false),
            // Escape and a refused commit take the drag back. The window losing focus, or the ruler missing from a pass,
            // ends the press with the drag already applied, and an undo or host change has moved the document under
            // it: undoing there made the marker snap back (or took back an unrelated step).
            Some(GesturePhase::Cancel) => {
                let keep = matches!(ev, EditEvent::Cancel { reason, .. } if reason.document_moved() || matches!(reason, CancelReason::Blur | CancelReason::Removed));
                settle(app, !keep);
            }
            phase => {
                let Some(v) = ev.value() else { continue };
                let last = phase != Some(GesturePhase::Update);
                step(app, ev.id(), v, last);
                if last {
                    settle(app, false);
                }
            }
        }
    }
}

/// Runs one step of a drag; a step of the gesture whose first step already ran joins its undo step, and a step of
/// another gesture starts afresh.
fn live(app: &mut WordApp, id: Option<GestureId>, run: impl FnOnce(&mut WordApp)) {
    if let Some(id) = id {
        if app.canvas.ruler_gesture == Some(id) {
            app.session.join_next_undo();
        }
        app.canvas.ruler_gesture = Some(id);
    }
    run(app);
}

/// Ends a drag; `undo` takes back the steps it ran.
fn settle(app: &mut WordApp, undo: bool) {
    if app.canvas.ruler_gesture.take().is_some() && undo {
        app.session.undo();
    }
}

/// The room an ODF paragraph's padding takes at its (start, end): the layout counts it into the indents it draws
/// with, so the markers show it, and an indent set from a marker is that much less. Nothing in other documents.
fn side_padding(doc: &wordcraft_doc::Document, rp: &wordcraft_doc::resolve::ResolvedPara) -> (f32, f32) {
    if doc.settings.odf.is_none() {
        return (0.0, 0.0);
    }
    let [_, left, _, right] = rp.padding;
    if rp.bidi { (right, left) } else { (left, right) }
}

/// `para.indents` params for the indents `v` moved from `shown`, as the ruler snapped them (in the document's unit, Alt
/// free): snapping them again here to another grid made the stored value differ from the ruler's, which ends the drag as
/// changed by the host. The left indent stays within the column and leaves room for text. `padding` is what the shown
/// start and end indents hold besides the indent.
fn indent_params(shown: &RulerValues, v: &RulerValues, col_x: f32, w: f32, padding: (f32, f32)) -> Option<Value> {
    let moved = |a: f32, b: f32| (a - b).abs() > 1e-3;
    let mut p = Map::new();
    let left_moved = moved(shown.left_indent, v.left_indent);
    let most = (w - MIN_INDENT_ROOM).max(-col_x);
    let left = v.left_indent.min(most).max(-col_x);
    if left_moved {
        p.insert("left".into(), Value::from(left - padding.0));
    }
    if moved(shown.first_line_indent, v.first_line_indent) {
        // The hanging marker changes both indents while preserving the first line's absolute position.
        let first_start = shown.left_indent + shown.first_line_indent;
        let first_line = if left_moved && v.left_indent > most && !moved(first_start, v.left_indent + v.first_line_indent) {
            first_start - left
        } else {
            v.first_line_indent
        };
        p.insert("firstLine".into(), Value::from(first_line));
    }
    if moved(shown.right_indent, v.right_indent) {
        p.insert("right".into(), Value::from(v.right_indent - padding.1));
    }
    (!p.is_empty()).then_some(Value::Object(p))
}

/// The page's margins as the ruler shows and clamps them. An exact (negative) top or bottom margin (#7107) counts at
/// its size, where the layout puts the body's edge: it is shown there, and a drag of the opposite edge keeps an inch
/// of text beside it, as `layout.margins` checks it. Only a moved edge is sent back ([`margin_params`]), so the exact
/// margin stays exact unless it is the one dragged.
pub(super) fn page_edges(sect: &wordcraft_doc::section::SectionProps) -> PageEdges {
    let mut margins = Margins::uniform(0.0);
    margins.top = f64::from(sect.margin_top.abs());
    margins.bottom = f64::from(sect.margin_bottom.abs());
    margins.left = f64::from(sect.margin_left);
    margins.right = f64::from(sect.margin_right);
    PageEdges::new(margins)
}

/// `layout.margins` params for the margins `v` moved from `shown`.
pub(super) fn margin_params(shown: &PageEdges, v: &PageEdges) -> Option<Value> {
    let (a, b) = (&shown.margins, &v.margins);
    let mut p = Map::new();
    for (key, was, now) in [("left", a.left, b.left), ("right", a.right, b.right), ("top", a.top, b.top), ("bottom", a.bottom, b.bottom)] {
        if now.is_finite() && (was - now).abs() > 1e-3 {
            p.insert(key.into(), Value::from(now));
        }
    }
    (!p.is_empty()).then_some(Value::Object(p))
}

/// The `para.tabs` params that turn the stops `before` into `after`: the stops that are gone are cleared and the new
/// ones set, so a moved stop is a clear and a set that keep its kind and leader. `None` when nothing changed.
pub(crate) fn tab_commands(before: &[TabStop], after: &[TabStop]) -> Option<Value> {
    let same = |a: &TabStop, b: &TabStop| (a.pos - b.pos).abs() < TAB_POS_EPS && a.align == b.align && a.leader == b.leader;
    let cleared: Vec<f32> = before.iter().filter(|b| !after.iter().any(|a| same(a, b))).map(|b| b.pos).collect();
    let set: Vec<TabStop> = after.iter().filter(|a| !before.iter().any(|b| same(a, b))).copied().collect();
    let mut p = Map::new();
    if !cleared.is_empty() {
        p.insert("clear".into(), json!(cleared));
    }
    if !set.is_empty() {
        p.insert("set".into(), json!(set));
    }
    (!p.is_empty()).then_some(Value::Object(p))
}

/// The document's stops for the ruler's.
fn doc_stops(stops: &[RulerStop]) -> Vec<TabStop> {
    stops.iter().map(|s| TabStop { pos: s.position, align: doc_align(s.align), leader: doc_leader(s.leader) }).collect()
}

/// The ruler's kind of stop for the document's; a clearing stop is not shown.
fn ruler_align(a: TabAlign) -> Option<RulerAlign> {
    match a {
        TabAlign::Left => Some(RulerAlign::Left),
        TabAlign::Center => Some(RulerAlign::Center),
        TabAlign::Right => Some(RulerAlign::Right),
        TabAlign::Decimal => Some(RulerAlign::Decimal),
        TabAlign::Bar => Some(RulerAlign::Bar),
        TabAlign::Clear => None,
    }
}

/// The document's kind of stop for the ruler's.
fn doc_align(a: RulerAlign) -> TabAlign {
    match a {
        RulerAlign::Left => TabAlign::Left,
        RulerAlign::Center => TabAlign::Center,
        RulerAlign::Right => TabAlign::Right,
        RulerAlign::Decimal => TabAlign::Decimal,
        RulerAlign::Bar => TabAlign::Bar,
        _ => TabAlign::Left,
    }
}

/// The ruler's leader for the document's.
fn ruler_leader(l: TabLeader) -> RulerLeader {
    match l {
        TabLeader::None => RulerLeader::None,
        TabLeader::Dot => RulerLeader::Dot,
        TabLeader::Hyphen => RulerLeader::Hyphen,
        TabLeader::Underscore => RulerLeader::Underscore,
        TabLeader::MiddleDot => RulerLeader::MiddleDot,
    }
}

/// The document's leader for the ruler's.
fn doc_leader(l: RulerLeader) -> TabLeader {
    match l {
        RulerLeader::None => TabLeader::None,
        RulerLeader::Dot => TabLeader::Dot,
        RulerLeader::Hyphen => TabLeader::Hyphen,
        RulerLeader::Underscore => TabLeader::Underscore,
        RulerLeader::MiddleDot => TabLeader::MiddleDot,
        _ => TabLeader::None,
    }
}

/// The unit the rulers number in, from the File › Options unit.
fn unit_kind(u: wordcraft_geom::Unit) -> UnitKind {
    use wordcraft_geom::Unit;
    match u {
        Unit::Inches => UnitKind::Inches,
        Unit::Centimeters => UnitKind::Centimetres,
        Unit::Millimeters => UnitKind::Millimetres,
        Unit::Points => UnitKind::Points,
        Unit::Picas => UnitKind::Picas,
    }
}

/// The cells of the caret's table drawn on `page`: (row, cell, box in page points).
fn cells(app: &WordApp, layout: &DocLayout, page: usize) -> Vec<(usize, usize, wordcraft_geom::Rect)> {
    let story = app.session.sel.focus.story;
    let (Some((tp, _, _)), Some(pg)) = (app.session.sel.focus.path.cell(), layout.pages.get(page)) else { return Vec::new() };
    pg.items
        .iter()
        .filter_map(|it| match it {
            Placed::Cell { rect, table, row, cell, story: st, .. } if *table == tp && *st == story => Some((*row, *cell, *rect)),
            _ => None,
        })
        .collect()
}

/// The caret cell's text area on `page`, as (left edge, width) in page points: its box less its left and right
/// margins. `None` when the caret isn't in a table cell drawn there.
pub(crate) fn text_area(app: &WordApp, layout: &DocLayout, page: usize) -> Option<(f32, f32)> {
    let story = app.session.sel.focus.story;
    let (tp, r, c) = app.session.sel.focus.path.cell()?;
    let (.., b) = cells(app, layout, page).into_iter().find(|(row, cell, _)| *row == r && *cell == c)?;
    let m = wordcraft_layout::cell_margins(&app.session.doc, app.session.doc.table(story, &tp)?, r, c);
    let (left, right) = (m[1].max(0.0), m[3].max(0.0));
    Some((b.x + left, (b.w - left - right).max(0.0)))
}

/// The text column the caret paragraph's indents count from on `page`, as (left edge, width) in page points: in a table
/// the cell's text area; in a section of several columns (`cg`) the column the layout placed the caret's line in, as
/// wide as the section makes it (#2196). `None` for the whole text area between the margins, also in a section of turned
/// text, whose columns don't stand side by side across the page.
fn text_column(app: &WordApp, layout: &DocLayout, page: usize, cg: Option<&super::column_ruler::ColumnGaps>) -> Option<(f32, f32)> {
    if let Some(cell) = text_area(app, layout, page) {
        return Some(cell);
    }
    let cg = cg.filter(|cg| cg.sect.text_direction == wordcraft_doc::props::TextDirection::Horizontal)?;
    let focus = &app.session.sel.focus;
    // The left edge of the column the caret's line is in, as the layout placed it. On an even page a paragraph with
    // mirrored indents is placed over by its indents' difference (the inside indent is on the right there), which can
    // reach past the next column's edge, so that shift comes off first (a frame placed on the page has none).
    let laid = layout.pages.get(page)?;
    let caret_para = app.session.doc.para(focus.story, &focus.path)?;
    let placed_x = laid.items.iter().find_map(|it| match it {
        Placed::Lines { story, path, para, l0, l1, x, .. } if *story == focus.story && *path == focus.path => {
            let line = para.line_of(focus.off);
            (*l0 <= line && line < *l1).then(|| *x - wordcraft_layout::mirrored_by(&app.session.doc, caret_para, &para.rp, laid.number))
        }
        _ => None,
    })?;
    let distance = |x: f32| (x - placed_x).abs();
    cg.sect.column_boxes().into_iter().map(|(x, w)| (cg.origin + x, w)).min_by(|a, b| distance(a.0).total_cmp(&distance(b.0)))
}

/// Each row of the caret's table on `page` with the cell its bottom is taken from: its shortest box, as a vertically
/// merged cell's box spans all its rows, and of those the leftmost.
fn row_bottoms(app: &WordApp, layout: &DocLayout, page: usize) -> Vec<(usize, wordcraft_geom::Rect)> {
    let mut rows: Vec<(usize, wordcraft_geom::Rect)> = Vec::new();
    for (r, _, b) in cells(app, layout, page) {
        match rows.iter_mut().find(|(row, _)| *row == r) {
            Some((_, first)) if b.bottom() < first.bottom() - 0.01 || (b.bottom() <= first.bottom() + 0.01 && b.x < first.x) => *first = b,
            Some(_) => {}
            None => rows.push((r, b)),
        }
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_hanging_marker_at_the_indent_limit_preserves_the_first_line_and_undo() {
        use wordcraft_doc::{Document, Path, StoryRef};

        let mut app = WordApp::new(wordcraft_engine::Session::new(Document::from_text("Sample")), Default::default());
        app.run("para.indents", json!({ "left": 36.0, "firstLine": -18.0 })).unwrap();
        let initial_depth = app.session.undo_depth();
        let indents = |app: &WordApp| {
            let p = app.session.doc.para(StoryRef::Body, &Path::top(0)).unwrap();
            (p.props.indent_left.unwrap(), p.props.indent_first.unwrap())
        };

        let mut before = RulerValues::default();
        before.left_indent = 36.0;
        before.first_line_indent = -18.0;
        let mut inside = before.clone();
        inside.left_indent = 84.0;
        inside.first_line_indent = -66.0;
        let mut beyond = inside.clone();
        beyond.left_indent = 112.0;
        beyond.first_line_indent = -94.0;

        let gesture = Some(GestureId::new(1));
        for (shown, requested) in [(&before, &inside), (&inside, &beyond)] {
            let params = indent_params(shown, requested, 0.0, 120.0, (0.0, 0.0)).unwrap();
            live(&mut app, gesture, |a| {
                a.run("para.indents", params).unwrap();
            });
        }
        settle(&mut app, false);
        let (left, first) = indents(&app);
        assert_eq!((left, first), (102.0, -84.0));
        assert_eq!(left + first, before.left_indent + before.first_line_indent);
        assert_eq!(app.session.undo_depth(), initial_depth + 1);
        app.run("edit.undo", json!({})).unwrap();
        assert_eq!(indents(&app), (36.0, -18.0));
    }

    #[test]
    fn individual_indent_markers_keep_their_values_at_the_left_indent_limit() {
        let mut shown = RulerValues::default();
        shown.left_indent = 36.0;
        shown.first_line_indent = -18.0;

        let mut left_box = shown.clone();
        left_box.left_indent = 112.0;
        assert_eq!(indent_params(&shown, &left_box, 0.0, 120.0, (9.0, 27.0)), Some(json!({ "left": 93.0 })));

        let mut first = shown.clone();
        first.first_line_indent = 76.0;
        assert_eq!(indent_params(&shown, &first, 0.0, 120.0, (9.0, 27.0)), Some(json!({ "firstLine": 76.0 })));

        let mut hanging = left_box;
        hanging.first_line_indent = -94.0;
        assert_eq!(indent_params(&shown, &hanging, 0.0, 120.0, (9.0, 27.0)), Some(json!({ "left": 93.0, "firstLine": -84.0 })));
    }

    /// #2196: with the caret in the second of two columns, the indent markers stand in that column, and a dragged
    /// indent is set from that column's edge, not the page's text area.
    #[test]
    fn in_the_second_column_the_indents_count_from_that_column() {
        use super::super::column_ruler::column_gaps;
        use wordcraft_doc::Document;

        let mut app = WordApp::new(wordcraft_engine::Session::new(Document::from_text("First\nSecond")), Default::default());
        app.run("layout.columns", json!({ "count": 2, "space": 36.0 })).unwrap();
        app.run("caret.docEnd", json!({})).unwrap();
        app.run("layout.break", json!({ "kind": "column" })).unwrap();
        app.run("para.indents", json!({ "left": 18.0, "right": 18.0 })).unwrap();
        let laid = app.session.layout();
        let body = laid.pages[0].body;
        let gap = column_ruler_gap(&app, &laid);
        let focus = app.session.sel.focus.clone();
        let caret = laid.caret_on(&focus, 0).unwrap();
        assert!(caret.x > gap.1, "the caret is in the second column: {} after {gap:?}", caret.x);

        let (col_x, w) = text_column(&app, &laid, 0, column_gaps(&app, &laid, 0).as_ref()).unwrap_or((body.x, body.w));
        let rp = laid.para_props_at(&focus, 0).unwrap();
        let (left, right) = (col_x + rp.indent_left, col_x + w - rp.indent_right);
        let column2 = gap.1..=body.right();
        assert!(column2.contains(&left) && column2.contains(&right), "markers {left}..{right} in the second column {column2:?}");
        assert!(left < right);

        // The left marker dragged to half an inch into the column.
        let mut shown = RulerValues::default();
        shown.left_indent = rp.indent_left;
        shown.right_indent = rp.indent_right;
        let mut dragged = shown.clone();
        dragged.left_indent = 36.0;
        app.run("para.indents", indent_params(&shown, &dragged, col_x, w, (0.0, 0.0)).unwrap()).unwrap();
        let laid = app.session.layout();
        // The caret is at the start of the paragraph's line in the second column.
        let start = laid.caret_on(&focus, 0).unwrap().x;
        assert!((start - (gap.1 + 36.0)).abs() < 0.5, "the text starts half an inch into the second column: {start} after {gap:?}");
    }

    /// #2196: on an even page a paragraph with mirrored indents is placed over by its indents' difference; in the first
    /// of two columns with a wide right indent that puts its lines nearer the second column's edge, yet its markers stay
    /// in the first column.
    #[test]
    fn mirrored_indents_on_an_even_page_keep_the_markers_in_their_column() {
        use super::super::column_ruler::column_gaps;
        use wordcraft_doc::Document;

        let mut app = WordApp::new(wordcraft_engine::Session::new(Document::new()), Default::default());
        app.run("layout.columns", json!({ "count": 2, "space": 36.0 })).unwrap();
        app.run("text.insert", json!({ "text": "Page one" })).unwrap();
        app.run("layout.break", json!({ "kind": "page" })).unwrap();
        app.run("text.insert", json!({ "text": "Page two" })).unwrap();
        app.run("para.set", json!({ "props": { "mirrorIndents": true } })).unwrap();
        let laid = app.session.layout();
        let focus = app.session.sel.focus.clone();
        let pi = laid.caret_on(&focus, 0).unwrap().page;
        assert!(laid.pages[pi].number.is_multiple_of(2), "the caret is on an even page");
        let gap = column_ruler_gap_on(&app, &laid, pi);
        // A right indent that moves the lines past the middle between the two columns' left edges.
        let body = laid.pages[pi].body;
        let right = (gap.1 - body.x) * 0.75;
        app.run("para.indents", json!({ "left": 0.0, "right": right })).unwrap();
        let laid = app.session.layout();
        let caret = laid.caret_on(&focus, pi).unwrap();
        assert!(caret.x < gap.0, "the caret is in the first column: {} before {gap:?}", caret.x);
        assert!(caret.x - body.x > gap.1 - caret.x, "the lines start nearer the second column's edge: {} in {gap:?}", caret.x);

        let (col_x, w) = text_column(&app, &laid, pi, column_gaps(&app, &laid, pi).as_ref()).unwrap_or((body.x, body.w));
        assert!(col_x + w <= gap.0 + 0.5, "the markers' column {col_x}+{w} is the first, before {gap:?}");
    }

    /// #2196: a frame placed at its page position is not moved for its mirrored indents, so on an even page its markers
    /// stay in the column it is placed over.
    #[test]
    fn a_page_frame_with_mirrored_indents_keeps_the_markers_in_its_column() {
        use super::super::column_ruler::column_gaps;
        use wordcraft_doc::Document;

        let mut app = WordApp::new(wordcraft_engine::Session::new(Document::new()), Default::default());
        app.run("layout.columns", json!({ "count": 2, "space": 36.0 })).unwrap();
        app.run("text.insert", json!({ "text": "Page one" })).unwrap();
        app.run("layout.break", json!({ "kind": "page" })).unwrap();
        app.run("text.insert", json!({ "text": "Page two" })).unwrap();
        app.run("text.newParagraph", json!({})).unwrap();
        app.run("text.insert", json!({ "text": "Framed" })).unwrap();
        let focus = app.session.sel.focus.clone();
        let laid = app.session.layout();
        let pi = laid.caret_on(&focus, 0).unwrap().page;
        assert!(laid.pages[pi].number.is_multiple_of(2), "the caret is on an even page");
        let body = laid.pages[pi].body;
        let gap = column_ruler_gap_on(&app, &laid, pi);
        // At the first column's left edge, with a left indent of most of a column.
        let p = app.session.doc.para_mut(focus.story, &focus.path).unwrap();
        p.props.mirror_indents = Some(true);
        p.props.indent_left = Some((gap.1 - body.x) * 0.75);
        p.props.frame = Some(wordcraft_doc::props::TextFrame {
            x: body.x,
            y: body.y + 100.0,
            w: Some(gap.0 - body.x),
            h_anchor: "page".into(),
            v_anchor: "page".into(),
            ..Default::default()
        });
        p.touch();
        app.session.touch();
        let laid = app.session.layout();
        let pi = laid.caret_on(&focus, 0).unwrap().page;
        assert!(laid.pages[pi].number.is_multiple_of(2), "the frame is on an even page");
        let (col_x, w) = text_column(&app, &laid, pi, column_gaps(&app, &laid, pi).as_ref()).unwrap();
        assert!(col_x + w <= gap.0 + 0.5, "the markers' column {col_x}+{w} is the first, before {gap:?}");
    }

    /// #2196: with the caret in the second column the ruler counts from that column, which moves as a gap drag widens
    /// the space before it; the release, at the pointer the last step had, keeps that step's spacing.
    #[test]
    fn a_gap_drag_from_the_second_column_releases_where_it_stood() {
        use super::super::column_ruler::{GapGrip, column_gaps};
        use wordcraft_doc::Document;

        let mut app = WordApp::new(wordcraft_engine::Session::new(Document::from_text("First\nSecond")), Default::default());
        app.run("layout.columns", json!({ "count": 2, "space": 36.0 })).unwrap();
        app.run("caret.docEnd", json!({})).unwrap();
        app.run("layout.break", json!({ "kind": "column" })).unwrap();
        let space = |app: &WordApp| app.session.doc.sections()[0].1.columns.space;
        let frame = |app: &mut WordApp| {
            let laid = app.session.layout();
            let cg = column_gaps(app, &laid, 0).unwrap();
            let (x, w) = text_column(app, &laid, 0, Some(&cg)).unwrap();
            (cg, (x, x + w))
        };

        let (cg, begun) = frame(&mut app);
        let gap = cg.gaps[0];
        assert!(begun.0 >= gap.1 - 0.5, "the ruler counts from the second column: {begun:?} after {gap:?}");
        // The second column's start edge, Alt-dragged 9 pt to the right: the space widens by 9 pt each side.
        let to = gap.1 - begun.0 + 9.0;
        let step = |phase| GapStep { phase, index: 0, grip: GapGrip::Start, position: to };
        gap_step(&mut app, &cg, GapStep { position: gap.1 - begun.0, ..step(GesturePhase::Begin) }, begun, false);
        gap_step(&mut app, &cg, step(GesturePhase::Update), begun, false);
        let dragged = space(&app);
        assert!((dragged - (36.0 + 18.0)).abs() < 0.01, "the drag widened the space: {dragged}");

        let (cg, moved) = frame(&mut app);
        assert!(moved.0 > begun.0, "the second column moved with the drag: {moved:?} from {begun:?}");
        gap_step(&mut app, &cg, step(GesturePhase::Commit), moved, false);
        assert!((space(&app) - dragged).abs() < 0.01, "the release kept the dragged space: {} after {dragged}", space(&app));
    }

    /// #2196: a gap drag that narrows the space moves the second column, the caret's, back. The ruler keeps the dragged
    /// edge within the gaps it is given, so they count from the frame the drag began in like its steps: the release at
    /// the pointer of the last step keeps that step's spacing, and the indent markers stay in the caret's column.
    #[test]
    fn a_narrowing_gap_drag_from_the_second_column_releases_where_it_stood() {
        use super::super::column_ruler::{GapGrip, column_gaps};
        use wordcraft_doc::Document;

        let mut app = WordApp::new(wordcraft_engine::Session::new(Document::from_text("First\nSecond")), Default::default());
        app.run("layout.columns", json!({ "count": 2, "space": 36.0 })).unwrap();
        app.run("caret.docEnd", json!({})).unwrap();
        app.run("layout.break", json!({ "kind": "column" })).unwrap();
        app.run("para.indents", json!({ "left": 18.0 })).unwrap();
        let space = |app: &WordApp| app.session.doc.sections()[0].1.columns.space;
        let frame = |app: &mut WordApp| {
            let laid = app.session.layout();
            let cg = column_gaps(app, &laid, 0).unwrap();
            let (x, w) = text_column(app, &laid, 0, Some(&cg)).unwrap();
            (cg, (x, x + w))
        };

        let (cg, begun) = frame(&mut app);
        let gap = cg.gaps[0];
        // The second column's start edge, Alt-dragged 13.5 pt to the left: the space narrows by 13.5 pt each side.
        let to = gap.1 - begun.0 - 13.5;
        let step = |phase| GapStep { phase, index: 0, grip: GapGrip::Start, position: to };
        gap_step(&mut app, &cg, GapStep { position: gap.1 - begun.0, ..step(GesturePhase::Begin) }, begun, false);
        gap_step(&mut app, &cg, step(GesturePhase::Update), begun, false);
        let dragged = space(&app);
        assert!(dragged < 36.0 - 18.0, "the drag narrowed the space: {dragged}");

        let (cg, moved) = frame(&mut app);
        assert!(moved.0 < begun.0, "the second column moved back with the drag: {moved:?} from {begun:?}");
        // The ruler's frame and gaps on the next pass, and the release clamped as the ruler clamps a start edge: from
        // the gap's other edge to past the column's end.
        let shown = shown_frame(&mut app, moved);
        let gaps = ruler_gaps(Some(&cg), shown, false);
        let release = to.clamp(gaps[0].0, f32::INFINITY);
        gap_step(&mut app, &cg, GapStep { position: release, ..step(GesturePhase::Commit) }, moved, false);
        assert!((space(&app) - dragged).abs() < 0.01, "the release kept the dragged space: {} after {dragged}", space(&app));

        // Through the drag the left indent marker stood where the caret's column puts it.
        let mut values = RulerValues::default();
        values.left_indent = 18.0;
        let marker = shown.0 + reframe(&values, moved, shown, false).left_indent;
        assert!((marker - (moved.0 + 18.0)).abs() < 0.01, "the marker at {marker} in the column from {moved:?}");
    }

    /// #2196: a gap drag whose paragraph the caret left before the release is over: back in that paragraph the ruler counts
    /// from the caret's column, not from the frame the drag began in.
    #[test]
    fn a_gap_drag_left_unfinished_does_not_come_back_with_the_caret() {
        use super::super::column_ruler::{GapGrip, column_gaps};
        use wordcraft_doc::{Document, Pos};

        let mut app = WordApp::new(wordcraft_engine::Session::new(Document::from_text("First\nSecond")), Default::default());
        app.run("layout.columns", json!({ "count": 2, "space": 36.0 })).unwrap();
        let laid = app.session.layout();
        let cg = column_gaps(&app, &laid, 0).unwrap();
        let (begun, now) = ((10.0, 20.0), (30.0, 40.0));
        let home = app.session.sel.clone();
        gap_step(&mut app, &cg, GapStep { phase: GesturePhase::Begin, index: 0, grip: GapGrip::Start, position: 0.0 }, begun, false);
        assert_eq!(shown_frame(&mut app, now), begun, "through the drag");
        app.session.sel = wordcraft_engine::Selection::caret(Pos::body(if home.focus.path.last() == 0 { 1 } else { 0 }, 0));
        assert_eq!(shown_frame(&mut app, now), now, "in the other paragraph");
        app.session.sel = home;
        assert_eq!(shown_frame(&mut app, now), now, "back in the first");
    }

    /// #2196: turned text's columns don't stand side by side across the page, so its indents keep counting from the whole
    /// text area.
    #[test]
    fn turned_columns_leave_the_ruler_on_the_whole_text_area() {
        use super::super::column_ruler::column_gaps;
        use wordcraft_doc::Document;

        let mut app = WordApp::new(wordcraft_engine::Session::new(Document::from_text("First\nSecond")), Default::default());
        app.run("layout.columns", json!({ "count": 2, "space": 36.0 })).unwrap();
        let laid = app.session.layout();
        assert!(text_column(&app, &laid, 0, column_gaps(&app, &laid, 0).as_ref()).is_some());
        app.run("layout.textDirection", json!({ "value": "down" })).unwrap();
        let laid = app.session.layout();
        assert_eq!(text_column(&app, &laid, 0, column_gaps(&app, &laid, 0).as_ref()), None);
    }

    /// The (left, right) page x of the only space between the caret section's two columns on the first page.
    fn column_ruler_gap(app: &WordApp, laid: &DocLayout) -> (f32, f32) {
        column_ruler_gap_on(app, laid, 0)
    }

    /// The (left, right) page x of the only space between the caret section's two columns on page `pi`.
    fn column_ruler_gap_on(app: &WordApp, laid: &DocLayout, pi: usize) -> (f32, f32) {
        let gaps = super::super::column_ruler::column_gaps(app, laid, pi).unwrap().gaps;
        assert_eq!(gaps.len(), 1);
        gaps[0]
    }

    fn stop(pos: f32, align: TabAlign, leader: TabLeader) -> TabStop {
        TabStop { pos, align, leader }
    }

    /// A finished ruler gesture is one `para.tabs` call: set, move (keeping kind and leader), dropped where it was,
    /// and dragged off.
    #[test]
    fn gestures_become_one_para_tabs_call() {
        let left = stop(36.0, TabAlign::Left, TabLeader::None);
        let right = stop(36.0, TabAlign::Right, TabLeader::Dot);
        // Set.
        assert_eq!(tab_commands(&[], &[left]), Some(json!({ "set": [left] })));
        // Moved: cleared where it was and set again with its kind and leader.
        let moved = stop(72.0, TabAlign::Right, TabLeader::Dot);
        assert_eq!(tab_commands(&[right], &[moved]), Some(json!({ "clear": [36.0], "set": [moved] })));
        // Dropped where it was: nothing.
        assert_eq!(tab_commands(&[right], &[right]), None);
        assert_eq!(tab_commands(&[right], &[stop(36.2, TabAlign::Right, TabLeader::Dot)]), None);
        // Dragged off the ruler: cleared.
        assert_eq!(tab_commands(&[right], &[]), Some(json!({ "clear": [36.0] })));
        // A stop placed and taken off again in one gesture: nothing.
        assert_eq!(tab_commands(&[], &[]), None);
    }
}
