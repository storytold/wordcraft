//! The Print page's preview pane: the planned sheet over [`PreviewPane`], a bar below pages through the
//! sheets and zooms.

use std::sync::Arc;

use craft::behavior::IconId;
use craft::ui::buttons::{Button, IconButton};
use craft::ui::contract::{Props as _, Show as _, ShowContainer as _, Sizing, clicked};
use craft::ui::display::Text;
use craft::ui::layout_components::{Row, Stack};
use craft::ui::patterns::form_dialogs::{PreviewPane, PreviewState, PreviewZoom};
use craft::ui::primitives::ContentPainterCx;
use craft::ui::primitives::textures::{Priority, Revision, TextureState, ThumbRender, ThumbRequest, ThumbSource, ThumbnailOptions, Thumbnails};
use craft::ui::style::{Corners, SurfaceKind};
use egui::{Color32, ColorImage, Mesh, Rect, Shape, Stroke, StrokeKind, Ui, Vec2, pos2};
use wordcraft_layout::DocLayout;

use super::{PrintPage, layout_key, preview_options};
use crate::WordApp;

/// The salt of the preview's thumbnail store.
const SALT: &str = "wordcraft.print_preview";

/// The store the sheets are drawn into. Its side limit is the GPU's, so a sheet never asks for more than a
/// texture can hold (#6284). A store keeps the options it was first made with, so the limit is part of the salt:
/// a window moved to a display with another limit gets the store of that limit.
pub(super) fn thumbnails(ctx: &egui::Context) -> Thumbnails<usize> {
    let limit = ctx.input(|i| i.max_texture_side).max(16) as u32;
    Thumbnails::in_context(ctx, (SALT, limit), ThumbnailOptions::new().max_side(limit))
}

/// What every sheet is drawn from: the output layout's inputs and the print settings that impose it.
pub(super) fn inputs(app: &WordApp) -> Revision {
    Revision::of(&(layout_key(app), app.print.settings.params().to_string()))
}

/// Draws the imposed sheets of the document on the UI thread, as production's preview did.
pub(super) struct SheetSource<'a> {
    app: &'a WordApp,
    lay: &'a Arc<DocLayout>,
    sheets: &'a [wordcraft_engine::print::Sheet],
    inputs: Revision,
}

impl<'a> SheetSource<'a> {
    /// A source over `sheets` of `lay`.
    pub(super) fn new(app: &'a WordApp, lay: &'a Arc<DocLayout>, sheets: &'a [wordcraft_engine::print::Sheet]) -> Self {
        SheetSource { app, lay, sheets, inputs: inputs(app) }
    }
}

impl ThumbSource<usize> for SheetSource<'_> {
    fn revision(&self, _key: &usize, _request: &ThumbRequest) -> Revision {
        self.inputs
    }

    fn render(&self, key: &usize, request: &ThumbRequest) -> ThumbRender {
        let Some(sheet) = self.sheets.get(*key) else { return ThumbRender::Blank };
        let side = (request.side as usize).max(1);
        let scale = side as f32 / sheet.width.max(sheet.height).max(1.0);
        let w = ((sheet.width * scale).round() as usize).clamp(1, side);
        let h = ((sheet.height * scale).round() as usize).clamp(1, side);
        let mut image = ColorImage::filled([w, h], Color32::WHITE);
        for slot in &sheet.slots {
            let Some(pg) = self.lay.pages.get(slot.page) else { continue };
            let k = (slot.width / pg.w).min(slot.height / pg.h);
            let page_scale = k * scale;
            if !(page_scale.is_finite() && page_scale > 0.0) {
                continue;
            }
            let x0 = ((slot.x + (slot.width - pg.w * k) / 2.0) * scale).round() as i64;
            let y0 = ((slot.y + (slot.height - pg.h * k) / 2.0) * scale).round() as i64;
            let page = wordcraft_render::render_page(&self.app.session.doc, pg, page_scale, &preview_options(self.app));
            let straight = page.to_straight();
            composite_page(&mut image, &straight, (page.width as usize).max(1), x0, y0);
        }
        ThumbRender::Ready(image)
    }
}

