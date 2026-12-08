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

use std::sync::Arc;

use wordcraft_doc::edit::Fragment;
use wordcraft_doc::fill::Fill;
use wordcraft_doc::para::{InlineObject, ShapeKind};
use wordcraft_doc::props::{CharProps, ParaProps, Rgb, TextColor};
use wordcraft_doc::{Block, Document, Paragraph, PartKind, Path, Pos, StoryRef, Table};

use crate::Session;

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

/// Background behind `shape` (`Some(Some(rgb))` for a solid/transparent fill, `Some(None)` for a
/// gradient fill whose colour varies across the box).
fn shape_background(
    fill: Option<&Fill>,
    kind: ShapeKind,
    has_soft_edge: bool,
    has_freeform: bool,
    page: Option<Rgb>,
    auto_color: Option<Rgb>,
) -> Option<Rgb> {
    if has_soft_edge || has_freeform || !matches!(kind, ShapeKind::TextBox | ShapeKind::Rectangle) {
        return None;
    }
    match fill {
        None => {
            if auto_color.is_some() {
                None
            } else {
                page
            }
        }
        Some(Fill::Solid { color, transparency }) => {
            if *transparency >= 100.0 {
                if auto_color.is_some() { None } else { page }
            } else if *transparency <= 0.0 {
                Some(*color)
            } else {
                let alpha = (1.0 - transparency / 100.0).clamp(0.0, 1.0);
                page.map(|bg| blend_over(*color, bg, alpha))
            }
        }
        Some(Fill::Gradient(_)) => None,
    }
}

/// Find the uniform background of text box `target_id` inside `doc`, if every visible anchor agrees.
fn find_text_box_in_object(object: &InlineObject, target_id: u32, page: Option<Rgb>, auto_color: Option<Rgb>, found: &mut Option<Option<Rgb>>) {
    let mut root = Some(object);
    let mut pending = Vec::new();
    while let Some(obj) = root.take().or_else(|| pending.pop()) {
        if obj.frame().is_some_and(|(_, _, float)| float.hidden) {
            continue;
        }
        if let InlineObject::Group { children, .. } = obj {
            pending.extend(children.iter().rev().map(|child| &child.obj));
            continue;
        }
        let InlineObject::Shape { story: Some(id), kind, fill, effects, freeform, .. } = obj else { continue };
        if *id != target_id {
            continue;
        }
        let bg = shape_background(fill.as_ref(), *kind, effects.soft_edge.is_some(), freeform.is_some(), page, auto_color);
        match found {
            None => *found = Some(bg),
            Some(prev) if *prev != bg => *found = Some(None),
            _ => {}
        }
    }
}

fn find_text_box_in_blocks(
    blocks: &[Arc<Block>],
    target_id: u32,
    page: Option<Rgb>,
    auto_color: Option<Rgb>,
    depth: usize,
    found: &mut Option<Option<Rgb>>,
) {
    if depth > MAX_DEPTH {
        return;
    }
    for b in blocks {
        match &**b {
            Block::Para(p) => {
                for obj in &p.objects {
                    find_text_box_in_object(obj, target_id, page, auto_color, found);
                }
            }
            Block::Table(t) => {
                for row in &t.rows {
                    for cell in &row.cells {
                        find_text_box_in_blocks(&cell.blocks, target_id, page, auto_color, depth + 1, found);
                    }
                }
            }
        }
    }
}

/// Effective background of `story` (`None` when the background is non-uniform or unknown).
fn story_background(doc: &Document, story: StoryRef) -> Option<Rgb> {
    let page = page_background(doc);
    let StoryRef::Part(id) = story else { return page };
    let part = doc.parts.get(&id)?;
    if part.kind != PartKind::TextBox {
        return page;
    }
    let mut found = None;
    find_text_box_in_blocks(&doc.body, id, page, part.body.auto_color, 0, &mut found);
    for (pid, p) in &doc.parts {
        if *pid != id {
            find_text_box_in_blocks(&p.blocks, id, page, part.body.auto_color, 0, &mut found);
        }
    }
    found.unwrap_or(page)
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
    let (tp, _, _) = pos.path.cell()?;
    let id = doc.table(pos.story, &tp)?.props.style.as_deref()?;
    Some(doc.styles.table_style(id)?.chr.clone())
}

