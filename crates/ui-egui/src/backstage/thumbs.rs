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
    /// The Normal template new blank documents start from (#4237), so the blank tile pictures it.
    pub(crate) normal_store: Option<std::sync::Arc<dyn wordcraft_engine::normal_template::NormalStore>>,
    /// A hash of the stored template (see [`normal_stamp`]); part of the blank tile's revision, so
    /// a template saved or reset here or by another window redraws it.
    pub(crate) normal_stamp: u64,
}

impl TemplateThumbs {
    /// The source for the app's region and Normal template as they are now.
    pub(crate) fn of(app: &crate::WordApp, ctx: &egui::Context) -> Self {
        let normal_store = app.session.normal_store.clone();
        let normal_stamp = normal_stamp(&normal_store, ctx);
        TemplateThumbs { region: app.session.region(), normal_store, normal_stamp }
    }
}

/// A hash of the stored Normal template (0 for none), read at most once a second while the New
/// page shows: another window may change it, so the page repaints a second later to look again.
pub(crate) fn normal_stamp(store: &Option<std::sync::Arc<dyn wordcraft_engine::normal_template::NormalStore>>, ctx: &egui::Context) -> u64 {
    use std::hash::{Hash, Hasher};
    let Some(store) = store else { return 0 };
    let id = egui::Id::unique("normal-template-stamp");
    let now = ctx.input(|i| i.time);
    ctx.request_repaint_after(std::time::Duration::from_secs(1));
    if let Some((at, stamp)) = ctx.data(|d| d.get_temp::<(f64, u64)>(id))
        && now - at < 1.0
        && now >= at
    {
        return stamp;
    }
    let stamp = store.load().ok().flatten().map_or(0, |b| {
        let mut h = std::collections::hash_map::DefaultHasher::new();
        b.hash(&mut h);
        h.finish().max(1)
    });
    ctx.data_mut(|d| d.insert_temp(id, (now, stamp)));
    stamp
}

impl ThumbSource<ThumbKey> for TemplateThumbs {
    fn revision(&self, key: &ThumbKey, _request: &ThumbRequest) -> Revision {
        match key {
            ThumbKey::Template(id) => Revision::of(&(id, format!("{:?}", self.region), if id == "blank" { self.normal_stamp } else { 0 })),
            _ => Revision::new(0),
        }
    }

    fn render(&self, key: &ThumbKey, request: &ThumbRequest) -> ThumbRender {
        let ThumbKey::Template(id) = key else { return ThumbRender::Blank };
        let id = id.clone();
        let region = self.region.clone();
        let normal_store = self.normal_store.clone();
        let side = request.side;
        ThumbRender::Later(Box::new(move |_cancel| Ok(render_template_picture(&id, &region, normal_store, side))))
    }
}

fn render_template_picture(
    id: &str,
    region: &wordcraft_geom::Region,
    normal_store: Option<std::sync::Arc<dyn wordcraft_engine::normal_template::NormalStore>>,
    side: u32,
) -> LoadedPicture {
    let mut session = wordcraft_engine::Session::new(wordcraft_doc::Document::new());
    session.system_region = region.clone();
    session.normal_store = normal_store;
    if session.run("file.new", &json!({"template": id})).is_err() {
        return LoadedPicture::Blank;
    }
    let layout = session.export_layout();
    let Some(page) = layout.pages.first() else { return LoadedPicture::Blank };
    // The longest side of the page is `side` pixels; the store never asks for zero.
    let scale = side as f32 / page.w.max(page.h).max(1.0);
    let image = wordcraft_render::render_page(&session.doc, page, scale, &crate::canvas::thumbnail_render_options());
    let pixels = image.to_straight();
    LoadedPicture::Image(egui::ColorImage::from_rgba_unmultiplied([image.width as usize, image.height as usize], &pixels))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn template_thumbs_defer_rendering_off_ui_thread_and_produce_page_images() {
        let thumbs = TemplateThumbs { region: wordcraft_geom::Region::default(), normal_store: None, normal_stamp: 0 };
        let req = ThumbRequest::for_cell(128.0, 1.0);
        assert!(matches!(thumbs.render(&ThumbKey::Template("blank".into()), &req), ThumbRender::Later(_)));

        let blank = render_template_picture("blank", &thumbs.region, None, 128);
        assert!(matches!(blank, LoadedPicture::Image(ref img) if img.size[0] > 0 && img.size[1] > 0));
    }

    /// #4237: the blank tile follows the stored template, so one saved by another window redraws it (and shows its
    /// page); the other templates' pictures stay.
    #[test]
    fn the_blank_tile_follows_the_stored_template() {
        let store = wordcraft_engine::normal_template::MemoryStore::new();
        let mut app = crate::WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), crate::Services::default());
        app.session.normal_store = Some(store.clone());
        let (blank, other) = (ThumbKey::Template("blank".into()), ThumbKey::Template("letter".into()));
        let request = ThumbRequest::for_cell(64.0, 1.0);
        let shape = |source: &TemplateThumbs| match source.render(&blank, &request) {
            ThumbRender::Ready(image) => image.size,
            ThumbRender::Later(work) => match work(&Default::default()) {
                Ok(LoadedPicture::Image(image)) => image.size,
                _ => panic!("the blank tile renders"),
            },
            _ => panic!("the blank tile renders"),
        };
        let before = TemplateThumbs::of(&app, &egui::Context::default());
        let was = (before.revision(&blank, &request), before.revision(&other, &request));

        // Another window saves the template: this one's commands never ran.
        let mut elsewhere = wordcraft_engine::Session::new(wordcraft_doc::Document::new());
        elsewhere.normal_store = Some(store);
        elsewhere.run("layout.orientation", &json!({"value": "landscape"})).unwrap();
        elsewhere.run("layout.setDefault", &json!({})).unwrap();

        let after = TemplateThumbs::of(&app, &egui::Context::default());
        assert!(after.revision(&blank, &request) != was.0, "the blank tile is redrawn");
        assert!(after.revision(&other, &request) == was.1, "the others keep their picture");
        assert!(shape(&after)[0] > shape(&after)[1], "and shows the landscape page");
    }
}
