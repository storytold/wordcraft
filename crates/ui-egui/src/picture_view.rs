//! The picture viewer: a dialog that shows one picture of the document enlarged, as Word's Read
//! Mode zooms a picture in place. Double-click a picture on the page to open it
//! ([`ObjectGesture::press`](crate::objects::ObjectGesture::press)); double-click the picture in
//! the viewer, Escape or the Close button closes it — Word's second double-click goes back. The
//! dialog opens over the whole window, as a maximized window. The
//! pane is the framework's [`PreviewPane`]: it fits the picture, pans by drag and the arrow keys,
//! and zooms by the wheel about the pointer, the zoom row's buttons and its percent field, so
//! everything it does also works from the keyboard.
//!
//! The picture is the object drawn alone as the canvas draws it — its crop, turn, flips and
//! brightness — rendered once, at twice the density the viewer first shows it at, within the
//! picture's own pixels (a raster sharper than its source would invent nothing) and the raster
//! caps ([`MAX_RASTER_SIDE`], [`MAX_RASTER_PIXELS`]). Zooming further stretches the raster, as
//! pointer zoom stretches page rasters. 100% shows the picture as large as the page shows it at
//! 100%, so the zoom row and the view's zoom speak the same scale.
//!
//! [`open_selected`] is the `ui.viewPicture` command — the picture's context menu (View Picture)
//! and the command palette reach it — and [`open`] is the dialog the `ui.dialog` command with
//! `name` `viewPicture` opens, for a script. It is for the pictures laid out in the body: Word's
//! Read Mode zooms what it shows, so a header or footer picture keeps its plain double-click, and
//! a grouped or canvas member keeps its own behaviour.

use craft::ui::buttons::Button;
use craft::ui::contract::overlay::{Dismiss, Outside, OverlayFit};
use craft::ui::contract::{Props as _, Show as _, ShowContainer as _, Sizing, clicked};
use craft::ui::dialog::{Dialog, DialogId, DialogResult, DialogStack, StackDialog, dialog_id};
use craft::ui::layout_components::{Row, Stack};
use craft::ui::patterns::form_dialogs::{PreviewPane, PreviewState, PreviewView, PreviewZoom};
use craft::ui::runtime::env::Label;
use craft::ui::runtime::focus::Initial;
use craft::ui::sections::{DialogRole, FooterButton};
use egui::load::SizedTexture;
use egui::{ColorImage, Pos2, Rect, TextureHandle, TextureOptions, Ui, Vec2};
use serde_json::{Value, json};
use wordcraft_doc::Pos;
use wordcraft_doc::para::InlineObject;
use wordcraft_layout::hit::ObjectHit;

use crate::dialogs::host::{DialogHooks, open_with};
use crate::{WordApp, objects};

/// The dialog's name, and its key on the host: `ui.dialog` with `name` `viewPicture` opens it.
pub(crate) const NAME: &str = "viewPicture";

/// The longest side of the raster the viewer renders, pixels.
const MAX_RASTER_SIDE: f64 = 4096.0;
/// The most pixels the raster holds, so a double-click stays a short pause.
const MAX_RASTER_PIXELS: f64 = 4_000_000.0;
/// The dialog's chrome around the picture — title band, zoom row, padding — in points; an
/// estimate that only shapes how large the picture may first be shown.
const CHROME: Vec2 = Vec2::new(48.0, 176.0);
/// The least the viewer may be resized to, points.
const MIN_SIZE: Vec2 = Vec2::new(360.0, 260.0);
/// The most the viewer first shows a picture enlarged over its size on the page, so a small
/// picture doesn't open into a window of blur.
const MOST_ENLARGED: f32 = 4.0;
/// The least zoom the view allows, as a share of the picture's page size; the most is at least
/// 8, raised to keep the fitted view inside the range.
const ZOOM_LEAST: f32 = 0.125;

/// The whole window as a rect in the layer's space, from its top left: the viewport's size at
/// the origin the layer's parent space has.
fn window_rect(ctx: &egui::Context) -> Rect {
    Rect::from_min_size(Pos2::ZERO, ctx.viewport_rect().size())
}

/// Whether a picture is selected for [`open_selected`].
pub(crate) fn can_open(app: &WordApp) -> bool {
    selected_picture(app).is_some()
}

/// The selected picture's position, when the selection is exactly one picture.
fn selected_picture(app: &WordApp) -> Option<Pos> {
    let (pos, obj) = objects::selected(app)?;
    matches!(obj, InlineObject::Image { .. }).then_some(pos)
}

