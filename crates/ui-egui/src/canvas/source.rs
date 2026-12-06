//! The document's pages as the page view's source: sizes from the layout, pictures rendered by the raster
//! renderer and versioned by what the pages show.

use std::cell::RefCell;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::sync::Arc;

use craft::behavior::kurbo::Size;
use craft::pages::ui::PageSource;
use craft::ui::primitives::textures::{LoadedPicture, Revision, ThumbRender, ThumbRequest, ThumbSource};
use wordcraft_doc::{Document, InlineObject, Pos};
use wordcraft_layout::DocLayout;

use super::WordApp;
use super::pages::{PageKeys, page_render_options, page_shows, view_key};

/// A page dimension (points) safe to lay out: finite, at least 1 pt, at most `cap`.
fn dim(v: f32, cap: f32) -> f64 {
    f64::from(if v.is_finite() { v.clamp(1.0, cap) } else { 72.0 })
}

/// The pages of one pass's layout. It owns what it reads (the page view holds it while the body edits the app), so
/// the document is a copy taken for the pass: its blocks, styles and numbering are shared, not duplicated.
pub(super) struct WordPages {
    doc: Arc<Document>,
    layout: Arc<DocLayout>,
    keys: RefCell<PageKeys>,
    view: u64,
    options: wordcraft_render::RenderOptions,
    /// The page a drag took an object off, and the object: rendered without it.
    hidden: Option<(usize, Pos)>,
}

impl WordPages {
    /// The source of `layout` for this pass. The page fingerprints move out of the app for the pass; give them back
    /// with [`WordPages::into_keys`].
    pub(super) fn new(app: &mut WordApp, layout: &Arc<DocLayout>, dim_body: bool, hidden: Option<(usize, Pos)>) -> Self {
        let view = view_key(app, dim_body);
        let options = page_render_options(app, dim_body);
        let doc = if let Some((_, preview, _, _)) = &app.canvas.table_preview_layout {
            Arc::new(preview.clone())
        } else {
            let key = (app.session.document_id(), app.session.rev());
            match &app.canvas.doc_snapshot {
                Some((k, snap)) if *k == key => Arc::clone(snap),
                _ => {
                    let snap = Arc::new(app.session.doc.clone());
                    app.canvas.doc_snapshot = Some((key, Arc::clone(&snap)));
                    snap
                }
            }
        };
        WordPages { doc, layout: layout.clone(), keys: RefCell::new(std::mem::take(&mut app.canvas.page_keys)), view, options, hidden }
    }

    /// The pass's document snapshot, shared with the accessibility describer so the pass holds one copy.
    pub(super) fn doc(&self) -> Arc<Document> {
        Arc::clone(&self.doc)
    }

    /// The page fingerprints, to put back into the canvas state.
    pub(super) fn into_keys(self) -> PageKeys {
        self.keys.into_inner()
    }
}

impl ThumbSource<usize> for WordPages {
    fn revision(&self, page: &usize, request: &ThumbRequest) -> Revision {
        let mut h = DefaultHasher::new();
        page_shows(&mut self.keys.borrow_mut(), &self.layout, *page, self.view).hash(&mut h);
        let tile = request.region.map_or([0.0, 0.0, 1.0, 1.0], |r| [r.min.x, r.min.y, r.max.x, r.max.y]);
        hidden_for_tile(&self.doc, &self.layout, *page, self.hidden.as_ref(), tile).hash(&mut h);
        Revision::new(h.finish())
    }

    fn render(&self, page: &usize, request: &ThumbRequest) -> ThumbRender {
        let index = *page;
        let Some(p) = self.layout.pages.get(index) else { return ThumbRender::Blank };
        let (pw, ph) = (dim(p.w, 1e5) as f32, dim(p.h, 1e6) as f32);
        let whole = request.region.is_none();
        let (x0, y0, x1, y1) = match request.region {
            Some(r) => (r.min.x.clamp(0.0, 1.0), r.min.y.clamp(0.0, 1.0), r.max.x.clamp(0.0, 1.0), r.max.y.clamp(0.0, 1.0)),
            None => (0.0, 0.0, 1.0, 1.0),
        };
        let area = wordcraft_geom::Rect::new(x0 * pw, y0 * ph, ((x1 - x0) * pw).max(0.01), ((y1 - y0) * ph).max(0.01));
        let longest = area.w.max(area.h);
        let cap = wordcraft_render::MAX_SIDE as f32 / longest;
        let scale = request.side as f32 / longest;
        let scale = if scale.is_finite() { scale.clamp(0.01, cap.max(0.01)) } else { 1.0 };
        let (doc, layout) = (Arc::clone(&self.doc), Arc::clone(&self.layout));
        let mut options = self.options.clone();
        options.display.hide_object = self.hidden.as_ref().filter(|(hidden, _)| *hidden == index).map(|(_, pos)| pos.clone());
        ThumbRender::Later(Box::new(move |_cancel| {
            let Some(page) = layout.pages.get(index) else { return Ok(LoadedPicture::Blank) };
            let img = if whole {
                wordcraft_render::render_page(&doc, page, scale, &options)
            } else {
                wordcraft_render::render_area(&doc, page, area, scale, &options)
            };
            // Both are premultiplied RGBA8, so the pixels go across as they are.
            Ok(LoadedPicture::Image(egui::ColorImage::from_rgba_premultiplied([img.width as usize, img.height as usize], &img.pixels)))
        }))
    }
}