/// Whether `delete_selection` leaves the destination paragraph at `a` empty so `insert_fragment`
/// will apply the first pasted paragraph's shading (`edit.rs`).
fn dest_will_be_empty(doc: &Document, a: &Pos, b: &Pos) -> bool {
    let Some(ap) = doc.para_at(a) else { return false };
    if doc.settings.track_changes || a == b {
        return ap.is_empty();
    }
    if a.story == b.story && a.path.parent() == b.path.parent() { a.off == 0 && doc.para_at(b).is_some_and(|bp| b.off >= bp.len()) } else { false }
}

/// Normalize unreadable run and paragraph-mark colours in `p` against `para_bg`.
fn normalize_para(
    styles: &wordcraft_doc::styles::StyleSheet,
    p: &mut Paragraph,
    para_style: Option<&str>,
    table_chr: Option<&CharProps>,
    para_bg: Option<Rgb>,
) {
    let mut changed = false;
    for run in &mut p.runs {
        let Some(bg) = run.props.highlight.and_then(|h| h.rgb()).or(run.props.shading).or(para_bg) else {
            continue;
        };
        let rc = styles.resolve_char_in(para_style, table_chr, &run.props);
        if let TextColor::Rgb(fg) = rc.color
            && is_unreadable(fg, bg)
        {
            let mut cleared = run.props.clone();
            cleared.color = None;
            let fallback = styles.resolve_char_in(para_style, table_chr, &cleared).color;
            run.props.color = match fallback {
                TextColor::Rgb(fb) if is_unreadable(fb, bg) => Some(TextColor::Auto),
                _ => None,
            };
            changed = true;
        }
        if let Some(uc) = run.props.underline_color
            && is_unreadable(uc, bg)
        {
            run.props.underline_color = None;
            changed = true;
        }
    }
    if let Some(bg) = para_bg
        && let Some(TextColor::Rgb(fg)) = p.mark.color
        && is_unreadable(fg, bg)
    {
        p.mark.color = None;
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
                normalize_para(&doc.styles, p, style.as_deref(), table_chr, para_bg);
            }
            Block::Table(t) => normalize_table(doc, t, enclosing_bg, depth),
        }
    }
}

fn normalize_table(doc: &Document, t: &mut Table, enclosing_bg: Option<Rgb>, depth: usize) {
    if depth > MAX_DEPTH {
        return;
    }
    let style = t.props.style.as_deref().and_then(|id| doc.styles.table_style(id));
    let t_para = style.as_ref().map(|s| s.para.clone());
    let t_chr = style.as_ref().map(|s| s.chr.clone());
    let cell_bgs: Vec<Vec<Option<Rgb>>> = t
        .rows
        .iter()
        .enumerate()
        .map(|(ri, row)| {
            row.cells
                .iter()
                .enumerate()
                .map(|(ci, cell)| if cell.props.picture.is_some() { None } else { wordcraft_layout::cell_fill(doc, t, ri, ci).or(enclosing_bg) })
                .collect()
        })
        .collect();
    for (ri, row) in t.rows.iter_mut().enumerate() {
        for (ci, cell) in row.cells.iter_mut().enumerate() {
            let cell_bg = cell_bgs[ri][ci];
            for cb in &mut cell.blocks {
                match Arc::make_mut(cb) {
                    Block::Para(p) => {
                        let p_shading = doc.styles.resolve_para_in(&p.props, t_para.as_ref()).shading;
                        let para_bg = p_shading.or(cell_bg);
                        let style = p.props.style.clone();
                        normalize_para(&doc.styles, p, style.as_deref(), t_chr.as_ref(), para_bg);
                    }
                    Block::Table(nested) => normalize_table(doc, nested, cell_bg, depth + 1),
                }
            }
        }
    }
}

