//! The ribbon's galleries: Styles, Style Sets, Table Styles (on the framework `Gallery`) and the
//! Shapes and WordArt grids of the menus (on `TileGrid`). Previews are images from the real engine.

use craft::behavior::{DisplayOrder, ItemSource};
use craft::keymap::CommandRef;
use craft::menu::{Gallery, GalleryFace, GalleryItem, GalleryMore};
use craft::theme::Mode;
use craft::ui::contract::overlay::Anchor;
use craft::ui::contract::{
    ActivateOn, Bind, BodyCx, CollectionEvent, Props as _, SelectMode, Show as _, ShowCollection as _, ShowContainer as _, Trigger,
};
use craft::ui::list::{ThumbAspect, ThumbSize};
use craft::ui::menu::{Menu, MenuItem};
use craft::ui::primitives::textures::Revision;
use craft::ui::runtime::commands::resolve;
use craft::ui::runtime::env::Env;
use craft::ui::tile_grid::{CaptionPlace, GridZoom, Tile, TileGrid};
use egui::{Color32, ColorImage, Pos2, Ui};
use serde_json::json;
use wordcraft_doc::props::CharProps;
use wordcraft_doc::{Block, Document, Paragraph, Table, para_block};

use super::common::gallery_rows;
use crate::WordApp;
use crate::previews::{SnippetOptions, dim, picture_key, preview_revision, snippet_blocks, style_revision, style_snippet};

/// The basic shapes of Insert › Shapes: tooltip, `insert.shape` kind and the registered icon.
pub(super) const SHAPE_TILES: [(&str, &str, &str); 9] = [
    ("Rectangle", "rectangle", "shape.rectangle"),
    ("Rounded Rectangle", "roundedRectangle", "shape.roundedRectangle"),
    ("Oval", "ellipse", "shape.ellipse"),
    ("Triangle", "triangle", "shape.triangle"),
    ("Diamond", "diamond", "shape.diamond"),
    ("Line", "line", "shape.line"),
    ("Arrow", "arrow", "shape.arrow"),
    ("Star", "star", "shape.star"),
    ("Heart", "heart", "shape.heart"),
];

/// Shapes per row of the Insert › Shapes grid.
const SHAPE_COLUMNS: usize = 5;
/// WordArt styles per row.
const WORDART_COLUMNS: usize = 4;
/// Style sets shown in the Design tab's gallery, in order.
const STYLE_SETS: [&str; 7] = ["default", "basic", "lines", "shaded", "casual", "centered", "minimalist"];
/// Paper behind the letters, in points. The rest of the tile holds the style name.
const STYLE_TILE_W: f32 = 68.0;
const STYLE_TILE_H: f32 = 31.0;
/// Match the built-in Heading 1 sample across the gallery.
const STYLE_SAMPLE_PT: f32 = 20.0;

/// The interface mode, read once per gallery.
fn interface_mode(ui: &Ui) -> Mode {
    Env::of(ui).view().mode()
}

/// Makes one tile's image.
type Maker<'a> = Box<dyn Fn() -> ColorImage + 'a>;

/// A transparent 1 px picture, for a tile whose layout produced nothing.
fn blank_image() -> ColorImage {
    ColorImage::filled([1, 1], Color32::TRANSPARENT)
}

/// Centre on visible ink, keeping extra room for wide fonts and tall marks.
/// The gallery scales the resulting image uniformly into the available space.
fn fit_style_sample(img: ColorImage, ppp: f32) -> ColorImage {
    let [w, h] = img.size;
    let Some(&paper) = img.pixels.first() else { return img };
    let (mut left, mut top, mut right, mut bottom) = (w, h, 0, 0);
    for (y, row) in img.pixels.chunks_exact(w).enumerate() {
        if let Some(first) = row.iter().position(|&px| px != paper) {
            left = left.min(first);
            right = right.max(row.iter().rposition(|&px| px != paper).unwrap_or(first) + 1);
            top = top.min(y);
            bottom = y + 1;
        }
    }
    let centred = |start: usize, end: usize, points: f32, limit: usize| {
        let padding = (2.0 * ppp).ceil() as usize;
        let size = ((points * ppp).round() as usize).max(end.saturating_sub(start) + padding).min(limit);
        let origin = ((start + end).saturating_sub(size) / 2).min(limit - size);
        (origin, size)
    };
    let (x, width) = centred(left, right, STYLE_TILE_W, w);
    let (y, height) = centred(top, bottom, STYLE_TILE_H, h);
    img.region_by_pixels([x, y], [width, height])
}