/// `ui.viewPicture`: the viewer over the selected picture (the context menu's View Picture and
/// the command palette).
pub(crate) fn open_selected(app: &mut WordApp) -> Result<Value, String> {
    let Some(pos) = selected_picture(app) else {
        let error = tl!("select a picture first").to_string();
        app.status(error.clone());
        return Err(error);
    };
    let page = app.session.page_hint;
    open_at(app, pos, page, None).map(|_| ()).ok_or_else(|| tl!("The picture could not be drawn").to_string())?;
    Ok(json!({ "dialog": NAME }))
}

/// The dialog `name` `viewPicture` opens over the selected picture, for `ui.dialog`; `None` for
/// any other name or with no picture selected.
pub(crate) fn open(app: &mut WordApp, name: &str, _params: &Value, parent: Option<DialogId>) -> Option<DialogId> {
    (name == NAME).then_some(())?;
    let pos = selected_picture(app)?;
    let page = app.session.page_hint;
    open_at(app, pos, page, parent)
}

/// The double-clicked `hit` becomes the selection, then the viewer over it.
pub(crate) fn open_hit(app: &mut WordApp, hit: &ObjectHit) {
    let pos = hit.pos();
    // The first click of the double-click selected it; a selection that moved in between (an
    // agent between the clicks) doesn't keep the viewer from the picture clicked.
    if !wordcraft_engine::cmd::objects::picked_objects(&app.session).contains(&pos) {
        let end = Pos { off: pos.off + wordcraft_doc::para::OBJ.len_utf8(), ..pos.clone() };
        let _ = app.run("select.range", json!({ "anchor": pos, "focus": end }));
    }
    app.session.page_hint = hit.page;
    let _ = open_at(app, pos, hit.page, None);
}

/// The viewer over the picture at `pos`, laid out on `page` of the current layout. `None` when it
/// isn't laid out, isn't a picture of the kind the canvas draws, or its pixels don't fit the GPU.
fn open_at(app: &mut WordApp, pos: Pos, page: usize, parent: Option<DialogId>) -> Option<DialogId> {
    let layout = app.session.layout();
    let hit = layout.object(&pos, page)?;
    let obj = objects::hit_object(app, &hit)?;
    let InlineObject::Image { alt, .. } = obj else { return None };
    let bounds = objects::preview_bounds(&hit);
    if !(bounds.w.is_finite() && bounds.h.is_finite() && bounds.w > 0.0 && bounds.h > 0.0) {
        return None;
    }
    let ctx = app.ctx.clone();
    let (screen, ppp) = ctx.as_ref().map_or((Vec2::new(1280.0, 800.0), 1.0), |c| (window_rect(c).size(), c.pixels_per_point()));
    let max_side = ctx.as_ref().map_or(2048, |c| c.input(|i| i.max_texture_side));
    // How large the viewer first shows the picture: as large as the maximized window's room takes
    // it, at most [`MOST_ENLARGED`] times its size on the page. This shapes the first view and the
    // density the picture renders at, not the dialog's size, which is the whole window.
    let room = (screen - CHROME).max(MIN_SIZE / 2.0);
    let k = (room.x / bounds.w).min(room.y / bounds.h).min(MOST_ENLARGED);
    let raster = raster(app, &layout, &hit, bounds, density(app, obj, &hit, bounds, k, ppp, max_side), max_side)?;
    let alt = alt.trim();
    let viewer = PictureViewer {
        raster: Some(raster),
        texture: None,
        picture: Vec2::new(bounds.w, bounds.h),
        view: PreviewView::fitting().zoom_range(ZOOM_LEAST..=(8.0_f32).max(k * 2.0)),
        label: Label::from(if alt.is_empty() { tl!("Picture").to_string() } else { alt.to_string() }),
        note: (!alt.is_empty()).then(|| Label::from(alt.to_string())),
    };
    let id = open_with(app, parent, viewer, DialogHooks::none());
    Some(id)
}

