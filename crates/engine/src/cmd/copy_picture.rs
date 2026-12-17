//! The picture of a shape that a copy puts in the clipboard's HTML and RTF (#3146).
//!
//! The formats crate cannot draw (it sits below layout and render), so a shape, text box or group
//! in a copy would leave no trace in the HTML or RTF. Here each one is drawn the way a page is
//! and the copy's export document gets a PNG in its place, of the same size and placement. The
//! session's own copy keeps the real shape, so pasting back into WordCraft stays editable.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use wordcraft_doc::para::{Anchor, Float, ShapeKind, Wrap};
use wordcraft_doc::{Block, CharProps, Document, InlineObject, Paragraph, Path, Pos, StoryRef};

use crate::Session;

/// Pixels per point of a picture (192 dpi) before the cap.
const PICTURE_SCALE: f32 = 2.0;
/// Most pixels a single picture has; a bigger drawing is drawn at a lower scale.
const MAX_PICTURE_PIXELS: f32 = 4_000_000.0;
/// Total pixel budget across every drawing rasterized during a single Copy or Cut.
const MAX_TOTAL_PIXELS: f32 = 8_000_000.0;
/// Maximum number of drawings rasterized in a single Copy or Cut.
const MAX_DRAWINGS: usize = 64;
/// Maximum combined PNG bytes added for drawings so HTML (base64) and RTF (hex) stay within
/// [`crate::cmd::paste::MAX_PASTE_BYTES`].
const MAX_TOTAL_PNG_BYTES: usize = 4 << 20;
/// Deepest table nesting looked into.
const MAX_DEPTH: usize = wordcraft_doc::table::MAX_TABLE_DEPTH;

type Media = BTreeMap<String, Arc<Vec<u8>>>;

/// What the pictures are drawn with: the copy's own stories and the media, linked-chain parts, and
/// settings of the document it came from.
struct Scene {
    styles: Arc<wordcraft_doc::StyleSheet>,
    numbering: Arc<wordcraft_doc::Numbering>,
    settings: wordcraft_doc::Settings,
    parts: BTreeMap<u32, wordcraft_doc::Part>,
    media: Media,
    /// Resolved frame sizes for linked text boxes in the source document.
    chain_boxes: BTreeMap<u32, (f32, f32)>,
}

struct Budget {
    remaining_drawings: usize,
    remaining_pixels: f32,
    remaining_png_bytes: usize,
    /// PNG bytes the HTML headroom still allows, used once a drawing no longer fits the RTF room.
    html_png_bytes: usize,
}

impl Budget {
    /// Take `len` PNG bytes from the RTF budget when they fit there, else from the HTML headroom
    /// (which then becomes the budget for the rest of the copy). False when neither fits.
    fn take_png(&mut self, len: usize) -> bool {
        if len > self.remaining_png_bytes {
            if len > self.html_png_bytes {
                return false;
            }
            self.remaining_png_bytes = self.html_png_bytes;
        }
        self.remaining_png_bytes -= len;
        self.html_png_bytes = self.html_png_bytes.saturating_sub(len);
        true
    }

    fn exhausted(&self) -> bool {
        self.remaining_drawings == 0 || self.remaining_png_bytes.max(self.html_png_bytes) == 0 || self.remaining_pixels < 1.0
    }
}