/// The gallery shows the style's letters and list marker on plain paper. Paragraph
/// borders, shading and indents must not affect the size or position of the letters.
pub(crate) fn style_tile_image(doc: &Document, id: &str, ppp: f32, dark_page: bool, dark: bool) -> ColorImage {
    let mut sample = doc.styles.default_chr.clone();
    for style in doc.styles.chain(id) {
        sample.overlay(&style.chr);
    }
    // Resolve an unnamed font before the blank preview document can supply its own default.
    sample.font.get_or_insert_with(|| wordcraft_doc::styles::UNNAMED_FONT.into());
    sample.size = Some(STYLE_SAMPLE_PT);
    sample.size_cs = Some(STYLE_SAMPLE_PT);
    // Keep ordinary tracking and scaling. Five double-width ems with 0.1 em of tracking
    // each still fit on the 220 pt line. Extreme spacing can wrap or overlap the letters.
    sample.scale = sample.scale.map(|scale| scale.min(200.0));
    sample.spacing = sample.spacing.filter(|spacing| spacing.abs() <= 0.1 * STYLE_SAMPLE_PT);

    // Fit five letters (AaBbC) at heading size without splitting a translated cluster.
    let text = tl!("AaBbCcDd");
    let letters = wordcraft_doc::cluster::cluster_starts(text).get(5).and_then(|&end| text.get(..end)).unwrap_or(text);
    let mut p = Paragraph::with_text(letters, sample);
    // Keep the effective list, including a parent style's marker or a child's cancellation.
    // Only the list definitions belong on the blank page. Override the list level's indents
    // so even a deeply nested heading starts inside the sample.
    let mut preview = Document::new();
    if doc.styles.get(id).is_some_and(|s| s.kind == wordcraft_doc::StyleKind::Paragraph)
        && let Some(list) = doc.styles.para_style_props(id).0.numbering.filter(|n| n.num != 0)
    {
        preview.numbering = doc.numbering.clone();
        p.props.numbering = Some(list);
        p.props.indent_left = Some(0.0);
        p.props.indent_first = Some(0.0);
    }
    p.props.align = Some(wordcraft_doc::Align::Center);
    p.props.space_before = Some(0.0);
    // Exact and at-least spacing put the extra room above the text, which would push the small sample off the tile.
    p.props.line_spacing = Some(wordcraft_doc::props::LineSpacing::Multiple(1.0));
    // Leave room for the label and its following tab before centring on the whole line's ink.
    let width = if p.props.numbering.is_some() { 300.0 } else { 220.0 };
    let Some(img) = style_snippet(&preview, p, width, 40.0, ppp, 12.0, dark_page) else { return blank_image() };
    let mut img = fit_style_sample(img, ppp);
    if dark && !dark_page {
        dim(&mut img);
    }
    img
}

/// A Style Sets tile: a title, a heading and a paragraph in the set `name`.
fn style_set_image(name: &str, ppp: f32, dark: bool) -> ColorImage {
    let mut s = wordcraft_engine::Session::new(Document::new());
    let _ = s.run("design.styleSet", &json!({"name": name}));
    let blocks = vec![
        Block::Para(Paragraph::with_text(crate::i18n::tc("preview", "Title"), CharProps::default()).styled("Title")),
        Block::Para(Paragraph::with_text(tl!("Heading 1"), CharProps::default()).styled("Heading1")),
        Block::Para(Paragraph::with_text(tl!("Body text in a short paragraph to show spacing."), CharProps::default())),
    ];
    let options = SnippetOptions { width: 120.0, height: 110.0, pixels_per_point: ppp * 0.42, margin: 6.0, paper: None, dark: false };
    let Some(mut img) = snippet_blocks(&s.doc, blocks, options) else { return blank_image() };
    if dark {
        dim(&mut img);
    }
    img
}

