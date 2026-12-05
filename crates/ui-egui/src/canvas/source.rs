//! The document's pages as the page view's source: sizes from the layout, pictures rendered by the raster
//! renderer and versioned by what the pages show.

use std::cell::RefCell;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::sync::Arc;

use craft::behavior::kurbo::Size;
use craft::pages::ui::PageSource;
use craft::ui::primitives::textures::{LoadedPicture, Revision, ThumbRender, ThumbRequest, ThumbSource};
use wordcraft_doc::{Document, Pos};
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
    /// The page that holds the caret. Its pictures (the whole page and the part in view) are rendered in the pass that
    /// asks for them, so a typed letter shows in the frame of its key; every other page renders on a worker.
    caret_page: Option<usize>,
}

impl WordPages {
    /// The source of `layout` for this pass, with `caret_page` (the caret's page in `layout`) rendered in the pass. The
    /// page fingerprints move out of the app for the pass; give them back with [`WordPages::into_keys`].
    pub(super) fn new(app: &mut WordApp, layout: &Arc<DocLayout>, dim_body: bool, hidden: Option<(usize, Pos)>, caret_page: Option<usize>) -> Self {
        let view = view_key(app, dim_body, hidden.as_ref().map(|(_, p)| p));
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
        WordPages { doc, layout: layout.clone(), keys: RefCell::new(std::mem::take(&mut app.canvas.page_keys)), view, options, hidden, caret_page }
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
    fn revision(&self, page: &usize, _request: &ThumbRequest) -> Revision {
        let mut h = DefaultHasher::new();
        page_shows(&mut self.keys.borrow_mut(), &self.layout, *page, self.view).hash(&mut h);
        Revision::new(h.finish())
    }

    fn render(&self, page: &usize, request: &ThumbRequest) -> ThumbRender {
        let index = *page;
        let Some(p) = self.layout.pages.get(index) else { return ThumbRender::Blank };
        let (pw, ph) = (dim(p.w, 1e5) as f32, dim(p.h, 1e6) as f32);
        let (x0, y0, x1, y1) = match request.region {
            Some(r) => (r.min.x.clamp(0.0, 1.0), r.min.y.clamp(0.0, 1.0), r.max.x.clamp(0.0, 1.0), r.max.y.clamp(0.0, 1.0)),
            None => (0.0, 0.0, 1.0, 1.0),
        };
        let area = wordcraft_geom::Rect::new(x0 * pw, y0 * ph, ((x1 - x0) * pw).max(0.01), ((y1 - y0) * ph).max(0.01));
        let longest = area.w.max(area.h);
        let cap = wordcraft_render::MAX_SIDE as f32 / longest;
        let scale = request.side as f32 / longest;
        let scale = if scale.is_finite() { scale.clamp(0.01, cap.max(0.01)) } else { 1.0 };
        let mut options = self.options.clone();
        options.display.hide_object = self.hidden.as_ref().filter(|(hidden, _)| *hidden == index).map(|(_, pos)| pos.clone());
        let picture = PagePicture {
            doc: Arc::clone(&self.doc),
            layout: Arc::clone(&self.layout),
            index,
            area: request.region.is_some().then_some(area),
            scale,
            options,
        };
        if self.caret_page == Some(index) {
            return picture.render().map_or(ThumbRender::Blank, ThumbRender::Ready);
        }
        ThumbRender::Later(Box::new(move |_cancel| Ok(picture.render().map_or(LoadedPicture::Blank, LoadedPicture::Image))))
    }
}

/// One picture of a page: the whole page, or `area` of it (points), at `scale`. It owns what it reads, so it renders
/// in the pass or on a worker alike.
struct PagePicture {
    doc: Arc<Document>,
    layout: Arc<DocLayout>,
    index: usize,
    area: Option<wordcraft_geom::Rect>,
    scale: f32,
    options: wordcraft_render::RenderOptions,
}

impl PagePicture {
    /// The pixels, or `None` when the layout has no such page.
    fn render(&self) -> Option<egui::ColorImage> {
        let page = self.layout.pages.get(self.index)?;
        let img = match self.area {
            None => wordcraft_render::render_page(&self.doc, page, self.scale, &self.options),
            Some(area) => wordcraft_render::render_area(&self.doc, page, area, self.scale, &self.options),
        };
        // Both are premultiplied RGBA8, so the pixels go across as they are.
        Some(egui::ColorImage::from_rgba_premultiplied([img.width as usize, img.height as usize], &img.pixels))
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
