//! The picture of a shape that a copy puts in the clipboard's HTML and RTF (#3146).
//!
//! The formats crate cannot draw (it sits below layout and render), so a shape, text box or group
//! in a copy would leave no trace in the HTML or RTF. Here each one is drawn the way a page is
//! and the copy's export document gets a PNG in its place, of the same size and placement. The
//! session's own copy keeps the real shape, so pasting back into WordCraft stays editable.

use std::collections::BTreeMap;
use std::sync::Arc;

use wordcraft_doc::para::{Anchor, Float, Wrap};
use wordcraft_doc::{Block, CharProps, Document, InlineObject, Paragraph};

/// Pixels per point of a picture (192 dpi) before the cap.
const PICTURE_SCALE: f32 = 2.0;
/// Most pixels a picture has; a bigger drawing is drawn at a lower scale.
const MAX_PICTURE_PIXELS: f32 = 4_000_000.0;
/// Deepest table nesting looked into.
const MAX_DEPTH: usize = wordcraft_doc::table::MAX_TABLE_DEPTH;

type Media = BTreeMap<String, Arc<Vec<u8>>>;

/// What the pictures are drawn with: the copy's own stories and the media and settings of the
/// document it came from.
struct Scene {
    styles: Arc<wordcraft_doc::StyleSheet>,
    numbering: Arc<wordcraft_doc::Numbering>,
    settings: wordcraft_doc::Settings,
    parts: BTreeMap<u32, wordcraft_doc::Part>,
    media: Media,
}

/// Replace every shape, text box and group in `d`'s body (also in table cells) with a picture of
/// it, of the same size and placement, its PNG added to `d.media`. A drawing that cannot be drawn
/// stays as it is. `source` is the document the copy was made in.
pub(crate) fn pictures_for_drawings(d: &mut Document, source: &Document) {
    let mut media = source.media.clone();
    media.extend(d.media.iter().map(|(k, v)| (k.clone(), v.clone())));
    let scene = Scene {
        styles: d.styles.clone(),
        numbering: d.numbering.clone(),
        settings: wordcraft_doc::Settings { page_color: None, ..source.settings.clone() },
        parts: d.parts.clone(),
        media,
    };
    let mut added = Media::new();
    let mut todo: Vec<(&mut Block, usize)> = d.body.iter_mut().rev().map(|b| (Arc::make_mut(b), 0)).collect();
    while let Some((b, depth)) = todo.pop() {
        match b {
            Block::Para(p) => replace_drawings(p, &scene, &mut added),
            Block::Table(t) if depth < MAX_DEPTH => {
                let cells = t.rows.iter_mut().rev().flat_map(|r| r.cells.iter_mut().rev());
                todo.extend(cells.flat_map(|c| c.blocks.iter_mut().rev()).map(|cb| (Arc::make_mut(cb), depth + 1)));
            }
            Block::Table(_) => {}
        }
    }
    d.media.extend(added);
}

fn replace_drawings(p: &mut Paragraph, scene: &Scene, added: &mut Media) {
    let mut changed = false;
    for o in p.objects.iter_mut() {
        if !matches!(o, InlineObject::Shape { .. } | InlineObject::Group { .. }) {
            continue;
        }
        let Some((w, h, mut float)) = o.frame().map(|(w, h, f)| (w, h, f.clone())) else { continue };
        if float.hidden {
            continue;
        }
        let Some((png, bw, bh)) = draw(o, w, h, &float, scene) else { continue };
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
        // rotation or mirroring (HTML and RTF do not emit image transforms).
        let alt = if float.alt.text.is_empty() { float.alt.title.clone() } else { float.alt.text.clone() };
        float.rot = 0.0;
        float.flip_h = false;
        float.flip_v = false;
        *o = InlineObject::Image { media: key, w: bw, h: bh, alt, float, crop: [0.0; 4], fx: Default::default(), ole: None };
        changed = true;
    }
    if changed {
        p.touch();
    }
}

/// Minimum render box side for lines and connectors so horizontal/vertical strokes and arrowheads
/// are not clipped when one frame dimension is zero or very thin.
fn line_min_side(obj: &InlineObject) -> Option<f32> {
    let InlineObject::Shape { kind, stroke_width, extra, .. } = obj else { return None };
    if *kind != wordcraft_doc::para::ShapeKind::Line && !kind.is_connector() {
        return None;
    }
    let sw = if stroke_width.is_finite() { stroke_width.clamp(0.25, 200.0) } else { 0.75 };
    let pad = if extra.arrow_start || extra.arrow_end { (sw * 4.0).max(4.0) } else { (sw * 2.0).max(2.0) };
    Some(pad)
}

/// `obj` (a `w` × `h` points drawing) as PNG: a page sized to its turned bounds with the drawing
/// centred on it, laid out and rendered as any page. The background is white. `None` when the
/// drawing has no size to draw or the render fails.
fn draw(obj: &InlineObject, w: f32, h: f32, source_float: &Float, scene: &Scene) -> Option<(Vec<u8>, f32, f32)> {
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
    let (mut bw, mut bh) = spin.extent(w, h);
    if let Some(pad) = line_pad {
        bw = bw.max(pad);
        bh = bh.max(pad);
    }
    if !(bw.is_finite() && bh.is_finite() && bw > 0.0 && bh > 0.0) {
        return None;
    }
    let mut obj = obj.clone();
    *obj.float_mut()? = Float {
        wrap: Wrap::InFrontOfText,
        h_rel: Anchor::Page,
        v_rel: Anchor::Page,
        x: (bw - w) / 2.0,
        y: (bh - h) / 2.0,
        rot: source_float.rot,
        flip_h: source_float.flip_h,
        flip_v: source_float.flip_v,
        ..Float::default()
    };
    let mut page = Document::new();
    page.styles = scene.styles.clone();
    page.numbering = scene.numbering.clone();
    page.settings = scene.settings.clone();
    page.parts = scene.parts.clone();
    page.media = scene.media.clone();
    let mut para = Paragraph::new();
    para.insert_object(0, obj, &CharProps::default()).ok()?;
    page.body = vec![Arc::new(Block::Para(para))];
    let s = &mut page.last_section;
    (s.page_w, s.page_h) = (bw, bh);
    (s.margin_top, s.margin_bottom, s.margin_left, s.margin_right) = (0.0, 0.0, 0.0, 0.0);
    (s.header, s.footer, s.gutter) = (0.0, 0.0, 0.0);
    let scale = PICTURE_SCALE.min((MAX_PICTURE_PIXELS / (bw * bh)).sqrt());
    let laid = wordcraft_layout::layout(&page, &mut wordcraft_layout::LayoutCache::new(), &wordcraft_layout::LayoutOptions::default());
    let first = laid.pages.first()?;
    let opts = wordcraft_render::RenderOptions { display: crate::strict::png_display(), ..Default::default() };
    let png = wordcraft_render::render_page(&page, first, scale, &opts).to_png();
    (!png.is_empty()).then_some((png, bw, bh))
}