/// A Table Styles tile: a 5×4 table in `style`.
fn table_style_image(doc: &Document, style: &str, ppp: f32, dark: bool) -> ColorImage {
    let mut tb = Table::new(5, 4, 100.0);
    tb.props.style = Some(style.to_string());
    for row in &mut tb.rows {
        for c in &mut row.cells {
            c.blocks = vec![para_block(Paragraph::with_text(" ", CharProps { size: Some(5.0), ..Default::default() }))];
        }
    }
    let options = SnippetOptions { width: 104.0, height: 70.0, pixels_per_point: ppp * 0.48, margin: 4.0, paper: None, dark: false };
    let Some(mut img) = snippet_blocks(doc, vec![Block::Table(tb), Block::Para(Paragraph::new())], options) else { return blank_image() };
    if dark {
        dim(&mut img);
    }
    img
}

/// Gallery items of `entries` (id, name), each drawn by its maker and keyed by its kind, id and density.
fn image_items<'a>(kind: &str, entries: &[(String, String)], makers: &'a [Maker<'a>], ppp: f32, revision: Revision) -> Vec<GalleryItem<'a, String>> {
    entries
        .iter()
        .zip(makers)
        .map(|((id, name), make)| GalleryItem {
            key: id.clone(),
            label: name.clone().into(),
            face: GalleryFace::image(picture_key(&(kind, id, ppp.to_bits())), revision, &**make),
        })
        .collect()
}

/// The Home tab's Styles gallery; `current` is the selection's style id. A tile's menu has Update to Match
/// Selection and Modify….
pub(crate) fn styles(ui: &mut Ui, app: &mut WordApp, current: Option<&str>) {
    let mode = interface_mode(ui);
    let dark = mode == Mode::Dark;
    let ppp = ui.ctx().pixels_per_point();
    let revision = style_revision(app, mode);
    let dark_page = app.session.view.dark_mode;
    let entries = app.previews.style_gallery(&app.session.doc, app.session.rev());
    let current = current.unwrap_or("Normal").to_string();
    let out = {
        let doc = &app.session.doc;
        let makers: Vec<Maker<'_>> =
            entries.iter().map(|(id, _)| Box::new(move || style_tile_image(doc, id, ppp, dark_page, dark)) as Maker<'_>).collect();
        let items = image_items("style", &entries, &makers, ppp, revision);
        // The gallery takes the ribbon's own row height, so its column of three scroll buttons is as tall as the
        // three small rows beside it and the gallery fills the body.
        Gallery::new(tl!("Styles"), &items, Some(&current))
            .tiles(6, 3)
            .thumb(ThumbSize::Large)
            .aspect(ThumbAspect::new(17, 12))
            .caption(CaptionPlace::Below)
            .framed()
            .more(GalleryMore::Command(CommandRef::with_params("view.stylesPane", json!({"value": true}))))
            .show(ui)
    };
    if let Some(id) = out.picked {
        let _ = app.run("para.style", json!({"style": id}));
    }
    // The menu's target stays in memory until the menu closes, as the gallery's request is made once.
    let menu_id = ui.scope_id().with("style_tile_menu");
    if let Some(request) = out.menu {
        ui.data_mut(|d| d.insert_temp(menu_id, (request.key, request.at)));
    }
    let Some((style, at)) = ui.data(|d| d.get_temp::<(String, Pos2)>(menu_id)) else { return };
    let mut open = true;
    let (mut updated, mut modify) = (false, false);
    let _ =
        Menu::new(tl!("Style")).opened_by(&out.response, Trigger::Manual).anchor(Anchor::Point(at)).open(Bind::bound(&mut open)).show(ui, |ui, _| {
            updated = MenuItem::command(CommandRef::with_params("styles.updateToMatch", json!({"style": style}))).show(ui).ran;
            modify = MenuItem::new(tl!("Modify…")).show(ui).ran;
        });
    if modify {
        let _ = crate::dialogs::style_forms::modify_style(app, &style);
    }
    if !open || updated || modify {
        ui.data_mut(|d| d.remove::<(String, Pos2)>(menu_id));
    }
}

/// The Design tab's style set gallery.
pub(crate) fn style_sets(ui: &mut Ui, app: &mut WordApp) {
    let dark = interface_mode(ui) == Mode::Dark;
    let ppp = ui.ctx().pixels_per_point();
    // The tiles draw a fresh document: no styles hash, but the fonts they are set in are an input.
    let revision = preview_revision(0, wordcraft_fonts::FontDb::global().generation(), crate::i18n::current().code(), false, dark);
    let entries: Vec<(String, String)> = STYLE_SETS.iter().map(|name| ((*name).to_string(), format!("Style set: {name}"))).collect();
    let makers: Vec<Maker<'_>> = entries.iter().map(|(name, _)| Box::new(move || style_set_image(name, ppp, dark)) as Maker<'_>).collect();
    let items = image_items("set", &entries, &makers, ppp, revision);
    // Each tile is a small page (title, heading, paragraph) at the large thumbnail size, about as wide as high as the
    // image `style_set_image` renders, so the title and heading read as they did in the old ribbon. All seven show at
    // full width, so no buttons stand beside them, as in the old ribbon.
    let out = gallery_rows(ui, |ui| {
        Gallery::new(tl!("Style Sets"), &items, None).tiles(7, 4).thumb(ThumbSize::Large).aspect(ThumbAspect::new(12, 11)).spare_buttons().show(ui)
    });
    if let Some(name) = out.and_then(|out| out.picked) {
        let _ = app.run("design.styleSet", json!({"name": name}));
    }
}

/// Table Design's gallery of table styles; a modified table style redraws, as the revision covers the style sheet.
pub(crate) fn table_styles(ui: &mut Ui, app: &mut WordApp) {
    let mode = interface_mode(ui);
    let dark = mode == Mode::Dark;
    let ppp = ui.ctx().pixels_per_point();
    let revision = style_revision(app, mode);
    let mut styles: Vec<(bool, String, String)> = app
        .session
        .doc
        .styles
        .styles
        .iter()
        .filter(|s| s.kind == wordcraft_doc::StyleKind::Table && !s.hidden)
        .map(|s| (s.builtin, s.id.clone(), crate::i18n::style_name(s)))
        .collect();
    styles.sort_by_key(|(builtin, _, _)| *builtin);
    let entries: Vec<(String, String)> = styles.into_iter().map(|(_, id, name)| (id, name)).collect();
    let out = {
        let doc = &app.session.doc;
        let makers: Vec<Maker<'_>> = entries.iter().map(|(id, _)| Box::new(move || table_style_image(doc, id, ppp, dark)) as Maker<'_>).collect();
        let items = image_items("table", &entries, &makers, ppp, revision);
        // Each tile shows a 5×4 table sample at the large thumbnail size in the 3:2 landscape
        // ratio `table_style_image` renders (112×74 pt including margins), matching the sibling
        // `Styles` and `Style Sets` galleries and v0.18.1's ribbon previews.
        gallery_rows(ui, |ui| {
            Gallery::new(tl!("Table Styles"), &items, None).tiles(7, 4).thumb(ThumbSize::Large).aspect(ThumbAspect::new(3, 2)).show(ui)
        })
    };
    if let Some(style) = out.and_then(|out| out.picked) {
        let _ = app.run("table.style", json!({"style": style}));
    }
}

