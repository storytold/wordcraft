//! Normalize unreadable foreground colours on pasted external rich content (#8207).
//!
//! Browsers in Dark Mode (especially Safari/WebKit) often copy inline computed foreground colours
//! such as `rgb(255, 255, 255)` or `rgb(236, 236, 236)` without copying the ancestor container's
//! dark background. When pasted onto a light document page (or merged into an existing unshaded
//! paragraph or table cell), those theme-dependent colours become invisible. This module checks
//! each pasted run's resolved colour against the effective background it lands on and resets
//! unreadable colours to automatic (`None`, or `TextColor::Auto` when an inherited style forces
//! an unreadable colour), while preserving intentional colours and light text over preserved dark
//! backgrounds.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use wordcraft_doc::edit::Fragment;
use wordcraft_doc::fill::Fill;
use wordcraft_doc::para::{InlineObject, ShapeKind, Wrap};
use wordcraft_doc::props::{CharProps, ParaProps, Rgb, TextColor};
use wordcraft_doc::{Block, Document, Paragraph, PartKind, Path, Pos, StoryRef, Table};

/// Maximum nesting depth followed when walking tables inside a pasted fragment.
const MAX_DEPTH: usize = 64;

/// Minimum WCAG 2 contrast ratio for any foreground colour regardless of hue.
/// Catches white/off-white and very pale theme colours on white (e.g. `#FFFFFF` 1.00,
/// `#ECECEC` 1.18, `#D4D4D4` 1.49, `#C9D1D9` 1.54, `#C0CAF5` 1.60) as well as black-on-black.
const MIN_ANY_CONTRAST: f64 = 1.8;

/// Minimum WCAG 2 contrast ratio for near-neutral colours (whites, greys, low-chroma slate).
/// Catches muted Dark Mode text such as `#B4B4B4` (2.08), `#A9B1D6` (2.09), `#9CA3AF` (2.54)
/// while preserving intentional saturated accents such as `#FFA500` (1.97) or `#58A6FF` (2.50).
const MIN_NEUTRAL_CONTRAST: f64 = 3.0;

/// Maximum RGB channel spread (`max - min`) treated as near-neutral theme text.
const NEUTRAL_CHROMA_MAX: u8 = 48;

fn is_near_neutral(c: Rgb) -> bool {
    let max = c.0.max(c.1).max(c.2);
    let min = c.0.min(c.1).min(c.2);
    max - min <= NEUTRAL_CHROMA_MAX
}

fn is_unreadable(fg: Rgb, bg: Rgb) -> bool {
    let ratio = super::accessibility::contrast_ratio(fg, bg);
    ratio < MIN_ANY_CONTRAST || (is_near_neutral(fg) && ratio < MIN_NEUTRAL_CONTRAST)
}

fn contrasting_color(bg: Rgb) -> Rgb {
    if super::accessibility::contrast_ratio(Rgb::WHITE, bg) >= super::accessibility::contrast_ratio(Rgb::BLACK, bg) { Rgb::WHITE } else { Rgb::BLACK }
}

fn story_auto_color(doc: &Document, story: StoryRef) -> Option<Rgb> {
    let StoryRef::Part(id) = story else { return None };
    let head = doc.text_box_chain(id).and_then(|c| c.first().copied()).unwrap_or(id);
    doc.parts.get(&head).and_then(|p| p.body.auto_color)
}

/// Blend `fg` at `alpha` (`0.0..=1.0`) over `bg`.
fn blend_over(fg: Rgb, bg: Rgb, alpha: f32) -> Rgb {
    let mix = |f: u8, b: u8| ((f as f32 * alpha + b as f32 * (1.0 - alpha)).round().clamp(0.0, 255.0)) as u8;
    Rgb(mix(fg.0, bg.0), mix(fg.1, bg.1), mix(fg.2, bg.2))
}

/// Page background colour when uniform (`None` when a page picture/texture covers the page).
fn page_background(doc: &Document) -> Option<Rgb> {
    if doc.settings.page_picture.is_some() {
        return None;
    }
    Some(doc.settings.page_color.unwrap_or(Rgb::WHITE))
}