/// The pixels per page point the viewer renders the picture at: twice the density the viewer
/// first shows it at, within the picture's own pixels (the raster stops at the source's detail)
/// and the raster caps. A vector picture (a metafile) has no pixels of its own: twice the shown
/// density stands.
fn density(app: &WordApp, obj: &InlineObject, hit: &ObjectHit, bounds: wordcraft_geom::Rect, k: f32, ppp: f32, max_side: usize) -> f32 {
    let natural = match obj {
        InlineObject::Image { media, crop, .. } => {
            app.session.doc.media.get(media).and_then(|bytes| wordcraft_geom::picture::probe(bytes).ok()).filter(|p| p.width > 0 && p.height > 0).map(
                |p| {
                    let shown = (1.0 - crop[0] - crop[2]).clamp(0.05, 1.0);
                    f64::from(p.width) / (f64::from(hit.rect.w) / f64::from(shown))
                },
            )
        }
        _ => None,
    };
    let long = f64::from(bounds.w.max(bounds.h)).max(1.0);
    let side = MAX_RASTER_SIDE.min(f64::from(max_side as u32).max(64.0) - 1.0) / long;
    let want = (2.0 * f64::from(k * ppp)).min(side).min(natural.unwrap_or(f64::INFINITY));
    let area = f64::from(bounds.w) * f64::from(bounds.h);
    let density = want.min((MAX_RASTER_PIXELS / area.max(1.0)).sqrt());
    if density.is_finite() && density > 0.0 { density as f32 } else { 1.0 }
}

/// The object `hit` stands for, drawn alone over its bounds as the canvas draws it — crop, turn,
/// flips and corrections — at `density` pixels per page point. `None` when the raster the renderer
/// made is past the GPU's texture side.
fn raster(
    app: &WordApp,
    layout: &wordcraft_layout::DocLayout,
    hit: &ObjectHit,
    bounds: wordcraft_geom::Rect,
    density: f32,
    max_side: usize,
) -> Option<ColorImage> {
    let obj = objects::hit_object(app, hit)?;
    let page = layout.pages.get(hit.page)?;
    let opts = crate::canvas::screen_render_options();
    let items = wordcraft_layout::display::object_display(&app.session.doc, page, obj, hit.rect, hit.text_box, &opts.display);
    let img = wordcraft_render::render_items(&app.session.doc, &items, bounds, density, &opts);
    if img.width as usize > max_side || img.height as usize > max_side {
        return None;
    }
    Some(ColorImage::from_rgba_unmultiplied([img.width as usize, img.height as usize], &img.to_straight()))
}

/// The picture viewer: the picture alone in a dialog over nine tenths of the window, over a
/// [`PreviewPane`], with the preview's zoom row and a Fit to window button beside it. The wheel zooms
/// the picture about the pointer. Closing is Escape, the Close button or a double-click on the picture,
/// Word's second double-click going back.
pub(crate) struct PictureViewer {
    /// The picture's pixels, until the first pass that shows the dialog uploads them.
    raster: Option<ColorImage>,
    /// The uploaded pixels; dropped with the dialog, so the texture goes with it.
    texture: Option<TextureHandle>,
    /// The picture's size in page points: 100% shows it as large as the page does at 100%.
    picture: Vec2,
    view: PreviewView,
    /// The pane's name for a screen reader: the picture's alt text, else "Picture".
    label: Label,
    /// The alt text, shown after the title.
    note: Option<Label>,
}

impl StackDialog for PictureViewer {
    type Result = ();

    fn id(&self) -> DialogId {
        dialog_id(NAME)
    }

    fn key(&self) -> Option<&str> {
        Some(NAME)
    }