/// Tiles keyed by position.
struct Indexed(usize);

impl DisplayOrder<usize> for Indexed {
    fn len(&self) -> usize {
        self.0
    }

    fn key(&self, at: usize) -> usize {
        at
    }

    fn index_of(&self, key: &usize) -> Option<usize> {
        (*key < self.0).then_some(*key)
    }
}

impl ItemSource<usize> for Indexed {}

/// The position of the tile a grid reports picked this pass.
fn picked(events: &[CollectionEvent<usize, craft::ui::tile_grid::TilePartEvent>]) -> Option<usize> {
    events.iter().find_map(|event| match event {
        CollectionEvent::Activate(at) => Some(*at),
        _ => None,
    })
}

/// The basic shapes as a grid of icon tiles, each named by its label; a click inserts it. Disabled while
/// `insert.shape` is.
// PLAN: takes the menu body's `cx` (S-L371) beside `ui`; callers are ribbon-w16 (Insert › Shapes).
pub(crate) fn shapes(ui: &mut Ui, cx: &mut BodyCx<'_>, app: &mut WordApp) {
    let enabled = resolve(ui.ctx(), "insert.shape").enabled;
    let out = TileGrid::new(tl!("Shapes"))
        .select(SelectMode::None)
        .activate(ActivateOn::Click)
        .card_columns(SHAPE_COLUMNS)
        // about 33 pt cells, as before the port (#7828): a medium thumbnail at 1.2x.
        .thumb_size(ThumbSize::Medium)
        .zoom(GridZoom::Fixed(1.2))
        // Every shape shows, as in production; the menu's body is the one scroll.
        .natural_height(true)
        .caption(CaptionPlace::None)
        .enabled(enabled)
        .show_items(ui, &Indexed(SHAPE_TILES.len()), &mut |at, _| {
            let (label, _, icon) = SHAPE_TILES.get(*at).copied().unwrap_or(("", "", "shape.rectangle"));
            Tile::new(crate::tl!(label)).icon(crate::icons::spec(icon))
        });
    if let Some((_, kind, _)) = picked(&out.response.events).and_then(|at| SHAPE_TILES.get(at))
        && app.run("insert.shape", json!({"kind": kind})).is_ok()
    {
        cx.request_close();
    }
}