/// Background behind `shape` (`Some(rgb)` for a solid/transparent fill over `backdrop`,
/// `None` for a gradient fill or unknown backdrop).
fn shape_background(
    fill: Option<&Fill>,
    kind: ShapeKind,
    has_soft_edge: bool,
    has_freeform: bool,
    backdrop: Option<Rgb>,
    auto_color: Option<Rgb>,
) -> Option<Rgb> {
    if has_soft_edge || has_freeform || !matches!(kind, ShapeKind::TextBox | ShapeKind::Rectangle) {
        return None;
    }
    match fill.and_then(Fill::sanitized) {
        None => {
            if auto_color.is_some() {
                None
            } else {
                backdrop
            }
        }
        Some(Fill::Solid { color, transparency }) => {
            if transparency >= 100.0 {
                if auto_color.is_some() { None } else { backdrop }
            } else if transparency <= 0.0 {
                Some(color)
            } else {
                let alpha = (1.0 - transparency / 100.0).clamp(0.0, 1.0);
                backdrop.map(|bg| blend_over(color, bg, alpha))
            }
        }
        Some(Fill::Gradient(_)) => None,
    }
}

struct BoxTargets {
    /// Requested text box part id -> `(auto_color, found_bg)`:
    /// - `None`: no visible anchor seen yet
    /// - `Some(Some(rgb))`: every visible anchor seen so far agrees on `rgb`
    /// - `Some(None)`: anchors disagreed or an anchor had an unknown/non-uniform background
    entries: HashMap<u32, (Option<Rgb>, Option<Option<Rgb>>)>,
}

impl BoxTargets {
    fn new(ids: impl IntoIterator<Item = (u32, Option<Rgb>)>) -> Self {
        Self { entries: ids.into_iter().map(|(id, auto)| (id, (auto, None))).collect() }
    }

    fn record(&mut self, id: u32, bg_fn: impl FnOnce(Option<Rgb>) -> Option<Rgb>) {
        let Some((auto_color, found)) = self.entries.get_mut(&id) else { return };
        let bg = bg_fn(*auto_color);
        match found {
            None => *found = Some(bg),
            Some(prev) if *prev != bg => *found = Some(None),
            _ => {}
        }
    }
}

fn object_has_target(obj: &InlineObject, skip_id: Option<u32>, targets: &BoxTargets) -> bool {
    let mut root = Some(obj);
    let mut pending = Vec::new();
    while let Some(o) = root.take().or_else(|| pending.pop()) {
        if o.frame().is_some_and(|(_, _, float)| float.hidden) {
            continue;
        }
        match o {
            InlineObject::Group { children, .. } => pending.extend(children.iter().rev().map(|c| &c.obj)),
            InlineObject::Shape { story: Some(id), .. } if skip_id != Some(*id) && targets.entries.contains_key(id) => return true,
            _ => {}
        }
    }
    false
}

fn blocks_have_target(blocks: &[Arc<Block>], skip_id: Option<u32>, targets: &BoxTargets, depth: usize) -> bool {
    if depth > MAX_DEPTH {
        return false;
    }
    for b in blocks {
        let hit = match &**b {
            Block::Para(p) => p.objects.iter().any(|o| object_has_target(o, skip_id, targets)),
            Block::Table(t) => t.rows.iter().any(|r| r.cells.iter().any(|c| blocks_have_target(&c.blocks, skip_id, targets, depth + 1))),
        };
        if hit {
            return true;
        }
    }
    false
}

#[derive(Clone, Copy)]
struct Backdrop {
    inline: Option<Rgb>,
    float: Option<Rgb>,
}

impl Backdrop {
    fn same(bg: Option<Rgb>) -> Self {
        Self { inline: bg, float: bg }
    }
}

fn object_backdrop(obj: &InlineObject, bg: Backdrop) -> Option<Rgb> {
    match obj.frame() {
        Some((_, _, float)) if float.wrap != Wrap::Inline => bg.float,
        _ => bg.inline,
    }
}