/// Normalize unreadable text colours in an externally imported fragment before it is inserted at
/// `s.sel`. Mirrors `Document::insert_fragment`'s shading inheritance on the first block.
pub(super) fn normalize_fragment(s: &Session, frag: &mut Fragment) {
    let (a, b) = s.sel.ordered();
    let story_bg = story_background(&s.doc, a.story);
    let dest_enclosing_bg = enclosing_background(&s.doc, a.story, &a.path);
    let table_para = table_style_para(&s.doc, &a);
    let table_chr = table_style_chr(&s.doc, &a);
    let dest_para = s.doc.para_at(&a);
    let dest_para_shading = dest_para.and_then(|p| s.doc.styles.resolve_para_in(&p.props, table_para.as_ref()).shading);
    let will_be_empty = dest_will_be_empty(&s.doc, &a, &b);
    let dest_props_empty = dest_para.is_some_and(|p| p.props.is_empty());
    let dest_style = dest_para.and_then(|p| p.props.style.clone());
    let frag_len = frag.blocks.len();

    for (idx, block) in frag.blocks.iter_mut().enumerate() {
        match block {
            Block::Para(p) if idx == 0 && dest_para.is_some() => {
                let src_shading = s.doc.styles.resolve_para(&p.props).shading;
                let keep_src_shading = if frag_len == 1 {
                    will_be_empty && dest_para_shading.is_none()
                } else {
                    dest_para_shading.is_none() && (dest_props_empty || will_be_empty)
                };
                let effective_shading = if keep_src_shading { src_shading } else { dest_para_shading };
                let para_bg = effective_shading.or(dest_enclosing_bg);
                let owned_style = p.props.style.clone();
                let effective_style = if frag_len == 1 || !dest_props_empty { dest_style.as_deref() } else { owned_style.as_deref() };
                normalize_para(&s.doc.styles, p, effective_style, table_chr.as_ref(), para_bg);
            }
            Block::Para(p) => {
                let p_shading = s.doc.styles.resolve_para_in(&p.props, table_para.as_ref()).shading;
                let para_bg = p_shading.or(dest_enclosing_bg);
                let style = p.props.style.clone();
                normalize_para(&s.doc.styles, p, style.as_deref(), table_chr.as_ref(), para_bg);
            }
            Block::Table(t) => normalize_table(&s.doc, t, dest_enclosing_bg, 0),
        }
    }

    if !frag.parts.is_empty() {
        let page = page_background(&s.doc);
        let ids: Vec<u32> = frag.parts.keys().copied().collect();
        for id in ids {
            let auto_color = frag.parts.get(&id).and_then(|p| p.body.auto_color);
            let mut found = None;
            for block in &frag.blocks {
                match block {
                    Block::Para(p) => {
                        for obj in &p.objects {
                            find_text_box_in_object(obj, id, page, auto_color, &mut found);
                        }
                    }
                    Block::Table(t) => {
                        for row in &t.rows {
                            for cell in &row.cells {
                                find_text_box_in_blocks(&cell.blocks, id, page, auto_color, 1, &mut found);
                            }
                        }
                    }
                }
            }
            let part_bg = found.unwrap_or(story_bg);
            let Some(part) = frag.parts.get(&id) else { continue };
            let mut blocks = part.blocks.clone();
            let mut unwrapped: Vec<Block> = blocks.iter().map(|b| (**b).clone()).collect();
            normalize_blocks(&s.doc, &mut unwrapped, part_bg, None, None, 0);
            blocks = unwrapped.into_iter().map(Arc::new).collect();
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
    let Some(t) = doc.table(story, tp) else { return };
    let style = t.props.style.as_deref().and_then(|id| doc.styles.table_style(id));
    let t_para = style.as_ref().map(|s| s.para.clone());
    let t_chr = style.as_ref().map(|s| s.chr.clone());
    let mut cell_bgs = Vec::new();
    for ri in rows.clone() {
        let mut row_bgs = Vec::new();
        for ci in cols.clone() {
            let bg = t
                .rows
                .get(ri)
                .and_then(|r| r.cells.get(ci))
                .and_then(|cell| if cell.props.picture.is_some() { None } else { wordcraft_layout::cell_fill(doc, t, ri, ci).or(enclosing_bg) });
            row_bgs.push(bg);
        }
        cell_bgs.push(row_bgs);
    }
    let styles = doc.styles.clone();
    let Ok(t) = doc.table_mut(story, tp) else { return };
    for (r_idx, ri) in rows.enumerate() {
        let Some(row) = t.rows.get_mut(ri) else { break };
        for (c_idx, ci) in cols.clone().enumerate() {
            let Some(cell) = row.cells.get_mut(ci) else { break };
            let cell_bg = cell_bgs[r_idx][c_idx];
            for cb in &mut cell.blocks {
                if let Block::Para(p) = Arc::make_mut(cb) {
                    let p_shading = styles.resolve_para_in(&p.props, t_para.as_ref()).shading;
                    let para_bg = p_shading.or(cell_bg);
                    let pstyle = p.props.style.clone();
                    normalize_para(&styles, p, pstyle.as_deref(), t_chr.as_ref(), para_bg);
                }
            }
        }
    }
}