/// Composite straight RGBA page pixels over the paper, clipped to the physical sheet.
fn composite_page(image: &mut ColorImage, straight: &[u8], page_w: usize, x0: i64, y0: i64) {
    let [sheet_w, sheet_h] = image.size;
    let row_len = page_w * 4;
    for (row, line) in straight.chunks_exact(row_len).enumerate() {
        let y = y0 + row as i64;
        if y < 0 || y >= sheet_h as i64 {
            continue;
        }
        for (col, px) in line.as_chunks::<4>().0.iter().enumerate() {
            let x = x0 + col as i64;
            if x < 0 || x >= sheet_w as i64 {
                continue;
            }
            let Some(dst) = image.pixels.get_mut(y as usize * sheet_w + x as usize) else { continue };
            let a = u32::from(px[3]);
            let mix = |src: u8, under: u8| ((u32::from(src) * a + u32::from(under) * (255 - a) + 127) / 255) as u8;
            *dst = Color32::from_rgb(mix(px[0], dst.r()), mix(px[1], dst.g()), mix(px[2], dst.b()));
        }
    }
}

/// Width of the sheet outline in logical points, space permitting.
const EDGE_WIDTH: f32 = 1.0;
/// Fit inside the plot frame with room for the stroke and its antialiasing.
const FIT_INSET: f32 = 5.0;

/// Mark the paper's edge when the preview well is as light as the sheet (#9111).
/// Use the well's foreground for contrast and leave a device pixel between the outline
/// and the page image where space allows. In a tight fit the outline takes priority.
fn paint_sheet_edge(draw: &ContentPainterCx, picture: Rect) {
    let painter = &draw.painter;
    let edge_color = draw.ink_on(SurfaceKind::Well);
    let scale = painter.ctx().pixels_per_point();
    let Some(bands) = sheet_edge_bands(picture, painter.clip_rect(), scale) else {
        painter.rect_stroke(picture.expand(1.0 / scale), 0, Stroke::new(EDGE_WIDTH, edge_color), StrokeKind::Outside);
        return;
    };
    let mut edge = Mesh::default();
    for band in bands {
        edge.add_colored_rect(band, edge_color);
    }
    painter.add(Shape::mesh(edge));
}

fn sheet_edge_bands(picture: Rect, clip: Rect, scale: f32) -> Option<[Rect; 4]> {
    let gap = 1.0 / scale;
    let outline = picture.expand(gap);
    let room = (picture.min - clip.min).min(clip.max - picture.max).min_elem();
    if room <= 0.0 || clip.contains_rect(outline.expand(EDGE_WIDTH)) {
        return None;
    }

    // Spend the available room on the outline first, then the gap. An outside band that
    // misses every pixel center uses the nearest pixel toward the sheet instead.
    let width = EDGE_WIDTH.min(room);
    let inner = picture.expand(gap.min(room - width));
    let outer = inner.expand(width).intersect(clip);
    let (top, top_end) = band_with_pixel(outer.min.y, inner.min.y, clip.min.y, clip.max.y, scale, true);
    let (bottom, bottom_end) = band_with_pixel(inner.max.y, outer.max.y, clip.min.y, clip.max.y, scale, false);
    let (left, left_end) = band_with_pixel(outer.min.x, inner.min.x, clip.min.x, clip.max.x, scale, true);
    let (right, right_end) = band_with_pixel(inner.max.x, outer.max.x, clip.min.x, clip.max.x, scale, false);
    Some([
        Rect::from_min_max(pos2(outer.min.x, top), pos2(outer.max.x, top_end)),
        Rect::from_min_max(pos2(outer.min.x, bottom), pos2(outer.max.x, bottom_end)),
        Rect::from_min_max(pos2(left, inner.min.y), pos2(left_end, inner.max.y)),
        Rect::from_min_max(pos2(right, inner.min.y), pos2(right_end, inner.max.y)),
    ])
}

/// A pixel belongs to a band when its center is in the half-open interval across the band.
fn band_with_pixel(min: f32, max: f32, clip_min: f32, clip_max: f32, scale: f32, toward_end: bool) -> (f32, f32) {
    let first = (min * scale - 0.5).ceil();
    let past_last = (max * scale - 0.5).ceil();
    if first < past_last {
        return (min, max);
    }
    let pixel = if toward_end { first } else { past_last - 1.0 };
    let center = (pixel + 0.5) / scale;
    if center < clip_min || center >= clip_max {
        return (min, max);
    }
    ((pixel / scale).max(clip_min), ((pixel + 1.0) / scale).min(clip_max))
}