/// Replace renderable shapes, text boxes and groups in `d`'s body (also in table cells) with
/// rendered PNG pictures, within the whole-operation pixel and transfer budgets. Returns the number
/// of PNGs added.
pub(crate) fn pictures_for_drawings(s: &mut Session, d: &mut Document) -> usize {
    let summary = scan_drawings(d);
    if summary.count == 0 {
        return 0;
    }
    let (rtf_png_budget, html_png_budget) = transfer_png_budgets(summary.media_bytes, summary.text_bytes);
    if rtf_png_budget.max(html_png_budget) == 0 {
        return 0;
    }
    let resolved_sizes = if summary.has_rel_size { resolve_selection_sizes(s, d) } else { Vec::new() };
    let (chain_parts, chain_boxes) = collect_linked_chains(s, &summary.text_boxes);

    let mut media = s.doc.media.clone();
    media.extend(d.media.iter().map(|(k, v)| (k.clone(), v.clone())));
    let mut parts = d.parts.clone();
    for (id, part) in chain_parts {
        parts.entry(id).or_insert(part);
    }
    let scene = Scene {
        styles: d.styles.clone(),
        numbering: d.numbering.clone(),
        settings: wordcraft_doc::Settings { page_color: None, page_picture: None, watermark: None, ..s.doc.settings.clone() },
        parts,
        media,
        chain_boxes,
    };

    let mut budget = Budget {
        remaining_drawings: summary.count.min(MAX_DRAWINGS),
        remaining_pixels: MAX_TOTAL_PIXELS,
        remaining_png_bytes: rtf_png_budget,
        html_png_bytes: html_png_budget,
    };
    let mut added = Media::new();
    let mut size_iter = resolved_sizes.into_iter();
    let mut todo: Vec<(&mut Block, usize)> = d.body.iter_mut().rev().map(|b| (Arc::make_mut(b), 0)).collect();
    while let Some((b, depth)) = todo.pop() {
        if budget.exhausted() {
            break;
        }
        match b {
            Block::Para(p) => replace_drawings(p, &scene, &mut size_iter, &mut budget, &mut added),
            Block::Table(t) if depth < MAX_DEPTH => {
                let cells = t.rows.iter_mut().rev().flat_map(|r| r.cells.iter_mut().rev());
                todo.extend(cells.flat_map(|c| c.blocks.iter_mut().rev()).map(|cb| (Arc::make_mut(cb), depth + 1)));
            }
            Block::Table(_) => {}
        }
    }
    let count = added.len();
    d.media.extend(added);
    count
}

struct Summary {
    count: usize,
    has_rel_size: bool,
    text_bytes: usize,
    media_bytes: usize,
    text_boxes: BTreeSet<u32>,
}

fn scan_drawings(d: &Document) -> Summary {
    let mut count = 0usize;
    let mut has_rel_size = false;
    let mut text_bytes = 0usize;
    let mut media_keys = BTreeSet::new();
    let mut text_boxes = BTreeSet::new();
    let mut todo: Vec<(&Block, usize)> = d.body.iter().map(|b| (&**b, 0)).collect();
    while let Some((b, depth)) = todo.pop() {
        match b {
            Block::Para(p) => {
                text_bytes = text_bytes.saturating_add(p.text.len());
                for o in &p.objects {
                    match o {
                        InlineObject::Image { media, .. } => {
                            media_keys.insert(media.as_str());
                        }
                        InlineObject::Graphic { graphic, .. } => {
                            for item in &graphic.items {
                                if let wordcraft_doc::graphic::GraphicItem::Image { media, .. } = item {
                                    media_keys.insert(media.as_str());
                                }
                            }
                        }
                        InlineObject::Shape { .. } | InlineObject::Group { .. } => {
                            if let Some((_, _, f)) = o.frame() {
                                if f.hidden {
                                    continue;
                                }
                                if f.rel_w.is_some() || f.rel_h.is_some() {
                                    has_rel_size = true;
                                }
                            }
                            count += 1;
                            text_boxes.extend(o.text_boxes());
                        }
                        _ => {}
                    }
                }
            }
            Block::Table(t) if depth < MAX_DEPTH => {
                for r in &t.rows {
                    for c in &r.cells {
                        for cb in &c.blocks {
                            todo.push((cb, depth + 1));
                        }
                    }
                }
            }
            Block::Table(_) => {}
        }
    }
    let media_bytes = media_keys.into_iter().filter_map(|k| d.media.get(k)).map(|v| v.len()).sum();
    Summary { count, has_rel_size, text_bytes, media_bytes, text_boxes }
}

