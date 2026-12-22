use super::boxes::{BoxInput, clear_of_float_tables, layout_box};
use super::ctx::{Ctx, with_pct_base};
use super::floats::{AreaKind, WrapArea, align_in, body_wraps, rel_exclusions};
use super::flow::again;
use super::headers::{begins_section, header_items_cap, header_table_areas, placed_cost};
use super::notes::table_notes;
use super::page::{PageBuilder, PageFrame, page_frame};
use super::para::block_spans;
use super::placed::Placed;
use super::{Anchor, Arc, HeightRule, Path, Rect, StoryRef, TableFloat, ViewMode, WrapText, table};

/// Footer page tables wrap only the intersecting body lines, which resume below them.
pub(crate) fn footer_table_wraps(ctx: &mut Ctx, pb: &PageBuilder) -> Vec<WrapArea> {
    if pb.web || ctx.opts.view == ViewMode::Read {
        return Vec::new();
    }
    let Some(page) = pb.pages.last() else { return Vec::new() };
    let hf = Arc::clone(&ctx.hf);
    let first = begins_section(&hf.sections, pb.pages.iter().rev().nth(1), page);
    let key = (page.section, page.number, first);
    if let Some(areas) = ctx.footer_wraps.get(&key) {
        return areas.clone();
    }
    ctx.footer_wraps.insert(key, Vec::new());
    let doc = ctx.doc;
    let Some((_, sect)) = hf.sections.get(page.section) else { return Vec::new() };
    if sect.text_direction.is_turned() {
        return Vec::new();
    }
    let set = hf.feet.set(page.section);
    let id = if sect.title_page && first {
        set.first
    } else if doc.settings.even_odd_headers && page.number.is_multiple_of(2) {
        set.even.or(set.default)
    } else {
        set.default
    };
    let Some(id) = id else { return Vec::new() };
    let Some(part) = doc.parts.get(&id) else { return Vec::new() };
    let blocks = part.blocks.clone();
    let x = sect.margin_left + sect.gutter;
    let base = hf.defining_width(true, page.section, Some(id));
    let counters = std::mem::take(&mut ctx.counters);
    let boxes = std::mem::take(&mut ctx.boxes);
    let chains = std::mem::take(&mut ctx.chains);
    let fields = ctx.fields.clone();
    let grid = std::mem::take(&mut ctx.grid);
    let track = std::mem::replace(&mut ctx.track_totals, false);
    ctx.fields.page = page.number;
    let areas = again(ctx, 0, |ctx| {
        with_pct_base(ctx, base, |ctx| {
            let story = StoryRef::Part(id);
            let h = layout_box(ctx, BoxInput::other(story, &blocks, sect.text_width(), 0, None)).height;
            let y = sect.page_h - sect.footer - h;
            let frame = PageFrame { sect, margin_area: None, origin: (x, y), number: page.number, mirror: ctx.mirror };
            let mut areas = layout_box(ctx, BoxInput::other(story, &blocks, sect.text_width(), 0, Some(frame))).page_table_wraps;
            for (rect, ..) in &mut areas {
                rect.x += x;
                rect.y += y;
            }
            areas
        })
    });
    ctx.counters = counters;
    ctx.boxes = boxes;
    ctx.chains = chains;
    ctx.fields = fields;
    ctx.grid = grid;
    ctx.track_totals = track;
    ctx.footer_wraps.insert(key, areas.clone());
    areas
}

/// The room a table in the text needs to start after a paragraph: its own space above, its repeated
/// header rows and the room its first row can start in (whole, or the part that splits off). A paragraph kept
/// with the table goes over with it when that much is not left, as in Word.
/// Before Word 2013 layout (compatibility mode 15) the header rows may stay alone at the foot of a
/// page, each by itself, so the paragraph keeps with the first of them only.
pub(crate) fn table_start_need(ctx: &mut Ctx, t: &wordcraft_doc::Table, block: usize, width: f32) -> f32 {
    let headers = t.rows.iter().take_while(|r| r.props.header).count();
    let legacy_headers_only = headers > 0 && ctx.doc.settings.effective_compat_mode() < wordcraft_doc::COMPAT_MODE_CURRENT;
    let prefix = if legacy_headers_only {
        1
    } else if let Some(row) = t.rows.get(headers) {
        let extra = if can_split_body_row(row) { table::merge_rows_after(t, headers) } else { 0 };
        headers + 1 + extra
    } else {
        headers
    };
    // A look ahead: list and equation numbers in the cells don't count yet.
    let (counters, eq_count) = (ctx.counters.clone(), ctx.eq_count);
    let tl = table::layout_table_prefix(ctx, StoryRef::Body, t, &[block as u32], width, 1, prefix);
    (ctx.counters, ctx.eq_count) = (counters, eq_count);
    start_need_from_layout(ctx.doc, t, &tl, headers, legacy_headers_only)
}

fn table_page_break_before(doc: &wordcraft_doc::Document, t: &wordcraft_doc::Table) -> bool {
    t.rows
        .first()
        .and_then(|r| r.cells.first())
        .and_then(|c| c.blocks.first())
        .and_then(|b| b.as_para())
        .is_some_and(|p| doc.styles.resolve_para(&p.props).page_break_before)
}

fn start_need_from_layout(
    doc: &wordcraft_doc::Document,
    t: &wordcraft_doc::Table,
    tl: &table::TableLayout,
    headers: usize,
    legacy_headers_only: bool,
) -> f32 {
    // A table forced onto a new page by a page break before its first cell always starts on a
    // later page than any preceding kept paragraph, so the paragraph reserves no room (#11068, #11452).
    if table_page_break_before(doc, t) {
        return 0.0;
    }
    // The kept paragraph precedes the table, so the table isn't at the top of the page (#8395).
    let space = table_space(t.props.space_before);
    // A row placed whole has room for the border below it, as `place_table` places it.
    if legacy_headers_only {
        return space + tl.rows.first().map_or(0.0, |r| r.height + r.edge);
    }
    let head = space + tl.rows.iter().take(headers).map(|r| r.height).sum::<f32>();
    let (Some(row), Some(laid)) = (t.rows.get(headers), tl.rows.get(headers)) else {
        return head + headers.checked_sub(1).and_then(|last| tl.rows.get(last)).map_or(0.0, |r| r.edge);
    };
    // ponytail: bisection assumes starting a row gets no harder with more room.
    // Narrowed to well inside the placement checks' 0.01 pt slack, so the need never runs past
    // what placing the row takes (#8449); the cap stops it where f32 can't halve the range further.
    let (mut lo, mut hi) = (0.0f32, laid.height + laid.edge);
    for _ in 0..40 {
        if hi - lo <= 0.004 {
            break;
        }
        let mid = (lo + hi) / 2.0;
        if row_can_start(doc, row, laid, mid, f32::MAX, false) {
            hi = mid;
        } else {
            lo = mid;
        }
    }
    // `row_can_start` already takes the fit checks' 0.01 pt of slack, and the kept paragraph's
    // check takes it again against this need: added back, so the paragraph stays only where the
    // row starts under it.
    head + hi + 0.01
}

fn row_keeps_next(row: &table::RowLayout) -> bool {
    let Some(items) = row.cells.first().and_then(|cell| row.items.get(cell.items.clone())) else { return false };
    let Some((depth, story)) = items
        .iter()
        .filter_map(|item| match item {
            Placed::Cell { table, story, .. } => Some((table.0.len() + 3, *story)),
            _ => None,
        })
        .min_by_key(|(depth, _)| *depth)
    else {
        return false;
    };
    // Word takes the row's keep flag from the first paragraph of its first cell.
    items
        .iter()
        .find_map(|item| match item {
            Placed::Lines { path, story: own, para, .. } if path.0.len() == depth && path.0.last() == Some(&0) && *own == story => {
                Some(para.rp.keep_next)
            }
            _ => None,
        })
        .unwrap_or(false)
}