/// Resolve backgrounds for requested text box targets inside `object`, propagating uniform
/// Drawing Canvas fills to members while preserving each member's own opaque fill.
fn find_text_boxes_in_object(object: &InlineObject, bg: Backdrop, skip_id: Option<u32>, targets: &mut BoxTargets) {
    let root_bg = object_backdrop(object, bg);
    let mut root = Some((object, root_bg));
    let mut pending = Vec::new();
    while let Some((obj, backdrop)) = root.take().or_else(|| pending.pop()) {
        if obj.frame().is_some_and(|(_, _, float)| float.hidden) {
            continue;
        }
        if let InlineObject::Group { children, canvas, .. } = obj {
            let member_bg = match canvas {
                Some(c) if children.len() <= 1 => shape_background(c.fill.as_ref(), ShapeKind::Rectangle, false, false, backdrop, None),
                Some(_) => None,
                None => backdrop,
            };
            pending.extend(children.iter().rev().map(|child| (&child.obj, member_bg)));
            continue;
        }
        let InlineObject::Shape { story: Some(id), kind, fill, effects, freeform, .. } = obj else { continue };
        if skip_id == Some(*id) || !targets.entries.contains_key(id) {
            continue;
        }
        targets
            .record(*id, |auto_color| shape_background(fill.as_ref(), *kind, effects.soft_edge.is_some(), freeform.is_some(), backdrop, auto_color));
    }
}

fn find_text_boxes_in_block(
    doc: &Document,
    block: &Block,
    bg: Backdrop,
    table_para: Option<&ParaProps>,
    skip_id: Option<u32>,
    depth: usize,
    targets: &mut BoxTargets,
) {
    if depth > MAX_DEPTH {
        return;
    }
    match block {
        Block::Para(p) => {
            if p.objects.is_empty() {
                return;
            }
            let para_bg = doc.styles.resolve_para_in(&p.props, table_para).shading.or(bg.inline);
            let para_backdrop = Backdrop { inline: para_bg, float: bg.float };
            for obj in &p.objects {
                find_text_boxes_in_object(obj, para_backdrop, skip_id, targets);
            }
        }
        Block::Table(t) => {
            let mut look = None;
            for (ri, row) in t.rows.iter().enumerate() {
                for (ci, cell) in row.cells.iter().enumerate() {
                    if !blocks_have_target(&cell.blocks, skip_id, targets, depth + 1) {
                        continue;
                    }
                    let look = look.get_or_insert_with(|| wordcraft_layout::CellLook::new(doc, t));
                    let cell_bg = if cell.props.picture.is_some() { None } else { look.fill(ri, ci).or(bg.inline) };
                    let t_para = look.para();
                    find_text_boxes_in_blocks(doc, &cell.blocks, Backdrop::same(cell_bg), t_para, skip_id, depth + 1, targets);
                }
            }
        }
    }
}

fn find_text_boxes_in_blocks(
    doc: &Document,
    blocks: &[Arc<Block>],
    bg: Backdrop,
    table_para: Option<&ParaProps>,
    skip_id: Option<u32>,
    depth: usize,
    targets: &mut BoxTargets,
) {
    if depth > MAX_DEPTH {
        return;
    }
    for b in blocks {
        find_text_boxes_in_block(doc, b, bg, table_para, skip_id, depth, targets);
    }
}