/// PNG bytes the drawings may add: first keeping RTF (hex, 2x) within
/// [`crate::cmd::paste::MAX_PASTE_BYTES`], then keeping HTML (base64, 4/3x) within it, so a drawing
/// too big for RTF's room still reaches an HTML-only paste in another window.
fn transfer_png_budgets(existing_media_bytes: usize, text_bytes: usize) -> (usize, usize) {
    let estimated_base_rtf = existing_media_bytes.saturating_mul(2).saturating_add(text_bytes.saturating_mul(4)).saturating_add(65_536);
    let rtf_room = crate::cmd::paste::MAX_PASTE_BYTES.saturating_sub(estimated_base_rtf);
    let base64_media = (existing_media_bytes / 3).saturating_mul(4).saturating_add(4);
    let estimated_base_html = base64_media.saturating_add(text_bytes.saturating_mul(2)).saturating_add(65_536);
    let html_room = crate::cmd::paste::MAX_PASTE_BYTES.saturating_sub(estimated_base_html);
    (MAX_TOTAL_PNG_BYTES.min(rtf_room / 2), MAX_TOTAL_PNG_BYTES.min((html_room / 4).saturating_mul(3)))
}

/// Resolve layout frame sizes for drawings in `d` whose stored size uses `rel_w` or `rel_h`,
/// matching the source selection's drawings in reading order.
fn resolve_selection_sizes(s: &mut Session, d: &Document) -> Vec<Option<(f32, f32)>> {
    let mut positions = Vec::new();
    let mut frames = Vec::new();
    let mut collect_para = |p: &wordcraft_doc::Paragraph, story: StoryRef, path: &Path, from: usize, to: usize| {
        for (off, ch) in p.text.char_indices() {
            if off < from || off >= to {
                continue;
            }
            if ch != wordcraft_doc::para::OBJ {
                continue;
            }
            let Some(o) = p.object_at(off) else { continue };
            if !matches!(o, InlineObject::Shape { .. } | InlineObject::Group { .. }) {
                continue;
            }
            let Some((w, h, float)) = o.frame() else { continue };
            if float.hidden {
                continue;
            }
            positions.push(if float.rel_w.is_some() || float.rel_h.is_some() { Some(Pos { story, path: path.clone(), off }) } else { None });
            frames.push((w, h, float.clone()));
        }
    };

    if let Some((pos, _)) = crate::cmd::objects::object_selection(s) {
        if let Some(p) = s.doc.para(pos.story, &pos.path) {
            collect_para(p, pos.story, &pos.path, pos.off, pos.off + wordcraft_doc::para::OBJ.len_utf8());
        }
    } else if let Some(tp) = crate::cmd::table::selected_table(s) {
        let story = s.sel.focus.story;
        if let Some(blk) = s.doc.block(story, &tp) {
            collect_block_drawings(blk, story, &tp, &mut collect_para, 0);
        }
    } else if let Some(cr) = s.cell_range().cloned() {
        if let Some(t) = s.doc.table(cr.story, &cr.table) {
            for (r, c) in cr.cells(t) {
                for (bi, blk) in t.rows[r].cells[c].blocks.iter().enumerate() {
                    let mut p = cr.table.0.clone();
                    p.extend([r as u32, c as u32, bi as u32]);
                    collect_block_drawings(blk, cr.story, &Path(p), &mut collect_para, 0);
                }
            }
        }
    } else {
        let (a, b) = s.sel.ordered();
        if a.story == b.story {
            collect_range_drawings(&s.doc, &a, &b, &mut collect_para);
        }
    }

    let resolved: Vec<Option<(f32, f32)>> = positions
        .into_iter()
        .zip(frames)
        .map(|(pos, (w, h, float))| pos.map(|p| crate::cmd::objects::drawn_frame_size(s, &p, (w, h, &float))))
        .collect();

    // Only use the resolved list when it aligns with the renderable drawing count in `d`.
    let expected = scan_drawings(d).count;
    if resolved.len() == expected { resolved } else { Vec::new() }
}

