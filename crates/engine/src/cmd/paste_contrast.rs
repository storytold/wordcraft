//! Normalize unreadable foreground colours on pasted external rich content (#8207).
//!
//! Browsers in Dark Mode (especially Safari/WebKit) often copy inline computed foreground colours
//! such as `rgb(255, 255, 255)` or `rgb(236, 236, 236)` without copying the ancestor container's
//! dark background. When pasted onto a light document page (or merged into an existing unshaded
//! paragraph or table cell), those theme-dependent colours become invisible. This module checks
//! each pasted run's resolved colour against the effective background it lands on and resets
//! unreadable colours to automatic (`None`, or `TextColor::Auto` when an inherited style forces
//! an unreadable colour). Where the automatic colour would itself be unreadable on that
//! background (for example a text box story that forces a colour), it writes an explicit
//! black or white instead, whichever contrasts more. Intentional colours and light text over
//! preserved dark backgrounds are kept.
//!
//! Two rules decide what is unreadable, depending on where the background came from and what the
//! pasted content shows:
//!
//! - A background that came from the source together with the text (run highlight or shading,
//!   the pasted paragraph's own shading, cell fills of pasted tables, text box and shape fills in
//!   the fragment) was chosen by the author for that text, so only [`MIN_ANY_CONTRAST`] applies.
//!   That still fixes black on black but keeps white on a coloured fill such as `#4CAF50`.
//! - A background supplied by the destination (page, enclosing cell, destination paragraph or
//!   table style) gets the stricter [`MIN_NEUTRAL_CONTRAST`] for near-neutral colours only when
//!   the pasted content shows it came from a dark source (see [`fragment_has_dark_background`]).
//!   Without that evidence, ordinary grey text from a light page (`#999999`, `#A6A6A6`) is kept.
//!   Dark-mode greys that arrive with no background in the clipboard may therefore stay pale.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use wordcraft_doc::edit::Fragment;
use wordcraft_doc::fill::Fill;
use wordcraft_doc::para::{InlineObject, ShapeKind, Wrap};
use wordcraft_doc::props::{CharProps, ParaProps, Rgb, TextColor};
use wordcraft_doc::{Block, Document, Paragraph, Part, PartKind, Path, Pos, StoryRef, Table};

/// Maximum nesting depth followed when walking tables inside a pasted fragment.
const MAX_DEPTH: usize = 64;

/// Minimum WCAG 2 contrast ratio for any foreground colour regardless of hue, and the only limit
/// used for backgrounds that came from the source with the text or when the fragment shows no
/// dark source. Catches white/off-white and very pale theme colours on white (e.g. `#FFFFFF`
/// 1.00, `#ECECEC` 1.18, `#D4D4D4` 1.48, `#C9D1D9` 1.54, `#C0CAF5` 1.61) as well as black-on-black.
const MIN_ANY_CONTRAST: f64 = 1.8;

/// Minimum WCAG 2 contrast ratio for near-neutral colours (whites, greys, low-chroma slate) on a
/// destination-supplied background, applied only when the fragment contains a dark background.
/// Catches muted Dark Mode text such as `#B4B4B4` (2.07), `#A9B1D6` (2.11), `#9CA3AF` (2.54)
/// while preserving intentional saturated accents such as `#FFA500` (1.97) or `#58A6FF` (2.53).
/// Light-page greys such as `#999999` (2.85) and `#A6A6A6` (2.43) are kept without that evidence.
const MIN_NEUTRAL_CONTRAST: f64 = 3.0;

/// Maximum RGB channel spread (`max - min`) treated as near-neutral theme text.
const NEUTRAL_CHROMA_MAX: u8 = 48;

fn is_near_neutral(c: Rgb) -> bool {
    let max = c.0.max(c.1).max(c.2);
    let min = c.0.min(c.1).min(c.2);
    max - min <= NEUTRAL_CHROMA_MAX
}

/// A background colour and whether it came from the pasted source together with the text.
///
/// Equality compares the colour only: the flag is bookkeeping for [`is_unreadable`], and the
/// destination-document scans that share the text box code must not see flag-only differences.
#[derive(Clone, Copy, Debug)]
struct Bg {
    rgb: Rgb,
    source: bool,
}

impl PartialEq for Bg {
    fn eq(&self, other: &Self) -> bool {
        self.rgb == other.rgb
    }
}

impl Bg {
    fn dest(rgb: Rgb) -> Self {
        Self { rgb, source: false }
    }

    fn src(rgb: Rgb) -> Self {
        Self { rgb, source: true }
    }
}

/// Per-paste settings shared by the normalization walkers.
#[derive(Clone, Copy)]
struct Ctx {
    /// The story's automatic text colour, when it forces one (text boxes).
    story_auto: Option<Rgb>,
    /// The pasted content contains a dark background (see [`fragment_has_dark_background`]).
    dark_source: bool,
}

