//! The document's pages as the page view's source: sizes from the layout, pictures rendered by the raster
//! renderer and versioned by what the pages show.

use std::cell::RefCell;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::sync::Arc;

use craft::behavior::kurbo::Size;
use craft::pages::ui::PageSource;
use craft::ui::primitives::textures::{LoadedPicture, MAX_TEXTURE, Revision, ThumbRender, ThumbRequest, ThumbSource};
use wordcraft_doc::{Document, InlineObject, Pos};
use wordcraft_layout::DocLayout;

use super::WordApp;
use super::pages::{PageKeys, lcd_for, page_render_options, page_shows, picture_pixels, raster_scale, view_key};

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
    /// Screen points per document point in the view these pages show in, when it is one whose pages are drawn at
    /// that scale (the page view); `None` where the view sizes its pages itself (Read Mode's columns). With the
    /// screen's density it gives the scale at which a picture is the screen's own ([`raster_scale`]).
    view_scale: Option<f32>,
    /// Where the page view put each page (page, its place in screen points) the last time the view was at rest;
    /// empty for a view that sizes its pages itself. A picture is made exactly as many pixels each way as its
    /// place is ([`picture_pixels`]).
    placed: Vec<(usize, egui::Rect)>,
    /// File › Options › General › Screen text smoothing, and what the system says of the screen's text.
    smoothing: wordcraft_engine::cmd::view::TextSmoothing,
    screen_text: crate::screen_text::ScreenText,
    /// The page that holds the caret. Its pictures (the whole page and the part in view) are rendered in the pass that
    /// asks for them, so a typed letter shows in the frame of its key, up to `SYNC_PIXELS`; every other page renders on a worker.
    caret_page: Option<usize>,
}

/// The page view asks for pictures whose longest side is a multiple of this many pixels
/// (`ThumbRequest::side`).
const SIDE_STEP: u32 = 16;

/// The most pixels a caret-page picture may have and still render in the pass: enough for a Letter or A4 page at
/// 100 % on a 2x display (about 3.5 Mpx; at the measured 3-5 ms per 0.9 Mpx, up to about 20 ms in the pass, no
/// later than the same picture from a worker). A larger picture (zoom above about 107 % on a 2x display) renders on
/// a worker; zoomed past the texture side, the part in view usually fits and the whole page does not.
// lean: fixed pixel budget; time renders and adapt it if machines differ widely.
const SYNC_PIXELS: f32 = 4.0e6;