/// The cut that leaves every row of a nested table marked "can't split" whole: just below the
/// top of the highest such row the cut at `room` runs through, moved up again while it runs
/// through another one (Word moves such a row on with the rest of the outer row, observed in the
/// docxide-pdf `nested-first-row-*-cant1` cases). Like the split itself, a row "runs through"
/// the cut when it ends below the room left for text there, above the row's bottom band; the cut
/// goes that band below the row's top, so the text and rows ending at its top stay.
/// shortcut: the moved row's side borders and shading keep that band's height on the page, and
/// on the next page its cell area and shading start that band less its top margin below its
/// first line (clicks there miss the cell). Only an explicit bottom cell margin or a thick outer
/// border shows it, never Word's defaults; upgrade with a separate drawing cut in split_row that
/// moves a nested cell starting between the limit and the cut whole from its top.
fn nested_keep_cut(doc: &wordcraft_doc::Document, row: &table::RowLayout, room: f32) -> f32 {
    let own = row.items.iter().filter_map(|it| if let Placed::Cell { table, .. } = it { Some(table.0.len()) } else { None }).min();
    // Each nested row's top and bottom when it can't split. A vertically merged cell runs past
    // its own row, so a row ends where its shortest cell does.
    let mut bands: std::collections::BTreeMap<(StoryRef, &[u32], usize), Option<(f32, f32)>> = std::collections::BTreeMap::new();
    // The split runs a cell aligned to the middle or bottom from its top: so do its bands.
    let mut shift = vec![0.0f32; row.items.len()];
    for cell in &row.cells {
        if let Some(al) = &cell.align {
            shift.get_mut(cell.content.clone()).into_iter().flatten().for_each(|d| *d = al.dy);
        }
    }
    for (it, &dy) in row.items.iter().zip(&shift) {
        let Placed::Cell { rect, table, row: r, story, .. } = it else { continue };
        if Some(table.0.len()) <= own {
            continue;
        }
        let rect = Rect { y: rect.y - dy, ..*rect };
        let band = bands
            .entry((*story, table.0.as_slice(), *r))
            .or_insert_with(|| doc.table(*story, table).and_then(|t| t.rows.get(*r)).filter(|r| r.props.cant_split).map(|_| (rect.y, rect.bottom())));
        if let Some((top, bottom)) = band {
            *top = top.min(rect.y);
            *bottom = bottom.min(rect.bottom());
        }
    }
    let below = row.bottom.clamp(0.0, room.max(0.0));
    let mut bands: Vec<(f32, f32)> = bands.into_values().flatten().collect();
    // From the lowest top up: once the cut moves up to a row, the rows starting below it are
    // wholly under it, and a row the old cut ran through still runs through the new one.
    bands.sort_by(|a, b| b.0.total_cmp(&a.0));
    let mut cut = room;
    for (top, bottom) in bands {
        let limit = cut - below;
        if top < limit && bottom > limit + 0.01 {
            cut = top + below;
        }
    }
    cut
}

/// [`table::split_row_keeping_cells`] that doesn't split a nested "can't split" row either.
fn split_keeping_nested(doc: &wordcraft_doc::Document, row: &table::RowLayout, room: f32) -> Option<(table::RowLayout, table::RowLayout)> {
    table::split_row_keeping_cells(row, nested_keep_cut(doc, row, room))
}

/// The extent of content that paints with the restart row, including ink outside the row box.
fn merged_content_span(row: &table::RowLayout, unaligned: bool) -> (f32, f32) {
    row.cells
        .iter()
        .filter_map(|cell| {
            let items = row.items.get(cell.items.clone())?;
            let Placed::Cell { rect, covered: false, .. } = items.last()? else { return None };
            let dy = if unaligned { cell.align.as_ref().map_or(0.0, |align| align.dy) } else { 0.0 };
            let content = row.items.get(cell.content.clone())?;
            (rect.h > row.height + 0.01).then_some((content, dy))
        })
        .flat_map(|(content, dy)| content.iter().filter_map(painted_content_span).map(move |(top, bottom)| (top - dy, bottom - dy)))
        .fold((0.0f32, 0.0f32), |(top, bottom), (a, b)| (top.min(a), bottom.max(b)))
}

fn merged_content_bottom(row: &table::RowLayout, unaligned: bool) -> f32 {
    merged_content_span(row, unaligned).1
}

fn painted_content_span(item: &Placed) -> Option<(f32, f32)> {
    match item {
        Placed::Cell { .. } | Placed::Object { .. } => None,
        Placed::Rule { x0, y0, x1, y1, border } => {
            let (dx, dy) = (x1 - x0, y1 - y0);
            let length = dx.hypot(dy);
            (length > 0.0 && border.is_visible()).then(|| {
                let outset = table::border_axis_outset(border, dx.abs() / length);
                (y0.min(*y1) - outset, y0.max(*y1) + outset)
            })
        }
        Placed::Image { rect, spin, .. }
        | Placed::Shape { rect, spin, .. }
        | Placed::Graphic { rect, spin, .. }
        | Placed::Clip { rect, spin, .. } => {
            let bounds = spin.bounds(*rect);
            Some((bounds.y, bounds.bottom()))
        }
        Placed::Lines { .. } | Placed::Fill { .. } => Some(item.vertical_span()),
    }
}

fn is_exact_height(row: &wordcraft_doc::Row) -> bool {
    row.props.height_rule == HeightRule::Exact && row.props.height.is_some_and(|height| height > 0.0)
}

fn can_split_body_row(row: &wordcraft_doc::Row) -> bool {
    !row.props.cant_split && !is_exact_height(row)
}

/// Whether `row` is one of the rows a page never breaks because they are marked as header rows,
/// below the header rows its table starts with: only before Word 2013 layout (compatibility mode
/// 15). Word measured: in mode 15 such a row is like any other.
fn is_legacy_header(doc: &wordcraft_doc::Document, row: &wordcraft_doc::Row) -> bool {
    row.props.header && doc.settings.effective_compat_mode() < wordcraft_doc::COMPAT_MODE_CURRENT
}

/// Whether a row below its table's header rows can start in `room`: whole, or its first part.
fn row_can_start(
    doc: &wordcraft_doc::Document,
    row: &wordcraft_doc::Row,
    laid: &table::RowLayout,
    room: f32,
    page_height: f32,
    fit_merge_content: bool,
) -> bool {
    let splits = can_split_body_row(row) && !is_legacy_header(doc, row);
    row_or_part_fits(doc, (row, laid, splits), room, page_height, fit_merge_content)
}

/// [`row_can_start`], given whether the row may split.
fn row_or_part_fits(
    doc: &wordcraft_doc::Document,
    (row, laid, splits): (&wordcraft_doc::Row, &table::RowLayout, bool),
    room: f32,
    page_height: f32,
    fit_merge_content: bool,
) -> bool {
    if fit_merge_content && merged_content_bottom(laid, true) > room + 0.01 {
        return false;
    }
    // Whole, the row needs the border below it too, as `place_table` places it.
    if laid.height + laid.edge <= room + 0.01 {
        return true;
    }
    if !splits {
        return false;
    }
    if row.props.height_rule == HeightRule::AtLeast && row.props.height.is_some_and(|h| h > room + 0.01 && h <= page_height + 0.01) {
        return false;
    }
    split_keeping_nested(doc, laid, room).is_some()
}

/// Whether `laid`, a body row or what is left of one, goes on in the `room` under the header rows
/// repeated on a page. Where it can't, Word 2013 layout leaves the header rows off that page
/// (measured in mode 15): a row that never splits has to fit whole, also when only its end is
/// left, an at-least row needs its height, and widow control doesn't leave one line there.
fn goes_on_under_headers(doc: &wordcraft_doc::Document, row: &wordcraft_doc::Row, laid: &table::RowLayout, room: f32) -> bool {
    if laid.height + laid.edge <= room + 0.01 {
        return true;
    }
    if !can_split_body_row(row) || short_of_least(row, room) {
        return false;
    }
    table::row_goes_on(laid, nested_keep_cut(doc, laid, room))
}

/// Whether `laid` would lose text placed under repeated header rows with `room` left below them
/// and `paper` down to the edge of the page. Before Word 2013 layout Word repeats the header rows
/// whatever is left under them, and what doesn't fit runs off the page. The header rows are left
/// off there instead, so that all the text can be read.
fn hides_text_under_headers(doc: &wordcraft_doc::Document, row: &wordcraft_doc::Row, laid: &table::RowLayout, room: f32, paper: f32) -> bool {
    let splittable = can_split_body_row(row) && !is_legacy_header(doc, row);
    let row_splits = |cut: f32| table::row_splits(laid, cut, paper_for_split(splittable, false, paper));
    if laid.height + laid.edge <= room + 0.01 || (!is_exact_height(row) && (row_splits(nested_keep_cut(doc, laid, room)) || row_splits(room))) {
        return false;
    }
    // An exact height hides what is below it on any page.
    let lowest = content_bottom(laid);
    (if is_exact_height(row) { lowest.min(laid.height) } else { lowest }) > paper + 0.01
}