/// A foreground is unreadable on `bg` below [`MIN_ANY_CONTRAST`], or, for near-neutral colours on
/// a destination background when the paste shows a dark source, below [`MIN_NEUTRAL_CONTRAST`].
fn is_unreadable(fg: Rgb, bg: Bg, dark_source: bool) -> bool {
    let ratio = super::accessibility::contrast_ratio(fg, bg.rgb);
    ratio < MIN_ANY_CONTRAST || (dark_source && !bg.source && is_near_neutral(fg) && ratio < MIN_NEUTRAL_CONTRAST)
}

/// Paragraph shading of `props` resolved with `table_para`. It counts as from the source when the
/// pasted paragraph (its own properties or its style) sets it, or when `all_source` says the
/// table style belongs to the pasted content too.
fn para_shading(styles: &wordcraft_doc::styles::StyleSheet, props: &ParaProps, table_para: Option<&ParaProps>, all_source: bool) -> Option<Bg> {
    let rgb = styles.resolve_para_in(props, table_para).shading?;
    Some(Bg { rgb, source: all_source || styles.resolve_para_in(props, None).shading.is_some() })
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

/// Background behind `shape` (`Some(bg)` for a solid/transparent fill over `backdrop`,
/// `None` for a gradient fill or unknown backdrop). A shape's own fill counts as from the source.
fn shape_background(
    fill: Option<&Fill>,
    kind: ShapeKind,
    has_soft_edge: bool,
    has_freeform: bool,
    backdrop: Option<Bg>,
    auto_color: Option<Rgb>,
) -> Option<Bg> {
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
                Some(Bg::src(color))
            } else {
                let alpha = (1.0 - transparency / 100.0).clamp(0.0, 1.0);
                backdrop.map(|bg| Bg::src(blend_over(color, bg.rgb, alpha)))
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
    entries: HashMap<u32, (Option<Rgb>, Option<Option<Bg>>)>,
}

impl BoxTargets {
    fn new(ids: impl IntoIterator<Item = (u32, Option<Rgb>)>) -> Self {
        Self { entries: ids.into_iter().map(|(id, auto)| (id, (auto, None))).collect() }
    }

    fn record(&mut self, id: u32, bg_fn: impl FnOnce(Option<Rgb>) -> Option<Bg>) {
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
    inline: Option<Bg>,
    float: Option<Bg>,
    /// The backdrop is a table cell's fill. A float there is only known to sit on it when layout
    /// keeps the float inside the cell (see [`float_stays_in_cell`]).
    in_cell: bool,
}

impl Backdrop {
    fn same(bg: Option<Bg>) -> Self {
        Self { inline: bg, float: bg, in_cell: false }
    }

    fn cell(bg: Option<Bg>) -> Self {
        Self { inline: bg, float: bg, in_cell: true }
    }
}

/// Whether layout keeps a floating object inside its table cell. A float marked `outside_cell`,
/// aligned horizontally or in front of text is not moved back inside, so it can land on the
/// page or on another story's fill instead of the cell's.
fn float_stays_in_cell(float: &wordcraft_doc::para::Float) -> bool {
    !float.outside_cell && float.h_align.is_none() && float.wrap != Wrap::InFrontOfText
}

fn object_backdrop(obj: &InlineObject, bg: Backdrop) -> Option<Bg> {
    match obj.frame() {
        Some((_, _, float)) if float.wrap != Wrap::Inline => {
            if bg.in_cell && !float_stays_in_cell(float) {
                None
            } else {
                bg.float
            }
        }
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
            let para_bg = para_shading(&doc.styles, &p.props, table_para, false).or(bg.inline);
            let para_backdrop = Backdrop { inline: para_bg, float: bg.float, in_cell: bg.in_cell };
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
                    let cell_bg = if cell.props.picture.is_some() { None } else { look.fill(ri, ci).map(Bg::src).or(bg.inline) };
                    let t_para = look.para();
                    find_text_boxes_in_blocks(doc, &cell.blocks, Backdrop::cell(cell_bg), t_para, skip_id, depth + 1, targets);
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
    page: Option<Bg>,
    visiting: &mut HashSet<u32>,
    cache: &mut HashMap<u32, Option<Bg>>,
    budget: &mut usize,
) -> (Option<Option<Bg>>, bool) {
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
                Backdrop { inline: parent_bg, float: if parent_bg == page { page } else { None }, in_cell: false }
            }
            PartKind::Comment => Backdrop::same(Some(Bg::dest(Rgb::WHITE))),
            _ => Backdrop::same(page),
        };
        find_text_boxes_in_blocks(doc, &p.blocks, bg, None, Some(*pid), 0, &mut targets);
    }
    visiting.remove(&id);

    let result = if chain.is_some() {
        let mut agreed: Option<Bg> = None;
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
/// Always a destination background.
fn story_background(doc: &Document, story: StoryRef) -> Option<Bg> {
    story_background_rgb(doc, story).map(Bg::dest)
}

fn story_background_rgb(doc: &Document, story: StoryRef) -> Option<Rgb> {
    let page = page_background(doc);
    let StoryRef::Part(id) = story else { return page };
    let part = doc.parts.get(&id)?;
    // A comment is read on its balloon, not on the page; text boxes in comments assume the same.
    if part.kind == PartKind::Comment {
        return Some(Rgb::WHITE);
    }
    if part.kind != PartKind::TextBox {
        return page;
    }
    let mut visiting = HashSet::new();
    let mut cache = HashMap::new();
    let mut budget = 64;
    resolve_doc_text_box(doc, id, page.map(Bg::dest), &mut visiting, &mut cache, &mut budget).0.map(|found| found.map(|b| b.rgb)).unwrap_or(page)
}

/// Effective background enclosing `path` in `story` (cell/table shading walking outward, else story).
/// Returns `None` if an enclosing cell carries a background picture or story background is unknown.
fn enclosing_background(doc: &Document, story: StoryRef, path: &Path) -> Option<Bg> {
    let mut cur = path.clone();
    while let Some((tp, ri, ci)) = cur.cell() {
        if let Some(t) = doc.table(story, &tp) {
            if let Some(cell) = t.rows.get(ri).and_then(|row| row.cells.get(ci))
                && cell.props.picture.is_some()
            {
                return None;
            }
            if let Some(bg) = wordcraft_layout::cell_fill(doc, t, ri, ci) {
                return Some(Bg::dest(bg));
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

/// Normalize unreadable run and paragraph-mark colours in `p` against `para_bg`. `table_chr` is
/// the table style's character formatting for the cell; `chr_from_source` says that table style
/// belongs to the pasted content (a pasted table) rather than the destination.
fn normalize_para(
    styles: &wordcraft_doc::styles::StyleSheet,
    p: &mut Paragraph,
    para_style: Option<&str>,
    (table_chr, chr_from_source): (Option<&CharProps>, bool),
    para_bg: Option<Bg>,
    ctx: Ctx,
) {
    let Ctx { story_auto, dark_source } = ctx;
    let mut changed = false;
    for run in &mut p.runs {
        let rc = styles.resolve_char_in(para_style, table_chr, &run.props);
        // A highlight or shading of the run came with the text, unless only the destination
        // table style supplies it.
        let run_bg = rc.highlight.or(rc.shading).map(|rgb| {
            let source = table_chr.is_none() || chr_from_source || {
                let own = styles.resolve_char_in(para_style, None, &run.props);
                own.highlight.or(own.shading).is_some()
            };
            Bg { rgb, source }
        });
        let Some(bg) = run_bg.or(para_bg) else {
            continue;
        };
        if let TextColor::Rgb(fg) = rc.color
            && is_unreadable(fg, bg, dark_source)
        {
            let mut cleared = run.props.clone();
            cleared.color = None;
            let fallback = styles.resolve_char_in(para_style, table_chr, &cleared).color;
            let auto_drawn = story_auto.unwrap_or_else(|| wordcraft_layout::display::text_color(&TextColor::Auto, rc.shading.or(rc.highlight)));
            let auto_color = if is_unreadable(auto_drawn, bg, dark_source) { TextColor::Rgb(contrasting_color(bg.rgb)) } else { TextColor::Auto };
            run.props.color = match fallback {
                TextColor::Rgb(fb) if is_unreadable(fb, bg, dark_source) => Some(auto_color),
                TextColor::Auto if is_unreadable(auto_drawn, bg, dark_source) => Some(auto_color),
                _ => None,
            };
            changed = true;
        }
        if let Some(uc) = rc.underline_color
            && is_unreadable(uc, bg, dark_source)
        {
            let mut cleared = run.props.clone();
            cleared.underline_color = None;
            let fb = styles.resolve_char_in(para_style, table_chr, &cleared).underline_color;
            run.props.underline_color = match fb {
                Some(fb) if is_unreadable(fb, bg, dark_source) => Some(contrasting_color(bg.rgb)),
                _ => None,
            };
            changed = true;
        }
    }
    if let Some(bg) = para_bg
        && let Some(TextColor::Rgb(fg)) = p.mark.color
        && is_unreadable(fg, bg, dark_source)
    {
        let auto_drawn = story_auto.unwrap_or(Rgb::BLACK);
        p.mark.color = if is_unreadable(auto_drawn, bg, dark_source) { Some(TextColor::Rgb(contrasting_color(bg.rgb))) } else { None };
        changed = true;
    }
    if changed {
        p.touch();
    }
}

/// Normalize blocks of a fragment text box part; `enclosing_bg` is the part's background.
fn normalize_blocks(doc: &Document, blocks: &mut [Block], enclosing_bg: Option<Bg>, ctx: Ctx) {
    for b in blocks {
        match b {
            Block::Para(p) => {
                let para_bg = para_shading(&doc.styles, &p.props, None, false).or(enclosing_bg);
                let style = p.props.style.clone();
                normalize_para(&doc.styles, p, style.as_deref(), (None, false), para_bg, ctx);
            }
            Block::Table(t) => normalize_table(doc, t, enclosing_bg, ctx, 0),
        }
    }
}

/// Normalize a table that is part of the pasted fragment: its own cell fills and table style
/// come with the text, so they count as source backgrounds; `enclosing_bg` is what it lands on.
fn normalize_table(doc: &Document, t: &mut Table, enclosing_bg: Option<Bg>, ctx: Ctx, depth: usize) {
    if depth > MAX_DEPTH {
        return;
    }
    let (t_para, cell_info): (Option<ParaProps>, Vec<Vec<(Option<Bg>, Option<CharProps>)>>) = {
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
                        let bg = if cell.props.picture.is_some() { None } else { look.fill(ri, ci).map(Bg::src).or(enclosing_bg) };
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
                        let para_bg = para_shading(&doc.styles, &p.props, t_para.as_ref(), true).or(*cell_bg);
                        let style = p.props.style.clone();
                        normalize_para(&doc.styles, p, style.as_deref(), (cell_chr.as_ref(), true), para_bg, ctx);
                    }
                    Block::Table(nested) => normalize_table(doc, nested, *cell_bg, ctx, depth + 1),
                }
            }
        }
    }
}

/// Whether `bg` is dark: white contrasts with it at least as well as black does.
fn is_dark(bg: Rgb) -> bool {
    contrasting_color(bg) == Rgb::WHITE
}

fn fill_is_dark(fill: Option<&Fill>) -> bool {
    matches!(fill.and_then(Fill::sanitized), Some(Fill::Solid { color, transparency }) if transparency < 50.0 && is_dark(color))
}

fn object_has_dark_fill(obj: &InlineObject) -> bool {
    let mut root = Some(obj);
    let mut pending = Vec::new();
    while let Some(o) = root.take().or_else(|| pending.pop()) {
        match o {
            InlineObject::Group { children, canvas, .. } => {
                if canvas.as_ref().is_some_and(|c| fill_is_dark(c.fill.as_ref())) {
                    return true;
                }
                pending.extend(children.iter().map(|c| &c.obj));
            }
            InlineObject::Shape { fill, .. } if fill_is_dark(fill.as_ref()) => return true,
            _ => {}
        }
    }
    false
}

fn block_has_dark_background(doc: &Document, block: &Block, depth: usize) -> bool {
    if depth > MAX_DEPTH {
        return false;
    }
    let styles = &doc.styles;
    match block {
        Block::Para(p) => {
            styles.resolve_para(&p.props).shading.is_some_and(is_dark)
                || p.runs.iter().any(|r| {
                    let rc = styles.resolve_char_in(p.props.style.as_deref(), None, &r.props);
                    rc.highlight.or(rc.shading).is_some_and(is_dark)
                })
                || p.objects.iter().any(object_has_dark_fill)
        }
        Block::Table(t) => {
            let look = wordcraft_layout::CellLook::new(doc, t);
            t.rows.iter().enumerate().any(|(ri, row)| {
                row.cells
                    .iter()
                    .enumerate()
                    .any(|(ci, c)| look.fill(ri, ci).is_some_and(is_dark) || c.blocks.iter().any(|b| block_has_dark_background(doc, b, depth + 1)))
            })
        }
    }
}

/// Whether the pasted `blocks` (and `parts`, the text box stories they show) carry a dark
/// background: any paragraph shading, run highlight or shading, table cell fill (its own shading
/// or its table style's), or text box or shape solid fill that is dark, meaning white contrasts
/// with it at least as well as black. A fill that is half transparent or more does not count.
/// Such a background shows the content came from a dark source, so near-neutral text is held to
/// [`MIN_NEUTRAL_CONTRAST`] on a destination background. A [`Fragment`] carries no page
/// background, so there is nothing else to check.
fn fragment_has_dark_background<'a>(doc: &Document, blocks: impl IntoIterator<Item = &'a Block>, parts: impl IntoIterator<Item = &'a Part>) -> bool {
    let part_blocks = parts.into_iter().flat_map(|p| p.blocks.iter().map(|b| &**b));
    blocks.into_iter().chain(part_blocks).any(|b| block_has_dark_background(doc, b, 0))
}

struct FragPartScan<'a> {
    doc: &'a Document,
    frag: &'a Fragment,
    first_para_bg: Option<Bg>,
    dest_enclosing_bg: Option<Bg>,
    table_para: Option<&'a ParaProps>,
    use_first_para_override: bool,
    /// `dest_enclosing_bg` is the fill of a table cell around the paste position.
    dest_in_cell: bool,
}