impl WordPages {
    /// The source of `layout` for this pass. The page fingerprints move out of the app for the pass; give them back
    /// with [`WordPages::into_keys`]. `caret_page` (the caret's page in `layout`) is rendered in the pass when its
    /// picture has at most `SYNC_PIXELS` pixels, and on a worker otherwise.
    /// `view_scale` is the view's screen points per document point where its pages are drawn at exactly that scale,
    /// so that their pictures can be rasterised one pixel per device pixel.
    pub(super) fn new(
        app: &mut WordApp,
        layout: &Arc<DocLayout>,
        dim_body: bool,
        hidden: Option<(usize, Pos)>,
        view_scale: Option<f32>,
        caret_page: Option<usize>,
    ) -> Self {
        let view_scale = view_scale.filter(|scale| scale.is_finite() && *scale > 0.0);
        let placed = if view_scale.is_some() { app.canvas.settled_pages.clone() } else { Vec::new() };
        let view = {
            // A picture rasterised for another zoom is not this zoom's, even where the side asked for is the same.
            let mut h = DefaultHasher::new();
            (view_key(app, dim_body), view_scale.map(f32::to_bits)).hash(&mut h);
            h.finish()
        };
        let (smoothing, screen_text) = (app.session.prefs.text_smoothing, crate::screen_text::current());
        let options = page_render_options(app, dim_body);
        let doc = if let Some((preview, _, _)) = app.canvas.shown_preview() {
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
        let keys = RefCell::new(std::mem::take(&mut app.canvas.page_keys));
        WordPages { doc, layout: layout.clone(), keys, view, options, hidden, view_scale, placed, smoothing, screen_text, caret_page }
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

/// What a request for a page's picture is rasterised as.
pub(super) struct RasterPlan {
    /// The whole page, or only `area` of it.
    pub(super) whole: bool,
    /// The part of the page to rasterise, in document points.
    pub(super) area: wordcraft_geom::Rect,
    /// Pixels per document point.
    pub(super) scale: f32,
    /// The picture's size in pixels where it is made to fill its place on screen exactly; `None` for one made at
    /// `scale`, a whole pixel up each way.
    pub(super) pixels: Option<(u32, u32)>,
    pub(super) options: wordcraft_render::RenderOptions,
}

impl WordPages {
    /// What of page `index` a picture for `request` shows and how large it is made: whether it is the whole page,
    /// the area in document points, the pixels per point, and the picture's size in pixels where it is made to
    /// fill its place exactly. `None` for a page the layout doesn't have.
    fn geometry(&self, index: usize, request: &ThumbRequest) -> Option<(bool, wordcraft_geom::Rect, f32, Option<(u32, u32)>)> {
        let p = self.layout.pages.get(index)?;
        let (pw, ph) = (dim(p.w, 1e5) as f32, dim(p.h, 1e6) as f32);
        let whole = request.region.is_none();
        let (x0, y0, x1, y1) = match request.region {
            Some(r) => (r.min.x.clamp(0.0, 1.0), r.min.y.clamp(0.0, 1.0), r.max.x.clamp(0.0, 1.0), r.max.y.clamp(0.0, 1.0)),
            None => (0.0, 0.0, 1.0, 1.0),
        };
        let area = wordcraft_geom::Rect::new(x0 * pw, y0 * ph, ((x1 - x0) * pw).max(0.01), ((y1 - y0) * ph).max(0.01));
        let longest = area.w.max(area.h);
        let cap = wordcraft_render::MAX_SIDE as f32 / longest;
        // Use the display scale when it accounts for the side asked for. The placement below supplies
        // the exact rounded pixel dimensions when available.
        let (scale, own) = raster_scale(request.side, SIDE_STEP, longest, self.view_scale.map(|s| s * request.pixels_per_point));
        let own = own && scale <= cap;
        let scale = if scale.is_finite() { scale.clamp(0.01, cap.max(0.01)) } else { 1.0 };
        // Exactly as many pixels each way as the picture's place on screen has, where that is known and is this
        // scale's: a pixel more and the page view scales the picture into its place.
        let place = self.placed.iter().find(|(page, _)| *page == index).map(|(_, rect)| *rect);
        let pixels = place
            .filter(|_| own)
            .and_then(|place| picture_pixels(place, request.region, request.pixels_per_point, (area.w * scale, area.h * scale)))
            // A place can round to a pixel more than the largest texture, and a larger picture is halved.
            .filter(|(w, h)| *w.max(h) <= MAX_TEXTURE);
        Some((whole, area, scale, pixels))
    }

    /// How page `index` is rasterised for `request`; `None` for a page the layout doesn't have.
    pub(super) fn plan(&self, index: usize, request: &ThumbRequest) -> Option<RasterPlan> {
        let (whole, area, scale, pixels) = self.geometry(index, request)?;
        let mut options = self.options.clone();
        options.display.hide_object = self.hidden.as_ref().filter(|(hidden, _)| *hidden == index).map(|(_, pos)| pos.clone());
        // LCD text needs the exact settled raster size. Even at the screen's scale an unplaced
        // picture rounds its size up, and resampling it into its eventual place can shift colour stripes.
        options.lcd =
            lcd_for(self.smoothing, self.screen_text.subpixel, self.screen_text.stripes, request.pixels_per_point).filter(|_| pixels.is_some());
        Some(RasterPlan { whole, area, scale, pixels, options })
    }
}

impl ThumbSource<usize> for WordPages {
    fn revision(&self, page: &usize, request: &ThumbRequest) -> Revision {
        let mut h = DefaultHasher::new();
        page_shows(&mut self.keys.borrow_mut(), &self.layout, *page, self.view).hash(&mut h);
        let tile = request.region.map_or([0.0, 0.0, 1.0, 1.0], |r| [r.min.x, r.min.y, r.max.x, r.max.y]);
        hidden_for_tile(&self.doc, &self.layout, *page, self.hidden.as_ref(), tile).hash(&mut h);
        // A picture made for another place's pixel size is not this place's.
        self.geometry(*page, request).and_then(|(.., pixels)| pixels).hash(&mut h);
        Revision::new(h.finish())
    }

    fn render(&self, page: &usize, request: &ThumbRequest) -> ThumbRender {
        let index = *page;
        let Some(RasterPlan { whole, area, scale, pixels, options }) = self.plan(index, request) else { return ThumbRender::Blank };
        let (doc, layout) = (Arc::clone(&self.doc), Arc::clone(&self.layout));
        // The caret's page renders in the pass that asks for it, so a typed letter shows in the frame of its key,
        // when it is small enough (`SYNC_PIXELS`); everything else renders on a worker.
        let draw = move || -> Option<egui::ColorImage> {
            let page = layout.pages.get(index)?;
            let img = if let Some((w, h)) = pixels {
                wordcraft_render::render_area_to(&doc, page, area, w, h, &options)
            } else if whole {
                wordcraft_render::render_page(&doc, page, scale, &options)
            } else {
                wordcraft_render::render_area(&doc, page, area, scale, &options)
            };
            // Both are premultiplied RGBA8, so the pixels go across as they are.
            Some(egui::ColorImage::from_rgba_premultiplied([img.width as usize, img.height as usize], &img.pixels))
        };
        let (w, h) = pixels.map_or((area.w * scale, area.h * scale), |(w, h)| (w as f32, h as f32));
        if self.caret_page == Some(index) && w * h <= SYNC_PIXELS {
            return draw().map_or(ThumbRender::Blank, ThumbRender::Ready);
        }
        ThumbRender::Later(Box::new(move |_cancel| Ok(draw().map_or(LoadedPicture::Blank, LoadedPicture::Image))))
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