/// Label only occupied slots. Keep the type readable at fit zoom and skip badges that would cross a slot edge.
fn paint_numbers(draw: &ContentPainterCx, picture: Rect, sheet: &wordcraft_engine::print::Sheet, font: &egui::FontId) {
    let scale = picture.size() / egui::vec2(sheet.width, sheet.height);
    let ink = draw.ink_on(SurfaceKind::Well);
    for slot in &sheet.slots {
        let cell = Rect::from_min_size(picture.min + egui::vec2(slot.x, slot.y) * scale, egui::vec2(slot.width, slot.height) * scale);
        let text = draw.painter.layout_no_wrap((slot.page + 1).to_string(), font.clone(), ink);
        let pad = text.size().y * 0.2;
        let badge = Rect::from_min_size(cell.min + Vec2::splat(pad), text.size() + Vec2::splat(2.0 * pad));
        if cell.contains_rect(badge) {
            draw.surface(badge, SurfaceKind::Well, Corners::None);
            draw.painter.galley(badge.min + Vec2::splat(pad), text, ink);
        }
    }
}

/// The preview (#1156): the sheet fills the pane, a bar below pages through the sheets and zooms; zoomed in,
/// the sheet pans.
pub(super) fn show(app: &mut WordApp, ui: &mut Ui, lay: &Arc<DocLayout>) {
    let params = match app.print.pdf_params(crate::printing::printer_name(&app.printing.settings)) {
        Ok(params) => params,
        Err(error) => {
            Text::new(error).show(ui);
            return;
        }
    };
    let sheets = match wordcraft_engine::print::sheets(&params, lay, app.session.current_pages(lay)) {
        Ok(sheets) => sheets,
        Err(error) => {
            Text::new(error.to_string()).show(ui);
            return;
        }
    };
    let total = sheets.len();
    let page = app.print.settings.preview.min(total.saturating_sub(1));
    app.print.settings.preview = page;
    if sheets.get(page).is_none() {
        return;
    }
    let ctx = ui.ctx().clone();
    let room = ui.available_size();
    // The sheet is drawn for the pane at fit; zoomed in, it is stretched, up to the store's limit.
    let request = ThumbRequest::for_cell(room.max_elem(), ctx.pixels_per_point());
    let state = thumbnails(&ctx).state(&ctx, &SheetSource::new(app, lay, &sheets), &page, &request, Priority::VISIBLE);
    let label = crate::i18n::fmt(tl!("Sheet {page} of {pages}"), &[("page", &(page + 1).to_string()), ("pages", &total.to_string())]);
    let numbered = matches!(&state, TextureState::Ready(_)) && app.print.preview_page_numbers && app.print.settings.pages_per_sheet != "1";
    let sheet = &sheets[page];
    let font = egui::TextStyle::Small.resolve(ui.style());
    let pane_label = if numbered && !sheet.slots.is_empty() {
        let numbers = sheet.slots.iter().map(|slot| (slot.page + 1).to_string()).collect::<Vec<_>>().join(", ");
        crate::i18n::fmt(tl!("{sheet}. Pages: {numbers}"), &[("sheet", &label), ("numbers", &numbers)]).to_string()
    } else {
        label.to_string()
    };
    let mut view = app.print.view.clone();
    let mut step = None;
    // The pane takes the room the settings column leaves, the bar under it (production: the sheet at the page's
    // height, the bar at its foot).
    Stack::new().fill().show(ui, |ui, _| {
        let well_id = ui.scope_id().with("sheet-well");
        let well = ctx.data(|data| data.get_temp::<Vec2>(well_id));
        let mut pane_view = view.clone();
        let shown = match state.shown() {
            Some(texture) => {
                let texture = texture.sized();
                if view.fit
                    && let Some(well) = well
                {
                    let inside = (well - Vec2::splat(2.0 * FIT_INSET)).max(Vec2::ZERO);
                    pane_view.transform = PreviewPane::fit_view(texture.size, inside, &view.range);
                    pane_view.fit = false;
                }
                PreviewState::Ready(texture)
            }
            None => match state {
                TextureState::Failed { .. } => PreviewState::Failed(tl!("The preview could not be drawn").into()),
                _ => PreviewState::Pending(None),
            },
        };
        let ready = matches!(shown, PreviewState::Ready(_));
        let pane = PreviewPane::state(pane_label.clone(), shown, &pane_view)
            .sizing(Sizing::Fill)
            .overlay(|draw, _, picture| {
                paint_sheet_edge(draw, picture);
                if numbered {
                    paint_numbers(draw, picture, sheet, &font);
                }
            })
            .show(ui);
        // Stack gives the well its final height after accounting for the bar below it.
        let measured = pane.response.rect.size();
        if well != Some(measured) {
            ctx.data_mut(|data| data.insert_temp(well_id, measured));
            if ready && view.fit {
                ctx.request_discard("print preview well size changed");
            }
        }
        if let Some(changed) = pane.view {
            view = changed;
        } else {
            view.transform = pane.shown.transform;
        }
        Row::new().show(ui, |ui, _| {
            // Production's sheet count between a back and a forward chevron, each named for the sheet it goes to.
            let previous = IconButton::new(IconId::new("chevronLeft"))
                .label(tl!("Previous sheet"))
                .tooltip(tl!("Previous sheet"))
                .enabled(page > 0)
                .id_salt("previous")
                .show(ui);
            if previous.clicked() {
                step = Some(page.saturating_sub(1));
            }
            Text::new(label.clone()).show(ui);
            let next = IconButton::new(IconId::new("chevronRight"))
                .label(tl!("Next sheet"))
                .tooltip(tl!("Next sheet"))
                .enabled(page + 1 < total)
                .id_salt("next")
                .show(ui);
            if next.clicked() {
                step = Some(page + 1);
            }
            if clicked(&Button::new(tl!("One Page")).id_salt("one-page").show(ui)) {
                view = PrintPage::fit_view();
            }
            if let Some(zoomed) = PreviewZoom::new(&view).show(ui).view {
                view = zoomed;
            }
        });
    });
    app.print.view = view;
    if let Some(next) = step {
        app.print.settings.preview = next;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use serde_json::json;
    use wordcraft_doc::{Document, Paragraph, Rgb, para_block};
    use wordcraft_engine::Session;

    const PAPER: Rgb = Rgb(200, 10, 20);

    fn preview_document(paper: Option<Rgb>) -> Document {
        let mut doc = Document::new();
        doc.settings.page_color = paper;
        doc.last_section.page_w = 72.0;
        doc.last_section.page_h = 96.0;
        doc.last_section.margin_left = 8.0;
        doc.last_section.margin_right = 8.0;
        doc.last_section.margin_top = 8.0;
        doc.last_section.margin_bottom = 8.0;
        doc
    }

    fn render_first_sheet(app: &WordApp, request: &ThumbRequest) -> ColorImage {
        let lay = app.session.print_layout(app.session.prefs.print_markup);
        let settings = app.print.settings.params();
        let sheets = wordcraft_engine::print::sheets(&settings, &lay, app.session.current_pages(&lay)).unwrap();
        let ThumbRender::Ready(image) = SheetSource::new(app, &lay, &sheets).render(&0, request) else {
            panic!("the sheet must render immediately");
        };
        image
    }

    #[test]
    fn print_preview_sheet_texture_keeps_all_four_content_edges() {
        let request = ThumbRequest::for_cell(192.0, 1.0);
        for (paper, expected) in [(Some(PAPER), Color32::from_rgb(200, 10, 20)), (None, Color32::WHITE)] {
            let app = WordApp::new(Session::new(preview_document(paper)), crate::Services::default());
            let image = render_first_sheet(&app, &request);
            assert_eq!(image.size, [144, 192], "only the physical sheet is in the texture");
            assert!(image.pixels.iter().all(|&pixel| pixel == expected), "paper reaches all four edges");
        }
    }

    #[test]
    fn print_preview_sheet_texture_keeps_white_gutters_for_two_up_landscape() {
        let mut doc = preview_document(Some(PAPER));
        let mut second = Paragraph::new();
        second.props.page_break_before = Some(true);
        doc.body = vec![para_block(Paragraph::new()), para_block(second)];
        let mut app = WordApp::new(Session::new(doc), crate::Services::default());
        app.print.settings.pages_per_sheet = "2".into();
        app.print.settings.orientation = "landscape".into();
        let request = ThumbRequest::for_cell(192.0, 1.0);
        let image = render_first_sheet(&app, &request);
        let [w, h] = image.size;
        assert_eq!([w, h], [192, 144]);
        for y in [0, h - 1] {
            assert!(image.pixels[y * w..(y + 1) * w].iter().all(|&pixel| pixel == Color32::WHITE));
        }
        assert!(image.pixels[h / 2 * w..(h / 2 + 1) * w].iter().all(|&pixel| pixel == Color32::from_rgb(200, 10, 20)));
    }

    fn sheet_shapes<'a>(shapes: &'a [egui::epaint::ClippedShape], found: &mut Vec<(&'a egui::Shape, Rect)>) {
        fn collect<'a>(shape: &'a egui::Shape, clip: Rect, found: &mut Vec<(&'a egui::Shape, Rect)>) {
            if let egui::Shape::Vec(children) = shape {
                for child in children {
                    collect(child, clip, found);
                }
            } else {
                found.push((shape, clip));
            }
        }
        for clipped in shapes {
            collect(&clipped.shape, clipped.clip_rect, found);
        }
    }

    /// Check the drawn overlay independently of the preview's accessible name.
    #[test]
    fn preview_numbers_follow_occupied_slots_and_fit_inside_them() {
        let doc = Document::from_text("1\u{c}2\u{c}3\u{c}4\u{c}5");
        let app = WordApp::new(Session::new(doc), crate::Services::default());
        let mut h = crate::test_harness::builder_with(|| crate::test_harness::install_spec().app_id(crate::os_window::app_id()))
            .with_size(egui::vec2(1000.0, 600.0))
            .build_eframe(|_| app);
        h.state_mut().run("file.print", json!({})).unwrap();
        h.state_mut().run("ui.printPage", json!({"range":"custom","pages":"2,4-5","pagesPerSheet":2,"previewPageNumbers":true})).unwrap();
        for (settings, expected) in [
            (json!({"preview":0}), vec![("2", true), ("4", false)]),
            (json!({"preview":1}), vec![("5", true)]),
            (json!({"pagesPerSheet":16,"preview":0,"zoom":0.1}), vec![]),
        ] {
            h.state_mut().run("ui.printPage", settings).unwrap();
            h.run_steps(6);
            let mut shapes = Vec::new();
            sheet_shapes(&h.output().shapes, &mut shapes);
            let picture = shapes
                .iter()
                .filter_map(|(shape, _)| match shape {
                    Shape::Mesh(mesh) if mesh.texture_id != egui::TextureId::default() => Some(mesh.calc_bounds()),
                    _ => None,
                })
                .max_by(|a, b| a.area().total_cmp(&b.area()))
                .expect("preview texture");
            let numbers: Vec<_> = shapes
                .iter()
                .filter_map(|(shape, _)| match shape {
                    Shape::Text(text) if picture.contains(text.pos) => Some((text.galley.text(), text.pos.x < picture.center().x)),
                    _ => None,
                })
                .collect();
            assert_eq!(numbers, expected, "sheet bounds {picture:?}");
        }
    }

    fn preview_well_fill(shapes_before_picture: &[(&egui::Shape, Rect)], clip: Rect) -> Color32 {
        shapes_before_picture
            .iter()
            .rev()
            .find_map(|&(shape, fill_clip)| match shape {
                egui::Shape::Rect(r) if r.fill.a() == 255 && r.rect.contains_rect(clip) && fill_clip.contains_rect(clip) => Some(r.fill),
                _ => None,
            })
            .expect("the preview well paints an opaque background behind the sheet")
    }

    fn band_outline<'a>(shapes: &[(&'a egui::Shape, Rect)], picture: Rect, clip: Rect) -> Option<&'a Mesh> {
        shapes.iter().find_map(|&(shape, shape_clip)| match shape {
            egui::Shape::Mesh(mesh)
                if shape_clip == clip
                    && mesh.texture_id == egui::TextureId::default()
                    && mesh.vertices.len() == 16
                    && mesh.calc_bounds().contains_rect(picture) =>
            {
                Some(mesh.as_ref())
            }
            _ => None,
        })
    }

    #[test]
    fn print_preview_paints_an_outside_outline_around_the_actual_picture() {
        let light = check_preview_outline("light", craft::theme::Mode::Light);
        let dark = check_preview_outline("dark", craft::theme::Mode::Dark);
        assert_ne!(light.0, dark.0, "the built-in modes paint different wells");
        assert_ne!(light.1, dark.1, "the outline follows the mode");
    }

    fn check_preview_outline(theme: &str, mode: craft::theme::Mode) -> (Color32, Color32) {
        let mut app = WordApp::new(Session::new(preview_document(Some(PAPER))), crate::Services::default());
        app.run("ui.theme", serde_json::json!({"value": theme})).unwrap();
        let mut h = crate::test_harness::builder_with(|| crate::test_harness::install_spec().app_id(crate::os_window::app_id()))
            .with_size(egui::vec2(1200.0, 800.0))
            .build_eframe(|_| app);
        h.state_mut().run("ui.backstage", json!({"value": true, "page": "print"})).unwrap();
        h.run_steps(6);
        assert_eq!(h.state().root_env().resolved(&h.ctx).mode, mode);
        let fit_scale = h.state().print.view.transform.scale;
        assert!(h.state().print.view.fit);

        let mut colors = None;
        for (factor, fits) in [(1.0, true), (0.65, true), (1.25, false)] {
            if factor != 1.0 {
                h.state_mut().print.view = h.state().print.view.zoomed_to(fit_scale * factor);
                h.run_steps(2);
            }
            let mut shapes = Vec::new();
            sheet_shapes(&h.output().shapes, &mut shapes);
            let gap = 1.0 / h.ctx.pixels_per_point();
            let (picture_idx, picture_bounds, picture_clip) = shapes
                .iter()
                .enumerate()
                .filter_map(|(i, &(shape, clip))| match shape {
                    egui::Shape::Mesh(mesh) if mesh.texture_id != egui::TextureId::default() => Some((i, mesh.calc_bounds(), clip)),
                    _ => None,
                })
                .max_by(|(_, a, _), (_, b, _)| a.area().total_cmp(&b.area()))
                .expect("the actual preview draws the page texture");
            let (outline, clip) = shapes[picture_idx + 1..]
                .iter()
                .find_map(|&(shape, clip)| match shape {
                    egui::Shape::Rect(rect) if clip == picture_clip && rect.stroke.width > 0.0 => {
                        let picture = rect.rect.shrink(gap);
                        let visible = if fits { picture } else { picture.intersect(clip) };
                        let surrounds_picture = (picture_bounds.center() - visible.center()).length() < 2.0
                            && (picture_bounds.size() - visible.size()).abs().max_elem() < 4.0;
                        surrounds_picture.then_some((rect, clip))
                    }
                    _ => None,
                })
                .expect("the actual preview emits its outline around the page texture");
            assert_eq!(outline.stroke_kind, StrokeKind::Outside);
            assert_eq!(outline.fill, Color32::TRANSPARENT);
            let bg = preview_well_fill(&shapes[..picture_idx], clip);
            colors.get_or_insert((bg, outline.stroke.color));
            let contrast = contrast_ratio(outline.stroke.color, bg);
            assert!(contrast >= 3.0, "{theme}: rendered sheet edge contrast against {bg:?} ({contrast:.2}:1) is below 3:1");
            let picture = outline.rect.shrink(gap);
            if fits {
                assert!(clip.contains_rect(outline.rect.expand(outline.stroke.width)), "all four outline sides fit");
            } else {
                assert!(!clip.contains_rect(picture), "the actual page extends past the clip when zoomed in");
            }
        }
        colors.unwrap()
    }

    #[test]
    fn discrete_preview_zoom_keeps_the_outline_of_a_visible_sheet() {
        use craft::theme::ModeChoice;
        use craft::ui::patterns::form_dialogs::PreviewView;
        use craft::ui::runtime::{env::RootEnv, frame::FrameInput};
        use egui::load::SizedTexture;

        struct Fixture {
            texture: SizedTexture,
            view: PreviewView,
            well: Vec2,
            geometry: Option<(Rect, Rect)>,
        }

        let mut colors = Vec::new();
        for (ppp, previous, mode) in [(1.0, 0.5, ModeChoice::Light), (2.0, 0.125, ModeChoice::Dark)] {
            // At this well width the real thumbnail request rounds to a 368px or 736px long side.
            // Pick a viewport height just beyond the resulting sheet at the next discrete zoom.
            let view = PrintPage::fit_view().zoomed_to(previous).zoomed_in();
            let width = 362.5;
            let request = ThumbRequest::for_cell(width, ppp);
            let long = request.side as f32;
            let texture_size = Vec2::new(long * 0.75, long);
            let well = Vec2::new(width, long * view.transform.scale + 2.5);
            let texture = SizedTexture::new(egui::TextureId::User(9610), texture_size);
            let mut h = crate::test_harness::builder().with_size(Vec2::splat(480.0)).with_pixels_per_point(ppp).build_ui_state(
                |ui, state: &mut Fixture| {
                    let rect = Rect::from_min_size(ui.next_widget_position(), state.well);
                    ui.scope_builder(egui::UiBuilder::new().max_rect(rect), |ui| {
                        let view = state.view.clone();
                        PreviewPane::state("Print preview", PreviewState::Ready(state.texture), &view)
                            .sizing(Sizing::Fill)
                            .overlay(|draw, _, picture| {
                                state.geometry = Some((picture, draw.painter.clip_rect()));
                                paint_sheet_edge(draw, picture);
                            })
                            .show(ui);
                    });
                },
                Fixture { texture, view, well, geometry: None },
            );
            craft::ui::shell::embed::before_input(&h.ctx, |_| FrameInput::new(RootEnv::new().mode(mode)));
            h.run_steps(2);
            let (picture, clip) = h.state().geometry.unwrap();
            let size_at_zoom = texture_size * h.state().view.transform.scale;
            assert!(!h.state().view.fit);
            assert_eq!(h.state().view.transform.scale, if ppp == 1.0 { 0.75 } else { 0.25 });
            assert!((picture.size() - size_at_zoom).abs().max_elem() < 0.01);
            assert!(clip.contains_rect(picture));
            assert!(!clip.contains_rect(picture.expand(1.0 / ppp + EDGE_WIDTH)), "the old stroke was clipped at {ppp}x");

            let mut shapes = Vec::new();
            sheet_shapes(&h.output().shapes, &mut shapes);
            let picture_idx = shapes
                .iter()
                .position(|(shape, _)| {
                    matches!(shape, egui::Shape::Mesh(mesh)
                    if mesh.texture_id == texture.id && (mesh.calc_bounds().size() - picture.size()).abs().max_elem() < 0.01)
                })
                .expect("the full sheet is drawn");
            let bg = preview_well_fill(&shapes[..picture_idx], clip);
            let edge = band_outline(&shapes[picture_idx + 1..], picture, clip).expect("the viewport contains the outline on all four sides");
            assert!(clip.contains_rect(edge.calc_bounds()));
            let edge_color = edge.vertices[0].color;
            colors.push((bg, edge_color));
            assert!(edge.vertices.iter().all(|vertex| vertex.color == edge_color));
            let contrast = contrast_ratio(edge_color, bg);
            assert!(contrast >= 3.0, "{mode:?}: band outline contrast against {bg:?} ({contrast:.2}:1) is below 3:1");
            for band in edge.vertices.as_chunks::<4>().0 {
                let bounds = Rect::from_points(&[band[0].pos, band[1].pos, band[2].pos, band[3].pos]);
                let overlap = bounds.intersect(picture);
                assert!(bounds.width() > 0.0 && bounds.height() > 0.0);
                assert!(overlap.width() <= 0.0 || overlap.height() <= 0.0, "the outline stays off the sheet");
            }

            let state = h.state_mut();
            state.view = state.view.zoomed_in();
            state.view.transform.offset.y = 8.0;
            h.run_steps(2);
            let (picture, clip) = h.state().geometry.unwrap();
            assert!(!clip.contains_rect(picture), "this zoom genuinely clips the sheet");
            assert!((picture.center().y - clip.center().y - 8.0).abs() < 0.1, "pan retains its requested offset");
            let mut shapes = Vec::new();
            sheet_shapes(&h.output().shapes, &mut shapes);
            assert!(
                shapes.iter().any(|(shape, _)| matches!(shape, egui::Shape::Rect(rect)
                if rect.stroke_kind == StrokeKind::Outside && rect.stroke.color == edge_color && rect.rect == picture.expand(1.0 / ppp))),
                "the offscreen outline still follows the paper's real edge and uses the same color as the bands"
            );
        }
        assert_ne!(colors[0].0, colors[1].0, "both built-in well colors were exercised");
        assert_ne!(colors[0].1, colors[1].1, "the band color follows the mode");
    }

    #[test]
    fn sub_point_room_keeps_the_sheet_outline_inside_the_clip() {
        use craft::ui::patterns::form_dialogs::PreviewView;
        use egui::load::SizedTexture;

        struct Fixture {
            texture: SizedTexture,
            view: PreviewView,
            well: Vec2,
            clip_height: f32,
            geometry: Option<(Rect, Rect)>,
        }

        for (ppp, previous) in [(1.0, 0.5), (2.0, 0.125)] {
            let view = PrintPage::fit_view().zoomed_to(previous).zoomed_in();
            let width = 362.5;
            let long = ThumbRequest::for_cell(width, ppp).side as f32;
            let texture_size = Vec2::new(long * 0.75, long);
            let sheet_h = long * view.transform.scale;
            let well = Vec2::new(width, sheet_h + 2.5);
            let texture = SizedTexture::new(egui::TextureId::User(9693), texture_size);
            let mut h = crate::test_harness::builder().with_size(Vec2::splat(480.0)).with_pixels_per_point(ppp).build_ui_state(
                |ui, state: &mut Fixture| {
                    let rect = Rect::from_min_size(ui.next_widget_position(), state.well);
                    ui.scope_builder(egui::UiBuilder::new().max_rect(rect), |ui| {
                        let view = state.view.clone();
                        let tight = Rect::from_center_size(rect.center(), Vec2::new(rect.width(), state.clip_height));
                        ui.set_clip_rect(tight);
                        PreviewPane::state("Print preview", PreviewState::Ready(state.texture), &view)
                            .sizing(Sizing::Fill)
                            .overlay(|draw, _, picture| {
                                state.geometry = Some((picture, draw.painter.clip_rect()));
                                paint_sheet_edge(draw, picture);
                            })
                            .show(ui);
                    });
                },
                Fixture { texture, view, well, clip_height: sheet_h + 1.0, geometry: None },
            );
            h.run_steps(2);
            let (picture, clip) = h.state().geometry.unwrap();
            let room = (picture.min - clip.min).min(clip.max - picture.max).min_elem();
            assert!(room > 0.0 && room < 1.0, "expected sub-point room, got {room}");
            let mut shapes = Vec::new();
            sheet_shapes(&h.output().shapes, &mut shapes);
            let edge = band_outline(&shapes, picture, clip).expect("sub-point room still emits the band outline inside the clip");
            assert!(clip.contains_rect(edge.calc_bounds()));
        }
    }

    #[test]
    fn fractional_sheet_edges_cover_a_pixel_center() {
        for scale in [1.0, 1.5, 2.0] {
            for landscape in [false, true] {
                let (width, height) = if landscape { (80.0, 60.0) } else { (60.0, 80.0) };
                let clip = Rect::from_min_max(pos2(10.0, 20.0) / scale, pos2(10.0 + width, 20.0 + height) / scale);
                for room_px in [0.256, 0.4864, 0.5, 0.7552, 1.1008] {
                    let room = room_px / scale;
                    let inset = if landscape { Vec2::new(room, 7.0 / scale) } else { Vec2::new(7.0 / scale, room) };
                    let picture = clip.shrink2(inset);
                    let bands = sheet_edge_bands(picture, clip, scale).expect("a close outline uses bands");
                    assert!(bands.iter().all(|&band| clip.contains_rect(band)));
                    let axes = if landscape {
                        [(bands[2].min.x, bands[2].max.x), (bands[3].min.x, bands[3].max.x)]
                    } else {
                        [(bands[0].min.y, bands[0].max.y), (bands[1].min.y, bands[1].max.y)]
                    };
                    for (min, max) in axes {
                        let centers = (0..120).map(|pixel| (pixel as f32 + 0.5) / scale).filter(|&c| min <= c && c < max).count();
                        assert_eq!(centers, 1, "{room_px}px of room at {scale}x, landscape={landscape}, band {min}..{max}");
                    }
                    if room_px > 0.5 {
                        assert!(bands.iter().all(|band| !band.intersect(picture).is_positive()), "the ordinary bands stay outside the paper");
                    }
                }
                assert!(sheet_edge_bands(clip, clip, scale).is_none(), "zero room keeps the clipped-stroke path");
                assert!(sheet_edge_bands(clip.shrink(4.0), clip, scale).is_none(), "ample room keeps the ordinary stroke");
            }
        }
    }

    fn contrast_ratio(a: Color32, b: Color32) -> f64 {
        let luminance = |c: Color32| {
            let lin = |u: u8| {
                let srgb = f64::from(u) / 255.0;
                if srgb <= 0.04045 { srgb / 12.92 } else { ((srgb + 0.055) / 1.055).powf(2.4) }
            };
            0.2126 * lin(c.r()) + 0.7152 * lin(c.g()) + 0.0722 * lin(c.b())
        };
        let (la, lb) = (luminance(a), luminance(b));
        let (hi, lo) = if la >= lb { (la, lb) } else { (lb, la) };
        (hi + 0.05) / (lo + 0.05)
    }
}