/// Resolve the background of text box `id` (or its linked chain from `id` onward) in one document
/// scan, resolving enclosing `PartKind::TextBox` parent backdrops with cycle detection.
/// Returns `(found, hit_cycle)` where `found` is `None` if no visible anchor was found.
fn resolve_doc_text_box(
    doc: &Document,
    id: u32,
    page: Option<Rgb>,
    visiting: &mut HashSet<u32>,
    cache: &mut HashMap<u32, Option<Rgb>>,
    budget: &mut usize,
) -> (Option<Option<Rgb>>, bool) {
    if let Some(&cached) = cache.get(&id) {
        return (Some(cached), false);
    }
    if *budget == 0 || visiting.len() >= MAX_DEPTH || !visiting.insert(id) {
        return (Some(None), true);
    }
    *budget -= 1;
    let chain = doc.text_box_chain(id);
    let ids: Vec<u32> = match &chain {
        Some(c) => {
            let start = c.iter().position(|&b| b == id).unwrap_or(0);
            c[start..].to_vec()
        }
        None => vec![id],
    };
    let mut targets = BoxTargets::new(ids.iter().map(|&bid| (bid, doc.parts.get(&bid).and_then(|p| p.body.auto_color))));
    find_text_boxes_in_blocks(doc, &doc.body, Backdrop::same(page), None, None, 0, &mut targets);
    let mut hit_cycle = false;
    for (pid, p) in &doc.parts {
        if !blocks_have_target(&p.blocks, Some(*pid), &targets, 0) {
            continue;
        }
        let bg = match p.kind {
            PartKind::TextBox => {
                let (parent_res, cycled) = resolve_doc_text_box(doc, *pid, page, visiting, cache, budget);
                hit_cycle |= cycled;
                let parent_bg = parent_res.flatten();
                Backdrop { inline: parent_bg, float: if parent_bg == page { page } else { None } }
            }
            PartKind::Comment => Backdrop::same(Some(Rgb::WHITE)),
            _ => Backdrop::same(page),
        };
        find_text_boxes_in_blocks(doc, &p.blocks, bg, None, Some(*pid), 0, &mut targets);
    }
    visiting.remove(&id);

    let result = if chain.is_some() {
        let mut agreed: Option<Rgb> = None;
        let mut ok = true;
        for &bid in &ids {
            let Some(bg) = targets.entries.get(&bid).and_then(|(_, f)| *f).flatten() else {
                ok = false;
                break;
            };
            match agreed {
                None => agreed = Some(bg),
                Some(prev) if prev != bg => {
                    ok = false;
                    break;
                }
                _ => {}
            }
        }
        Some(if ok { agreed } else { None })
    } else {
        targets.entries.get(&id).and_then(|(_, f)| *f)
    };

    if !hit_cycle && let Some(bg) = result {
        cache.insert(id, bg);
    }
    (result, hit_cycle)
}

/// Effective background of `story` (`None` when the background is non-uniform or unknown).
fn story_background(doc: &Document, story: StoryRef) -> Option<Rgb> {
    let page = page_background(doc);
    let StoryRef::Part(id) = story else { return page };
    let part = doc.parts.get(&id)?;
    if part.kind != PartKind::TextBox {
        return page;
    }
    let mut visiting = HashSet::new();
    let mut cache = HashMap::new();
    let mut budget = 64;
    resolve_doc_text_box(doc, id, page, &mut visiting, &mut cache, &mut budget).0.unwrap_or(page)
}

/// Effective background enclosing `path` in `story` (cell/table shading walking outward, else story).
/// Returns `None` if an enclosing cell carries a background picture or story background is unknown.
fn enclosing_background(doc: &Document, story: StoryRef, path: &Path) -> Option<Rgb> {
    let mut cur = path.clone();
    while let Some((tp, ri, ci)) = cur.cell() {
        if let Some(t) = doc.table(story, &tp) {
            if let Some(cell) = t.rows.get(ri).and_then(|row| row.cells.get(ci))
                && cell.props.picture.is_some()
            {
                return None;
            }
            if let Some(bg) = wordcraft_layout::cell_fill(doc, t, ri, ci) {
                return Some(bg);
            }
        }
        cur = tp;
    }
    story_background(doc, story)
}

fn table_style_para(doc: &Document, pos: &Pos) -> Option<ParaProps> {
    let (tp, _, _) = pos.path.cell()?;
    let id = doc.table(pos.story, &tp)?.props.style.as_deref()?;
    Some(doc.styles.table_style(id)?.para.clone())
}

fn table_style_chr(doc: &Document, pos: &Pos) -> Option<CharProps> {
    let (tp, ri, ci) = pos.path.cell()?;
    let t = doc.table(pos.story, &tp)?;
    wordcraft_layout::CellLook::new(doc, t).chr(ri, ci)
}