fn collect_block_drawings(
    blk: &Block,
    story: StoryRef,
    path: &Path,
    f: &mut impl FnMut(&wordcraft_doc::Paragraph, StoryRef, &Path, usize, usize),
    depth: usize,
) {
    match blk {
        Block::Para(p) => f(p, story, path, 0, p.len()),
        Block::Table(t) if depth < MAX_DEPTH => {
            for (ri, r) in t.rows.iter().enumerate() {
                for (ci, c) in r.cells.iter().enumerate() {
                    for (bi, cb) in c.blocks.iter().enumerate() {
                        let mut p = path.0.clone();
                        p.extend([ri as u32, ci as u32, bi as u32]);
                        collect_block_drawings(cb, story, &Path(p), f, depth + 1);
                    }
                }
            }
        }
        Block::Table(_) => {}
    }
}

fn collect_range_drawings(doc: &Document, a: &Pos, b: &Pos, f: &mut impl FnMut(&wordcraft_doc::Paragraph, StoryRef, &Path, usize, usize)) {
    let blocks = match a.story {
        StoryRef::Body => &doc.body,
        StoryRef::Part(id) => match doc.parts.get(&id) {
            Some(part) => &part.blocks,
            None => return,
        },
    };
    for (i, blk) in blocks.iter().enumerate() {
        let path = Path::top(i);
        collect_range_block(blk, a.story, &path, a, b, f, 0);
    }
}

fn collect_range_block(
    blk: &Block,
    story: StoryRef,
    path: &Path,
    a: &Pos,
    b: &Pos,
    f: &mut impl FnMut(&wordcraft_doc::Paragraph, StoryRef, &Path, usize, usize),
    depth: usize,
) {
    match blk {
        Block::Para(p) => {
            if *path < a.path || *path > b.path {
                return;
            }
            let from = if *path == a.path { a.off } else { 0 };
            let to = if *path == b.path { b.off } else { p.len() };
            f(p, story, path, from, to);
        }
        Block::Table(t) if depth < MAX_DEPTH => {
            for (ri, r) in t.rows.iter().enumerate() {
                for (ci, c) in r.cells.iter().enumerate() {
                    for (bi, cb) in c.blocks.iter().enumerate() {
                        let mut p = path.0.clone();
                        p.extend([ri as u32, ci as u32, bi as u32]);
                        collect_range_block(cb, story, &Path(p), a, b, f, depth + 1);
                    }
                }
            }
        }
        Block::Table(_) => {}
    }
}

/// Gather missing linked text-box chain parts and resolved box sizes from `s` so copying a
/// follower box alone still lays out and renders the overflow text from its predecessors.
fn collect_linked_chains(s: &mut Session, box_ids: &BTreeSet<u32>) -> (BTreeMap<u32, wordcraft_doc::Part>, BTreeMap<u32, (f32, f32)>) {
    if box_ids.is_empty() {
        return (BTreeMap::new(), BTreeMap::new());
    }
    let mut chain_ids = BTreeSet::new();
    for id in box_ids {
        if let Some(chain) = s.doc.text_box_chain(*id) {
            chain_ids.extend(chain);
        }
    }
    if chain_ids.is_empty() {
        return (BTreeMap::new(), BTreeMap::new());
    }
    let mut parts = BTreeMap::new();
    for id in &chain_ids {
        if let Some(part) = s.doc.parts.get(id) {
            parts.insert(*id, part.clone());
        }
    }
    let mut sizes = s.doc.text_box_sizes(&chain_ids);
    let rel_boxes = find_rel_text_boxes(&s.doc, &chain_ids);
    for (id, pos, w, h, float) in rel_boxes {
        let resolved = crate::cmd::objects::drawn_frame_size(s, &pos, (w, h, &float));
        sizes.insert(id, resolved);
    }
    (parts, sizes)
}