fn scan_frag_blocks_for_parts(ctx: &FragPartScan<'_>, targets: &mut BoxTargets) {
    let first_bg = Backdrop { inline: ctx.first_para_bg, float: ctx.dest_enclosing_bg, in_cell: ctx.dest_in_cell };
    let enclosing = if ctx.dest_in_cell { Backdrop::cell(ctx.dest_enclosing_bg) } else { Backdrop::same(ctx.dest_enclosing_bg) };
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
    cache: &mut HashMap<u32, Option<Bg>>,
    budget: &mut usize,
) -> (Option<Option<Bg>>, bool) {
    if let Some(&cached) = cache.get(&id) {
        return (Some(cached), false);
    }
    // Like `resolve_doc_text_box`: results that hit a cycle are not cached, so the number of
    // parts resolved per paste is bounded instead.
    if *budget == 0 || visiting.len() >= MAX_DEPTH || !visiting.insert(id) {
        return (Some(None), true);
    }
    *budget -= 1;
    let auto_color = ctx.frag.parts.get(&id).and_then(|p| p.body.auto_color);
    let mut targets = BoxTargets::new([(id, auto_color)]);
    scan_frag_blocks_for_parts(ctx, &mut targets);
    let mut hit_cycle = false;
    for (pid, p) in &ctx.frag.parts {
        if !blocks_have_target(&p.blocks, Some(*pid), &targets, 0) {
            continue;
        }
        let (parent_res, cycled) = resolve_frag_part_bg(ctx, *pid, visiting, cache, budget);
        hit_cycle |= cycled;
        let parent_bg = parent_res.flatten();
        let bg = Backdrop { inline: parent_bg, float: if parent_bg == ctx.dest_enclosing_bg { ctx.dest_enclosing_bg } else { None }, in_cell: false };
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
    let dest_para_shading = dest_para.and_then(|p| para_shading(&doc.styles, &p.props, table_para.as_ref(), false).map(|b| Bg::dest(b.rgb)));
    let dark_source = fragment_has_dark_background(doc, frag.blocks.iter(), frag.parts.values());
    let ctx = Ctx { story_auto, dark_source };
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
                let src_shading = doc.styles.resolve_para(&p.props).shading.map(Bg::src);
                let effective_shading = if is_dest_empty && dest_para_shading.is_none() { src_shading } else { dest_para_shading };
                let para_bg = effective_shading.or(dest_enclosing_bg);
                first_para_bg = para_bg;
                normalize_para(&doc.styles, p, dest_style.as_deref(), (table_chr.as_ref(), false), para_bg, ctx);
            }
            Block::Para(p) => {
                let para_bg = para_shading(&doc.styles, &p.props, table_para.as_ref(), false).or(dest_enclosing_bg);
                let style = p.props.style.clone();
                normalize_para(&doc.styles, p, style.as_deref(), (table_chr.as_ref(), false), para_bg, ctx);
            }
            Block::Table(t) => normalize_table(doc, t, dest_enclosing_bg, ctx, 0),
        }
    }

    if !frag.parts.is_empty() {
        // The enclosing fill belongs to a cell when the position is in one and the fill is not
        // just the story background showing through an unfilled cell.
        let dest_in_cell = at.path.cell().is_some() && dest_enclosing_bg != story_background(doc, at.story);
        let scan_ctx =
            FragPartScan { doc, frag, first_para_bg, dest_enclosing_bg, table_para: table_para.as_ref(), use_first_para_override, dest_in_cell };
        let mut targets = BoxTargets::new(frag.parts.iter().map(|(&id, p)| (id, p.body.auto_color)));
        scan_frag_blocks_for_parts(&scan_ctx, &mut targets);
        let nested_sources: Vec<u32> =
            frag.parts.iter().filter(|(pid, p)| blocks_have_target(&p.blocks, Some(**pid), &targets, 0)).map(|(pid, _)| *pid).collect();
        if !nested_sources.is_empty() {
            let mut visiting = HashSet::new();
            let mut cache = HashMap::new();
            let mut budget = 64;
            for pid in nested_sources {
                let (parent_res, _) = resolve_frag_part_bg(&scan_ctx, pid, &mut visiting, &mut cache, &mut budget);
                let parent_bg = parent_res.flatten();
                let bg = Backdrop { inline: parent_bg, float: if parent_bg == dest_enclosing_bg { dest_enclosing_bg } else { None }, in_cell: false };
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
            normalize_blocks(doc, &mut unwrapped, part_bg, Ctx { story_auto: auto_color, dark_source });
            let blocks: Vec<Arc<Block>> = unwrapped.into_iter().map(Arc::new).collect();
            if let Some(part) = frag.parts.get_mut(&id) {
                part.blocks = blocks;
            }
        }
    }
}