/// Normalize unreadable run and paragraph-mark colours in `p` against `para_bg`.
fn normalize_para(
    styles: &wordcraft_doc::styles::StyleSheet,
    p: &mut Paragraph,
    para_style: Option<&str>,
    table_chr: Option<&CharProps>,
    para_bg: Option<Rgb>,
    story_auto: Option<Rgb>,
) {
    let mut changed = false;
    for run in &mut p.runs {
        let rc = styles.resolve_char_in(para_style, table_chr, &run.props);
        let Some(bg) = rc.highlight.or(rc.shading).or(para_bg) else {
            continue;
        };
        if let TextColor::Rgb(fg) = rc.color
            && is_unreadable(fg, bg)
        {
            let mut cleared = run.props.clone();
            cleared.color = None;
            let fallback = styles.resolve_char_in(para_style, table_chr, &cleared).color;
            let auto_drawn = story_auto.unwrap_or_else(|| wordcraft_layout::display::text_color(&TextColor::Auto, rc.shading.or(rc.highlight)));
            let auto_color = if is_unreadable(auto_drawn, bg) { TextColor::Rgb(contrasting_color(bg)) } else { TextColor::Auto };
            run.props.color = match fallback {
                TextColor::Rgb(fb) if is_unreadable(fb, bg) => Some(auto_color),
                TextColor::Auto if is_unreadable(auto_drawn, bg) => Some(auto_color),
                _ => None,
            };
            changed = true;
        }
        if let Some(uc) = rc.underline_color
            && is_unreadable(uc, bg)
        {
            let mut cleared = run.props.clone();
            cleared.underline_color = None;
            let fb = styles.resolve_char_in(para_style, table_chr, &cleared).underline_color;
            run.props.underline_color = match fb {
                Some(fb) if is_unreadable(fb, bg) => Some(contrasting_color(bg)),
                _ => None,
            };
            changed = true;
        }
    }
    if let Some(bg) = para_bg
        && let Some(TextColor::Rgb(fg)) = p.mark.color
        && is_unreadable(fg, bg)
    {
        let auto_drawn = story_auto.unwrap_or(Rgb::BLACK);
        p.mark.color = if is_unreadable(auto_drawn, bg) { Some(TextColor::Rgb(contrasting_color(bg))) } else { None };
        changed = true;
    }
    if changed {
        p.touch();
    }
}

fn normalize_blocks(
    doc: &Document,
    blocks: &mut [Block],
    enclosing_bg: Option<Rgb>,
    table_para: Option<&ParaProps>,
    table_chr: Option<&CharProps>,
    story_auto: Option<Rgb>,
    depth: usize,
) {
    if depth > MAX_DEPTH {
        return;
    }
    for b in blocks {
        match b {
            Block::Para(p) => {
                let p_shading = doc.styles.resolve_para_in(&p.props, table_para).shading;
                let para_bg = p_shading.or(enclosing_bg);
                let style = p.props.style.clone();
                normalize_para(&doc.styles, p, style.as_deref(), table_chr, para_bg, story_auto);
            }
            Block::Table(t) => normalize_table(doc, t, enclosing_bg, story_auto, depth),
        }
    }
}

fn normalize_table(doc: &Document, t: &mut Table, enclosing_bg: Option<Rgb>, story_auto: Option<Rgb>, depth: usize) {
    if depth > MAX_DEPTH {
        return;
    }
    let (t_para, cell_info): (Option<ParaProps>, Vec<Vec<(Option<Rgb>, Option<CharProps>)>>) = {
        let look = wordcraft_layout::CellLook::new(doc, t);
        let t_para = look.para().cloned();
        let info = t
            .rows
            .iter()
            .enumerate()
            .map(|(ri, row)| {
                row.cells
                    .iter()
                    .enumerate()
                    .map(|(ci, cell)| {
                        let bg = if cell.props.picture.is_some() { None } else { look.fill(ri, ci).or(enclosing_bg) };
                        (bg, look.chr(ri, ci))
                    })
                    .collect()
            })
            .collect();
        (t_para, info)
    };
    for (ri, row) in t.rows.iter_mut().enumerate() {
        for (ci, cell) in row.cells.iter_mut().enumerate() {
            let (cell_bg, cell_chr) = &cell_info[ri][ci];
            for cb in &mut cell.blocks {
                match Arc::make_mut(cb) {
                    Block::Para(p) => {
                        let p_shading = doc.styles.resolve_para_in(&p.props, t_para.as_ref()).shading;
                        let para_bg = p_shading.or(*cell_bg);
                        let style = p.props.style.clone();
                        normalize_para(&doc.styles, p, style.as_deref(), cell_chr.as_ref(), para_bg, story_auto);
                    }
                    Block::Table(nested) => normalize_table(doc, nested, *cell_bg, story_auto, depth + 1),
                }
            }
        }
    }
}