fn find_rel_text_boxes(doc: &Document, ids: &BTreeSet<u32>) -> Vec<(u32, Pos, f32, f32, Float)> {
    let mut out = Vec::new();
    let stories = std::iter::once((StoryRef::Body, &doc.body)).chain(doc.parts.iter().map(|(id, p)| (StoryRef::Part(*id), &p.blocks)));
    for (story, blocks) in stories {
        for (i, blk) in blocks.iter().enumerate() {
            let path = Path::top(i);
            collect_block_drawings(
                blk,
                story,
                &path,
                &mut |p, st, pt, _, _| {
                    for (off, ch) in p.text.char_indices() {
                        if ch != wordcraft_doc::para::OBJ {
                            continue;
                        }
                        if let Some(o @ InlineObject::Shape { story: Some(id), .. }) = p.object_at(off)
                            && ids.contains(id)
                            && let Some((w, h, float)) = o.frame()
                            && (float.rel_w.is_some() || float.rel_h.is_some())
                        {
                            out.push((*id, Pos { story: st, path: pt.clone(), off }, w, h, float.clone()));
                        }
                    }
                },
                0,
            );
        }
    }
    out
}

fn replace_drawings(
    p: &mut Paragraph,
    scene: &Scene,
    resolved_sizes: &mut impl Iterator<Item = Option<(f32, f32)>>,
    budget: &mut Budget,
    added: &mut Media,
) {
    let mut changed = false;
    for o in p.objects.iter_mut() {
        if !matches!(o, InlineObject::Shape { .. } | InlineObject::Group { .. }) {
            continue;
        }
        let Some((stored_w, stored_h, mut float)) = o.frame().map(|(w, h, f)| (w, h, f.clone())) else { continue };
        if float.hidden {
            continue;
        }
        let (w, h) = resolved_sizes.next().flatten().unwrap_or((stored_w, stored_h));
        if budget.exhausted() {
            break;
        }
        let pixel_cap = MAX_PICTURE_PIXELS.min((budget.remaining_pixels / budget.remaining_drawings as f32).max(1.0));
        let Some((png, bw, bh, [pad_l, pad_t, _, _], used_pixels)) = draw(o, w, h, &float, scene, pixel_cap) else {
            continue;
        };
        budget.remaining_drawings -= 1;
        budget.remaining_pixels = (budget.remaining_pixels - used_pixels).max(0.0);
        if !budget.take_png(png.len()) {
            break;
        }
        let mut n = added.len() + 1;
        let key = loop {
            let key = format!("drawing{n}.png");
            if !scene.media.contains_key(&key) && !added.contains_key(&key) {
                break key;
            }
            n += 1;
        };
        added.insert(key.clone(), Arc::new(png));
        // The picture's title and description are the drawing's own; its PNG already carries any
        // rotation, mirroring, shadows, glows, outlines, and resolved relative sizing.
        let alt = if float.alt.text.is_empty() { float.alt.title.clone() } else { float.alt.text.clone() };
        let (spin_x, spin_y) = float.spin_pad(w, h);
        if float.wrap != Wrap::Inline {
            if float.h_align.is_none() {
                float.x -= pad_l + spin_x;
            }
            if float.v_align.is_none() {
                float.y -= pad_t + spin_y;
            }
        }
        float.rot = 0.0;
        float.flip_h = false;
        float.flip_v = false;
        float.rel_w = None;
        float.rel_h = None;
        float.effect = [0.0; 4];
        *o = InlineObject::Image { media: key, w: bw, h: bh, alt, float, crop: [0.0; 4], fx: Default::default(), ole: None };
        changed = true;
    }
    if changed {
        p.touch();
    }
}

fn finite_sw(stroke_width: f32) -> f32 {
    if stroke_width.is_finite() { stroke_width.clamp(0.25, 200.0) } else { 0.75 }
}