/// Normalize cells (`rows x cols`) after [`super::paste_cells`] replaces pasted table cell
/// properties with the formatting of the copied cells: a cell shading now on a pasted cell came
/// from the source, while a fill from the destination table style or enclosing cell did not.
pub(super) fn normalize_table_cells(doc: &mut Document, story: StoryRef, tp: &Path, rows: std::ops::Range<usize>, cols: std::ops::Range<usize>) {
    let enclosing_bg = enclosing_background(doc, story, tp);
    let story_auto = story_auto_color(doc, story);
    let (t_para, cell_info): (Option<ParaProps>, Vec<Vec<(Option<Bg>, Option<CharProps>)>>) = {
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
                        let bg = if cell.props.picture.is_some() {
                            None
                        } else if let Some(rgb) = cell.props.shading {
                            Some(Bg::src(rgb))
                        } else {
                            look.fill(ri, ci).map(Bg::dest).or(enclosing_bg)
                        };
                        (bg, look.chr(ri, ci))
                    })
                    .unwrap_or((None, None));
                row_info.push(cell_item);
            }
            info.push(row_info);
        }
        (t_para, info)
    };
    let dark_source = doc.table(story, tp).is_some_and(|t| {
        rows.clone().any(|ri| {
            t.rows.get(ri).is_some_and(|row| {
                cols.clone().any(|ci| {
                    row.cells
                        .get(ci)
                        .is_some_and(|c| c.props.shading.is_some_and(is_dark) || c.blocks.iter().any(|b| block_has_dark_background(doc, b, 0)))
                })
            })
        })
    });
    let ctx = Ctx { story_auto, dark_source };
    // Normalize copies of the cells' blocks while the document is only read (a nested table
    // resolves its style through it), then write the result back.
    let mut normalized = Vec::new();
    if let Some(t) = doc.table(story, tp) {
        for (r_idx, ri) in rows.enumerate() {
            let Some(row) = t.rows.get(ri) else { break };
            for (c_idx, ci) in cols.clone().enumerate() {
                let Some(cell) = row.cells.get(ci) else { break };
                let (cell_bg, cell_chr) = &cell_info[r_idx][c_idx];
                let mut blocks = cell.blocks.clone();
                for cb in &mut blocks {
                    normalize_cell_block(doc, cb, t_para.as_ref(), cell_chr.as_ref(), *cell_bg, ctx);
                }
                normalized.push((ri, ci, blocks));
            }
        }
    }
    let Ok(t) = doc.table_mut(story, tp) else { return };
    for (ri, ci, blocks) in normalized {
        if let Some(cell) = t.rows.get_mut(ri).and_then(|row| row.cells.get_mut(ci)) {
            cell.blocks = blocks;
        }
    }
}