struct FragPartScan<'a> {
    doc: &'a Document,
    frag: &'a Fragment,
    first_para_bg: Option<Rgb>,
    dest_enclosing_bg: Option<Rgb>,
    table_para: Option<&'a ParaProps>,
    use_first_para_override: bool,
}

fn scan_frag_blocks_for_parts(ctx: &FragPartScan<'_>, targets: &mut BoxTargets) {
    let first_bg = Backdrop { inline: ctx.first_para_bg, float: ctx.dest_enclosing_bg };
    let enclosing = Backdrop::same(ctx.dest_enclosing_bg);
    for (idx, block) in ctx.frag.blocks.iter().enumerate() {
        match block {
            Block::Para(p) if idx == 0 && ctx.use_first_para_override => {
                for obj in &p.objects {
                    find_text_boxes_in_object(obj, first_bg, None, targets);
                }
            }
            _ => find_text_boxes_in_block(ctx.doc, block, enclosing, ctx.table_para, None, 1, targets),
        }
    }
}

fn resolve_frag_part_bg(
    ctx: &FragPartScan<'_>,
    id: u32,
    visiting: &mut HashSet<u32>,
    cache: &mut HashMap<u32, Option<Rgb>>,
) -> (Option<Option<Rgb>>, bool) {
    if let Some(&cached) = cache.get(&id) {
        return (Some(cached), false);
    }
    if !visiting.insert(id) {
        return (Some(None), true);
    }
    let auto_color = ctx.frag.parts.get(&id).and_then(|p| p.body.auto_color);
    let mut targets = BoxTargets::new([(id, auto_color)]);
    scan_frag_blocks_for_parts(ctx, &mut targets);
    let mut hit_cycle = false;
    for (pid, p) in &ctx.frag.parts {
        if !blocks_have_target(&p.blocks, Some(*pid), &targets, 0) {
            continue;
        }
        let (parent_res, cycled) = resolve_frag_part_bg(ctx, *pid, visiting, cache);
        hit_cycle |= cycled;
        let parent_bg = parent_res.flatten();
        let bg = Backdrop { inline: parent_bg, float: if parent_bg == ctx.dest_enclosing_bg { ctx.dest_enclosing_bg } else { None } };
        find_text_boxes_in_blocks(ctx.doc, &p.blocks, bg, None, Some(*pid), 0, &mut targets);
    }
    visiting.remove(&id);
    let result = targets.entries.get(&id).and_then(|(_, f)| *f);
    if !hit_cycle && let Some(bg) = result {
        cache.insert(id, bg);
    }
    (result, hit_cycle)
}