/// Minimum render box side for lines and connectors so horizontal/vertical strokes and centered
/// arrowheads (using `ArrowStyle::dims` and `arrow_unit`) are not clipped.
fn line_min_side(obj: &InlineObject) -> Option<f32> {
    let InlineObject::Shape { kind, stroke, stroke_width, extra, .. } = obj else { return None };
    if *kind != ShapeKind::Line && !kind.is_connector() {
        return None;
    }
    let sw = finite_sw(*stroke_width);
    let mut pad = (sw * 2.0).max(2.0);
    if stroke.is_some() {
        if extra.arrow_start {
            pad = pad.max(extra.start_style.dims(sw).1);
        }
        if extra.arrow_end {
            pad = pad.max(extra.end_style.dims(sw).1);
        }
    }
    Some(pad)
}

/// Page-space overhang `[left, top, right, bottom]` beyond the spun `(sw_box, sh_box)` frame of
/// `obj` for its outline stroke, glow, shadow, and recorded `effect_extent`.
fn drawing_padding(obj: &InlineObject, w: f32, h: f32, source_float: &Float, sw_box: f32, sh_box: f32) -> [f32; 4] {
    let spin = source_float.spin();
    let fe = source_float.effect_extent();
    let mut pad = match obj {
        InlineObject::Shape { stroke, stroke_width, effects, .. } => {
            let sw_pad = if stroke.is_some() { finite_sw(*stroke_width) / 2.0 } else { 0.0 };
            let fx = effects.sanitized();
            let glow = fx.glow.map_or(0.0, |g| g.size);
            let iso = sw_pad + glow;
            let (ew, eh) = spin.extent(w + 2.0 * iso, h + 2.0 * iso);
            let (iso_x, iso_y) = ((ew - sw_box) / 2.0, (eh - sh_box) / 2.0);
            let sh = fx.shadow.map_or([0.0; 4], |s| {
                let (dx0, dy0) = s.offset();
                let (dx, dy) = if s.rot_with_shape { spin.apply(0.0, 0.0, dx0, dy0) } else { (dx0, dy0) };
                let (sbw, sbh) = spin.extent(w + 2.0 * (sw_pad + s.blur / 2.0), h + 2.0 * (sw_pad + s.blur / 2.0));
                let (sr_x, sr_y) = ((sbw - sw_box) / 2.0, (sbh - sh_box) / 2.0);
                [(sr_x - dx).max(0.0), (sr_y - dy).max(0.0), (sr_x + dx).max(0.0), (sr_y + dy).max(0.0)]
            });
            [iso_x.max(sh[0]).max(fe[0]), iso_y.max(sh[1]).max(fe[1]), iso_x.max(sh[2]).max(fe[2]), iso_y.max(sh[3]).max(fe[3])]
        }
        InlineObject::Group { canvas, .. } => {
            let iso = canvas.as_ref().filter(|c| c.stroke.is_some()).map_or(0.0, |c| finite_sw(c.stroke_width) / 2.0);
            let (ew, eh) = spin.extent(w + 2.0 * iso, h + 2.0 * iso);
            let (iso_x, iso_y) = ((ew - sw_box) / 2.0, (eh - sh_box) / 2.0);
            [iso_x.max(fe[0]), iso_y.max(fe[1]), iso_x.max(fe[2]), iso_y.max(fe[3])]
        }
        _ => fe,
    };
    if let Some(min_side) = line_min_side(obj) {
        let extra_x = (min_side - (sw_box + pad[0] + pad[2])).max(0.0) / 2.0;
        let extra_y = (min_side - (sh_box + pad[1] + pad[3])).max(0.0) / 2.0;
        pad[0] += extra_x;
        pad[2] += extra_x;
        pad[1] += extra_y;
        pad[3] += extra_y;
    }
    pad
}