/// Normalize one block of a destination cell that took the pasted cell's content. A nested table
/// is part of that content, so it is handled like a table of a pasted fragment.
fn normalize_cell_block(
    doc: &Document,
    block: &mut Arc<Block>,
    t_para: Option<&ParaProps>,
    cell_chr: Option<&CharProps>,
    cell_bg: Option<Bg>,
    ctx: Ctx,
) {
    match Arc::make_mut(block) {
        Block::Para(p) => {
            let para_bg = para_shading(&doc.styles, &p.props, t_para, false).or(cell_bg);
            let pstyle = p.props.style.clone();
            normalize_para(&doc.styles, p, pstyle.as_deref(), (cell_chr, false), para_bg, ctx);
        }
        Block::Table(t) => normalize_table(doc, t, cell_bg, ctx, 1),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wordcraft_doc::para::ShapeKind;
    use wordcraft_doc::{Part, Table, para_block};

    /// A nested table of a pasted cell is judged on its own style's fill, not on the light
    /// destination cell around it: white text on a dark style fill stays white.
    #[test]
    fn cell_overwrite_judges_a_nested_table_on_its_style_fill() {
        use wordcraft_doc::styles::{PartFormat, Style, StyleKind, TablePart};
        let mut style = Style { id: "DarkHdr".into(), name: "DarkHdr".into(), kind: StyleKind::Table, ..Default::default() };
        style.set_table_part(TablePart::FirstRow, PartFormat { fill: Some(Rgb::BLACK), ..Default::default() });
        let mut doc = Document::default();
        Arc::make_mut(&mut doc.styles).styles.push(style);
        let white = CharProps { color: Some(TextColor::Rgb(Rgb::WHITE)), ..Default::default() };
        let mut nested = Table::new(2, 1, 100.0);
        nested.props.style = Some("DarkHdr".into());
        nested.props.look.header_row = true;
        nested.rows[0].cells[0].blocks = vec![para_block(Paragraph::with_text("Head", white))];
        let mut outer = Table::new(1, 1, 400.0);
        outer.rows[0].cells[0].blocks = vec![Arc::new(Block::Table(nested))];
        doc.body = vec![Arc::new(Block::Table(outer))];

        normalize_table_cells(&mut doc, StoryRef::Body, &Path::top(0), 0..1, 0..1);

        let outer = doc.table(StoryRef::Body, &Path::top(0)).unwrap();
        let nested = outer.rows[0].cells[0].blocks[0].as_table().unwrap();
        let para = nested.rows[0].cells[0].blocks[0].as_para().unwrap();
        assert_eq!(para.props_of_char(0).color, Some(TextColor::Rgb(Rgb::WHITE)));
    }

    /// A shading that the pasted table's own style gives its text came with the text, so it is
    /// judged by the 1.8 limit only, even when the paste shows a dark source elsewhere.
    #[test]
    fn pasted_table_style_shading_is_a_source_background() {
        use wordcraft_doc::styles::{PartFormat, Style, StyleKind, TablePart};
        let mut style = Style { id: "HlHdr".into(), name: "HlHdr".into(), kind: StyleKind::Table, ..Default::default() };
        style.set_table_part(
            TablePart::FirstRow,
            PartFormat { chr: CharProps { shading: Some(Rgb::WHITE), ..Default::default() }, ..Default::default() },
        );
        let mut doc = Document::default();
        Arc::make_mut(&mut doc.styles).styles.push(style);
        let grey = Rgb(0x99, 0x99, 0x99);
        let mut t = Table::new(2, 1, 100.0);
        t.props.style = Some("HlHdr".into());
        t.props.look.header_row = true;
        t.rows[0].cells[0].blocks =
            vec![para_block(Paragraph::with_text("Grey", CharProps { color: Some(TextColor::Rgb(grey)), ..Default::default() }))];
        let mut dark = Paragraph::with_text("Dark", CharProps::default());
        dark.props.shading = Some(Rgb::BLACK);
        let mut frag = Fragment::default();
        frag.blocks = vec![Block::Table(t), Block::Para(dark)];
        let at = Pos { story: StoryRef::Body, path: Path::top(0), off: 0 };

        normalize_fragment(&doc, &at, &mut frag);

        let t = frag.blocks[0].as_table().unwrap();
        let para = t.rows[0].cells[0].blocks[0].as_para().unwrap();
        assert_eq!(para.props_of_char(0).color, Some(TextColor::Rgb(grey)));
    }

    /// A no-fill text box anchored in a white cell on a black page: an inline box or a float that
    /// layout keeps in the cell sits on the white fill, so white text pasted into it is cleared.
    /// A float that can leave the cell (outside the cell, aligned horizontally, in front of text)
    /// may sit on the black page instead, so its backdrop is unknown and the white text is kept.
    #[test]
    fn no_fill_text_box_floating_out_of_its_cell_is_not_judged_on_the_cell_fill() {
        use wordcraft_doc::para::{Float, FloatAlign};
        let kept_in_cell = Float { wrap: Wrap::Square, ..Default::default() };
        let cases = [
            ("inline", Float::default(), true),
            ("floating inside the cell", kept_in_cell.clone(), true),
            ("outside the cell", Float { outside_cell: true, ..kept_in_cell.clone() }, false),
            ("aligned horizontally", Float { h_align: Some(FloatAlign::Center), ..kept_in_cell.clone() }, false),
            ("in front of text", Float { wrap: Wrap::InFrontOfText, ..kept_in_cell.clone() }, false),
        ];
        for (name, float, cleared) in cases {
            let mut doc = Document::default();
            doc.settings.page_color = Some(Rgb::BLACK);
            let mut cell_p = Paragraph::new();
            cell_p
                .insert_object(
                    0,
                    InlineObject::Shape {
                        kind: ShapeKind::TextBox,
                        w: 120.0,
                        h: 40.0,
                        fill: None,
                        stroke: None,
                        stroke_width: 0.0,
                        float,
                        story: Some(10),
                        freeform: None,
                        effects: Default::default(),
                        extra: Default::default(),
                    },
                    &CharProps::default(),
                )
                .unwrap();
            let mut t = Table::new(1, 1, 400.0);
            t.rows[0].cells[0].props.shading = Some(Rgb::WHITE);
            t.rows[0].cells[0].blocks = vec![para_block(cell_p)];
            doc.body = vec![Arc::new(Block::Table(t))];
            doc.parts.insert(10, Part { kind: PartKind::TextBox, blocks: vec![para_block(Paragraph::new())], body: Default::default() });

            let mut frag = Fragment::default();
            frag.blocks = vec![Block::Para(Paragraph::with_text("W", CharProps { color: Some(TextColor::Rgb(Rgb::WHITE)), ..Default::default() }))];
            let at = Pos { story: StoryRef::Part(10), path: Path::top(0), off: 0 };
            normalize_fragment(&doc, &at, &mut frag);

            let color = frag.blocks[0].as_para().unwrap().props_of_char(0).color;
            if cleared {
                assert_eq!(color, None, "{name}: white text on the white cell is cleared");
            } else {
                assert_eq!(color, Some(TextColor::Rgb(Rgb::WHITE)), "{name}: unknown backdrop keeps the text colour");
            }
        }
    }

    /// The same for a text box that comes with the pasted content into a white cell on a black
    /// page, whether its paragraph is the only one pasted or a later one: an inline box or a
    /// float kept in the cell is judged on the white fill, a float that can leave the cell is not.
    #[test]
    fn pasted_no_fill_text_box_floating_out_of_the_destination_cell_is_not_judged_on_its_fill() {
        use wordcraft_doc::para::{Float, FloatAlign};
        let kept_in_cell = Float { wrap: Wrap::Square, ..Default::default() };
        let cases = [
            ("inline", Float::default(), true),
            ("floating inside the cell", kept_in_cell.clone(), true),
            ("outside the cell", Float { outside_cell: true, ..kept_in_cell.clone() }, false),
            ("aligned horizontally", Float { h_align: Some(FloatAlign::Center), ..kept_in_cell.clone() }, false),
            ("in front of text", Float { wrap: Wrap::InFrontOfText, ..kept_in_cell.clone() }, false),
        ];
        for (name, float, cleared) in cases {
            for later_block in [false, true] {
                let mut doc = Document::default();
                doc.settings.page_color = Some(Rgb::BLACK);
                let mut t = Table::new(1, 1, 400.0);
                t.rows[0].cells[0].props.shading = Some(Rgb::WHITE);
                t.rows[0].cells[0].blocks = vec![para_block(Paragraph::new())];
                doc.body = vec![Arc::new(Block::Table(t))];
                let at = Pos { story: StoryRef::Body, path: Path(vec![0, 0, 0, 0]), off: 0 };

                let mut p = Paragraph::new();
                p.insert_object(
                    0,
                    InlineObject::Shape {
                        kind: ShapeKind::TextBox,
                        w: 120.0,
                        h: 40.0,
                        fill: None,
                        stroke: None,
                        stroke_width: 0.0,
                        float: float.clone(),
                        story: Some(10),
                        freeform: None,
                        effects: Default::default(),
                        extra: Default::default(),
                    },
                    &CharProps::default(),
                )
                .unwrap();
                let box_p = Paragraph::with_text("Box", CharProps { color: Some(TextColor::Rgb(Rgb::WHITE)), ..Default::default() });
                let mut frag = Fragment::default();
                frag.blocks = if later_block {
                    vec![Block::Para(Paragraph::with_text("Lead", CharProps::default())), Block::Para(p)]
                } else {
                    vec![Block::Para(p)]
                };
                frag.parts.insert(10, Part { kind: PartKind::TextBox, blocks: vec![para_block(box_p)], body: Default::default() });

                normalize_fragment(&doc, &at, &mut frag);

                let color = frag.parts.get(&10).unwrap().blocks[0].as_para().unwrap().props_of_char(0).color;
                if cleared {
                    assert_eq!(color, None, "{name} (later block: {later_block}): white text on the white cell is cleared");
                } else {
                    assert_eq!(
                        color,
                        Some(TextColor::Rgb(Rgb::WHITE)),
                        "{name} (later block: {later_block}): unknown backdrop keeps the text colour"
                    );
                }
            }
        }
    }

    #[test]
    fn fragment_no_fill_textbox_uses_destination_cell_shading_and_keeps_solid_fill() {
        let make_frag = |box_fill: Option<Fill>| {
            let mut p = Paragraph::new();
            p.insert_object(
                0,
                InlineObject::Shape {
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
                },
                &CharProps::default(),
            )
            .unwrap();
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

        // A no-fill box inline in a white-shaded paragraph takes that paragraph's backdrop, not the
        // black cell around it: the white text must not stay white on white.
        let mut doc = Document::default();
        let mut t = Table::new(1, 1, 400.0);
        t.rows[0].cells[0].props.shading = Some(Rgb::BLACK);
        let mut cell_p = Paragraph::new();
        cell_p.props.shading = Some(Rgb::WHITE);
        t.rows[0].cells[0].blocks = vec![para_block(cell_p)];
        doc.body = vec![Arc::new(Block::Table(t))];
        let mut shaded_frag = make_frag(None);
        normalize_fragment(&doc, &at, &mut shaded_frag);
        let shaded_p = shaded_frag.parts.get(&10).unwrap().blocks[0].as_para().unwrap();
        assert_eq!(shaded_p.props_of_char(0).color, None);
    }
}
