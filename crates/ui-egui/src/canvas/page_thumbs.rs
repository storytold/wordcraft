//! The Navigation pane's page thumbnails: a picture of each page of the open document, drawn with the canvas's page
//! renderer into the craft thumbnail store (the one File › New and Home use), under a salt of its own.

use std::cell::RefCell;
use std::sync::Arc;

use craft::ui::primitives::textures::texture_side;
use craft::ui::primitives::{ContentPainterCx, Priority, Revision, ThumbPaint, ThumbRender, ThumbRequest, ThumbSource, ThumbnailOptions, Thumbnails};
use craft::ui::style::{Corners, DataColor, SurfaceKind};

use super::pages::{PageKeys, page_render_options, view_key};
use super::{DocLayout, WordApp};

/// The salt of the Pages tab's thumbnail store, apart from the File page's.
const SALT: &str = "wordcraft.nav-pages";

/// Thumbnails kept for pages this many either side of those the Pages tab shows.
pub(crate) const KEPT_AROUND_VIEW: usize = 8;

/// Page pictures drawn per pass, so typing in a long document waits for few thumbnails.
const RENDERS_PER_PASS: usize = 2;

/// The Pages tab's thumbnails, one per `(window, page)`, made once per context.
pub(crate) fn store(ctx: &egui::Context) -> Thumbnails<(u64, usize)> {
    Thumbnails::<(u64, usize)>::in_context(ctx, SALT, ThumbnailOptions::new().max_side(texture_side(ctx)).renders_per_pass(RENDERS_PER_PASS))
}

/// Drops `window`'s Pages tab thumbnails; its tab or pane closed, or the window itself closed.
pub(crate) fn clear(ctx: &egui::Context, window: u64) {
    store(ctx).retain(ctx, |(w, _)| *w != window);
}

/// Keeps the pictures of `window`'s pages within [`KEPT_AROUND_VIEW`] of `shown` (the first and last page the tab
/// drew) and drops the rest, and any of a page past the document's end (`pages`). Other windows' pictures are left
/// untouched. With nothing drawn this pass (a measuring run), only those past the end go.
pub(crate) fn retain_near(ctx: &egui::Context, window: u64, shown: Option<(usize, usize)>, pages: usize) {
    let (first, last) = shown.map_or((0, usize::MAX), |(a, b)| (a.saturating_sub(KEPT_AROUND_VIEW), b.saturating_add(KEPT_AROUND_VIEW)));
    store(ctx).retain(ctx, |(w, page)| *w != window || (*page < pages && (first..=last).contains(page)));
}

/// How many pages have a thumbnail held across all windows.
#[cfg(test)]
pub(crate) fn held(ctx: &egui::Context) -> usize {
    store(ctx).cache().statistics(ctx).entries
}

/// How many thumbnails were uploaded to the store on the last frame.
#[cfg(test)]
pub(crate) fn uploads(ctx: &egui::Context) -> usize {
    store(ctx).cache().statistics(ctx).uploads
}

/// What the page renderer needs to draw the pages of one layout of the document, as they look on screen now.
pub(crate) struct PageThumbs<'a> {
    doc: &'a wordcraft_doc::Document,
    layout: Arc<DocLayout>,
    /// The pages' content fingerprints, kept from pass to pass in [`crate::canvas::CanvasState`].
    keys: RefCell<PageKeys>,
    /// The open document ([`wordcraft_engine::Session::document_id`]) and everything outside the layout that changes
    /// how a page looks ([`view_key`]). Two documents' pages in the same window can have the same fingerprint and
    /// view but another page background picture.
    view: (u64, u64),
    options: wordcraft_render::RenderOptions,
}

impl<'a> PageThumbs<'a> {
    /// The source for `layout` of the app's document; `keys` are the fingerprints from the last pass, got back with
    /// [`finish`](Self::finish).
    pub(crate) fn new(app: &'a mut WordApp, layout: Arc<DocLayout>) -> Self {
        let keys = RefCell::new(std::mem::take(&mut app.canvas.thumb_keys));
        PageThumbs {
            view: (app.session.document_id(), view_key(app, false, None)),
            // A thumbnail is a page shrunk to a tile: baselines are not put on whole pixels, as in File › New's.
            options: wordcraft_render::RenderOptions { baseline_snap: false, ..page_render_options(app, false) },
            doc: &app.session.doc,
            layout,
            keys,
        }
    }

    /// The fingerprints, for the next pass.
    pub(crate) fn finish(self) -> PageKeys {
        self.keys.into_inner()
    }
}

impl ThumbSource<(u64, usize)> for PageThumbs<'_> {
    /// A page's picture changes with its document, its content and the view, not with the caret or the size asked.
    fn revision(&self, &(_window, page): &(u64, usize), _request: &ThumbRequest) -> Revision {
        Revision::of(&(self.view, self.keys.borrow_mut().content(&self.layout, page)))
    }

    fn render(&self, &(_window, page): &(u64, usize), request: &ThumbRequest) -> ThumbRender {
        let Some(laid) = self.layout.pages.get(page) else { return ThumbRender::Blank };
        // The page's longer side is `request.side` pixels, so a tall page fits as a wide one does.
        let side = request.side.min(wordcraft_render::MAX_SIDE.saturating_sub(1)).max(1) as f32;
        let scale = side / laid.w.max(laid.h).max(1.0);
        let image = wordcraft_render::render_page(self.doc, laid, scale, &self.options);
        let pixels = image.to_straight();
        ThumbRender::Ready(egui::ColorImage::from_rgba_unmultiplied([image.width as usize, image.height as usize], &pixels))
    }
}

/// Paints the thumbnail of `page` in `rect`, asked for at the size it is painted: the store's placeholder while the
/// picture is not there, the sunken tile when it has none.
pub(crate) fn paint(
    cx: &ContentPainterCx,
    rect: egui::Rect,
    store: &Thumbnails<(u64, usize)>,
    source: &dyn ThumbSource<(u64, usize)>,
    window: u64,
    page: usize,
) {
    let request = ThumbRequest::for_cell(rect.width().max(rect.height()), cx.pixels_per_point());
    let state = store.state(cx.painter.ctx(), source, &(window, page), &request, Priority::VISIBLE);
    // The page's own paper is in its picture; the white under it shows while the picture comes.
    let paint = ThumbPaint::default().checker(false).paper(DataColor::new(egui::Color32::WHITE));
    if !store.paint(cx, rect, &state, &paint) {
        cx.surface(rect, SurfaceKind::Sunken, Corners::None);
    }
}