/// Where the lowest text or picture of a row ends, a turned picture as it is drawn. Where a row
/// breaks because that is off the paper, [`table::split_row`] takes the picture along.
fn content_bottom(laid: &table::RowLayout) -> f32 {
    let ends = |it: &Placed| match it {
        Placed::Lines { .. } => Some(it.vertical_span().1),
        Placed::Image { rect, spin, .. } | Placed::Shape { rect, spin, .. } | Placed::Graphic { rect, spin, .. } => Some(spin.bounds(*rect).bottom()),
        _ => None,
    };
    laid.items.iter().filter_map(ends).fold(0.0, f32::max)
}

fn short_of_least(row: &wordcraft_doc::Row, room: f32) -> bool {
    row.props.height_rule == HeightRule::AtLeast && row.props.height.is_some_and(|h| h > room + 0.01)
}

/// How far down a turned drawing may be drawn on the page where a row splits, given the room to the
/// edge of the `paper`. Where Word splits the row it leaves the drawing on its anchor's page, cut
/// off at the edge of the paper (measured in modes 14 and 15). Before Word 2013 layout Word doesn't
/// split a row that isn't `splittable` but runs it off the page. It splits here so that it can be
/// read, and so the drawings go on too.
fn paper_for_split(splittable: bool, modern: bool, paper: f32) -> f32 {
    if splittable || modern { f32::INFINITY } else { paper }
}

/// Split a row on a page with nothing above it, or only repeated header rows. A nested row that
/// stays whole and is taller than the room splits there rather than overflowing. `paper`: see
/// [`paper_for_split`].
fn split_on_fresh_page(doc: &wordcraft_doc::Document, row: &table::RowLayout, room: f32, paper: f32) -> Option<(table::RowLayout, table::RowLayout)> {
    table::split_row(row, nested_keep_cut(doc, row, room), paper).or_else(|| table::split_row(row, room, paper))
}