    fn show(&mut self, ui: &mut Ui, _stack: &DialogStack) -> Option<DialogResult<()>> {
        if let Some(image) = self.raster.take() {
            self.texture = Some(ui.ctx().load_texture(NAME, image, TextureOptions::LINEAR));
        }
        let state = match self.texture.as_ref() {
            Some(texture) => PreviewState::Ready(SizedTexture::new(texture.id(), self.picture)),
            None => PreviewState::Failed(Label::from(tl!("The picture could not be drawn").to_string())),
        };
        let (label, note, range) = (self.label.clone(), self.note.clone(), self.view.range.clone());
        let mut view = self.view.clone();
        let mut close = false;
        // The viewer opens at nine tenths of the window, centred, and cannot be dragged larger or smaller. The
        // picture pane takes the wheel for zoom, so a wheel over it never scrolls the dialog.
        let size = window_rect(ui.ctx()).size() * 0.9;
        let mut dialog = Dialog::new(tl!("Picture")).resizable(false).initial_focus(Initial::First).overlay(move |overlay| {
            overlay
                .fit(OverlayFit::Resizable)
                .min_size(MIN_SIZE)
                .size(size)
                .body_scroll(false)
                // A press on the scrim closes the viewer, as Word's picture viewer does, instead of
                // nudging a modal that cannot be dismissed by an outside click.
                .dismiss(Dismiss::new().outside(Outside::Absorb))
        });
        if let Some(note) = note {
            dialog = dialog.title_note(note);
        }
        let shown = dialog.buttons([FooterButton::new(tl!("Close").to_string(), DialogRole::Cancel)]).show(ui, |ui, cx| {
            Stack::new().fill().show(ui, |ui, _| {
                let pane = PreviewPane::state(label.clone(), state.clone(), &view).sizing(Sizing::Fill).wheel_zooms(true).show(ui);
                view = pane.view.clone().unwrap_or_else(|| pane.shown.clone());
                close |= pane.double_clicked;
                Row::new().show(ui, |ui, _| {
                    // The pane's double-click refit needs a pointer; this is the keyboard's way back to fit.
                    if clicked(&Button::new(tl!("Fit to window").to_string()).id_salt("fit").show(ui)) {
                        view = PreviewView::fitting().zoom_range(range.clone());
                    }
                    if let Some(zoomed) = PreviewZoom::new(&view).show(ui).view {
                        view = zoomed;
                    }
                });
            });
            if close {
                cx.request_close();
            }
        });
        self.view = view;
        shown.output.closed.map(|_| DialogResult::Cancel)
    }
}

#[cfg(test)]
mod tests {
    use egui::{Event, PointerButton, Pos2};
    use serde_json::json;
    use wordcraft_doc::para::{InlineObject, OBJ};
    use wordcraft_doc::{Document, Pos};

    use super::*;
    use crate::table_resize::tests::{H, screen, steps};
    use crate::test_harness::AppFrames as _;
    use egui_kittest::kittest::Queryable;

    /// A `w` × `h` PNG of one red pixel colour.
    fn png(w: u32, h: u32) -> Vec<u8> {
        let img = image::RgbaImage::from_pixel(w, h, image::Rgba([200, 30, 30, 255]));
        wordcraft_geom::picture::encode_format(&image::DynamicImage::from(img), image::ImageFormat::Png).unwrap()
    }

    /// A 200 × 100 pt picture of the 40 × 20 px PNG `m`, with `alt` as its alt text, in the first
    /// paragraph.
    fn app_with_picture(alt: &str) -> WordApp {
        let mut app = WordApp::new(wordcraft_engine::Session::new(Document::new()), crate::Services::default());
        app.session.doc.media.insert("m".into(), std::sync::Arc::new(png(40, 20)));
        let pic = InlineObject::Image {
            media: "m".into(),
            w: 200.0,
            h: 100.0,
            alt: alt.into(),
            float: Default::default(),
            crop: [0.0; 4],
            fx: Default::default(),
            ole: None,
        };
        app.session.doc.insert_object(&Pos::body(0, 0), pic, &Default::default()).unwrap();
        app
    }

    fn select_picture(app: &mut WordApp) {
        app.run("select.range", json!({ "anchor": Pos::body(0, 0), "focus": Pos::body(0, OBJ.len_utf8()) })).unwrap();
    }

    fn harness(app: WordApp) -> H {
        let mut h = crate::test_harness::builder().with_size(egui::vec2(1440.0, 900.0)).with_step_dt(1.0 / 60.0).build_ui_state(
            |ui, app: &mut WordApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            app,
        );
        steps(&mut h, 6);
        h
    }

    /// Whether the viewer is open.
    fn open(h: &H) -> bool {
        h.state().dialog_host.open_dialogs().into_iter().any(|d| d.key.as_deref() == Some(NAME))
    }

    fn id_of(h: &H) -> DialogId {
        h.state().dialog_host.open_dialogs().into_iter().find(|d| d.key.as_deref() == Some(NAME)).map(|d| d.id).unwrap()
    }

    /// The zoom the open viewer shows.
    fn shown_zoom(h: &H) -> (f32, bool) {
        let viewer = h.state().dialog_host.get_by_id::<PictureViewer>(id_of(h)).unwrap();
        (viewer.view.transform.scale, viewer.view.fit)
    }

    /// Two presses close together, as a double-click arrives.
    fn double_click(h: &mut H, at: Pos2) {
        h.event(Event::PointerMoved(at));
        for _ in 0..2 {
            h.event(Event::PointerButton { pos: at, button: PointerButton::Primary, pressed: true, modifiers: Default::default() });
            h.app_frame();
            h.event(Event::PointerButton { pos: at, button: PointerButton::Primary, pressed: false, modifiers: Default::default() });
            h.app_frame();
        }
    }