impl PageSource for WordPages {
    fn page_count(&self) -> usize {
        self.layout.pages.len()
    }

    fn page_size(&self, page: usize) -> Size {
        match self.layout.pages.get(page) {
            Some(p) => Size::new(dim(p.w, 1e5), dim(p.h, 1e6)),
            None => Size::new(72.0, 72.0),
        }
    }
}

/// Include the hidden object in only the page tiles whose pixels it can affect. Unrelated page
/// tiles keep their cache revisions through the hide/restore handoff.
fn hidden_for_tile<'a>(doc: &Document, layout: &DocLayout, page: usize, hidden: Option<&'a (usize, Pos)>, tile: [f32; 4]) -> Option<&'a Pos> {
    let (hidden_page, pos) = hidden?;
    if *hidden_page != page {
        return None;
    }
    // If a lookup fails while the object is hidden, invalidate this page's tiles
    // conservatively. Hashing None here could leave a cached tile without the object
    // after the hide/restore handoff.
    let Some(object) = layout.object(pos, page) else { return Some(pos) };
    let Some(page_layout) = layout.pages.get(page) else { return Some(pos) };
    let Some(source) = doc.para_at(pos).and_then(|para| para.object_at(pos.off)) else { return Some(pos) };
    let Some(frame) = source.frame() else { return Some(pos) };
    let effects = frame.2.effect_extent();
    let stroke = match source {
        InlineObject::Shape { stroke: Some(_), stroke_width, .. } => stroke_width.max(0.0) / 2.0,
        InlineObject::Group { canvas: Some(style), .. } if style.stroke.is_some() => style.stroke_width.max(0.0) / 2.0,
        _ => 0.0,
    };
    tile_intersects(object.bounds(), page_layout.w, page_layout.h, tile, effects, stroke).then_some(pos)
}

fn tile_intersects(bounds: wordcraft_geom::Rect, page_w: f32, page_h: f32, tile: [f32; 4], effects: [f32; 4], stroke: f32) -> bool {
    let tile = [tile[0] * page_w, tile[1] * page_h, tile[2] * page_w, tile[3] * page_h];
    let left = effects[0] + stroke;
    let top = effects[1] + stroke;
    let right = effects[2] + stroke;
    let bottom = effects[3] + stroke;
    bounds.x - left < tile[2] && bounds.x + bounds.w + right > tile[0] && bounds.y - top < tile[3] && bounds.y + bounds.h + bottom > tile[1]
}

#[cfg(test)]
mod tests {
    use super::tile_intersects;
    use wordcraft_geom::Rect;

    #[test]
    fn only_tiles_overlapping_the_object_are_invalidated() {
        let object = Rect::new(120.0, 240.0, 80.0, 60.0);
        assert!(tile_intersects(object, 600.0, 800.0, [0.1, 0.2, 0.4, 0.5], [0.0; 4], 0.0));
        assert!(!tile_intersects(object, 600.0, 800.0, [0.0, 0.0, 0.1, 0.2], [0.0; 4], 0.0));
        assert!(!tile_intersects(object, 600.0, 800.0, [0.5, 0.2, 0.9, 0.5], [0.0; 4], 0.0));
        assert!(!tile_intersects(object, 600.0, 800.0, [0.34, 0.30, 0.4, 0.4], [0.0; 4], 0.0));
        assert!(tile_intersects(object, 600.0, 800.0, [0.34, 0.30, 0.4, 0.4], [0.0, 0.0, 16.0, 0.0], 0.0));
        assert!(tile_intersects(object, 600.0, 800.0, [0.34, 0.30, 0.4, 0.4], [0.0; 4], 8.0));
    }
}