pub(crate) fn place_table(ctx: &mut Ctx, pb: &mut PageBuilder, t: &wordcraft_doc::Table, block: usize, body_top: f32) {
    pb.prev = None;
    // A page break before the first row's paragraph moves the whole table to a new page, as
    // Word does (and as an ODT table starting a page opens). Before the table is laid out, so
    // its cells' fields (PAGE) are those of the page it lands on.
    if t.props.float.is_none() && !pb.at_top() && !pb.web && table_page_break_before(ctx.doc, t) {
        pb.new_page(block, body_top);
        ctx.fields.page = pb.number;
    }
    let width = pb.col_w();
    let mut tl = table::layout_table(ctx, StoryRef::Body, t, &[block as u32], width, 1, false);
    if let Some(f) = t.props.float.filter(|_| !pb.web) {
        // Before Word 2013 layout (compatibility mode 15) an offset places the first cell's text,
        // so the edge sits a cell margin further out (and the indent further); from it the edge,
        // half its border in.
        let legacy = table::float_offset_shift(ctx, t);
        let h: f32 = tl.rows.iter().map(|r| r.height).sum();
        if h <= pb.uncapped_bottom() - pb.top + 0.01 {
            place_floating_table(ctx, pb, &tl, &f, legacy, block, body_top);
            return;
        }
        // Too tall for a page: Word lets it run across pages like a table in the text, from its
        // own left edge.
        tl.x = float_table_x(pb, tl.width, &f, legacy, ctx.mirror) - pb.col_x();
    }
    // Its own space above (ODT), not at the top of a page.
    if !pb.at_top() {
        pb.y += table_space(t.props.space_before);
    }
    let inline = t.props.float.is_none() && !pb.web;
    let mut remaining: f64 = tl.rows.iter().map(|r| f64::from(r.height)).sum();
    let bound = |remaining: f64| remaining as f32 + tl.rows.last().map_or(0.0, |r| r.edge);
    let (mut x, mut fragment_bottom) = if inline {
        let first = tl.rows.first().map_or((0.0, 0.0), |row| (row.height + row.edge, -merged_content_span(row, true).0));
        inline_fragment(ctx, pb, (&tl, block), bound(remaining), first, true)
    } else {
        None
    }
    .unwrap_or_else(|| {
        let x = pb.col_x() + tl.x;
        below_floats(ctx, pb, x, x + tl.width);
        (x, f32::INFINITY)
    });
    let header_rows: Vec<usize> = (0..t.rows.len()).take_while(|r| t.rows.get(*r).is_some_and(|row| row.props.header)).collect();
    // What one more repeat of the header rows costs (see `MAX_HEADER_ITEMS`; the items repeated
    // so far are counted in the whole layout).
    let header_cap = header_items_cap();
    let header_cost = header_rows
        .iter()
        .filter_map(|i| tl.rows.get(*i))
        .map(|r| r.items.iter().map(|it| placed_cost(it, header_cap)).fold(0, usize::saturating_add).max(1))
        .fold(0, usize::saturating_add);
    // Resolve kept chains once; nested paragraphs cannot keep their enclosing row.
    let mut kept: Vec<(usize, f32)> = (0..tl.rows.len()).map(|i| (i, 0.0)).collect();
    for i in (0..tl.rows.len().saturating_sub(1)).rev() {
        let Some(row) = tl.rows.get(i) else { continue };
        if i < header_rows.len() || !row_keeps_next(row) {
            continue;
        }
        let Some((end, height)) = kept.get(i + 1).copied() else { continue };
        if let Some(group) = kept.get_mut(i) {
            *group = (end, row.height + height);
        }
    }
    let (repeated_height, header_content_top, header_content_bottom) =
        tl.rows.iter().take(header_rows.len()).fold((0.0f32, 0.0f32, 0.0f32), |(y, top, bottom), row| {
            let (a, b) = merged_content_span(row, false);
            (y + row.height, top.min(y + a), bottom.max(y + b))
        });
    let doc = ctx.doc;
    let headers_fit_page = repeated_height <= pb.uncapped_bottom() - pb.top + 0.01;
    let modern = doc.settings.effective_compat_mode() >= wordcraft_doc::COMPAT_MODE_CURRENT;
    // On a page the rows went on to without the header rows, because they couldn't go on under
    // them there (Word 2013 layout, measured in mode 15). A "can't split" row that doesn't fit the
    // rest of that page splits there, and what follows the page starts a new one.
    let without_headers = std::cell::Cell::new(false);
    let splits = |ri: usize| {
        ri >= header_rows.len()
            && t.rows.get(ri).is_some_and(|r| !is_legacy_header(doc, r) && (can_split_body_row(r) || (without_headers.get() && !is_exact_height(r))))
    };
    let can_start = |ri: usize, laid: &table::RowLayout, room: f32, page_height: f32, fit_merge_content: bool| {
        t.rows.get(ri).is_some_and(|r| row_or_part_fits(doc, (r, laid, splits(ri)), room, page_height, fit_merge_content))
    };
    let kept_next_cannot_start = |ri: usize, room: f32, page_height: f32, fit_merge_content: bool| {
        if ri.checked_sub(1).and_then(|prev| kept.get(prev)).is_some_and(|&(end, _)| end >= ri) {
            return false;
        }
        kept.get(ri).is_some_and(|&(end, height)| {
            if end == ri {
                return false;
            }
            let Some(laid) = tl.rows.get(end) else { return false };
            height <= page_height + 0.01 && !can_start(end, laid, room - height, page_height, fit_merge_content)
        })
    };
    let first_painted_row = |row: &table::RowLayout, headers: f32| {
        let (content_top, content_bottom) = merged_content_span(row, true);
        let (header_top, header_bottom) = if headers > 0.0 { (header_content_top, header_content_bottom) } else { (0.0, 0.0) };
        let leading = (-header_top).max(-headers - content_top);
        let first = (headers + (row.height + row.edge).max(content_bottom)).max(header_bottom);
        ((first, leading), header_bottom)
    };
    let resume_here =
        |ctx: &mut Ctx, pb: &PageBuilder, (boundary, x): (f32, f32), (ri, row): (usize, &table::RowLayout), remaining: f32, headers: f32| {
            if boundary >= pb.bottom {
                return None;
            }
            let ((first, leading), header_bottom) = first_painted_row(row, headers);
            let top = boundary.max(pb.y);
            let start = fit_inline_fragment(ctx, pb, (&tl, block), (remaining + headers).max(first), (first, leading), (top, Some(x)), false)?;
            let room = pb.bottom.min(start.bottom) - start.top - headers;
            // A band that reaches the page bottom still has to hold the painted content.
            (header_bottom <= headers + room + 0.01 && can_start(ri, row, room, pb.bottom - pb.top - headers, true)).then_some(start)
        };
    // `new_page`: the next column can't take the rows, so they skip the other columns.
    let advance_fragment =
        |ctx: &mut Ctx, pb: &mut PageBuilder, (ri, row): (usize, &table::RowLayout), remaining: f32, headers: f32, new_page: bool| {
            // A drawing can leave too little room even after a column advance. Allow the remaining
            // columns and a new page before leaving the oversized-row behavior to the row placer.
            let mut advances_left = pb.cols.len().max(1);
            let mut new_page = new_page && pb.balance.is_none() && !pb.web;
            loop {
                if std::mem::take(&mut new_page) {
                    pb.new_page(block, body_top);
                } else {
                    pb.advance(block, body_top);
                }
                let top = pb.y;
                let ((first, leading), header_bottom) = first_painted_row(row, headers);
                let (x, bottom) =
                    if inline { inline_fragment(ctx, pb, (&tl, block), (remaining + headers).max(first), (first, leading), false) } else { None }
                        .unwrap_or_else(|| (pb.col_x() + tl.x, f32::INFINITY));
                let room = pb.bottom.min(bottom) - pb.y - headers;
                // At an unobstructed region's top, retain the ordinary oversized-row fallback.
                // If a drawing shortened or moved the band, check the content and repeated headers.
                let unobstructed_top = bottom >= pb.bottom && pb.y <= top;
                let fits_band = || {
                    header_bottom <= headers + room + 0.01
                        && can_start(ri, row, room, pb.bottom - top - headers, true)
                        && !kept_next_cannot_start(ri, room, pb.bottom - top - headers, true)
                };
                if advances_left == 0 || unobstructed_top || fits_band() {
                    return (x, bottom);
                }
                advances_left -= 1;
            }
        };
    // The preceding fragment of a merge closes at its last row. Reset this when a gap
    // in the same column starts the next fragment, just as on a page or column break.
    let last_region = std::cell::Cell::new(None);
    // Where the items of this table's current fragment start; none before a body row is placed.
    let page_from = std::cell::Cell::new(None::<usize>);
    let pending_end: std::cell::RefCell<Vec<Placed>> = std::cell::RefCell::new(Vec::new());
    let pending_spans: std::cell::RefCell<Vec<(f32, f32)>> = std::cell::RefCell::new(Vec::new());
    let in_spans = |spans: &[(f32, f32)], rect: &Rect| spans.iter().any(|&(sx, sw)| (rect.x - sx).abs() < 0.01 && (rect.w - sw).abs() < 0.01);
    let place = |pb: &mut PageBuilder, row: &table::RowLayout, (x, bottom): (f32, f32), body: bool| {
        let y = pb.y;
        let limit = pb.bottom.min(bottom).max(y + row.height);
        // A merged cell runs over the pages of its rows: on each its area is the rows there.
        let region = Some((pb.number, pb.col));
        let starts_fragment = body && last_region.get() != region;
        if body {
            last_region.set(region);
            *pending_end.borrow_mut() = row
                .merge
                .end
                .iter()
                .map(|it| {
                    let mut it = it.clone();
                    it.translate(x, y);
                    it
                })
                .collect();
            *pending_spans.borrow_mut() = row.merge.spans.iter().map(|&(mx, mw)| (x + mx, mw)).collect();
        }
        if let Some(pg) = pb.page() {
            if starts_fragment {
                page_from.set(Some(pg.items.len()));
            }
            // Continuing shading and pictures go under the row's content and borders.
            // The merge's opening border still goes above the row.
            let top = if starts_fragment { row.merge.top.as_slice() } else { &[] };
            let is_background = |it: &&Placed| matches!(it, Placed::Fill { .. } | Placed::Clip { .. });
            let backgrounds = top.iter().filter(is_background);
            let rules = top.iter().filter(|it| !is_background(it));
            for it in backgrounds.chain(&row.items).chain(rules) {
                let mut it = it.clone();
                let is_merge = match &it {
                    Placed::Fill { rect, .. } | Placed::Clip { rect, .. } | Placed::Cell { rect, .. } => in_spans(&row.merge.spans, rect),
                    _ => false,
                };
                it.translate(x, y);
                // The merged cell's area ends at this page's bottom, #8872 / #9191.
                if is_merge
                    && let Placed::Fill { rect, .. } | Placed::Clip { rect, .. } | Placed::Cell { rect, .. } = &mut it
                    && rect.bottom() > limit
                {
                    rect.h = (limit - rect.y).max(0.0);
                }
                pg.items.push(it);
            }
        }
        pb.y += row.height;
        pb.content_bottom = pb.content_bottom.max(pb.y);
    };
    // The fragment ends here: close the merges that run on.
    let close_merges = |pb: &mut PageBuilder| {
        let end = std::mem::take(&mut *pending_end.borrow_mut());
        let spans = std::mem::take(&mut *pending_spans.borrow_mut());
        let bottom = pb.y;
        if let Some(pg) = pb.page() {
            // Only merged cell areas end with the last row of this fragment (#9191).
            for it in pg.items.iter_mut().skip(page_from.get().unwrap_or(usize::MAX)) {
                if let Placed::Fill { rect, .. } | Placed::Clip { rect, .. } | Placed::Cell { rect, .. } = it
                    && in_spans(&spans, rect)
                    && rect.y < bottom
                    && rect.bottom() > bottom
                {
                    rect.h = bottom - rect.y;
                }
            }
            pg.items.extend(end);
        }
        page_from.set(None);
        last_region.set(None);
    };
    // Measured in Word: an at-least row's minimum height is reserved, not split. Where less room
    // than that is left on a page that already holds something, the row starts the next page
    // whole; a row taller than a page then splits from the top of that page.
    let short_of_min = |ri: usize, room: f32| t.rows.get(ri).is_some_and(|r| short_of_least(r, room));
    let align_merge = |ctx: &mut Ctx, ri, room: f32| tl.align_row_in(ctx, t, &[block as u32], ri, room.max(0.0));
    // Like Word, repeated header rows don't stay alone at the bottom of a page: when the first row
    // after them can't start under them there, or starts there but moves on with the rows it is
    // kept with (#6870), the table starts on the next page. Before Word 2013 layout
    // (compatibility mode 15) they do (measured in modes 12 and 14).
    let first = header_rows.len();
    // Whether the first body row can start under the header rows in a column `room` high, or the
    // header rows alone fit there. If not, the table starts on a new page, not in the next column.
    let starts_in = |room: f32| match (tl.rows.get(first), tl.rows.get(first.wrapping_sub(1))) {
        (Some(row), _) => t.rows.get(first).is_some_and(|r| goes_on_under_headers(doc, r, row, room - repeated_height)),
        (None, last) => repeated_height + last.map_or(0.0, |r| r.edge) <= room + 0.01,
    };
    let table_moves = !header_rows.is_empty() && modern && (!pb.at_top() || fragment_bottom < pb.bottom);
    if table_moves && let Some(row) = tl.rows.get(first) {
        let room = pb.bottom.min(fragment_bottom) - pb.y - repeated_height;
        let splittable = t.rows.get(first).is_some_and(can_split_body_row);
        // The body row's merge can need more room than its row box. Use the same
        // alignment and the same drawing boundary as the row placement below.
        let merge_overflows = fragment_bottom < pb.bottom && {
            let aligned = align_merge(ctx, first, room);
            merged_content_bottom(aligned.as_ref().unwrap_or(row), false) > room + 0.01
        };
        let row_cannot_start =
            row.height + row.edge > room + 0.01 && (short_of_min(first, room) || !(splittable && split_keeping_nested(ctx.doc, row, room).is_some()));
        let kept_rows_move_on = !pb.web
            && row.height + row.edge <= room + 0.01
            && kept_next_cannot_start(first, room, pb.bottom - body_top - repeated_height, fragment_bottom < pb.bottom);
        if merge_overflows || row_cannot_start || kept_rows_move_on {
            let height = bound(remaining) - repeated_height;
            let resumed = resume_here(ctx, pb, (fragment_bottom, x), (first, row), height, repeated_height).filter(|start| {
                let room = pb.bottom.min(start.bottom) - start.top - repeated_height;
                !kept_next_cannot_start(first, room, pb.bottom - body_top - repeated_height, true)
            });
            if let Some(start) = resumed {
                pb.y = start.top;
                fragment_bottom = start.bottom;
            } else {
                let new_page = !starts_in(pb.next_room(body_top));
                (x, fragment_bottom) = advance_fragment(ctx, pb, (first, row), height, repeated_height, new_page);
            }
        }
    } else if table_moves
        && let Some(last) = tl.rows.last()
        && repeated_height + last.edge > pb.bottom.min(fragment_bottom) - pb.y + 0.01
    {
        // A table of nothing but header rows: they go on together.
        let above = repeated_height - last.height;
        let resumed = resume_here(ctx, pb, (fragment_bottom, x), (first - 1, last), last.height + last.edge, above);
        if let Some(start) = resumed {
            pb.y = start.top;
            fragment_bottom = start.bottom;
        } else {
            let new_page = !starts_in(pb.next_room(body_top));
            (x, fragment_bottom) = advance_fragment(ctx, pb, (first - 1, last), last.height + last.edge, above, new_page);
        }
    }
    // For the move-on rule, the table's own header rows at the top of a page leave it empty.
    let table_at_top = pb.at_top();
    // The room a merge starting in row `ri` has on a page with `room` left: down to the bottom of
    // the last of its rows placed there (#8529), or to the page's bottom where a row splits. The
    // rows placed are those that fit whole and stay with the rows they are kept with, up to a row
    // that can't start in the room left: that row moves on whole.
    let merge_room = |ri: usize, room: f32, page_height: f32, (web, obstructed): (bool, bool)| {
        let mut used = 0.0f32;
        for (rj, r) in tl.rows.iter().enumerate().skip(ri) {
            if used + r.height + r.edge <= room + 0.01 {
                // A fitting row kept with rows that can't start below it moves on with them,
                // as does one whose own merge's content overflows an obstructed band.
                let defer_kept = used > 0.0
                    && !web
                    && rj.checked_sub(1).and_then(|prev| kept.get(prev)).is_none_or(|&(end, _)| end < rj)
                    && kept_next_cannot_start(rj, room - used, page_height, obstructed);
                let defer_merge = used > 0.0 && obstructed && used + merged_content_bottom(r, true) > room + 0.01;
                if defer_kept || defer_merge {
                    return used;
                }
                used += r.height;
                continue;
            }
            let starts = can_start(rj, r, room - used, page_height, obstructed);
            return if !starts && used > 0.0 { used } else { room };
        }
        room
    };
    for (ri, row) in tl.rows.iter().enumerate() {
        // Word never splits a row of an exact height: it moves on whole.
        let exact = t.rows.get(ri).is_some_and(is_exact_height);
        let mut rest: Option<table::RowLayout> = None;
        // The row adjusted for where it lands, when a merge starting in it runs past the
        // end of that page (its text is drawn with this row, so it can't be aligned below it).
        let mut aligned: Option<table::RowLayout> = None;
        let has_merge = tl.has_adjustable_merge(ri);
        // On a new page holding only the repeated header rows.
        let mut fresh = false;
        // Nothing but this table's header rows above it on a page it started at the top of.
        let under_top_headers = ri == first && table_at_top && !header_rows.is_empty();
        // Each pass places the part of the row that fits, then breaks the page.
        for _ in 0..1000 {
            let bottom = pb.bottom.min(fragment_bottom);
            let obstructed = bottom < pb.bottom;
            if rest.is_none() && has_merge {
                let room = merge_room(ri, (bottom - pb.y).max(0.0), pb.bottom - body_top - repeated_height, (pb.web, obstructed));
                aligned = align_merge(ctx, ri, room);
            }
            let cur = rest.as_ref().or(aligned.as_ref()).unwrap_or(row);
            // Move the restart row with its content if only the row box fits above the drawing.
            // The merge's background can be split, but the restart paints its whole content.
            let defer_merge = obstructed && pb.y + merged_content_bottom(cur, false) > bottom + 0.01;
            // A fitting kept row follows the next row when that row cannot start below it.
            // Move only the prefix's start; an oversized follower cannot separate its kept rows.
            // In Word 2013 layout it stays under the header rows the table starts a page with
            // (measured in mode 15).
            let defer_kept = pb.y + cur.height <= bottom + 0.01
                && !pb.web
                && (obstructed || (!pb.at_top() && !fresh && !(modern && under_top_headers)))
                && rest.is_none()
                && kept_next_cannot_start(ri, bottom - pb.y, pb.bottom - body_top - repeated_height, obstructed);
            // A row another row follows needs room for the border below it too (measured in Word).
            if pb.y + cur.height + cur.edge <= bottom + 0.01 && !(defer_kept || defer_merge) {
                break;
            }
            // An at-least row with less room than its minimum moves on whole, unless nothing
            // is above it on this page (moving on would gain nothing).
            let room = bottom - pb.y;
            // Its first part on a page that already holds something leaves no cell empty
            // (#4272): moving on can give the cell room there. Under the header rows the table
            // starts a page with, it can where the next page doesn't repeat them: where they are
            // taller than a page, and in Word 2013 layout where the row can't start under them.
            let first_part = rest.is_none() && (obstructed || (!pb.at_top() && !fresh && (modern || !under_top_headers || !headers_fit_page)));
            let moves_on = first_part && short_of_min(ri, room);
            // A row that doesn't split, but isn't of an exact height either, moves to a new page
            // first, and only where it doesn't fit that page does it break, at the page's end (as
            // in Word 2013 layout, measured with synthetic documents). That is a "can't split" row
            // or one of the header rows. Before Word 2013 layout Word lets such a row run off the
            // page. In a table with header rows it does so here too while all its text stays on
            // the paper. A row whose last lines couldn't be read breaks.
            // A row that fits the room but for the border below it is still placed whole.
            let splittable = splits(ri);
            let runs_off = !modern && !header_rows.is_empty() && !splittable && rest.is_none() && {
                let paper = pb.sect.page_h - body_top;
                let above = if ri < header_rows.len() || !headers_fit_page { 0.0 } else { repeated_height };
                content_bottom(cur) <= paper - above + 0.01
            };
            let too_tall_to_keep = !splittable && !exact && !first_part && !runs_off && cur.height > room + 0.01;
            let split = match ((splittable || too_tall_to_keep) && !(moves_on || defer_kept || defer_merge), first_part) {
                (false, _) => None,
                (true, true) => split_keeping_nested(ctx.doc, cur, room),
                (true, false) => split_on_fresh_page(ctx.doc, cur, room, paper_for_split(splittable, modern, pb.sect.page_h - pb.y)),
            };
            match split {
                Some((a, b)) => {
                    place(pb, &a, (x, fragment_bottom), true);
                    table_notes(ctx, pb, &a.items);
                    rest = Some(b);
                }
                // Like Word, a row that does not fit on an empty page, or under the header rows
                // repeated there, can run into the bottom margin. A drawing boundary requires
                // another fragment before the rest of the row can be placed.
                None if !obstructed && (pb.at_top() || fresh) => break,
                None => {}
            }
            let next = rest.as_ref().unwrap_or(row);
            let height = bound(remaining - f64::from(row.height) + f64::from(next.height));
            // Keep the table's x in this column. Close and reopen merges around the gap without
            // repeating the header unless the table actually moves to another region.
            if let Some(start) = resume_here(ctx, pb, (fragment_bottom, x), (ri, next), height, 0.0)
                && (rest.is_some()
                    || !kept_next_cannot_start(ri, pb.bottom.min(start.bottom) - start.top, pb.bottom - body_top - repeated_height, true))
            {
                close_merges(pb);
                pb.y = start.top;
                fragment_bottom = start.bottom;
                fresh = false;
                continue;
            }
            close_merges(pb);
            // The header rows repeat on the next page, unless what goes on there can't do so under
            // them (see `goes_on_under_headers`). Before Word 2013 layout they repeat when they fit
            // a page, but not above a row that is marked as a header row too.
            let wanted = !header_rows.is_empty()
                && ri >= header_rows.len()
                && ctx.header_repeats.saturating_add(header_cost) <= header_cap
                && !(rest.is_none() && t.rows.get(ri).is_some_and(|r| is_legacy_header(doc, r)));
            let repeats_in = |room: f32, paper: f32| {
                let under = room - repeated_height;
                wanted
                    && t.rows.get(ri).is_some_and(|r| {
                        if modern {
                            goes_on_under_headers(doc, r, next, under)
                        } else {
                            under >= -0.01 && !hides_text_under_headers(doc, r, next, under, paper - repeated_height)
                        }
                    })
            };
            let mut next_room = pb.next_room(body_top);
            let mut repeat = repeats_in(next_room, pb.sect.page_h - body_top);
            // In columns, Word 2013 layout goes to a new page rather than to the next column where
            // header rows break, where they don't repeat, and after such a page. Before it, only
            // where a row that never splits doesn't fit the next column.
            let new_page = pb.col + 1 < pb.cols.len()
                && !header_rows.is_empty()
                && if modern {
                    ri < header_rows.len() || without_headers.get() || (wanted && !repeat)
                } else {
                    let headers = if repeat { repeated_height } else { 0.0 };
                    !splits(ri) && rest.is_none() && row.height > next_room - headers + 0.01
                };
            // The rows skip the other columns: whether the header rows repeat is up to the new
            // page, which can be taller than the next column (Word measured: in a section that
            // starts lower on the page they repeat there).
            if new_page && pb.balance.is_none() && !pb.web {
                next_room = pb.page_room(body_top);
                repeat = repeats_in(next_room, pb.sect.page_h - body_top);
            }
            let headers = if repeat { repeated_height } else { 0.0 };
            // Size and position the next fragment with its repeated headers, before drawing them.
            (x, fragment_bottom) = advance_fragment(ctx, pb, (ri, next), height, headers, new_page);
            // The page can have less room than looked for (notes carried on to it).
            let room = pb.uncapped_bottom() - pb.y;
            if repeat && fragment_bottom >= pb.bottom && (room - next_room).abs() > 0.01 {
                repeat = repeats_in(room, pb.sect.page_h - pb.y);
            }
            without_headers.set(modern && wanted && !repeat);
            if repeat {
                ctx.header_repeats = ctx.header_repeats.saturating_add(header_cost);
                for h in header_rows.iter().filter_map(|hr| tl.rows.get(*hr)) {
                    place(pb, h, (x, fragment_bottom), false);
                }
            }
            fresh = true;
        }
        let last = rest.as_ref().or(aligned.as_ref()).unwrap_or(row);
        place(pb, last, (x, fragment_bottom), true);
        table_notes(ctx, pb, &last.items);
        remaining -= f64::from(row.height);
    }
    // Word measured (mode 15): after a page that the header rows were left off, what follows the
    // table starts a new page, however little of that one is used.
    if without_headers.get() && !pb.web && pb.balance.is_none() {
        pb.col = pb.cols.len().saturating_sub(1);
        pb.y = pb.y.max(pb.bottom);
        return;
    }
    // Its own space below (ODT).
    pb.y += table_space(t.props.space_after);
}