/// Our WordArt styles as a grid of drawn tiles; a pick runs `command` with `{"style": id}`.
// PLAN: takes the menu body's `cx` (S-L371) beside `ui`; callers are ribbon-w15, w16 and w18.
pub(crate) fn wordart(ui: &mut Ui, cx: &mut BodyCx<'_>, app: &mut WordApp, command: &str) {
    let theme = app.session.doc.settings.theme_colors.clone();
    let styles = wordcraft_doc::wordart::ART_STYLES;
    let out = TileGrid::new(tl!("Decorative Text Styles"))
        .select(SelectMode::None)
        .activate(ActivateOn::Click)
        .card_columns(WORDART_COLUMNS)
        .thumb_size(ThumbSize::Small)
        .zoom(GridZoom::Fixed(2.0))
        // Every style shows, as in production; the menu's body is the one scroll.
        .natural_height(true)
        .caption(CaptionPlace::None)
        .show_items(ui, &Indexed(styles.len()), &mut |at, _| {
            let (id, label) = styles.get(*at).copied().unwrap_or(("", ""));
            let theme = &theme;
            Tile::new(crate::tl!(label)).thumb(ThumbAspect::new(10, 9), move |cx, r| crate::wordart_menus::paint_style(cx, r, id, theme))
        });
    if let Some((id, _)) = picked(&out.response.events).and_then(|at| styles.get(at))
        && app.run(command, json!({"style": id})).is_ok()
    {
        cx.request_close();
        // The WordArt's text is selected: the page takes the keyboard so typing replaces it at once (#4061).
        app.canvas.focus_page(ui.ctx());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    /// Relative luminance (WCAG) of an opaque sRGB colour, in `0.0..=1.0`.
    fn rel_luma(c: Color32) -> f64 {
        let [r, g, b, _] = c.to_srgba_unmultiplied();
        let lin = |u: u8| {
            let s = f64::from(u) / 255.0;
            if s <= 0.04045 { s / 12.92 } else { ((s + 0.055) / 1.055).powf(2.4) }
        };
        0.2126 * lin(r) + 0.7152 * lin(g) + 0.0722 * lin(b)
    }

    /// WCAG contrast ratio between two opaque colours.
    fn contrast_ratio(a: Color32, b: Color32) -> f64 {
        let (la, lb) = (rel_luma(a), rel_luma(b));
        let (hi, lo) = if la >= lb { (la, lb) } else { (lb, la) };
        (hi + 0.05) / (lo + 0.05)
    }

    /// The background paper pixel: the most frequent colour in the tile.
    fn paper_color(img: &ColorImage) -> Color32 {
        let mut counts = std::collections::HashMap::<Color32, usize>::new();
        for &px in &img.pixels {
            *counts.entry(px).or_insert(0) += 1;
        }
        counts.into_iter().max_by_key(|&(_, n)| n).expect("non-empty tile").0
    }

    /// #7309: Styles gallery tiles keep opaque paper in light and dark modes (dimmed in dark mode,
    /// matching #663 and sibling galleries) so dark style ink remains legible, and leave Switch
    /// Modes' dark page untouched by interface dimming.
    #[test]
    fn style_tile_keeps_opaque_paper_and_legible_contrast_in_dark_mode() {
        let doc = Document::new();
        let light = style_tile_image(&doc, "Normal", 1.0, false, false);
        let dark = style_tile_image(&doc, "Normal", 1.0, false, true);
        let dark_page_light_ui = style_tile_image(&doc, "Normal", 1.0, true, false);
        let dark_page_dark_ui = style_tile_image(&doc, "Normal", 1.0, true, true);

        assert!(light.pixels.iter().all(|p| p.a() == 255), "light-mode style tile keeps opaque paper");
        assert!(dark.pixels.iter().all(|p| p.a() == 255), "dark-mode style tile keeps opaque paper (not a translucent veil)");
        assert!(dark_page_dark_ui.pixels.iter().all(|p| p.a() == 255), "dark-page style tile stays opaque");

        let lightest = |img: &ColorImage| img.pixels.iter().copied().max_by(|a, b| rel_luma(*a).total_cmp(&rel_luma(*b))).expect("non-empty tile");
        let darkest = |img: &ColorImage| img.pixels.iter().copied().min_by(|a, b| rel_luma(*a).total_cmp(&rel_luma(*b))).expect("non-empty tile");

        let light_paper = paper_color(&light);
        let light_ink = darkest(&light);
        let dark_paper = paper_color(&dark);
        let dark_ink = darkest(&dark);
        let dark_page_paper = paper_color(&dark_page_dark_ui);
        let dark_page_ink = lightest(&dark_page_dark_ui);

        assert!(rel_luma(light_paper) > rel_luma(dark_paper), "dark mode dims white paper below light mode");
        assert!(rel_luma(dark_paper) > rel_luma(dark_ink), "dark-mode tile ink stays darker than its dimmed paper");
        assert!(
            contrast_ratio(light_paper, light_ink) >= 4.5,
            "light-mode Normal tile needs >= 4.5:1 contrast (got {:.2}:1)",
            contrast_ratio(light_paper, light_ink)
        );
        assert!(
            contrast_ratio(dark_paper, dark_ink) >= 4.5,
            "dark-mode Normal tile needs >= 4.5:1 contrast (got {:.2}:1)",
            contrast_ratio(dark_paper, dark_ink)
        );
        assert_eq!(dark_page_light_ui.pixels, dark_page_dark_ui.pixels, "Switch Modes' dark page is not dimmed again by dark mode");
        assert!(rel_luma(dark_page_paper) < rel_luma(dark_paper), "Switch Modes renders onto a dark page rather than dimmed white paper");
        assert!(rel_luma(dark_page_ink) > rel_luma(dark_page_paper), "Switch Modes renders light ink onto the dark page");
        assert!(
            contrast_ratio(dark_page_paper, dark_page_ink) >= 4.5,
            "dark-page Normal tile needs >= 4.5:1 contrast (got {:.2}:1)",
            contrast_ratio(dark_page_paper, dark_page_ink)
        );
    }

    #[test]
    fn style_sample_uses_the_page_fallback_when_no_font_is_named() {
        let mut doc = Document::new();
        let tile = |doc: &Document| style_tile_image(doc, "Normal", 1.0, false, false);
        Arc::make_mut(&mut doc.styles).default_chr.font = None;
        let unnamed = tile(&doc);
        let paper = paper_color(&unnamed);
        assert!(unnamed.pixels.iter().any(|&pixel| pixel != paper), "the sample must contain visible letters");
        Arc::make_mut(&mut doc.styles).default_chr.font = Some(wordcraft_doc::styles::UNNAMED_FONT.into());
        assert!(unnamed.pixels == tile(&doc).pixels, "the blank preview document must not supply its own default font");
    }

    #[test]
    fn style_tiles_share_a_sample_size_and_keep_the_styles_ink() {
        let mut doc = Document::new();
        let tile = |doc: &Document, id| style_tile_image(doc, id, 1.0, false, false);
        let heading = tile(&doc, "Heading1");
        assert!(heading.pixels != tile(&doc, "Normal").pixels, "the heading keeps its own formatting");

        let style = Arc::make_mut(&mut doc.styles).get_mut("Heading1").expect("built-in heading");
        style.chr.size = Some(48.0);
        assert!(tile(&doc, "Heading1").pixels == heading.pixels, "a larger document size must not enlarge the sample");
    }

    #[test]
    fn style_sample_letters_are_large_and_centred() {
        let doc = Document::new();
        for ppp in [1.0, 1.5] {
            for id in ["Normal", "NoSpacing", "Heading1"] {
                let img = style_tile_image(&doc, id, ppp, false, false);
                let paper = paper_color(&img);
                let mut rows = img.pixels.chunks_exact(img.width());
                let top = rows.position(|row| row.iter().any(|&px| px != paper)).expect("sample");
                let bottom = rows.rev().position(|row| row.iter().any(|&px| px != paper)).expect("sample");
                assert!(top.abs_diff(bottom) <= 1, "{id} has {top}px above and {bottom}px below at {ppp}x");
                assert!((img.height() - top - bottom) as f32 >= 13.0 * ppp, "{id} letters are too small at {ppp}x");
            }
        }
    }

    #[test]
    fn large_exact_line_spacing_still_shows_the_letters() {
        let mut doc = Document::new();
        let style = Arc::make_mut(&mut doc.styles).get_mut("Title").expect("built-in style");
        style.chr.size = Some(40.0);
        style.para.line_spacing = Some(wordcraft_doc::props::LineSpacing::Exactly(44.0));
        let mut at_least = doc.clone();
        let style = Arc::make_mut(&mut at_least.styles).get_mut("Title").expect("built-in style");
        style.chr.size = Some(36.0);
        style.para.line_spacing = Some(wordcraft_doc::props::LineSpacing::AtLeast(44.0));
        for ppp in [1.0, 1.5] {
            for doc in [&doc, &at_least] {
                let img = style_tile_image(doc, "Title", ppp, false, false);
                let paper = paper_color(&img);
                let ink_rows = img.pixels.chunks_exact(img.width()).filter(|row| row.iter().any(|&px| px != paper)).count();
                assert!(ink_rows as f32 >= 10.0 * ppp, "only {ink_rows} rows of ink at {ppp}x");
            }
        }
    }

    #[test]
    fn paragraph_shading_does_not_shrink_style_letters() {
        let mut doc = Document::new();
        let plain = style_tile_image(&doc, "Normal", 1.0, false, false);
        Arc::make_mut(&mut doc.styles).get_mut("Normal").expect("built-in style").para.shading = Some(wordcraft_doc::Rgb(240, 212, 120));
        let shaded = style_tile_image(&doc, "Normal", 1.0, false, false);
        assert_eq!(shaded.size, plain.size);
        assert!(shaded.pixels == plain.pixels);
    }

    #[test]
    fn style_tiles_show_inherited_bullets_and_numbers_unless_switched_off() {
        use wordcraft_doc::props::NumRef;
        use wordcraft_doc::{ListKind, Rgb, TextColor};

        let tile = |doc: &Document| style_tile_image(doc, "Heading1", 1.5, false, false);
        let plain = tile(&Document::new());
        for kind in [ListKind::Bullet, ListKind::Numbered] {
            let mut doc = Document::new();
            let lists = Arc::make_mut(&mut doc.numbering);
            let num = lists.add_list(kind);
            let level = &mut lists.abstracts[0].levels[0];
            level.chr.color = Some(TextColor::Rgb(Rgb(255, 0, 0)));
            level.indent = 400.0;
            let normal = Arc::make_mut(&mut doc.styles).get_mut("Normal").unwrap();
            normal.para.numbering = Some(NumRef { num, level: 0 });
            let marked = tile(&doc);
            assert!(marked.pixels.iter().any(|px| px.r() > px.b()), "missing red list marker");
            assert!(marked.pixels.iter().any(|px| px.b() > px.r()), "the list indent hid the blue heading");

            let heading = Arc::make_mut(&mut doc.styles).get_mut("Heading1").unwrap();
            heading.para.numbering = Some(NumRef { num: 0, level: 0 });
            assert!(tile(&doc).pixels == plain.pixels, "the heading cancels its inherited list");
        }
    }

    #[test]
    fn extreme_character_spacing_keeps_the_full_style_sample() {
        let plain = Document::new();
        for ppp in [1.0, 1.5] {
            let tile = |scale, spacing| {
                let mut doc = plain.clone();
                let chr = &mut Arc::make_mut(&mut doc.styles).get_mut("Normal").expect("built-in style").chr;
                chr.scale = Some(scale);
                chr.spacing = Some(spacing);
                style_tile_image(&doc, "Normal", ppp, false, false)
            };
            let normal = tile(100.0, 0.0);
            assert!(tile(100.0, 0.75).pixels != normal.pixels, "ordinary tracking should remain visible");
            let wide = tile(200.0, 0.0);
            for spacing in [100.0, -100.0] {
                assert!(tile(100.0, spacing).pixels == normal.pixels, "the sample changed with {spacing} pt spacing at {ppp}x");
                assert!(tile(600.0, spacing).pixels == wide.pixels, "the wide sample changed with {spacing} pt spacing at {ppp}x");
            }
        }
    }

    #[test]
    fn wide_style_sample_keeps_its_last_letter() {
        let plain = Document::new();
        let mut wide = plain.clone();
        Arc::make_mut(&mut wide.styles).get_mut("Normal").expect("built-in style").chr.scale = Some(200.0);
        for ppp in [1.0, 1.5] {
            let normal = style_tile_image(&plain, "Normal", ppp, false, false);
            let img = style_tile_image(&wide, "Normal", ppp, false, false);
            let paper = paper_color(&img);
            let last = img.pixels.chunks_exact(img.width()).filter_map(|row| row.iter().rposition(|&p| p != paper)).max().expect("sample");
            assert!(last >= normal.width(), "the wider sample is cut at the regular thumbnail width");
            assert!(last + 1 < img.width(), "ink reaches the right edge at {ppp} pixels per point");
        }
    }

    /// #2: a style whose hanging indent is larger than its left indent previewed with its first line
    /// starting off the tile's left edge; the first line now starts at the edge.
    // PLAN: the sheet puts this test in previews/tests.rs; `ribbon::galleries` is private to `ribbon`, so
    // it lives beside the maker.
    #[test]
    fn a_hanging_indent_style_previews_from_the_tile_edge() {
        let mut doc = Document::new();
        let mut style =
            wordcraft_doc::styles::Style { id: "Hanging".into(), name: "Hanging".into(), quick: true, priority: Some(0), ..Default::default() };
        style.para.indent_left = Some(0.0);
        style.para.indent_first = Some(-36.0);
        Arc::make_mut(&mut doc.styles).upsert(style);
        let preview = style_tile_image(&doc, "Hanging", 1.0, false, false);
        let [w, h] = preview.size;
        let inked: Vec<bool> = (0..w).map(|x| (0..h).any(|y| preview.pixels.get(y * w + x).is_some_and(|p| p.a() > 0 && p.r() < 160))).collect();
        let first = inked.iter().position(|&i| i).expect("the preview has text");
        let last = inked.iter().rposition(|&i| i).unwrap_or(first);
        // A hanging indent must not shift the sample out of the tile.
        assert!(first < 6, "the first line starts off the tile's left edge (ink from column {first})");
        assert!(last - first > 40, "the first line is cut off by the tile's left edge (ink {first}..{last})");
    }
}