/// Normalize unreadable text colours in an externally imported fragment before it is inserted at
/// post-deletion position `at`. Mirrors [`super::paste::insert_as_is`] and
/// [`Document::insert_fragment`]'s formatting rules on the first block.
pub(super) fn normalize_fragment(doc: &Document, at: &Pos, frag: &mut Fragment) {
    wordcraft_doc::edit::fit_fragment_tables(at, frag);
    let story_auto = story_auto_color(doc, at.story);
    let dest_enclosing_bg = enclosing_background(doc, at.story, &at.path);
    let table_para = table_style_para(doc, at);
    let table_chr = table_style_chr(doc, at);
    let dest_para = doc.para_at(at);
    let dest_para_shading = dest_para.and_then(|p| doc.styles.resolve_para_in(&p.props, table_para.as_ref()).shading);
    let is_dest_empty = dest_para.is_some_and(Paragraph::is_empty);
    let dest_style = dest_para.and_then(|p| p.props.style.clone());
    let frag_len = frag.blocks.len();
    let use_first_para_override = frag_len == 1 && dest_para.is_some();
    let mut first_para_bg = None;

    for (idx, block) in frag.blocks.iter_mut().enumerate() {
        match block {
            // Single-paragraph inline paste keeps the destination paragraph's properties and only
            // adopts source shading into an empty, unshaded destination. Multi-block paste adopts
            // the first paragraph's properties (`paste::insert_as_is`), matching the fallback arm.
            Block::Para(p) if idx == 0 && use_first_para_override => {
                let src_shading = doc.styles.resolve_para(&p.props).shading;
                let effective_shading = if is_dest_empty && dest_para_shading.is_none() { src_shading } else { dest_para_shading };
                let para_bg = effective_shading.or(dest_enclosing_bg);
                first_para_bg = para_bg;
                normalize_para(&doc.styles, p, dest_style.as_deref(), table_chr.as_ref(), para_bg, story_auto);
            }
            Block::Para(p) => {
                let p_shading = doc.styles.resolve_para_in(&p.props, table_para.as_ref()).shading;
                let para_bg = p_shading.or(dest_enclosing_bg);
                let style = p.props.style.clone();
                normalize_para(&doc.styles, p, style.as_deref(), table_chr.as_ref(), para_bg, story_auto);
            }
            Block::Table(t) => normalize_table(doc, t, dest_enclosing_bg, story_auto, 0),
        }
    }

    if !frag.parts.is_empty() {
        let scan_ctx = FragPartScan { doc, frag, first_para_bg, dest_enclosing_bg, table_para: table_para.as_ref(), use_first_para_override };
        let mut targets = BoxTargets::new(frag.parts.iter().map(|(&id, p)| (id, p.body.auto_color)));
        scan_frag_blocks_for_parts(&scan_ctx, &mut targets);
        let nested_sources: Vec<u32> =
            frag.parts.iter().filter(|(pid, p)| blocks_have_target(&p.blocks, Some(**pid), &targets, 0)).map(|(pid, _)| *pid).collect();
        if !nested_sources.is_empty() {
            let mut visiting = HashSet::new();
            let mut cache = HashMap::new();
            for pid in nested_sources {
                let (parent_res, _) = resolve_frag_part_bg(&scan_ctx, pid, &mut visiting, &mut cache);
                let parent_bg = parent_res.flatten();
                let bg = Backdrop { inline: parent_bg, float: if parent_bg == dest_enclosing_bg { dest_enclosing_bg } else { None } };
                if let Some(part) = frag.parts.get(&pid) {
                    find_text_boxes_in_blocks(doc, &part.blocks, bg, None, Some(pid), 0, &mut targets);
                }
            }
        }
        let ids: Vec<u32> = frag.parts.keys().copied().collect();
        for id in ids {
            let part_bg = targets.entries.get(&id).and_then(|(_, f)| *f).unwrap_or(dest_enclosing_bg);
            let Some(part) = frag.parts.get(&id) else { continue };
            let auto_color = part.body.auto_color;
            let mut unwrapped: Vec<Block> = part.blocks.iter().map(|b| (**b).clone()).collect();
            normalize_blocks(doc, &mut unwrapped, part_bg, None, None, auto_color, 0);
            let blocks: Vec<Arc<Block>> = unwrapped.into_iter().map(Arc::new).collect();
            if let Some(part) = frag.parts.get_mut(&id) {
                part.blocks = blocks;
            }
        }
    }
}

/// Normalize cells (`rows x cols`) after [`super::paste_cells`] replaces pasted table cell
/// properties with the destination table's formatting.
pub(super) fn normalize_table_cells(doc: &mut Document, story: StoryRef, tp: &Path, rows: std::ops::Range<usize>, cols: std::ops::Range<usize>) {
    let enclosing_bg = enclosing_background(doc, story, tp);
    let story_auto = story_auto_color(doc, story);
    let (t_para, cell_info): (Option<ParaProps>, Vec<Vec<(Option<Rgb>, Option<CharProps>)>>) = {
        let Some(t) = doc.table(story, tp) else { return };
        let look = wordcraft_layout::CellLook::new(doc, t);
        let t_para = look.para().cloned();
        let mut info = Vec::with_capacity(rows.len());
        for ri in rows.clone() {
            let mut row_info = Vec::with_capacity(cols.len());
            for ci in cols.clone() {
                let cell_item = t
                    .rows
                    .get(ri)
                    .and_then(|r| r.cells.get(ci))
                    .map(|cell| {
                        let bg = if cell.props.picture.is_some() { None } else { look.fill(ri, ci).or(enclosing_bg) };
                        (bg, look.chr(ri, ci))
                    })
                    .unwrap_or((None, None));
                row_info.push(cell_item);
            }
            info.push(row_info);
        }
        (t_para, info)
    };
    let styles = doc.styles.clone();
    let Ok(t) = doc.table_mut(story, tp) else { return };
    for (r_idx, ri) in rows.enumerate() {
        let Some(row) = t.rows.get_mut(ri) else { break };
        for (c_idx, ci) in cols.clone().enumerate() {
            let Some(cell) = row.cells.get_mut(ci) else { break };
            let (cell_bg, cell_chr) = &cell_info[r_idx][c_idx];
            for cb in &mut cell.blocks {
                normalize_cell_block(&styles, cb, t_para.as_ref(), cell_chr.as_ref(), *cell_bg, story_auto, 0);
            }
        }
    }
}