/// The most space a table's own space above or below can add, points (22 inches, Word's
/// largest paragraph spacing).
const MAX_TABLE_SPACE: f32 = 1584.0;

fn table_space(space: Option<f32>) -> f32 {
    space.filter(|s| s.is_finite() && *s > 0.0).map_or(0.0, |s| s.min(MAX_TABLE_SPACE))
}

/// Place floating table `tl` (`w:tblpPr`): at its own position, which takes no room in the text
/// flow; the text after it wraps around it.
fn place_floating_table(ctx: &mut Ctx, pb: &mut PageBuilder, tl: &table::TableLayout, f: &TableFloat, legacy: f32, block: usize, body_top: f32) {
    let h: f32 = tl.rows.iter().map(|r| r.height).sum::<f32>().clamp(0.0, 100_000.0);
    let w = tl.width.clamp(1.0, 100_000.0);
    let [dl, dt, dr, db] = f.dist_from_text();
    for attempt in 0..2 {
        let s = pb.sect;
        let h_area = float_table_h_area(pb, f, ctx.mirror);
        // The text a table anchored to it stands in: where the next paragraph starts.
        let v_area = match f.v_rel {
            Anchor::Page => (0.0, s.page_h),
            Anchor::Margin => (s.margin_top.abs(), s.text_height()),
            _ => (pb.y, 0.0),
        };
        let x = float_table_x(pb, w, f, legacy, ctx.mirror);
        let mut obstacles = if f.overlap { Vec::new() } else { header_table_areas(ctx, pb) };
        obstacles.extend_from_slice(&pb.float_tables);
        // Moved below another, it keeps its distance from the text's edge, half its border in.
        let r = clear_of_float_tables(
            Rect::new(x, align_in(v_area, f.y, h, f.v_align), w, h),
            f,
            ctx.doc.settings.effective_compat_mode() >= 15,
            h_area.0 - legacy,
            &obstacles,
        );
        // Like Word, a table that doesn't fit below the text before it moves to the next page with
        // its anchor: one placed relative to the paragraph when it would run off the page, one
        // placed on the page or margin when it would also cover the text already on the page.
        let moves = if f.v_rel == Anchor::Paragraph {
            r.bottom() > pb.bottom + 0.01
        } else {
            let covers_text = pb.page().is_some_and(|page| page.items.iter().any(|item| placed_intersects(item, &r)));
            covers_text && pb.y + h > pb.bottom + 0.01
        };
        if attempt == 0 && moves && !pb.at_top() {
            pb.advance(block, body_top);
            continue;
        }
        if let Some(pg) = pb.page() {
            let mut y = r.y;
            for row in &tl.rows {
                for it in &row.items {
                    let mut it = it.clone();
                    it.translate(r.x, y);
                    pg.items.push(it);
                }
                y += row.height;
            }
            pg.float_tables.push(Path::top(block));
        }
        let area = r.inset(-dl, -dt, -dr, -db);
        pb.excl.push((area, false, None, WrapText::BothSides, AreaKind::Table));
        pb.float_tables.push(area);
        return;
    }
}

