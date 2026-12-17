use super::boxes::{BoxInput, clear_of_float_tables, layout_box};
use super::ctx::{Ctx, with_pct_base};
use super::floats::{AreaKind, WrapArea, align_in, body_wraps};
use super::flow::again;
use super::headers::{begins_section, header_items_cap, header_table_areas, placed_cost};
use super::notes::table_notes;
use super::page::{PageBuilder, PageFrame, page_frame};
use super::placed::Placed;
use super::{Anchor, Arc, HeightRule, Path, Rect, StoryRef, TableFloat, TextDirection, ViewMode, WrapText, table};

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
/// page, so the paragraph keeps with them only.
pub(crate) fn table_start_need(ctx: &mut Ctx, t: &wordcraft_doc::Table, block: usize, width: f32) -> f32 {
    let headers = t.rows.iter().take_while(|r| r.props.header).count();
    let legacy_headers_only = headers > 0 && ctx.doc.settings.effective_compat_mode() < wordcraft_doc::COMPAT_MODE_CURRENT;
    let prefix = if legacy_headers_only {
        headers
    } else if let Some(row) = t.rows.get(headers) {
        let unsplittable = row.props.cant_split || (row.props.height_rule == HeightRule::Exact && row.props.height.is_some_and(|h| h > 0.0));
        let extra = if unsplittable { 0 } else { table::merge_rows_after(t, headers) };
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

fn start_need_from_layout(
    doc: &wordcraft_doc::Document,
    t: &wordcraft_doc::Table,
    tl: &table::TableLayout,
    headers: usize,
    legacy_headers_only: bool,
) -> f32 {
    // The kept paragraph precedes the table, so the table isn't at the top of the page (#8395).
    let head = table_space(t.props.space_before) + tl.rows.iter().take(headers).map(|r| r.height).sum::<f32>();
    if legacy_headers_only {
        // With the border below the last of them, as `place_table` places them.
        return head + tl.rows.get(headers - 1).map_or(0.0, |r| r.edge);
    }
    let (Some(row), Some(laid)) = (t.rows.get(headers), tl.rows.get(headers)) else { return head };
    // ponytail: bisection assumes starting a row gets no harder with more room.
    let (mut lo, mut hi) = (0.0f32, laid.height + laid.edge);
    for _ in 0..12 {
        let mid = (lo + hi) / 2.0;
        if row_can_start(doc, row, laid, mid, f32::MAX) {
            hi = mid;
        } else {
            lo = mid;
        }
    }
    head + hi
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
    for al in row.cells.iter().filter_map(|c| c.align.as_ref()) {
        shift.get_mut(al.content.clone()).into_iter().flatten().for_each(|d| *d = al.dy);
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

/// Page-bottom of a head part's last line (mirrors [`split_lines_at`]'s straddle test).
fn head_bottom(head: &Placed) -> Option<f32> {
    if let Placed::Lines { para, l0, l1, y, .. } = head {
        let base = para.lines.get(*l0).map(|l| l.top).unwrap_or(0.0);
        para.lines.get(l1.saturating_sub(1)).map(|l| y + l.top - base + l.height)
    } else {
        None
    }
}

/// The base each group of held tails continues from: the top its first tail was split from,
/// keyed by the tails' table-relative `x`. One merged cell's paragraphs share their `x`, so
/// its tails keep their spacing; adjacent merges continue each from their own base, so a
/// later-starting merge isn't lifted above its own band by a neighbour's.
fn carry_bases(items: &[Placed]) -> Vec<(f32, f32)> {
    let mut bases: Vec<(f32, f32)> = Vec::new();
    for it in items {
        let Placed::Lines { x: lx, y, .. } = it else { continue };
        if !bases.iter().any(|&(gx, _)| (lx - gx).abs() < 0.01) {
            bases.push((*lx, *y));
        }
    }
    bases
}

/// The base for a held tail at table-relative `x` (0 when its group is unknown).
fn carry_base_for(bases: &[(f32, f32)], lx: f32) -> f32 {
    bases.iter().find(|&&(gx, _)| (lx - gx).abs() < 0.01).map(|&(_, b)| b).unwrap_or(0.0)
}

/// Split a grown merge-end row whose own content fits but whose lumped height does not: its
/// growth is phantom (the merged lines live in the start row and already flow past the page
/// via `held`), so a line split finds nothing to move and the row would move on whole,
/// leaving the page's rest empty. Word instead ends the row's first part at the last merged
/// line fully above the bottom (measured in Word: a 134pt end row at 86pt of room splits
/// 80 + 54 instead of moving whole). `heads` are this page's remembered straddles
/// (`table`-relative line `x` to head page-bottom); `row_top` is where the part would start.
fn phantom_merge_split(row: &table::RowLayout, cut: f32, row_top: f32, heads: &[(f32, f32)]) -> Option<(table::RowLayout, table::RowLayout)> {
    if row.merge.ends.is_empty() || !(cut > 0.0 && cut < row.height) {
        return None;
    }
    // Turned text reports no content end but takes room: leave such rows to the real split.
    if row.items.iter().any(|it| it.turned_bounds().is_some()) {
        return None;
    }
    let own = row.cells.iter().filter_map(|c| c.end).fold(0.0, f32::max);
    if own > cut + 0.01 {
        return None;
    }
    // Word only splits for a short own block: with 188pt of own text it still splits, with
    // 196pt it moves the row on whole. Between those the verdict is unprobed; 192 is the
    // midpoint. (Relative candidates all failed: own/room 0.81 splits, own/growth 1.7
    // splits, part1 295 splits; only absolute own fits.)
    if own > 192.0 {
        return None;
    }
    let mut part1 = own.max(4.0);
    let mut found = false;
    for &(sx, sw) in &row.merge.ends {
        for &(lx, hb) in heads {
            if lx >= sx - 0.01 && lx < sx + sw - 0.01 {
                part1 = part1.max(hb - row_top);
                found = true;
            }
        }
    }
    if !found {
        return None;
    }
    let part1 = part1.min(cut);
    if !(part1 > 0.0 && part1 < row.height) {
        return None;
    }
    // Areas outside the original merge spans (the merge ends and the unmerged cells) end at
    // the part; continuing spans keep their height for `place` to clip at the page bottom.
    let unspanned = |rect: &Rect| !row.merge.spans.iter().any(|&(sx, sw)| (rect.x - sx).abs() < 0.01 && (rect.w - sw).abs() < 0.01);
    let mut a = Vec::with_capacity(row.items.len());
    // The continuation keeps the vertical rules' segments below the split, shifted to its top,
    // as in `split_row_with`; the row's own content all stays in the first part.
    let mut b = Vec::new();
    for it in &row.items {
        match it {
            Placed::Fill { rect, .. } | Placed::Clip { rect, .. } | Placed::Cell { rect, .. } if unspanned(rect) && rect.bottom() > part1 => {
                let mut it = it.clone();
                if let Placed::Fill { rect, .. } | Placed::Clip { rect, .. } | Placed::Cell { rect, .. } = &mut it {
                    rect.h = (part1 - rect.y).max(0.0);
                }
                a.push(it);
            }
            Placed::Rule { x0, y0, x1, y1, border } => {
                if (y0 - y1).abs() < 0.01 {
                    if *y0 <= 0.01 {
                        a.push(it.clone());
                    } else if *y0 >= row.height - 0.01 {
                        a.push(Placed::Rule { x0: *x0, y0: part1, x1: *x1, y1: part1, border: *border });
                    } else if *y0 <= part1 {
                        a.push(it.clone());
                    }
                } else {
                    let (t, bt) = (y0.min(*y1), y0.max(*y1));
                    if t < part1 {
                        a.push(Placed::Rule { x0: *x0, y0: t, x1: *x1, y1: bt.min(part1), border: *border });
                    }
                    if bt > part1 {
                        b.push(Placed::Rule { x0: *x0, y0: (t - part1).max(0.0), x1: *x1, y1: bt - part1, border: *border });
                    }
                }
            }
            _ => a.push(it.clone()),
        }
    }
    let height = row.height - part1;
    Some((
        table::RowLayout {
            height: part1,
            items: a,
            bottom: row.bottom,
            edge: 0.0,
            cells: row.cells.clone(),
            // Every merge in the row runs on from this part, those ending in the row too.
            merge: table::MergeEdges {
                top: row.merge.top.clone(),
                end: table::at_y(&row.merge.end, part1),
                spans: [row.merge.spans.as_slice(), &row.merge.ends].concat(),
                ends: Vec::new(),
            },
        },
        table::RowLayout {
            height,
            items: b,
            bottom: row.bottom,
            edge: row.edge,
            cells: Vec::new(),
            merge: table::MergeEdges {
                top: table::shorter(&row.merge.top, part1),
                end: table::at_y(&row.merge.end, height),
                spans: row.merge.spans.clone(),
                ends: row.merge.ends.clone(),
            },
        },
    ))
}

/// Split an overlong phantom continuation (a grown merge-end row's contentless rest, taller
/// than the room on a fresh page) at `cut`: its borders and fills tile the pages while the
/// merge's text paginates via `held`. `split_row` takes nothing from a row without cells and
/// the cleared merge heads allow no second phantom split, so without this the whole
/// continuation lands on one page and the text left held is flushed below it instead of
/// continuing. The rest stays contentless with its merges, so it splits again the same way.
fn split_phantom_continuation(row: &table::RowLayout, cut: f32) -> Option<(table::RowLayout, table::RowLayout)> {
    if !row.cells.is_empty() || row.merge.ends.is_empty() || !(cut > 0.0 && cut < row.height) {
        return None;
    }
    let mut a = Vec::with_capacity(row.items.len());
    let mut b = Vec::new();
    for it in &row.items {
        match it {
            // Areas tile the pages (a continuation carries none today; its backgrounds come
            // through `merge.top`).
            Placed::Fill { rect, .. } | Placed::Cell { rect, .. } => {
                if rect.y < cut {
                    let mut it = it.clone();
                    if let Placed::Fill { rect, .. } | Placed::Cell { rect, .. } = &mut it {
                        rect.h = (rect.bottom().min(cut) - rect.y).max(0.0);
                    }
                    a.push(it);
                }
                if rect.bottom() > cut {
                    let mut it = it.clone();
                    if let Placed::Fill { rect, .. } | Placed::Cell { rect, .. } = &mut it {
                        let top = (rect.y - cut).max(0.0);
                        rect.h = (rect.bottom() - cut - top).max(0.0);
                        rect.y = top;
                    }
                    b.push(it);
                }
            }
            Placed::Rule { x0, y0, x1, y1, border } => {
                if (y0 - y1).abs() < 0.01 {
                    // Horizontal: both fragments close (a continuation carries none today).
                    if *y0 <= 0.01 {
                        a.push(it.clone());
                        b.push(Placed::Rule { x0: *x0, y0: 0.0, x1: *x1, y1: 0.0, border: *border });
                    } else if *y0 >= row.height - 0.01 {
                        a.push(Placed::Rule { x0: *x0, y0: cut, x1: *x1, y1: cut, border: *border });
                        b.push(Placed::Rule { x0: *x0, y0: row.height - cut, x1: *x1, y1: row.height - cut, border: *border });
                    } else if *y0 <= cut {
                        a.push(it.clone());
                    } else {
                        b.push(Placed::Rule { x0: *x0, y0: y0 - cut, x1: *x1, y1: y1 - cut, border: *border });
                    }
                } else {
                    let (t, bt) = (y0.min(*y1), y0.max(*y1));
                    if t < cut {
                        a.push(Placed::Rule { x0: *x0, y0: t, x1: *x1, y1: bt.min(cut), border: *border });
                    }
                    if bt > cut {
                        b.push(Placed::Rule { x0: *x0, y0: (t - cut).max(0.0), x1: *x1, y1: bt - cut, border: *border });
                    }
                }
            }
            // A continuation carries no content; anything else stays in the first part.
            _ => a.push(it.clone()),
        }
    }
    let height = row.height - cut;
    Some((
        table::RowLayout {
            height: cut,
            items: a,
            bottom: row.bottom,
            edge: 0.0,
            cells: Vec::new(),
            // Every merge in the row runs on from this part, those ending in the row too.
            merge: table::MergeEdges {
                top: row.merge.top.clone(),
                end: table::at_y(&row.merge.end, cut),
                spans: [row.merge.spans.as_slice(), &row.merge.ends].concat(),
                ends: Vec::new(),
            },
        },
        table::RowLayout {
            height,
            items: b,
            bottom: row.bottom,
            edge: row.edge,
            cells: Vec::new(),
            merge: table::MergeEdges {
                top: table::shorter(&row.merge.top, cut),
                end: table::at_y(&row.merge.end, height),
                spans: row.merge.spans.clone(),
                ends: row.merge.ends.clone(),
            },
        },
    ))
}

fn row_can_start(doc: &wordcraft_doc::Document, row: &wordcraft_doc::Row, laid: &table::RowLayout, room: f32, page_height: f32) -> bool {
    // Whole, the row needs the border below it too, as `place_table` places it.
    if laid.height + laid.edge <= room + 0.01 {
        return true;
    }
    if row.props.header || row.props.cant_split || (row.props.height_rule == HeightRule::Exact && row.props.height.is_some_and(|h| h > 0.0)) {
        return false;
    }
    if row.props.height_rule == HeightRule::AtLeast && row.props.height.is_some_and(|h| h > room + 0.01 && h <= page_height + 0.01) {
        return false;
    }
    split_keeping_nested(doc, laid, room).is_some()
}

pub(crate) fn place_table(ctx: &mut Ctx, pb: &mut PageBuilder, t: &wordcraft_doc::Table, block: usize, body_top: f32) {
    pb.prev = None;
    // A page break before the first row's paragraph moves the whole table to a new page, as
    // Word does (and as an ODT table starting a page opens). Before the table is laid out, so
    // its cells' fields (PAGE) are those of the page it lands on.
    let first = t.rows.first().and_then(|r| r.cells.first()).and_then(|c| c.blocks.first()).and_then(|b| b.as_para());
    if t.props.float.is_none() && !pb.at_top() && !pb.web && first.is_some_and(|p| ctx.doc.styles.resolve_para(&p.props).page_break_before) {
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
    // A table in the text flow starts below the floating objects in its way.
    below_floats(ctx, pb, pb.col_x() + tl.x, pb.col_x() + tl.x + tl.width);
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
    let repeated_height: f32 = header_rows.iter().filter_map(|i| tl.rows.get(*i)).map(|r| r.height).sum();
    // The page of the last body row placed, and the closing borders of its merges that run on
    // (drawn if the next row starts a new page).
    let last_page = std::cell::Cell::new((0u32, usize::MAX));
    // Where the items of this table's rows on the page and column start; none before a row is placed.
    let page_from = std::cell::Cell::new(None::<usize>);
    let pending_end: std::cell::RefCell<Vec<Placed>> = std::cell::RefCell::new(Vec::new());
    let pending_spans: std::cell::RefCell<Vec<(f32, f32)>> = std::cell::RefCell::new(Vec::new());
    let in_spans = |spans: &[(f32, f32)], rect: &Rect| spans.iter().any(|&(sx, sw)| (rect.x - sx).abs() < 0.01 && (rect.w - sw).abs() < 0.01);
    // The lines of a vertically merged cell that run past the bottom of the page its merge
    // starts on: Word continues them at the top of the merge's part on the next page (measured
    // in Word with a merged cell of 450 characters over three rows at a page's foot). Their `x`
    // is relative to the table origin (the carry path rebases it onto its own column) and
    // their `y` the top they were split from (the carry path continues each merge's first at
    // its top and keeps its others' distance from it).
    let held: std::cell::RefCell<Vec<Placed>> = std::cell::RefCell::new(Vec::new());
    // The lines actually displayed by each placed body row: merged lines split for the carry
    // path show only their head here, and carried heads (in no row's items) join them, so
    // footnote refs are collected from what's on the page.
    let shown: std::cell::RefCell<Vec<Placed>> = std::cell::RefCell::new(Vec::new());
    // Where that split left the head, per merged line's table-relative `x`: the page-bottom of
    // its last head line, for grown merge-end rows splitting on this same page (their lumped
    // height has no lines to split, so the row would move on whole instead). Cleared whenever
    // the page advances; only straddling merges (a head and a tail) are remembered.
    let merge_head_end: std::cell::RefCell<Vec<(f32, f32)>> = std::cell::RefCell::new(Vec::new());
    let place = |pb: &mut PageBuilder, row: &table::RowLayout, body: bool| {
        let (x, y) = (pb.col_x() + tl.x, pb.y);
        let limit = pb.bottom.max(y + row.height);
        // The merged cells' text only splits off when the row itself fits on the page.
        let cut = (body && !row.merge.spans.is_empty() && y + row.height <= pb.bottom + 0.01).then_some(pb.bottom);
        // A merged cell runs over the pages of its rows: on each its area is the rows there.
        let starts_page = body && last_page.get() != (pb.number, pb.col);
        if body {
            last_page.set((pb.number, pb.col));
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
        let carried: Vec<Placed> = if body && starts_page { std::mem::take(&mut *held.borrow_mut()) } else { Vec::new() };
        let page_bottom = pb.bottom;
        let mut tail_cover = 0.0f32;
        if let Some(pg) = pb.page() {
            if starts_page {
                page_from.set(Some(pg.items.len()));
            }
            // Held tails carry the top they were split from: each merge's first tail continues
            // at this row's top, its later ones keeping their distance from it; all rebase onto
            // this column.
            let bases = carry_bases(&carried);
            let mut carried_heads: Vec<Placed> = Vec::new();
            for mut it in carried {
                let lx_rel = match &it {
                    Placed::Lines { x: lx, .. } => *lx,
                    _ => f32::NAN,
                };
                if matches!(it, Placed::Lines { .. }) {
                    it.translate(x, y - carry_base_for(&bases, lx_rel));
                } else {
                    it.translate(0.0, y);
                }
                let (head, tail) = split_lines_at(it, page_bottom);
                if row.merge.ends.iter().any(|&(sx, sw)| lx_rel >= sx - 0.01 && lx_rel < sx + sw - 0.01) {
                    let b = head.as_ref().and_then(head_bottom).unwrap_or(y);
                    tail_cover = tail_cover.max(if tail.is_some() { b.max(page_bottom) } else { b });
                }
                shown.borrow_mut().extend(head.clone());
                carried_heads.extend(head);
                held.borrow_mut().extend(tail.map(|mut t| {
                    t.translate(-x, 0.0);
                    t
                }));
            }
            // Continuing shading and pictures go under the row's content and borders.
            // The merge's opening border still goes above the row.
            let top = if starts_page { row.merge.top.as_slice() } else { &[] };
            let is_background = |it: &&Placed| matches!(it, Placed::Fill { .. } | Placed::Clip { .. });
            let backgrounds = top.iter().filter(is_background);
            let rules = top.iter().filter(|it| !is_background(it));
            for it in backgrounds.chain(&row.items).chain(rules) {
                let mut it = it.clone();
                let is_merge = match &it {
                    Placed::Fill { rect, .. } | Placed::Clip { rect, .. } | Placed::Cell { rect, .. } => in_spans(&row.merge.spans, rect),
                    _ => false,
                };
                let merged_text = cut.is_some()
                    && matches!(&it, Placed::Lines { x: lx, turn, .. } if *turn == TextDirection::Horizontal
                        && row.merge.spans.iter().any(|&(sx, sw)| *lx >= sx - 0.01 && *lx < sx + sw - 0.01));
                let pre_x = match &it {
                    Placed::Lines { x: lx, .. } => Some(*lx),
                    _ => None,
                };
                it.translate(x, y);
                if merged_text && let Some(bottom) = cut {
                    let (head, tail) = split_lines_at(it, bottom);
                    if tail.is_some()
                        && let (Some(lx), Some(h)) = (pre_x, head.as_ref().and_then(head_bottom))
                    {
                        merge_head_end.borrow_mut().push((lx, h));
                    }
                    if body {
                        shown.borrow_mut().extend(head.clone());
                    }
                    pg.items.extend(head);
                    held.borrow_mut().extend(tail.map(|mut t| {
                        t.translate(-x, 0.0);
                        t
                    }));
                    continue;
                }
                // The merged cell's area ends at this page's bottom, #8872 / #9191.
                if is_merge
                    && let Placed::Fill { rect, .. } | Placed::Clip { rect, .. } | Placed::Cell { rect, .. } = &mut it
                    && rect.bottom() > limit
                {
                    rect.h = (limit - rect.y).max(0.0);
                }
                if body && matches!(it, Placed::Lines { .. }) {
                    shown.borrow_mut().push(it.clone());
                }
                pg.items.push(it);
            }
            // Carried merge text is content: it draws above the continuing backgrounds.
            pg.items.extend(carried_heads);
        }
        pb.y += row.height;
        // A merge's content never runs past its end row's band: cover a carried tail
        // ending in this row (measured in Word: a tail running 8.9pt past a 30.9pt part
        // extends it to the tail's end).
        pb.y = pb.y.max(tail_cover);
        pb.content_bottom = pb.content_bottom.max(pb.y);
    };
    // The page ends here: close the merges running on to the next one.
    let close_merges = |pb: &mut PageBuilder| {
        let end = std::mem::take(&mut *pending_end.borrow_mut());
        let spans = std::mem::take(&mut *pending_spans.borrow_mut());
        let bottom = pb.y;
        if let Some(pg) = pb.page() {
            // Only the merged cells' areas end with the last row on the page (#9191).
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
    };
    // Measured in Word: an at-least row's minimum height is reserved, not split. Where less room
    // than that is left on a page that already holds something, the row starts the next page
    // whole; a row taller than a page then splits from the top of that page.
    let short_of_min = |ri: usize, room: f32| {
        t.rows.get(ri).is_some_and(|r| r.props.height_rule == HeightRule::AtLeast && r.props.height.is_some_and(|h| h > room + 0.01))
    };
    // Whether row `ri`, kept with the rows after it (keep with next), moves on with them from a
    // page with `room` left at its top: the row the kept rows end on can't start below them there,
    // while all of them would fit on a page of `page_height` (under the repeated header rows).
    let kept_moves_on = |doc: &wordcraft_doc::Document, ri: usize, room: f32, page_height: f32| {
        kept.get(ri).is_some_and(|&(end, height)| {
            if end == ri {
                return false;
            }
            let (Some(next), Some(laid)) = (t.rows.get(end), tl.rows.get(end)) else { return false };
            height <= page_height + 0.01 && !row_can_start(doc, next, laid, room - height, page_height)
        })
    };
    // Like Word, repeated header rows don't stay alone at the bottom of a page: when the first row
    // after them can't start under them there, or starts there but moves on with the rows it is
    // kept with (#6870), the table starts on the next page. Before Word 2013 layout
    // (compatibility mode 15) they do (measured in modes 12 and 14).
    let first = header_rows.len();
    if !header_rows.is_empty()
        && ctx.doc.settings.effective_compat_mode() >= wordcraft_doc::COMPAT_MODE_CURRENT
        && !pb.at_top()
        && let Some(row) = tl.rows.get(first)
    {
        let room = pb.bottom - pb.y - tl.rows.iter().take(first).map(|r| r.height).sum::<f32>();
        let splittable = !t.rows.get(first).is_some_and(|r| r.props.cant_split);
        let alone = if row.height + row.edge > room + 0.01 {
            short_of_min(first, room) || !(splittable && split_keeping_nested(ctx.doc, row, room).is_some())
        } else {
            !pb.web && kept_moves_on(ctx.doc, first, room, pb.bottom - body_top - repeated_height)
        };
        if alone {
            pb.advance(block, body_top);
        }
    }
    // For the move-on rule, the table's own header rows at the top of a page leave it empty.
    let table_at_top = pb.at_top();
    for (ri, row) in tl.rows.iter().enumerate() {
        // Word never splits a row of an exact height: it moves on whole.
        let splittable = ri >= header_rows.len()
            && !t
                .rows
                .get(ri)
                .is_some_and(|r| r.props.cant_split || (r.props.height_rule == HeightRule::Exact && r.props.height.is_some_and(|h| h > 0.0)));
        // A Can't Split row (not an exact one) that is taller than a page splits where the page
        // ends, as in Word (measured with synthetic documents): it moves to a new page first
        // when it fits there, and only on a page it still doesn't fit does it break.
        let splits_when_too_tall = ri >= header_rows.len()
            && t.rows
                .get(ri)
                .is_some_and(|r| r.props.cant_split && !(r.props.height_rule == HeightRule::Exact && r.props.height.is_some_and(|h| h > 0.0)));
        let mut rest: Option<table::RowLayout> = None;
        // The row adjusted for where it lands, when a merge starting in it runs past the
        // end of that page (its text is drawn with this row, so it can't be aligned below it).
        let mut aligned: Option<table::RowLayout> = None;
        let has_merge = tl.has_adjustable_merge(ri);
        // On a new page holding only the repeated header rows.
        let mut fresh = false;
        // Nothing but this table's header rows above it on a page it started at the top of.
        let under_top_headers = ri == first && table_at_top;
        // Each pass places the part of the row that fits, then breaks the page.
        for _ in 0..1000 {
            if rest.is_none() && has_merge {
                let room = (pb.bottom - pb.y).max(0.0);
                aligned = tl.align_row_in(ctx, t, &[block as u32], ri, room);
            }
            let cur = rest.as_ref().or(aligned.as_ref()).unwrap_or(row);
            // A fitting kept row follows the next row when that row cannot start below it.
            // Move only the prefix's start; an oversized follower cannot separate its kept rows.
            let defer_kept = pb.y + cur.height <= pb.bottom + 0.01
                && !pb.web
                && !pb.at_top()
                && !fresh
                && rest.is_none()
                && ri.checked_sub(1).and_then(|prev| kept.get(prev)).is_none_or(|&(end, _)| end < ri)
                && kept_moves_on(ctx.doc, ri, pb.bottom - pb.y, pb.bottom - body_top - repeated_height);
            // A row another row follows needs room for the border below it too (measured in Word).
            if pb.y + cur.height + cur.edge <= pb.bottom + 0.01 && !defer_kept {
                break;
            }
            // An at-least row with less room than its minimum moves on whole, unless nothing
            // is above it on this page (moving on would gain nothing).
            let room = pb.bottom - pb.y;
            // Its first part on a page that already holds something leaves no cell empty
            // (#4272): moving on can give the cell room there.
            let first_part = rest.is_none() && !pb.at_top() && !fresh && !under_top_headers;
            let moves_on = first_part && short_of_min(ri, room);
            // A row that fits the room but for the border below it is still placed whole.
            let too_tall_to_keep = splits_when_too_tall && !first_part && cur.height > room + 0.01;
            let split = match ((splittable || too_tall_to_keep) && !moves_on && !defer_kept, first_part) {
                (false, _) => None,
                (true, true) => split_keeping_nested(ctx.doc, cur, room).or_else(|| phantom_merge_split(cur, room, pb.y, &merge_head_end.borrow())),
                // On a fresh page, a nested row taller than the room splits rather than overflowing.
                (true, false) => table::split_row(cur, nested_keep_cut(ctx.doc, cur, room))
                    .or_else(|| table::split_row(cur, room))
                    .or_else(|| phantom_merge_split(cur, room, pb.y, &merge_head_end.borrow()))
                    .or_else(|| split_phantom_continuation(cur, room)),
            };
            match split {
                Some((a, b)) => {
                    place(pb, &a, true);
                    let displayed = std::mem::take(&mut *shown.borrow_mut());
                    table_notes(ctx, pb, &displayed);
                    rest = Some(b);
                }
                // Like Word, a row that does not fit on an empty page, or under the header rows
                // repeated there, is placed anyway and runs into the bottom margin.
                None if pb.at_top() || fresh => break,
                None => {}
            }
            close_merges(pb);
            pb.advance(block, body_top);
            merge_head_end.borrow_mut().clear();
            // Repeat header rows, up to the layout's cap.
            if ri >= header_rows.len() && ctx.header_repeats.saturating_add(header_cost) <= header_cap {
                ctx.header_repeats = ctx.header_repeats.saturating_add(header_cost);
                for h in header_rows.iter().filter_map(|hr| tl.rows.get(*hr)) {
                    place(pb, h, false);
                }
            }
            fresh = true;
        }
        let last = rest.as_ref().or(aligned.as_ref()).unwrap_or(row);
        place(pb, last, true);
        let displayed = std::mem::take(&mut *shown.borrow_mut());
        table_notes(ctx, pb, &displayed);
    }
    // Lines still held when the table ends (no row followed on a new page) stay where they were
    // laid out rather than being lost: the first at the table's end, the rest keeping their
    // distance from it, rebased onto the table's column.
    let left: Vec<Placed> = std::mem::take(&mut *held.borrow_mut());
    let at = pb.y;
    let left_bases = carry_bases(&left);
    let left_x = pb.col_x() + tl.x;
    if !left.is_empty() {
        table_notes(ctx, pb, &left);
        if let Some(pg) = pb.page() {
            for mut it in left {
                let lx = match &it {
                    Placed::Lines { x: lx, .. } => Some(*lx),
                    _ => None,
                };
                if let Some(lx) = lx {
                    it.translate(left_x, at - carry_base_for(&left_bases, lx));
                } else {
                    it.translate(0.0, at);
                }
                pg.items.push(it);
            }
        }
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

/// Move `pb.y` below the floating objects in the way of something spanning `x0..x1` that
/// starts there (a table in the text flow doesn't wrap around them).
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

/// Lines `it` (placed) split at `bottom`: the lines that end above it, and the rest
/// starting at their own top, so the carry path keeps held tails' spacing. Anything else is
/// returned whole.
fn split_lines_at(it: Placed, bottom: f32) -> (Option<Placed>, Option<Placed>) {
    let Placed::Lines { story, path, para, l0, l1, x, y, turn } = it else { return (Some(it), None) };
    let base = para.lines.get(l0).map(|l| l.top).unwrap_or(0.0);
    let split = (l0..l1).find(|&k| para.lines.get(k).is_some_and(|l| y + l.top - base + l.height > bottom + 0.01)).unwrap_or(l1);
    if split >= l1 {
        return (Some(Placed::Lines { story, path, para, l0, l1, x, y, turn }), None);
    }
    let tail_top = para.lines.get(split).map(|l| y + l.top - base).unwrap_or(y);
    let tail = Placed::Lines { story, path: path.clone(), para: para.clone(), l0: split, l1, x, y: tail_top, turn };
    let head = (split > l0).then_some(Placed::Lines { story, path, para, l0, l1: split, x, y, turn });
    (head, Some(tail))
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
}