    /// Double-clicking a picture on the page opens the viewer over it, modal: typing reaches no
    /// document while it is open. Escape closes it, and typing reaches the document again.
    #[test]
    fn double_clicking_a_picture_opens_the_viewer_and_escape_closes_it() {
        let mut h = harness(app_with_picture("A red rectangle"));
        let rect = h.state_mut().session.layout().object(&Pos::body(0, 0), 0).unwrap().rect;
        let at = screen(&mut h, rect.x + rect.w / 2.0, rect.y + rect.h / 2.0);
        // One click selects the picture; nothing opens.
        h.event(Event::PointerMoved(at));
        h.event(Event::PointerButton { pos: at, button: PointerButton::Primary, pressed: true, modifiers: Default::default() });
        h.app_frame();
        h.event(Event::PointerButton { pos: at, button: PointerButton::Primary, pressed: false, modifiers: Default::default() });
        steps(&mut h, 3);
        assert!(!open(&h), "one click selects, nothing opens");
        assert!(can_open(h.state()));
        // Let the double-click time pass before the next one, so the double-click is just two presses.
        for _ in 0..40 {
            h.app_frame();
        }
        double_click(&mut h, at);
        steps(&mut h, 3);
        assert!(open(&h), "the double-click opens the viewer");
        h.event(Event::Text("Kiln".into()));
        steps(&mut h, 2);
        assert_eq!(h.state().session.doc.plain_text(wordcraft_doc::StoryRef::Body), "", "typing doesn't reach the document");
        h.key_press(egui::Key::Escape);
        steps(&mut h, 3);
        assert!(!open(&h), "Escape closes the viewer");
        h.event(Event::Text("Kiln".into()));
        steps(&mut h, 2);
        assert_eq!(h.state().session.doc.plain_text(wordcraft_doc::StoryRef::Body), "Kiln", "typing reaches the document again");
    }

    /// The viewer is a dialog named Picture whose pane carries the alt text; the zoom row zooms
    /// and Fit to window returns to the fitted view.
    #[test]
    fn the_viewer_zooms_and_fits() {
        use egui::accesskit::Role;
        let mut a = app_with_picture("A red rectangle");
        select_picture(&mut a);
        a.run("ui.viewPicture", json!({})).unwrap();
        let mut h = harness(a);
        assert!(open(&h));
        assert!(h.query_by_role_and_label(Role::Dialog, "Picture").is_some(), "the viewer is a dialog named Picture");
        assert!(h.query_by_role_and_label(Role::Group, "A red rectangle").is_some(), "the pane is named by the alt text");
        let (fit_zoom, fitting) = shown_zoom(&h);
        assert!(fitting, "the viewer opens fitted");
        h.get_by_label("Zoom in").click();
        steps(&mut h, 3);
        let (zoomed, still_fitting) = shown_zoom(&h);
        assert!(zoomed > fit_zoom && !still_fitting, "Zoom in leaves the fit and zooms in");
        h.get_by_label("Fit to window").click();
        steps(&mut h, 3);
        let (back, fitted) = shown_zoom(&h);
        assert!(fitted, "Fit to window fits again");
        assert!((back - fit_zoom).abs() < 1e-4, "the fitted zoom is the same view");
        // Escape is the keyboard's close: the dialog's own rule, checked once here.
        h.key_press(egui::Key::Escape);
        steps(&mut h, 3);
        assert!(!open(&h));
    }

    /// The viewer opens at nine tenths of the window, centred, with no resize grips.
    #[test]
    fn the_viewer_opens_at_ninety_percent_of_the_window() {
        use egui::accesskit::Role;
        let mut a = app_with_picture("A red rectangle");
        select_picture(&mut a);
        a.run("ui.viewPicture", json!({})).unwrap();
        let h = harness(a);
        assert!(open(&h));
        let window = h.ctx.viewport_rect();
        let viewer = h.get_by_role_and_label(Role::Dialog, "Picture").rect();
        assert!((viewer.width() - window.width() * 0.9).abs() <= 2.0, "the viewer spans 90% of the window's width: {viewer:?} in {window:?}");
        assert!((viewer.height() - window.height() * 0.9).abs() <= 2.0, "the viewer spans 90% of the window's height: {viewer:?} in {window:?}");
        assert!((viewer.center() - window.center()).length() <= 2.0, "the viewer is centred: {viewer:?} in {window:?}");
    }