fn placed_intersects(item: &Placed, rect: &Rect) -> bool {
    match item {
        Placed::Lines { para, l0, l1, x, y, .. } => para.lines.get(*l0..*l1).is_some_and(|lines| {
            lines.iter().enumerate().any(|(offset, line)| {
                if para.label.is_some() && *l0 + offset == 0 {
                    return Rect::new(x + line.left, y + line.top, line.right - line.left, line.height).intersects(rect);
                }
                para.clusters.get(line.c0..line.c1).is_some_and(|clusters| {
                    clusters.iter().enumerate().any(|(index, cluster)| {
                        if !matches!(
                            cluster.kind,
                            crate::para::ClKind::Text | crate::para::ClKind::Space | crate::para::ClKind::Tab | crate::para::ClKind::Object(_)
                        ) {
                            return false;
                        }
                        let ci = line.c0 + index;
                        let Some(left) = line.cl_left(ci) else { return false };
                        let Some(right) = line.cl_right(ci) else { return false };
                        Rect::new(x + left, y + line.top, right - left, line.height).intersects(rect)
                    })
                })
            })
        }),
        Placed::Fill { rect: bounds, .. }
        | Placed::Image { rect: bounds, .. }
        | Placed::Shape { rect: bounds, .. }
        | Placed::Graphic { rect: bounds, .. }
        | Placed::Cell { rect: bounds, .. }
        | Placed::Object { rect: bounds, .. }
        | Placed::Clip { rect: bounds, .. } => bounds.intersects(rect),
        Placed::Rule { x0, y0, x1, y1, .. } => Rect::new(x0.min(*x1), y0.min(*y1), (x1 - x0).abs(), (y1 - y0).abs()).intersects(rect),
    }
}

/// The area a floating table's `x` is measured in: its start and width on the page, as laid out
/// before an even page is mirrored (see [`float_rect`]).
fn float_table_h_area(pb: &PageBuilder, f: &TableFloat, mirror: bool) -> (f32, f32) {
    let s = pb.sect;
    let (left, _, shift) = page_frame(pb, mirror).sides();
    match f.h_rel {
        Anchor::Page => (-shift, s.page_w),
        Anchor::Margin => (left - shift, s.text_width()),
        _ => (pb.col_x(), pb.col_w()),
    }
}

/// A floating table's left edge on the page (`legacy`: how far left of an offset its edge stands,
/// [`table::float_offset_shift`]).
fn float_table_x(pb: &PageBuilder, w: f32, f: &TableFloat, legacy: f32, mirror: bool) -> f32 {
    let align = PageFrame::h_align(Some(&page_frame(pb, mirror)), f.h_align);
    let x = align_in(float_table_h_area(pb, f, mirror), f.x, w, align);
    if f.h_align.is_none() { x - legacy } else { x }
}

/// Limit extra fit checks for complex contours, independently of the rectangular fallback.
const MAX_CONTOUR_PROBES: usize = 16;

struct FragmentStart {
    x: f32,
    top: f32,
    bottom: f32,
}

/// Place a fragment beside body drawings, returning its x and a lower boundary if a later
/// obstruction shortens it. All rows and repeated headers in the fragment share this x.
fn inline_fragment(
    ctx: &mut Ctx,
    pb: &mut PageBuilder,
    table: (&table::TableLayout, usize),
    remaining: f32,
    first: (f32, f32),
    table_start: bool,
) -> Option<(f32, f32)> {
    let start = fit_inline_fragment(ctx, pb, table, remaining, first, (pb.y, None), table_start)?;
    pb.y = start.top;
    Some((start.x, start.bottom))
}

