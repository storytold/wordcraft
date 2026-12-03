//! The template thumbnails of the File page: the first page of each built-in template, drawn in a
//! throwaway session so the user's document is never touched.

use craft::ui::primitives::{
    ContentPainterCx, LoadedPicture, Priority, Revision, ThumbFit, ThumbPaint, ThumbRender, ThumbRequest, ThumbSource, ThumbnailOptions, Thumbnails,
};
use craft::ui::shell::ThumbKey;
use craft::ui::style::{Corners, DataColor, SurfaceKind};
use serde_json::json;

/// The shape of a document page in `region`, wide to high (Letter 17:22 or A4 70:99).
pub(crate) fn page_aspect(region: &wordcraft_geom::Region) -> (u16, u16) {
    if region.uses_letter() { (17, 22) } else { (70, 99) }
}

/// The salt every reader of the File page's thumbnails asks the store with, so New, Home and the
/// recent rows share one loader and one set of pictures.
const SALT: &str = "wordcraft.templates";

/// The File page's thumbnail store: one per context, found by its salt (no app field, no static).
pub(crate) fn store(ctx: &egui::Context) -> Thumbnails<ThumbKey> {
    Thumbnails::<ThumbKey>::in_context(ctx, SALT, ThumbnailOptions::new())
}

/// Paints the thumbnail of `key` in `rect`, asked for at the size it is painted: the store's
/// placeholder or failure mark while the picture is not there, the sunken tile when it has none.
pub(crate) fn paint(cx: &ContentPainterCx, rect: egui::Rect, store: &Thumbnails<ThumbKey>, source: &dyn ThumbSource<ThumbKey>, key: &ThumbKey) {
    let request = ThumbRequest::for_cell(rect.width().max(rect.height()), cx.pixels_per_point());
    let state = store.state(cx.painter.ctx(), source, key, &request, Priority::VISIBLE);
    let paint = ThumbPaint::default().fit(ThumbFit::Cover).checker(false).paper(DataColor::new(egui::Color32::WHITE));
    if !store.paint(cx, rect, &state, &paint) {
        cx.surface(rect, SurfaceKind::Sunken, Corners::None);
    }
}

/// Renders the first page of a built-in template for [`Thumbnails`]. A recent file has no picture
/// here (the row shows the file icon), so only `ThumbKey::Template` renders.
pub(crate) struct TemplateThumbs {
    /// The region whose paper the blank template shows, so the preview matches the document a click
    /// makes; it is part of every revision.
    pub(crate) region: wordcraft_geom::Region,
}

impl ThumbSource<ThumbKey> for TemplateThumbs {
    fn revision(&self, key: &ThumbKey, _request: &ThumbRequest) -> Revision {
        match key {
            ThumbKey::Template(id) => Revision::of(&(id, format!("{:?}", self.region))),
            _ => Revision::new(0),
        }
    }

    fn render(&self, key: &ThumbKey, request: &ThumbRequest) -> ThumbRender {
        let ThumbKey::Template(id) = key else { return ThumbRender::Blank };
        let id = id.clone();
        let region = self.region.clone();
        let side = request.side;
        ThumbRender::Later(Box::new(move |_cancel| Ok(render_template_picture(&id, &region, side))))
    }
}

fn render_template_picture(id: &str, region: &wordcraft_geom::Region, side: u32) -> LoadedPicture {
    let mut session = wordcraft_engine::Session::new(wordcraft_doc::Document::new());
    session.system_region = region.clone();
    if session.run("file.new", &json!({"template": id})).is_err() {
        return LoadedPicture::Blank;
    }
    let layout = session.export_layout();
    let Some(page) = layout.pages.first() else { return LoadedPicture::Blank };
    // The longest side of the page is `side` pixels; the store never asks for zero.
    let scale = side as f32 / page.w.max(page.h).max(1.0);
    let image = wordcraft_render::render_page(&session.doc, page, scale, &crate::canvas::screen_render_options());
    let pixels = image.to_straight();
    LoadedPicture::Image(egui::ColorImage::from_rgba_unmultiplied([image.width as usize, image.height as usize], &pixels))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn template_thumbs_defer_rendering_off_ui_thread_and_produce_page_images() {
        let thumbs = TemplateThumbs { region: wordcraft_geom::Region::default() };
        let req = ThumbRequest::for_cell(128.0, 1.0);
        assert!(matches!(thumbs.render(&ThumbKey::Template("blank".into()), &req), ThumbRender::Later(_)));
        assert!(matches!(thumbs.render(&ThumbKey::Template("report".into()), &req), ThumbRender::Later(_)));

        let blank = render_template_picture("blank", &thumbs.region, 128);
        assert!(matches!(blank, LoadedPicture::Image(ref img) if img.size[0] > 0 && img.size[1] > 0));

        let report = render_template_picture("report", &thumbs.region, 128);
        assert!(matches!(report, LoadedPicture::Image(ref img) if img.size[0] > 0 && img.size[1] > 0));
    }
}