fn normalize_cell_block(
    styles: &wordcraft_doc::StyleSheet,
    block: &mut Arc<Block>,
    t_para: Option<&ParaProps>,
    cell_chr: Option<&CharProps>,
    cell_bg: Option<Rgb>,
    story_auto: Option<Rgb>,
    depth: usize,
) {
    if depth > MAX_DEPTH {
        return;
    }
    match Arc::make_mut(block) {
        Block::Para(p) => {
            let p_shading = styles.resolve_para_in(&p.props, t_para).shading;
            let para_bg = p_shading.or(cell_bg);
            let pstyle = p.props.style.clone();
            normalize_para(styles, p, pstyle.as_deref(), cell_chr, para_bg, story_auto);
        }
        Block::Table(t) => {
            for row in &mut t.rows {
                for cell in &mut row.cells {
                    let nested_bg = if cell.props.picture.is_some() { None } else { cell.props.shading.or(cell_bg) };
                    for cb in &mut cell.blocks {
                        normalize_cell_block(styles, cb, None, None, nested_bg, story_auto, depth + 1);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wordcraft_doc::para::{OBJ, ShapeKind};
    use wordcraft_doc::{Part, Table, para_block};

    #[test]
    fn fragment_no_fill_textbox_uses_destination_cell_shading_and_keeps_solid_fill() {
        let make_frag = |box_fill: Option<Fill>| {
            let mut p = Paragraph::with_text(&OBJ.to_string(), CharProps::default());
            p.objects.push(InlineObject::Shape {
                kind: ShapeKind::TextBox,
                w: 120.0,
                h: 40.0,
                fill: box_fill,
                stroke: None,
                stroke_width: 0.0,
                float: Default::default(),
                story: Some(10),
                freeform: None,
                effects: Default::default(),
                extra: Default::default(),
            });
            let mut box_p = Paragraph::with_text("FragBox", CharProps { color: Some(TextColor::Rgb(Rgb::WHITE)), ..Default::default() });
            box_p.mark.color = Some(TextColor::Rgb(Rgb::WHITE));
            let mut frag = Fragment::default();
            frag.blocks = vec![Block::Para(p)];
            frag.parts.insert(10, Part { kind: PartKind::TextBox, blocks: vec![para_block(box_p)], body: Default::default() });
            frag
        };

        let mut doc = Document::default();
        let mut t = Table::new(1, 1, 400.0);
        t.rows[0].cells[0].props.shading = Some(Rgb::BLACK);
        doc.body = vec![Arc::new(Block::Table(t))];
        let at = Pos { story: StoryRef::Body, path: Path(vec![0, 0, 0, 0]), off: 0 };

        let mut no_fill_frag = make_frag(None);
        normalize_fragment(&doc, &at, &mut no_fill_frag);
        let no_fill_p = no_fill_frag.parts.get(&10).unwrap().blocks[0].as_para().unwrap();
        assert_eq!(no_fill_p.props_of_char(0).color, Some(TextColor::Rgb(Rgb::WHITE)));

        let mut white_fill_frag = make_frag(Some(Fill::solid(Rgb::WHITE)));
        normalize_fragment(&doc, &at, &mut white_fill_frag);
        let white_fill_p = white_fill_frag.parts.get(&10).unwrap().blocks[0].as_para().unwrap();
        assert_eq!(white_fill_p.props_of_char(0).color, None);
    }
}