/// Find space from a proposed start. Continuing in the same region requires the existing x.
fn fit_inline_fragment(
    ctx: &mut Ctx,
    pb: &PageBuilder,
    (table, block): (&table::TableLayout, usize),
    remaining: f32,
    (first, leading): (f32, f32),
    (start_y, fixed_x): (f32, Option<f32>),
    table_start: bool,
) -> Option<FragmentStart> {
    let left = pb.col_x();
    let right = left + pb.col_w();
    let preferred = fixed_x.unwrap_or(left + table.x);
    // The ordinary position can have a legacy outdent or extend past the column. A new position
    // selected to fit beside the drawing must fit inside the column itself.
    let (paint_left, paint_right) = table.border_bounds;
    let (preferred_left, preferred_right) = (preferred + paint_left, preferred + paint_right);
    let bounds = (left.min(preferred_left), right.max(preferred_right));
    let bottom = pb.bottom;
    // Search using the full painted band after a drawing boundary. Keep the ordinary row
    // origin at the top of an unobstructed column, including the oversized-row fallback.
    let clearance_at = |y| if fixed_x.is_some() || y > start_y { leading } else { 0.0 };
    let height_at = |y: f32| {
        let clearance = clearance_at(y);
        (remaining + clearance).min((bottom - y).max(first + clearance)).max(0.01)
    };
    let mut y = start_y;
    let reaches_column = |r: &Rect| r.right() > bounds.0 && r.x < bounds.1;
    let hits = |r: &Rect, y: f32, height: f32| reaches_column(r) && r.bottom() > y && r.y < y + height;
    let drawing = |kind: AreaKind| matches!(kind, AreaKind::Object | AreaKind::Tight);
    // A drawing anchored after the table, known early because it reaches above its anchor, only
    // moves the table where it already covers the top of the table's first start. After a page,
    // column or drawing break the table's rows stay put: moving them would push the anchor down,
    // and the drawing with it.
    let early = pb.early.get(&pb.pages.len().saturating_sub(1)).map_or(&[][..], Vec::as_slice);
    let applies =
        |i: usize, r: &Rect, y: f32| i >= pb.seeded || (table_start && r.y <= y + 0.01) || early.get(i).is_none_or(|(anchor, ..)| *anchor <= block);
    if fixed_x.is_none() && !pb.excl.iter().enumerate().any(|(i, (r, _, _, _, kind))| drawing(*kind) && applies(i, r, y) && hits(r, y, height_at(y)))
    {
        return None;
    }

    let page_wraps = body_wraps(ctx, pb);
    let fixed_count = page_wraps.len() - pb.excl.len();
    let mut all: Vec<WrapArea> = Vec::new();
    let mut contour_edges = None;
    let (mut prefix_probes, mut resume_probes) = (MAX_CONTOUR_PROBES, MAX_CONTOUR_PROBES);
    for _ in 0..64 {
        if fixed_x.is_some() && y >= bottom {
            return None;
        }
        // `y` only moves down, so areas only join the ones that apply.
        let known = all.len();
        all.clear();
        all.extend(
            page_wraps.iter().enumerate().filter(|(i, (r, ..))| i.checked_sub(fixed_count).is_none_or(|k| applies(k, r, y))).map(|(_, a)| a.clone()),
        );
        if all.len() != known {
            contour_edges = None;
        }
        // Head and foot areas precede the builder's body exclusions. Keep the established downward
        // fallback if a fixed exclusion obstructs the ordinary start, but subtract fixed areas from
        // the side spans too: their near edge can block a position without blocking the entire span.
        let (other, body) = all.split_at(fixed_count);
        let fixed = other.iter().chain(body.iter().filter(|(_, _, _, _, kind)| !drawing(*kind)));
        let height = height_at(y);
        let row_top = y + clearance_at(y);
        let fixed_blocks = |height: f32| {
            fixed.clone().any(|(r, top_bottom, ..)| hits(r, y, height) && (*top_bottom || (r.right() > preferred_left && r.x < preferred_right)))
        };
        // Fixed head and foot areas cut rectangular holes in a side span. Preserve the
        // drawing's own contour and wrap side for the areas from the body.
        let mut exclusions = rel_exclusions(other, 0.0, y, 0.0);
        for area in &mut exclusions {
            area.contour = None;
            area.side = WrapText::BothSides;
        }
        exclusions.extend(rel_exclusions(body, 0.0, y, 0.0));
        let fit = |height: f32| {
            if fixed_x.is_none() && fixed_blocks(height) {
                return None;
            }
            let spans = block_spans(&exclusions, height, bounds).ok()?;
            if spans.iter().any(|&(a, b)| a <= preferred_left && preferred_right <= b) {
                return Some(preferred);
            }
            if fixed_x.is_some() {
                return None;
            }
            spans
                .into_iter()
                .filter_map(|(a, b)| {
                    let lo = a.max(left) - paint_left;
                    let hi = b.min(right) - paint_right;
                    (lo <= hi).then(|| preferred.clamp(lo, hi))
                })
                .min_by(|a, b| (a - preferred).abs().total_cmp(&(b - preferred).abs()))
        };
        if let Some(x) = fit(height) {
            return Some(FragmentStart { x, top: row_top, bottom: f32::INFINITY });
        }

        // If a lower obstruction rules out the whole band, keep the largest usable prefix
        // above it. The row placer treats that boundary like the end of a column.
        let min_height = (first + clearance_at(y)).min(height);
        if fixed_x.is_none() && fixed_blocks(min_height) {
            return None;
        }
        let mut boundaries: Vec<f32> =
            all.iter().filter(|(r, ..)| reaches_column(r) && r.y > y && r.y - y >= min_height && r.y - y < height).map(|(r, ..)| r.y).collect();
        boundaries.sort_by(|a, b| b.total_cmp(a));
        boundaries.dedup();
        let rectangular_prefix = boundaries.into_iter().find_map(|boundary| fit(boundary - y).map(|x| (x, boundary)));
        // Unlike a rectangle, an outline can start blocking usable width partway down.
        // Test its geometric edge with the same span and side rules. Leave the row-fit
        // tolerance between the cut and the inclusive contour edge.
        let (cuts, resumes) = contour_edges.get_or_insert_with(|| contour_fragment_edges(body, bounds));
        let contour_prefix = cuts
            .iter()
            .rev()
            .copied()
            .filter(|&cut| cut - y >= min_height && cut - y < height && rectangular_prefix.is_none_or(|(_, end)| cut > end))
            .take(prefix_probes)
            .find_map(|cut| {
                prefix_probes -= 1;
                fit(cut - y).map(|x| (x, cut))
            });
        if let Some((x, boundary)) = contour_prefix.or(rectangular_prefix) {
            return Some(FragmentStart { x, top: row_top, bottom: boundary });
        }

        // Try the first edge that can return space. An outline can narrow within its
        // bounding box, so a same-column continuation can fit there at its existing x.
        let areas = if fixed_x.is_some() { all.as_slice() } else { body };
        let rectangular_resume = areas
            .iter()
            .filter(|(r, _, _, _, kind)| (fixed_x.is_some() || drawing(*kind)) && hits(r, y, height))
            .map(|(r, ..)| r.bottom())
            .reduce(f32::min);
        let contour_resume = resumes.get(resumes.partition_point(|&edge| edge <= y)).copied();
        if let Some(edge) = contour_resume.filter(|&edge| resume_probes > 0 && rectangular_resume.is_some_and(|end| edge < end)) {
            resume_probes -= 1;
            y = edge;
        } else {
            y = rectangular_resume?;
        }
    }
    None
}

/// Candidate ends and starts inside body contours. Header/footer contours are treated
/// as rectangles by the span calculation, so only body exclusions supply interior edges.
fn contour_fragment_edges(body: &[WrapArea], (left, right): (f32, f32)) -> (Vec<f32>, Vec<f32>) {
    let (mut cuts, mut resumes): (Vec<_>, Vec<_>) = body
        .iter()
        .filter(|(r, ..)| r.right() > left && r.x < right)
        .filter_map(|(r, _, contour, _, _)| contour.as_deref().map(|c| (r, c)))
        .flat_map(|(r, c)| c.band_edges(r.y).map(move |(cut, resume)| ((cut - 0.01).max(r.y), (resume + 0.01).min(r.bottom()))))
        .unzip();
    cuts.sort_by(f32::total_cmp);
    cuts.dedup();
    resumes.sort_by(f32::total_cmp);
    resumes.dedup();
    (cuts, resumes)
}

/// Move `pb.y` below floating objects in the way of the table's ordinary `x0..x1` position.
fn below_floats(ctx: &mut Ctx, pb: &mut PageBuilder, x0: f32, x1: f32) {
    pb.y = below(&body_wraps(ctx, pb), pb.y, x0, x1);
}