    /// A plain wheel over the picture zooms about the pointer; the zoom row is still there for the keyboard.
    #[test]
    fn the_wheel_zooms_the_picture_in_the_viewer() {
        use egui::accesskit::Role;
        let mut a = app_with_picture("A red rectangle");
        select_picture(&mut a);
        a.run("ui.viewPicture", json!({})).unwrap();
        let mut h = harness(a);
        let pane = h.get_by_role_and_label(Role::Group, "A red rectangle").rect().center();
        h.event(Event::PointerMoved(pane));
        steps(&mut h, 2);
        let (fit, fitting) = shown_zoom(&h);
        assert!(fitting, "the viewer opens fitted");
        let wheel = |dy: f32| Event::MouseWheel {
            unit: egui::MouseWheelUnit::Line,
            delta: egui::vec2(0.0, dy),
            phase: egui::TouchPhase::Move,
            modifiers: Default::default(),
            source: egui::MouseWheelSource::Wheel,
        };
        h.event(wheel(1.0));
        steps(&mut h, 4);
        let (zoomed, still_fitting) = shown_zoom(&h);
        assert!(zoomed > fit && !still_fitting, "wheel up zooms in: {fit} -> {zoomed}");
        h.event(wheel(-1.0));
        steps(&mut h, 4);
        let (back, _) = shown_zoom(&h);
        assert!(back < zoomed, "wheel down zooms out: {zoomed} -> {back}");
    }

    /// A press on the scrim closes the viewer instead of nudging a modal that stays open.
    #[test]
    fn a_press_outside_the_viewer_closes_it() {
        let mut a = app_with_picture("A red rectangle");
        select_picture(&mut a);
        a.run("ui.viewPicture", json!({})).unwrap();
        let mut h = harness(a);
        assert!(open(&h));
        let at = Pos2::new(4.0, 4.0);
        h.event(Event::PointerMoved(at));
        h.event(Event::PointerButton { pos: at, button: PointerButton::Primary, pressed: true, modifiers: Default::default() });
        steps(&mut h, 3);
        assert!(!open(&h), "the outside press closed the viewer");
    }

    /// A double-click on the picture inside the viewer closes it, as Word's second double-click
    /// goes back.
    #[test]
    fn a_double_click_in_the_viewer_closes_it() {
        use egui::accesskit::Role;
        let mut a = app_with_picture("A red rectangle");
        select_picture(&mut a);
        a.run("ui.viewPicture", json!({})).unwrap();
        let mut h = harness(a);
        let pane = h.get_by_role_and_label(Role::Group, "A red rectangle").rect().center();
        double_click(&mut h, pane);
        steps(&mut h, 3);
        assert!(!open(&h), "the second double-click closes the viewer");
    }

    /// With no picture selected the command says so, and the dialog name opens nothing.
    #[test]
    fn view_picture_needs_a_selected_picture() {
        let mut a = WordApp::new(wordcraft_engine::Session::new(Document::from_text("Plain text")), crate::Services::default());
        assert!(a.run("ui.viewPicture", json!({})).is_err(), "the command refuses");
        assert!(!can_open(&a));
        assert!(crate::dialogs::open(&mut a, "viewPicture", &json!({})).is_none(), "the name opens nothing");
    }

    /// The raster keeps the picture's own shape and never more pixels than the picture has.
    #[test]
    fn the_raster_keeps_the_picture_s_shape_and_pixels() {
        let mut a = app_with_picture("A red rectangle");
        select_picture(&mut a);
        a.run("ui.viewPicture", json!({})).unwrap();
        let id = id_of_harnessless(&a).unwrap();
        let viewer = a.dialog_host.get_by_id::<PictureViewer>(id).unwrap();
        let raster = viewer.raster.as_ref().unwrap();
        assert!(raster.width() > 0 && raster.height() > 0);
        let (w, h) = (raster.width() as f64, raster.height() as f64);
        let aspect = w / h;
        assert!((aspect - 2.0).abs() < 0.05, "the raster keeps the picture's aspect: {aspect}");
        assert!(raster.width() <= 40 && raster.height() <= 20, "the raster stops at the source's pixels");
    }

    /// [`id_of`] for an app not in a harness.
    fn id_of_harnessless(app: &WordApp) -> Option<DialogId> {
        app.dialog_host.open_dialogs().into_iter().find(|d| d.key.as_deref() == Some(NAME)).map(|d| d.id)
    }
}