/// `obj` (a `w` × `h` points drawing) as PNG: a page sized to its turned and padded bounds with the
/// drawing placed so its effects and outline fit inside, laid out and rendered as any page.
fn draw(obj: &InlineObject, w: f32, h: f32, source_float: &Float, scene: &Scene, pixel_cap: f32) -> Option<(Vec<u8>, f32, f32, [f32; 4], f32)> {
    let line_pad = line_min_side(obj);
    let valid_dims = if line_pad.is_some() {
        w.is_finite() && h.is_finite() && w >= 0.0 && h >= 0.0 && (w > 0.0 || h > 0.0)
    } else {
        w.is_finite() && h.is_finite() && w > 0.0 && h > 0.0
    };
    if !valid_dims {
        return None;
    }
    let spin = source_float.spin();
    let (sw_box, sh_box) = spin.extent(w, h);
    let pad = drawing_padding(obj, w, h, source_float, sw_box, sh_box);
    let bw = sw_box + pad[0] + pad[2];
    let bh = sh_box + pad[1] + pad[3];
    if !(bw.is_finite() && bh.is_finite() && bw > 0.0 && bh > 0.0) {
        return None;
    }

    let mut obj = obj.clone();
    obj.set_size(w, h);
    *obj.float_mut()? = Float {
        wrap: Wrap::InFrontOfText,
        h_rel: Anchor::Page,
        v_rel: Anchor::Page,
        x: pad[0] + (sw_box - w) / 2.0,
        y: pad[1] + (sh_box - h) / 2.0,
        rot: source_float.rot,
        flip_h: source_float.flip_h,
        flip_v: source_float.flip_v,
        ..Float::default()
    };

    let own_boxes: BTreeSet<u32> = obj.text_boxes().into_iter().collect();
    let mut page = Document::new();
    page.styles = scene.styles.clone();
    page.numbering = scene.numbering.clone();
    page.settings = scene.settings.clone();
    page.parts = scene.parts.clone();
    page.media = scene.media.clone();

    let mut para = Paragraph::new();
    para.insert_object(0, obj, &CharProps::default()).ok()?;
    let mut body = vec![Arc::new(Block::Para(para))];

    // Place any linked text-box chain siblings (e.g. predecessor boxes holding the text) on page 2
    // so layout computes the chain overflow without drawing them onto page 1.
    let mut chain_siblings = Vec::new();
    for id in &own_boxes {
        if let Some(chain) = page.text_box_chain(*id) {
            for cid in chain {
                if !own_boxes.contains(&cid) && !chain_siblings.contains(&cid) {
                    chain_siblings.push(cid);
                }
            }
        }
    }
    if !chain_siblings.is_empty() {
        let mut p2 = Paragraph::new();
        p2.props.page_break_before = Some(true);
        for cid in chain_siblings {
            let (cw, ch) = scene.chain_boxes.get(&cid).copied().unwrap_or((144.0, 72.0));
            let sibling = InlineObject::Shape {
                kind: ShapeKind::TextBox,
                w: cw,
                h: ch,
                fill: None,
                stroke: None,
                stroke_width: 0.0,
                float: Float { wrap: Wrap::InFrontOfText, ..Float::default() },
                story: Some(cid),
                freeform: None,
                effects: Default::default(),
                extra: Default::default(),
            };
            let off = p2.len();
            let _ = p2.insert_object(off, sibling, &CharProps::default());
        }
        body.push(Arc::new(Block::Para(p2)));
    }

    page.body = body;
    let s = &mut page.last_section;
    (s.page_w, s.page_h) = (bw, bh);
    (s.margin_top, s.margin_bottom, s.margin_left, s.margin_right) = (0.0, 0.0, 0.0, 0.0);
    (s.header, s.footer, s.gutter) = (0.0, 0.0, 0.0);
    let scale = PICTURE_SCALE.min((pixel_cap / (bw * bh)).sqrt());
    let laid = wordcraft_layout::layout(&page, &mut wordcraft_layout::LayoutCache::new(), &wordcraft_layout::LayoutOptions::default());
    let first = laid.pages.first()?;
    let opts = wordcraft_render::RenderOptions { display: crate::strict::png_display(), ..Default::default() };
    let rendered = wordcraft_render::render_page(&page, first, scale, &opts);
    let used_pixels = (rendered.width as f32) * (rendered.height as f32);
    let png = rendered.to_png();
    (!png.is_empty()).then_some((png, bw, bh, pad, used_pixels))
}