/// `y`, moved below the wrap areas in `excl` in the way of something spanning `x0..x1` that
/// starts there.
pub(crate) fn below(excl: &[WrapArea], mut y: f32, x0: f32, x1: f32) -> f32 {
    for _ in 0..64 {
        let in_the_way = excl.iter().filter(|(r, ..)| r.y <= y + 0.01 && r.bottom() > y && r.x < x1 && r.right() > x0);
        let Some(bottom) = in_the_way.map(|(r, ..)| r.bottom()).reduce(f32::max) else { break };
        y = bottom;
    }
    y
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Document, Paragraph, work};
    use wordcraft_doc::Table;
    use wordcraft_doc::props::{Border, BorderStyle, Borders, VAlign, VMerge};

    fn full_table_start_need(ctx: &mut Ctx, t: &wordcraft_doc::Table, block: usize, width: f32) -> f32 {
        let headers = t.rows.iter().take_while(|r| r.props.header).count();
        let legacy_headers_only = headers > 0 && ctx.doc.settings.effective_compat_mode() < wordcraft_doc::COMPAT_MODE_CURRENT;
        let (counters, eq_count) = (ctx.counters.clone(), ctx.eq_count);
        let tl = table::layout_table(ctx, StoryRef::Body, t, &[block as u32], width, 1, false);
        (ctx.counters, ctx.eq_count) = (counters, eq_count);
        start_need_from_layout(ctx.doc, t, &tl, headers, legacy_headers_only)
    }

    fn make_long_table(rows: usize, headers: usize, fixed: bool) -> Table {
        let mut t = Table::new(rows, 1, 468.0);
        t.props.fixed = fixed;
        let b = Some(Border { style: BorderStyle::Single, width: 1.0, color: None, space: 0.0 });
        t.props.borders = Some(Borders { top: b, bottom: b, left: b, right: b, between: b, inside_v: b });
        for (ri, row) in t.rows.iter_mut().enumerate() {
            row.props.header = ri < headers;
            let text = if ri < headers { format!("Header {ri}") } else { format!("Row {ri} {}", "word ".repeat(30)) };
            row.cells[0].blocks = vec![wordcraft_doc::para_block(Paragraph::with_text(&text, Default::default()))];
        }
        t
    }

    /// `table_start_need` lays out only the rows it inspects instead of assembling every row of
    /// a long table (#8304).
    #[test]
    fn table_start_need_lays_out_only_needed_rows() {
        crate::test_fonts();
        for fixed in [true, false] {
            let mut doc = Document::new();
            let t = make_long_table(200, 1, fixed);
            doc.body = vec![wordcraft_doc::para_block(Paragraph::with_text("Heading", Default::default())), Arc::new(wordcraft_doc::Block::Table(t))];
            let Some(wordcraft_doc::Block::Table(t)) = doc.body.get(1).map(|b| &**b) else { panic!("no table") };

            let (mut need, mut need_steps, mut cached_paras) = (0.0, 0, 0);
            crate::pass::with_flow_page(&doc, |ctx, _| {
                need_steps = work::count(|| need = table_start_need(ctx, t, 1, 468.0));
                cached_paras = ctx.cache.paras.len();
            });
            assert_eq!(cached_paras, 2, "fixed={fixed}: expected only header + first body row laid out, cached {cached_paras} paras");

            let (mut full, mut full_steps) = (0.0, 0);
            crate::pass::with_flow_page(&doc, |ctx, _| {
                full_steps = work::count(|| full = full_table_start_need(ctx, t, 1, 468.0));
            });
            assert!((need - full).abs() < 0.01, "fixed={fixed}: need={need}, full={full}");
            assert!(need_steps * 5 < full_steps, "fixed={fixed}: prefix look-ahead took {need_steps} steps vs full {full_steps}");
        }
    }

    /// Prefix table layout matches full-table layout across header counts, compatibility modes,
    /// bottom borders, and vertical merges spanning past the first body row.
    #[test]
    fn table_start_need_matches_full_layout_on_edge_cases() {
        crate::test_fonts();
        let cases: Vec<(u32, Table)> = vec![
            (wordcraft_doc::COMPAT_MODE_CURRENT, make_long_table(0, 0, true)),
            (wordcraft_doc::COMPAT_MODE_CURRENT, make_long_table(2, 2, true)),
            (wordcraft_doc::COMPAT_MODE_CURRENT, make_long_table(6, 0, false)),
            (wordcraft_doc::COMPAT_MODE_CURRENT, make_long_table(6, 2, false)),
            (wordcraft_doc::LEGACY_COMPAT_MODE, make_long_table(6, 2, true)),
            (wordcraft_doc::LEGACY_COMPAT_MODE, make_long_table(6, 0, true)),
            {
                // Tall vertical merge starting in a header row and ending past the prefix: must
                // not inflate the prefix's last row.
                let mut t = make_long_table(5, 1, true);
                t.rows[0].cells[0].props.vmerge = VMerge::Restart;
                t.rows[0].cells[0].blocks = vec![wordcraft_doc::para_block(Paragraph::with_text(&"line\n".repeat(12), Default::default()))];
                t.rows[1].cells[0].props.vmerge = VMerge::Continue;
                t.rows[2].cells[0].props.vmerge = VMerge::Continue;
                (wordcraft_doc::COMPAT_MODE_CURRENT, t)
            },
            {
                // First body row starts a bottom-aligned vertical merge across later rows.
                let mut t = make_long_table(5, 1, true);
                t.rows[1].cells[0].props.vmerge = VMerge::Restart;
                t.rows[1].cells[0].props.valign = Some(VAlign::Bottom);
                t.rows[1].cells[0].blocks = vec![wordcraft_doc::para_block(Paragraph::with_text(&"word ".repeat(50), Default::default()))];
                t.rows[2].cells[0].props.vmerge = VMerge::Continue;
                t.rows[3].cells[0].props.vmerge = VMerge::Continue;
                (wordcraft_doc::COMPAT_MODE_CURRENT, t)
            },
        ];

        for (i, (compat, t)) in cases.into_iter().enumerate() {
            let mut doc = Document::new();
            doc.settings.compat_mode = Some(compat);
            doc.body = vec![wordcraft_doc::para_block(Paragraph::with_text("Heading", Default::default())), Arc::new(wordcraft_doc::Block::Table(t))];
            let Some(wordcraft_doc::Block::Table(t)) = doc.body.get(1).map(|b| &**b) else { panic!("no table") };

            let mut got = 0.0;
            crate::pass::with_flow_page(&doc, |ctx, _| got = table_start_need(ctx, t, 1, 468.0));
            let mut want = 0.0;
            crate::pass::with_flow_page(&doc, |ctx, _| want = full_table_start_need(ctx, t, 1, 468.0));
            assert!((got - want).abs() < 0.001, "case {i}: got={got}, want={want}");
        }
    }

    /// The room a first row that splits needs is the least it can start in, within the placement
    /// checks' slack: the row starts in the room the kept paragraph's check leaves it (the need
    /// less that check's 0.01 pt of slack), and not in a little less, so a paragraph kept with the
    /// table goes over only when the table couldn't have started under it (#8449).
    #[test]
    fn table_start_need_of_split_row_is_the_least_room_it_starts_in() {
        crate::test_fonts();
        for words in (300..=900).step_by(60) {
            let mut t = make_long_table(2, 0, true);
            t.rows[0].cells[0].blocks = vec![wordcraft_doc::para_block(Paragraph::with_text(&"word ".repeat(words), Default::default()))];
            let mut doc = Document::new();
            doc.body = vec![wordcraft_doc::para_block(Paragraph::with_text("Caption", Default::default())), Arc::new(wordcraft_doc::Block::Table(t))];
            let Some(wordcraft_doc::Block::Table(t)) = doc.body.get(1).map(|b| &**b) else { panic!("no table") };

            let (mut need, mut starts_at, mut starts_below) = (0.0, false, true);
            crate::pass::with_flow_page(&doc, |ctx, _| {
                need = table_start_need(ctx, t, 1, 468.0);
                let tl = table::layout_table(ctx, StoryRef::Body, t, &[1], 468.0, 1, false);
                let laid = tl.rows.first().expect("a first row");
                assert!(need < laid.height, "{words} words: the row should split, need {need} of {}", laid.height);
                starts_at = row_can_start(ctx.doc, &t.rows[0], laid, need - 0.01, f32::MAX, false);
                starts_below = row_can_start(ctx.doc, &t.rows[0], laid, need - 0.015, f32::MAX, false);
            });
            assert!(starts_at, "{words} words: the row can't start in the room a kept paragraph leaves it, {need}");
            assert!(!starts_below, "{words} words: the row starts in less room than its need, {need}");
        }
    }
}
