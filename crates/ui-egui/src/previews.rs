//! Rendered previews: the Styles gallery, font menu entries, table and style-set tiles. Each is a
//! tiny document laid out and rasterised by the real engine, cached as a texture.

use std::collections::HashMap;
use std::sync::Arc;

use egui::{Rect, Response, Sense, Stroke, TextureHandle, Ui, pos2, vec2};
use serde_json::{Value, json};
use wordcraft_doc::props::CharProps;
use wordcraft_doc::{Block, Document, Paragraph, Table, para_block};

use crate::WordApp;
use crate::theme::{Tokens, regular};

#[derive(Default)]
pub struct Previews {
    tex: HashMap<String, TextureHandle>,
    /// The font list, for the interface language it was made in.
    families: Option<(&'static str, Vec<String>)>,
    font_gen: u64,
    /// Lowercase English family → its name in that language (simsun → 宋体), and back.
    local_names: HashMap<String, String>,
    english_names: HashMap<String, String>,
    /// The Chinese, Japanese and Korean fonts of the font list (the Asian text font box).
    east_asian: Option<Vec<String>>,
    styles_hash: (u64, u64),
    style_gallery: Option<(u64, &'static str, Arc<Vec<(String, String)>>)>,
    /// Previews rendered this frame (rendering is spread over frames).
    budget: std::cell::Cell<u32>,
    frame: u64,
    /// The Equation tab's pictures, packed into one texture (#1002).
    math: PreviewAtlas,
    /// The font menus' entries, packed the same way (#5105); shared with the closures
    /// [`Previews::font_preview_fn`] hands out.
    fonts: Arc<egui::mutex::Mutex<FontAtlas>>,
}

/// The font menus' atlas, and the font database generation its entries were drawn with. When
/// fonts are added or removed, from this window or another one, every entry is drawn again: an
/// entry drawn in the fallback face before its font was added, or in a removed font's face (a
/// Recently Used Fonts entry), never stays.
#[derive(Default)]
struct FontAtlas {
    generation: u64,
    atlas: PreviewAtlas,
}

/// Side of each square texture page the pictures of a [`PreviewAtlas`] share, in pixels.
const ATLAS: usize = 2048;
/// At most this many pages: enough for a frame's pictures at a high display scale (the 22
/// built-in equations alone take two pages at 3×), still a handful of textures in all.
const ATLAS_PAGES: usize = 4;
/// Transparent pixels between pictures, so linear filtering never bleeds one into the next.
const ATLAS_GAP: usize = 2;

/// Small pictures packed into a few shared textures ("pages"), row by row, and drawn as a part
/// of one: every equation picture (gallery tiles, structure buttons, symbols, #1002), and in an
/// atlas of their own the font menus' entries (#5105).
///
/// They used to be a texture each: hundreds of small textures, created as galleries and font
/// menus were browsed and freed again. On Windows (DirectX 12) the pictures then showed other
/// textures' memory: inverted pictures (font names on black strips in light mode, white ones in
/// dark mode), red and teal fills, and even damaged interface letters. A texture written in place is what egui does for its own glyphs; the
/// atlas creates at most [`ATLAS_PAGES`] textures and frees none while galleries are
/// browsed. When every page is full, the page least recently drawn from starts over, but never
/// one drawn from in the current frame (its pictures are already on screen): a frame whose
/// pictures don't fit shows the rest as linear text.
#[derive(Default)]
struct PreviewAtlas {
    pages: Vec<AtlasPage>,
    /// Picture key → its page and part of that page's texture (UV coordinates).
    uv: HashMap<String, (usize, Rect)>,
    /// How many times a page started over (for tests).
    wipes: u64,
}

#[derive(Default)]
struct AtlasPage {
    tex: Option<TextureHandle>,
    /// Where the next picture goes: the current row's left edge and top, and the row's height.
    x: usize,
    y: usize,
    row_h: usize,
    /// The last frame a picture of this page was handed out in.
    used: u64,
}

impl AtlasPage {
    /// A free spot for a `w`×`h` picture, or `None` when the page is full or it can't fit.
    fn place(&mut self, w: usize, h: usize) -> Option<[usize; 2]> {
        if w == 0 || h == 0 || w > ATLAS || h > ATLAS {
            return None;
        }
        let (mut x, mut y, mut row_h) = (self.x, self.y, self.row_h);
        if x.saturating_add(w) > ATLAS {
            x = 0;
            y = y.saturating_add(row_h).saturating_add(ATLAS_GAP);
            row_h = 0;
        }
        if y.saturating_add(h) > ATLAS {
            return None;
        }
        self.x = x.saturating_add(w).saturating_add(ATLAS_GAP);
        self.y = y;
        self.row_h = row_h.max(h);
        Some([x, y])
    }

    /// Forget the page's layout and clear its texture.
    fn reset(&mut self) {
        self.x = 0;
        self.y = 0;
        self.row_h = 0;
        if let Some(tex) = &mut self.tex {
            tex.set(egui::ColorImage::filled([ATLAS, ATLAS], egui::Color32::TRANSPARENT), egui::TextureOptions::LINEAR);
        }
    }
}

impl PreviewAtlas {
    /// The picture stored under `key`, marking its page as drawn from in `frame`.
    fn get(&mut self, frame: u64, key: &str) -> Option<(egui::TextureId, Rect)> {
        let (page, uv) = *self.uv.get(key)?;
        let p = self.pages.get_mut(page)?;
        let id = p.tex.as_ref()?.id();
        p.used = frame;
        Some((id, uv))
    }

    /// Add `img` under `key`; its texture and UV rectangle, or `None` if it can't be placed in
    /// this frame without wiping pictures already handed out in it.
    fn add(&mut self, ctx: &egui::Context, frame: u64, key: &str, img: egui::ColorImage) -> Option<(egui::TextureId, Rect)> {
        let [w, h] = img.size;
        if w == 0 || h == 0 || w > ATLAS || h > ATLAS {
            return None;
        }
        let mut spot = self.pages.iter_mut().enumerate().find_map(|(i, p)| p.place(w, h).map(|at| (i, at)));
        if spot.is_none() && self.pages.len() < ATLAS_PAGES {
            let mut p = AtlasPage::default();
            spot = p.place(w, h).map(|at| (self.pages.len(), at));
            self.pages.push(p);
        }
        if spot.is_none() {
            // Every page is full: start over the one drawn from longest ago, unless all of them
            // were drawn from in this frame.
            let (i, p) = self.pages.iter_mut().enumerate().filter(|(_, p)| p.used != frame).min_by_key(|(_, p)| p.used)?;
            p.reset();
            self.uv.retain(|_, (page, _)| *page != i);
            self.wipes = self.wipes.saturating_add(1);
            spot = p.place(w, h).map(|at| (i, at));
        }
        let (i, at) = spot?;
        let p = self.pages.get_mut(i)?;
        let tex = p.tex.get_or_insert_with(|| {
            ctx.load_texture(
                format!("preview_atlas_{i}"),
                egui::ColorImage::filled([ATLAS, ATLAS], egui::Color32::TRANSPARENT),
                egui::TextureOptions::LINEAR,
            )
        });
        tex.set_partial(at, img, egui::TextureOptions::LINEAR);
        p.used = frame;
        let s = ATLAS as f32;
        let uv = Rect::from_min_max(pos2(at[0] as f32 / s, at[1] as f32 / s), pos2((at[0] + w) as f32 / s, (at[1] + h) as f32 / s));
        self.uv.insert(key.to_string(), (i, uv));
        Some((tex.id(), uv))
    }

    /// Forget every picture and clear the pages, keeping their textures.
    fn clear(&mut self) {
        for p in &mut self.pages {
            p.reset();
        }
        self.uv.clear();
    }
}

/// A font menu entry's key in the fonts' atlas: its display scale and family.
fn font_key(name: &str, ppp: f32) -> String {
    format!("{ppp}:{name}")
}

impl Previews {
    /// Ensure the cached family lists and style preview textures match the current font generation.
    fn check_fonts(&mut self) {
        let generation = wordcraft_fonts::FontDb::global().generation();
        if self.font_gen != generation {
            self.fonts_changed();
        }
    }

    /// The font list: installed families, each by its name in the interface language when it has
    /// one (宋体 for SimSun in Chinese, #505), like Word's.
    pub fn families(&mut self) -> Vec<String> {
        self.check_fonts();
        let lang = crate::i18n::current().code();
        if self.families.as_ref().is_none_or(|(l, _)| *l != lang) {
            let db = wordcraft_fonts::FontDb::global();
            let mut f: Vec<String> = db.families_in(lang).into_iter().filter(|f| !f.starts_with('.')).collect();
            for w in [wordcraft_doc::styles::BODY_FONT, wordcraft_doc::styles::HEADING_FONT] {
                if !f.iter().any(|x| x == w) {
                    f.push(w.to_string());
                }
            }
            f.sort_by_key(|a| a.to_lowercase());
            f.dedup();
            let names = db.localized_names(lang);
            self.local_names = names.iter().map(|(e, l)| (e.to_lowercase(), l.clone())).collect();
            self.english_names = names.into_iter().map(|(e, l)| (l, e)).collect();
            self.families = Some((lang, f));
            self.east_asian = None;
        }
        self.families.as_ref().map(|(_, f)| f.clone()).unwrap_or_default()
    }

    /// The Font dialog's Asian text font list: the installed Chinese, Japanese and Korean fonts,
    /// named as in [`Previews::families`].
    pub fn east_asian_families(&mut self) -> Vec<String> {
        self.families();
        if self.east_asian.is_none() {
            let mut f: Vec<String> = wordcraft_fonts::FontDb::global()
                .east_asian_families()
                .into_iter()
                .filter(|f| !f.starts_with('.'))
                .map(|f| self.local_names.get(&f.to_lowercase()).cloned().unwrap_or(f))
                .collect();
            f.sort_by_key(|a| a.to_lowercase());
            f.dedup();
            self.east_asian = Some(f);
        }
        self.east_asian.clone().unwrap_or_default()
    }

    /// The name the font box shows for the document's font `family`: its name in the interface
    /// language when the font has one.
    pub fn font_shown(&mut self, family: &str) -> String {
        self.families();
        self.local_names.get(&family.to_lowercase()).cloned().unwrap_or_else(|| family.to_string())
    }

    /// The family name a font chosen in the font box is stored as: the English name for a font
    /// listed by its localized name (宋体 → SimSun), so the document reads the same anywhere.
    pub fn font_stored(&mut self, shown: &str) -> String {
        self.families();
        self.english_names.get(shown).cloned().unwrap_or_else(|| shown.to_string())
    }

    /// Fonts were added or removed: list the families again and clear cached style preview
    /// textures so any style rendered with a fallback face refreshes with newly available fonts.
    /// The font menus' entries see the change themselves ([`FontAtlas`]), in every window.
    pub fn fonts_changed(&mut self) {
        self.families = None;
        self.east_asian = None;
        // Style previews may have been rasterised with a fallback face before a font was installed.
        self.tex.clear();
        self.font_gen = wordcraft_fonts::FontDb::global().generation();
    }

    /// A closure drawing a font-menu entry in its own face, from the fonts' atlas.
    pub fn font_preview_fn(&mut self) -> Box<dyn Fn(&mut Ui, &str) -> Response> {
        let atlas = Arc::clone(&self.fonts);
        Box::new(move |ui: &mut Ui, name: &str| {
            let ppp = ui.ctx().pixels_per_point();
            let frame = ui.ctx().cumulative_frame_nr();
            let key = font_key(name, ppp);
            let (r, resp) = ui.allocate_exact_size(vec2(260.0, crate::widgets::COMBO_PREVIEW_ROW_H), Sense::click());
            resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), name));
            let t = Tokens::get(ui.ctx());
            if resp.hovered() {
                ui.painter().rect_filled(r, 3.0, t.hover);
            }
            // The atlas lock is never held while the Context's is, nor the other way round.
            let generation = wordcraft_fonts::FontDb::global().generation();
            let hit = {
                let mut fonts = atlas.lock();
                if fonts.generation != generation {
                    fonts.generation = generation;
                    fonts.atlas.clear();
                }
                fonts.atlas.get(frame, &key)
            };
            let hit = hit.or_else(|| {
                // Context accessors share a lock: read input before taking the data write lock.
                let now = ui.input(|i| i.time);
                let n = ui.ctx().data_mut(|d| {
                    let c = d.get_temp_mut_or_default::<(f64, u32)>(egui::Id::unique("font_preview_budget"));
                    if c.0 != now {
                        *c = (now, 0);
                    }
                    c.1 += 1;
                    c.1
                });
                if n > 12 {
                    ui.ctx().request_repaint();
                    return None;
                }
                let mut img = font_entry_image(name, ppp);
                ink_mask(&mut img);
                atlas.lock().atlas.add(ui.ctx(), frame, &key, img)
            });
            match hit {
                Some((id, uv)) => {
                    let sz = uv.size() * ATLAS as f32 / ppp;
                    ui.painter().image(id, Rect::from_min_size(pos2(r.min.x + 6.0, r.center().y - sz.y / 2.0), sz), uv, t.text);
                }
                None => {
                    ui.painter().text(pos2(r.min.x + 8.0, r.center().y), egui::Align2::LEFT_CENTER, name, regular(12.0), t.text);
                }
            }
            resp
        })
    }

    /// Look up a cached preview texture under `key`, or render and insert it if missing.
    /// Invalidates the cache first if the font generation has changed.
    pub(crate) fn get_or(&mut self, ctx: &egui::Context, key: &str, make: impl FnOnce() -> Option<egui::ColorImage>) -> Option<TextureHandle> {
        self.check_fonts();
        if let Some(t) = self.tex.get(key) {
            return Some(t.clone());
        }
        let frame = ctx.cumulative_frame_nr();
        if frame != self.frame {
            self.frame = frame;
            self.budget.set(0);
        }
        if self.budget.get() > 8 {
            ctx.request_repaint();
            return None;
        }
        self.budget.set(self.budget.get() + 1);
        let img = make()?;
        let h = ctx.load_texture(key, img, egui::TextureOptions::LINEAR);
        if self.tex.len() > 400 {
            self.tex.clear();
        }
        self.tex.insert(key.to_string(), h.clone());
        Some(h)
    }

    /// Another document is shown: its revisions count apart from the last one's.
    pub(crate) fn document_changed(&mut self) {
        self.styles_hash = (u64::MAX, 0);
        self.style_gallery = None;
    }

    /// Hash of the style sheet (recomputed only when the document revision changes).
    fn styles_key(&mut self, app_doc: &Document, rev: u64) -> u64 {
        if self.styles_hash.0 != rev {
            let s = serde_json::to_string(&(&app_doc.styles, &app_doc.settings.theme_colors)).unwrap_or_default();
            use std::hash::{Hash, Hasher};
            let mut h = std::collections::hash_map::DefaultHasher::new();
            s.hash(&mut h);
            self.styles_hash = (rev, h.finish());
        }
        self.styles_hash.1
    }

    /// Localized `(id, name)` entries for the Home › Styles gallery, cached by style-sheet key
    /// and interface language.
    pub(crate) fn style_gallery_entries(&mut self, doc: &Document, rev: u64) -> Arc<Vec<(String, String)>> {
        let key = self.styles_key(doc, rev);
        let lang = crate::i18n::current().code();
        if let Some((cached_key, cached_lang, entries)) = &self.style_gallery
            && *cached_key == key
            && *cached_lang == lang
        {
            return Arc::clone(entries);
        }
        let entries = Arc::new(doc.styles.gallery().iter().map(|s| (s.id.clone(), crate::i18n::style_name(s))).collect());
        self.style_gallery = Some((key, lang, Arc::clone(&entries)));
        entries
    }
}

/// An equation rasterised for a gallery tile or a button (`pt`: font size; `size`: the tile in
/// points), with its empty slots shown: the shared texture and the picture's UV rectangle in it
/// ([`PreviewAtlas`]). An ink mask, drawn tinted with the theme's text colour. `None` while waiting
/// for this frame's rendering budget.
pub fn math_texture(
    app: &mut WordApp,
    ctx: &egui::Context,
    key: &str,
    nodes: &wordcraft_doc::math::Arg,
    display: bool,
    pt: f32,
    size: egui::Vec2,
) -> Option<(egui::TextureId, Rect)> {
    let ppp = ctx.pixels_per_point();
    let k = format!("math:{key}:{pt}:{}x{}:{ppp}", size.x, size.y);
    let p = &mut app.previews;
    let frame = ctx.cumulative_frame_nr();
    if let Some(hit) = p.math.get(frame, &k) {
        return Some(hit);
    }
    if frame != p.frame {
        p.frame = frame;
        p.budget.set(0);
    }
    if p.budget.get() > 8 {
        ctx.request_repaint();
        return None;
    }
    p.budget.set(p.budget.get() + 1);
    let img = math_image(nodes, display, pt, size.x, size.y, ppp)?;
    p.math.add(ctx, frame, &k, img)
}

fn math_image(nodes: &wordcraft_doc::math::Arg, display: bool, pt: f32, w: f32, h: f32, ppp: f32) -> Option<egui::ColorImage> {
    use wordcraft_doc::math::{Math, to_linear};
    let props = CharProps { size: Some(pt), ..Default::default() };
    let mut p = Paragraph::with_text("", props.clone());
    p.props.align = Some(wordcraft_doc::props::Align::Center);
    p.props.space_before = Some(0.0);
    p.props.space_after = Some(0.0);
    p.props.line_spacing = Some(wordcraft_doc::props::LineSpacing::Multiple(1.0));
    let eq = wordcraft_doc::InlineObject::Equation { linear: to_linear(nodes), display, math: Math { nodes: nodes.clone(), ..Default::default() } };
    p.insert_object(0, eq, &props).ok()?;
    let mut d = Document::new();
    d.body = vec![para_block(p)];
    d.last_section.page_w = w;
    d.last_section.page_h = 2000.0;
    d.last_section.margin_left = 0.0;
    d.last_section.margin_right = 0.0;
    d.last_section.margin_top = 0.0;
    d.last_section.margin_bottom = 0.0;
    let l = wordcraft_layout::layout(&d, &mut wordcraft_layout::LayoutCache::new(), &Default::default());
    let page = l.pages.first()?;
    // Centre the equation's line in the tile.
    let mid = page
        .items
        .iter()
        .find_map(|it| match it {
            wordcraft_layout::Placed::Lines { para, y, .. } => Some(y + para.height / 2.0),
            _ => None,
        })
        .unwrap_or(h / 2.0);
    let mut opts = wordcraft_render::RenderOptions::default();
    opts.display.placeholders = true;
    let img = wordcraft_render::render_area(&d, page, wordcraft_geom::Rect::new(0.0, mid - h / 2.0, w, h), ppp, &opts);
    let px = img.to_straight();
    let mut out = egui::ColorImage::from_rgba_unmultiplied([img.width as usize, img.height as usize], &px);
    // An ink mask, tinted with the theme's text colour when drawn, so the pictures read on dark tiles (#817).
    ink_mask(&mut out);
    Some(out)
}

/// Turn a snippet rendered black on white paper into an ink mask: white whose alpha is the ink's
/// coverage, on a transparent background. Painted with the theme's text colour as the tint, a font
/// menu entry then reads like the rest of the menu in light and dark mode instead of sitting on a
/// white strip (#535).
pub fn ink_mask(img: &mut egui::ColorImage) {
    for p in &mut img.pixels {
        let [r, g, b, a] = p.to_srgba_unmultiplied();
        let lum = (u32::from(r) * 299 + u32::from(g) * 587 + u32::from(b) * 114) / 1000;
        let ink = 255u32.saturating_sub(lum.min(255)) * u32::from(a) / 255;
        *p = egui::Color32::from_white_alpha(u8::try_from(ink).unwrap_or(u8::MAX));
    }
}

/// A font list entry: `name` in its own face, 244×22 pt. The face is read for the preview alone
/// and dropped (#848): browsing the list used to load every family shown for good, so each trip
/// through the Font box grew memory by tens of megabytes. A name the font has no glyphs for (a
/// symbol font's), or a font that can't be read, shows in the default face.
pub fn font_entry_image(name: &str, ppp: f32) -> egui::ColorImage {
    let db = wordcraft_fonts::FontDb::global();
    let face = db
        .preview_face(name)
        .filter(|f| name.chars().filter(|c| !c.is_whitespace()).all(|c| f.covers(c)))
        .unwrap_or_else(|| db.face(wordcraft_fonts::FALLBACK_FAMILY, "Regular"));
    // Rendered taller than the row and cut back to the drawn text: faces with tall line metrics
    // (Arabic, CJK) put their baseline well below a Latin face's, and a fixed 22 pt strip showed
    // only the top of their names.
    let img = wordcraft_render::render_text_line(&face, name, 13.0, 244.0, FONT_PREVIEW_RENDER_H, 2.0, ppp);
    let img = egui::ColorImage::from_rgba_unmultiplied([img.width as usize, img.height as usize], &img.to_straight());
    center_rows_on_ink(&img, (FONT_PREVIEW_H * ppp).round() as usize)
}

/// Height of a font-menu entry's picture, in points.
const FONT_PREVIEW_H: f32 = 22.0;
/// Height the entry is first rendered at, tall enough for any face's first line at 13 pt.
const FONT_PREVIEW_RENDER_H: f32 = 56.0;

/// `img` cut to `rows` pixel rows centred on what is drawn in it (the rows that differ from the
/// top-left background pixel). An image that is already that short, or blank, keeps its top rows.
fn center_rows_on_ink(img: &egui::ColorImage, rows: usize) -> egui::ColorImage {
    let [w, h] = img.size;
    let rows = rows.clamp(1, h.max(1));
    if w == 0 || h <= rows {
        return img.clone();
    }
    let background = img.pixels.first().copied().unwrap_or_default();
    let inked =
        |y: usize| img.pixels.get(y.saturating_mul(w)..y.saturating_add(1).saturating_mul(w)).is_some_and(|row| row.iter().any(|p| *p != background));
    let top = (0..h).find(|y| inked(*y)).unwrap_or(0);
    let bottom = (0..h).rev().find(|y| inked(*y)).unwrap_or(top);
    let middle = top.saturating_add(bottom).saturating_add(1) / 2;
    let start = middle.saturating_sub(rows / 2).min(h.saturating_sub(rows));
    let pixels = img.pixels.get(start.saturating_mul(w)..start.saturating_add(rows).saturating_mul(w)).unwrap_or_default().to_vec();
    egui::ColorImage::new([w, rows], pixels)
}

/// The Font dialog's sample: `text` with `props`, then `mark` (a "2" raised or
/// lowered) when `vert` is set, drawn as the document draws text on `paper`.
pub fn font_sample(
    text: &str,
    props: &CharProps,
    mark: Option<wordcraft_doc::props::VertAlign>,
    (w, h, ppp): (f32, f32, f32),
    paper: wordcraft_doc::Rgb,
    dark: bool,
) -> Option<egui::ColorImage> {
    let mut p = Paragraph::with_text(text, props.clone());
    if let Some(v) = mark {
        let tail = CharProps { vert_align: Some(v), ..props.clone() };
        p.text.push('2');
        p.runs.push(wordcraft_doc::Run { len: 1, props: tail });
    }
    p.props.space_before = Some(0.0);
    p.props.space_after = Some(0.0);
    p.props.line_spacing = Some(wordcraft_doc::props::LineSpacing::Multiple(1.0));
    snippet_blocks(
        &Document::new(),
        vec![Block::Para(p)],
        SnippetOptions { width: w, height: h, pixels_per_point: ppp, margin: 2.0, paper: Some(paper), dark },
    )
}

/// Lay out `para` (with `base`'s styles) in a `w`×`h` pt box and rasterise it.
pub fn snippet(base: &Document, para: Paragraph, w: f32, h: f32, ppp: f32, margin: f32) -> Option<egui::ColorImage> {
    snippet_blocks(base, vec![Block::Para(para)], SnippetOptions { width: w, height: h, pixels_per_point: ppp, margin, paper: None, dark: false })
}

/// [`snippet`] on the dark page of View › Switch Modes when `dark` (the Styles gallery, #663).
pub fn style_snippet(base: &Document, para: Paragraph, w: f32, h: f32, ppp: f32, margin: f32, dark: bool) -> Option<egui::ColorImage> {
    snippet_blocks(base, vec![Block::Para(para)], SnippetOptions { width: w, height: h, pixels_per_point: ppp, margin, paper: None, dark })
}

/// How a gallery draws a page preview: as rendered on a light interface or on Switch Modes' dark
/// page, and dimmed in the dark theme so a white page isn't the brightest thing on screen (#663).
pub fn preview_tint(t: &Tokens, dark_page: bool) -> egui::Color32 {
    if t.dark && !dark_page { egui::Color32::from_gray(0xC8) } else { egui::Color32::WHITE }
}

struct SnippetOptions {
    width: f32,
    height: f32,
    pixels_per_point: f32,
    margin: f32,
    paper: Option<wordcraft_doc::Rgb>,
    dark: bool,
}

fn snippet_blocks(base: &Document, blocks: Vec<Block>, options: SnippetOptions) -> Option<egui::ColorImage> {
    let SnippetOptions { width: w, height: h, pixels_per_point: ppp, margin, paper, dark } = options;
    let mut d = Document::new();
    d.styles = base.styles.clone();
    d.numbering = base.numbering.clone();
    d.body = blocks.into_iter().map(Arc::new).collect();
    d.last_section.page_w = w + 2.0 * margin;
    d.last_section.page_h = 2000.0;
    d.last_section.margin_left = margin;
    d.last_section.margin_right = margin;
    d.last_section.margin_top = margin;
    d.last_section.margin_bottom = 0.0;
    let l = wordcraft_layout::layout(&d, &mut wordcraft_layout::LayoutCache::new(), &Default::default());
    let page = l.pages.first()?;
    let mut opts = crate::canvas::screen_render_options();
    if let Some(p) = paper {
        opts.paper = p;
    }
    opts.dark = dark;
    let img = wordcraft_render::render_area(&d, page, wordcraft_geom::Rect::new(0.0, 0.0, w + 2.0 * margin, h + margin), ppp, &opts);
    let px = img.to_straight();
    Some(egui::ColorImage::from_rgba_unmultiplied([img.width as usize, img.height as usize], &px))
}

/// One character formatted by `chr` (at its size, or fitted to `r` without one), centred in `r`
/// and drawn with `tint`:
/// laid out like document text, so symbol fonts show what the page will (Define New Bullet, #2786).
pub fn glyph(app: &mut WordApp, ui: &mut Ui, r: Rect, ch: &str, chr: &CharProps, tint: egui::Color32) {
    let ppp = ui.ctx().pixels_per_point();
    let key = format!("glyph:{ch}:{chr:?}:{ppp}:{}x{}", r.width(), r.height());
    let tex = app.previews.get_or(ui.ctx(), &key, || {
        let chr = CharProps { size: Some(chr.size.unwrap_or(r.height() * 0.7)), ..chr.clone() };
        let mut p = Paragraph::with_text(ch, chr);
        p.props.align = Some(wordcraft_doc::props::Align::Center);
        p.props.space_before = Some(0.0);
        p.props.space_after = Some(0.0);
        snippet_blocks(
            &Document::new(),
            vec![Block::Para(p)],
            SnippetOptions { width: r.width(), height: r.height(), pixels_per_point: ppp, margin: 0.0, paper: None, dark: false },
        )
    });
    if let Some(hd) = tex {
        let sz = hd.size_vec2() / ppp;
        let ir = Rect::from_min_size(r.min, sz.min(r.size()));
        let uv = Rect::from_min_max(pos2(0.0, 0.0), pos2((ir.width() / sz.x).min(1.0), (ir.height() / sz.y).min(1.0)));
        ui.painter().with_clip_rect(r).image(hd.id(), ir, uv, tint);
    }
}

/// Manage Styles' preview of one style (`ty`: the `styles.manage` type), `size` points wide and
/// tall: a line of sample text, or a small table for a table style.
pub fn style_preview(app: &mut WordApp, ui: &mut Ui, id: &str, ty: &str, size: egui::Vec2) {
    let t = Tokens::get(ui.ctx());
    let (r, _) = ui.allocate_exact_size(size, Sense::hover());
    ui.painter().rect(r, 3.0, preview_tint(&t, false), Stroke::new(1.0, t.border), egui::StrokeKind::Inside);
    let rev = app.session.rev();
    let skey = app.previews.styles_key(&app.session.doc, rev);
    let ppp = ui.ctx().pixels_per_point();
    let (w, h) = (size.x - 12.0, size.y - 8.0);
    let key = format!("manage:{id}:{ty}:{skey}:{ppp}:{w}x{h}");
    let doc = &app.session.doc;
    let tex = app.previews.get_or(ui.ctx(), &key, || {
        let block = match ty {
            "table" => {
                let mut tb = Table::new(3, 4, w - 4.0);
                tb.props.style = Some(id.to_string());
                for (ri, row) in tb.rows.iter_mut().enumerate() {
                    for (ci, cell) in row.cells.iter_mut().enumerate() {
                        let txt = match (ri, ci) {
                            (0, c) => ["", "A", "B", "C"].get(c).copied().unwrap_or(""),
                            (_, 0) => "Row",
                            _ => "1",
                        };
                        cell.blocks = vec![para_block(Paragraph::with_text(txt, CharProps::default()))];
                    }
                }
                Block::Table(tb)
            }
            "character" => Block::Para(Paragraph::with_text("AaBbCcYyZz", CharProps { style: Some(id.to_string()), ..CharProps::default() })),
            _ => {
                let mut p = Paragraph::with_text("AaBbCcYyZz", CharProps::default()).styled(id);
                p.props.space_before = Some(0.0);
                p.props.indent_left = Some(0.0);
                p.props.indent_first = Some(0.0);
                p.props.numbering = None;
                Block::Para(p)
            }
        };
        snippet_blocks(doc, vec![block], SnippetOptions { width: w, height: h, pixels_per_point: ppp, margin: 4.0, paper: None, dark: false })
    });
    if let Some(hd) = tex {
        let sz = hd.size_vec2() / ppp;
        let ir = Rect::from_min_size(pos2(r.min.x + 2.0, r.min.y + 2.0), sz.min(r.size() - vec2(4.0, 4.0)));
        let uv = Rect::from_min_max(pos2(0.0, 0.0), pos2((ir.width() / sz.x).min(1.0), (ir.height() / sz.y).min(1.0)));
        ui.painter().with_clip_rect(r).image(hd.id(), ir, uv, preview_tint(&t, false));
    }
}

/// Tiles the Home tab's Styles gallery shows, as designed and in a compact group.
const STYLE_TILES: usize = 6;
const STYLE_TILES_COMPACT: usize = 3;

/// The Home tab's Styles gallery.
pub fn style_gallery(app: &mut WordApp, ui: &mut Ui, state: &Value) {
    let t = Tokens::get(ui.ctx());
    let current = state.get("style").and_then(Value::as_str).unwrap_or("Normal").to_string();
    let rev = app.session.rev();
    let styles = app.previews.style_gallery_entries(&app.session.doc, rev);
    let skey = app.previews.styles_key(&app.session.doc, rev);
    let ppp = ui.ctx().pixels_per_point();
    let start_id = app.window_id("gallery_start");
    let start = ui.data(|d| d.get_temp::<usize>(start_id)).unwrap_or(0).min(styles.len().saturating_sub(1));
    // A compact ribbon group (#662, #1285) trims the gallery to fewer tiles before it folds.
    let visible = if crate::ribbon_fit::compact(ui.ctx()) { STYLE_TILES_COMPACT } else { STYLE_TILES };
    crate::ribbon_fit::add_saving(ui.ctx(), (STYLE_TILES - STYLE_TILES_COMPACT) as f32 * 76.0);
    // A mirrored interface (#5566) starts the tiles at the right and puts the arrows at the left.
    let rtl = crate::rtl::flows(ui);
    let (area, _) = ui.allocate_exact_size(vec2(visible as f32 * 76.0 + 18.0, crate::widgets::CONTENT_H), Sense::hover());
    ui.painter().rect(area.shrink(1.0), 4.0, t.input, Stroke::new(1.0, t.border), egui::StrokeKind::Inside);
    for (k, (id, name)) in styles.iter().skip(start).take(visible).enumerate() {
        let x = crate::rtl::lead_left(rtl, area, 3.0 + k as f32 * 76.0, 74.0);
        let r = Rect::from_min_size(pos2(x, area.min.y + 3.0), vec2(74.0, area.height() - 6.0));
        let resp = ui.interact(r, ui.scope_id().with(("style_tile", id)), Sense::click());
        let active = *id == current;
        resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, active, name));
        if active {
            ui.painter().rect(r, 3.0, t.checked, Stroke::new(1.0, t.accent), egui::StrokeKind::Inside);
        } else if resp.hovered() {
            ui.painter().rect_filled(r, 3.0, t.hover);
        }
        let lang = crate::i18n::current().code();
        let dark_page = app.session.view.dark_mode;
        let key = format!("style:{id}:{skey}:{ppp}:{lang}:{dark_page}");
        let doc = &app.session.doc;
        let tex = app.previews.get_or(ui.ctx(), &key, || {
            // Sample letters in the interface's script (`АаБбВвГг` in Russian).
            let mut p = Paragraph::with_text(tl!("AaBbCcDd"), CharProps::default()).styled(id);
            p.props.space_before = Some(0.0);
            p.props.align = Some(wordcraft_doc::Align::Left);
            // Keep hanging indents (bullets) but start the first line at the tile's left edge.
            let first = doc.styles.resolve_para(&p.props).indent_first;
            p.props.indent_left = Some(if first.is_finite() { (-first).max(0.0) } else { 0.0 });
            p.props.borders = None;
            p.props.shading = None;
            style_snippet(doc, p, 220.0, 30.0, ppp, 1.0, dark_page)
        });
        if let Some(h) = tex {
            let sz = h.size_vec2() / ppp;
            let ir = Rect::from_min_size(pos2(r.min.x + 3.0, r.min.y + 4.0), sz.min(vec2(68.0, 32.0)));
            let uv = Rect::from_min_max(pos2(0.0, 0.0), pos2((ir.width() / sz.x).min(1.0), (ir.height() / sz.y).min(1.0)));
            ui.painter().with_clip_rect(r).image(h.id(), ir, uv, preview_tint(&t, dark_page));
        }
        let mut job = egui::text::LayoutJob::single_section(name.clone(), egui::TextFormat::simple(regular(10.5), t.text));
        job.wrap = egui::text::TextWrapping::truncate_at_width(r.width() - 6.0);
        let galley = ui.painter().layout_job(job);
        let label_pos = pos2(r.center().x - galley.size().x / 2.0, r.max.y - 9.0 - galley.size().y / 2.0);
        ui.painter().with_clip_rect(r).galley(label_pos, galley, t.text);
        // Right-click a tile: the same style actions as the Styles pane.
        resp.context_menu(|ui| {
            if ui.button(tl!("Update to Match Selection")).clicked() {
                let _ = app.run("styles.updateToMatch", json!({"style": id}));
                ui.close();
            }
            if ui.button(tl!("Modify…")).clicked() {
                app.dialog = crate::dialogs::Dialog::modify_style(app, id);
                ui.close();
            }
        });
        if resp.on_hover_text(name).clicked() {
            let _ = app.run("para.style", json!({"style": id}));
        }
    }
    // Scroll arrows and "more".
    let ax = crate::rtl::lead_left(!rtl, area, 2.0, 14.0);
    let ar = Rect::from_min_max(pos2(ax, area.min.y + 2.0), pos2(ax + 14.0, area.max.y - 2.0));
    let thirds = ar.height() / 3.0;
    for (i, (icon, delta)) in [("chevronUp", -1i32), ("chevronDown", 1), ("more", 0)].iter().enumerate() {
        let br = Rect::from_min_size(pos2(ar.min.x, ar.min.y + thirds * i as f32), vec2(ar.width(), thirds));
        let resp = ui.interact(br, ui.scope_id().with(("gal_arrow", i)), Sense::click());
        if *delta == 0 {
            // "More" opens the Styles pane: named for it, for screen readers.
            resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, tl!("Styles Pane")));
        }
        if resp.hovered() {
            ui.painter().rect_filled(br, 2.0, t.hover);
        }
        crate::icons::paint(ui.painter(), br.shrink(2.0), icon, t.icon, t.accent);
        if resp.clicked() {
            if *delta == 0 {
                let _ = app.run("view.stylesPane", json!({"value": true}));
            } else {
                let n = if *delta < 0 { start.saturating_sub(visible) } else { (start + visible).min(styles.len().saturating_sub(1)) };
                ui.data_mut(|d| d.insert_temp(start_id, n));
            }
        }
    }
}

/// Style sets shown in the Design tab's gallery, in order.
const STYLE_SETS: [&str; 7] = ["default", "basic", "lines", "shaded", "casual", "centered", "minimalist"];
/// Width of one gallery thumbnail, points.
pub const STYLE_SET_W: f32 = 56.0;
/// Width the whole gallery takes with the ribbon's 1 pt item spacing.
pub const STYLE_SET_GALLERY_W: f32 = STYLE_SETS.len() as f32 * (STYLE_SET_W + 1.0) - 1.0;

/// Design tab: style set tiles.
pub fn style_set_gallery(app: &mut WordApp, ui: &mut Ui) {
    let t = Tokens::get(ui.ctx());
    let ppp = ui.ctx().pixels_per_point();
    for name in STYLE_SETS {
        let (r, resp) = ui.allocate_exact_size(vec2(STYLE_SET_W, crate::widgets::CONTENT_H), Sense::click());
        if resp.hovered() {
            ui.painter().rect_filled(r, 3.0, t.hover);
        }
        let key = format!("set:{name}:{ppp}:{}", crate::i18n::current().code());
        let tex = app.previews.get_or(ui.ctx(), &key, || {
            let mut s = wordcraft_engine::Session::new(Document::new());
            let _ = s.run("design.styleSet", &json!({"name": name}));
            let blocks = vec![
                Block::Para(Paragraph::with_text(crate::i18n::tc("preview", "Title"), CharProps::default()).styled("Title")),
                Block::Para(Paragraph::with_text(tl!("Heading 1"), CharProps::default()).styled("Heading1")),
                Block::Para(Paragraph::with_text(tl!("Body text in a short paragraph to show spacing."), CharProps::default())),
            ];
            snippet_blocks(
                &s.doc,
                blocks,
                SnippetOptions { width: 120.0, height: 110.0, pixels_per_point: ppp * 0.42, margin: 6.0, paper: None, dark: false },
            )
        });
        if let Some(h) = tex {
            let sz = h.size_vec2() / ppp;
            let ir = Rect::from_min_size(pos2(r.min.x + 3.0, r.min.y + 3.0), sz.min(vec2(50.0, 60.0)));
            ui.painter().rect_stroke(ir, 0.0, Stroke::new(1.0, t.border), egui::StrokeKind::Outside);
            let uv = Rect::from_min_max(pos2(0.0, 0.0), pos2((ir.width() / sz.x).min(1.0), (ir.height() / sz.y).min(1.0)));
            ui.painter().image(h.id(), ir, uv, preview_tint(&t, false));
        }
        if resp.on_hover_text(format!("Style set: {name}")).clicked() {
            let _ = app.run("design.styleSet", json!({"name": name}));
        }
    }
}

/// Table Design: a tile previewing a table style.
pub fn table_style_tile(ui: &mut Ui, app: &mut WordApp, style: &str) -> Response {
    let t = Tokens::get(ui.ctx());
    let ppp = ui.ctx().pixels_per_point();
    let (r, resp) = ui.allocate_exact_size(vec2(58.0, 46.0), Sense::click());
    if resp.hovered() {
        ui.painter().rect_filled(r, 3.0, t.hover);
    }
    // Keyed by the style sheet too, so a modified table style redraws.
    let skey = app.previews.styles_key(&app.session.doc, app.session.rev());
    let key = format!("tstyle:{style}:{skey}:{ppp}");
    let doc = &app.session.doc;
    let tex = app.previews.get_or(ui.ctx(), &key, || {
        let mut tb = Table::new(5, 4, 100.0);
        tb.props.style = Some(style.to_string());
        for row in &mut tb.rows {
            for c in &mut row.cells {
                c.blocks = vec![para_block(Paragraph::with_text(" ", CharProps { size: Some(5.0), ..Default::default() }))];
            }
        }
        snippet_blocks(
            doc,
            vec![Block::Table(tb), Block::Para(Paragraph::new())],
            SnippetOptions { width: 104.0, height: 70.0, pixels_per_point: ppp * 0.48, margin: 4.0, paper: None, dark: false },
        )
    });
    if let Some(h) = tex {
        let sz = h.size_vec2() / ppp;
        let ir = Rect::from_center_size(r.center(), sz.min(vec2(54.0, 42.0)));
        let uv = Rect::from_min_max(pos2(0.0, 0.0), pos2((ir.width() / sz.x).min(1.0), (ir.height() / sz.y).min(1.0)));
        ui.painter().image(h.id(), ir, uv, preview_tint(&t, false));
    }
    resp
}

#[cfg(test)]
mod tests;
#[test]
fn font_preview_rows_are_centred_on_the_drawn_text() {
    let ink = egui::Color32::BLACK;
    let paper = egui::Color32::WHITE;
    // Ink low in a tall picture, as a face with a deep baseline draws it.
    let mut img = egui::ColorImage::filled([4, 40], paper);
    for y in 28..34 {
        img.pixels[y * 4 + 1] = ink;
    }
    let cut = center_rows_on_ink(&img, 10);
    assert_eq!(cut.size, [4, 10]);
    let rows: Vec<usize> = (0..10).filter(|y| cut.pixels[y * 4 + 1] == ink).collect();
    assert_eq!(rows, [2, 3, 4, 5, 6, 7], "all six inked rows, with equal space above and below");
    // Blank, short, empty and oversized requests never panic.
    assert_eq!(center_rows_on_ink(&egui::ColorImage::filled([4, 40], paper), 10).size, [4, 10]);
    assert_eq!(center_rows_on_ink(&img, 400).size, [4, 40]);
    assert_eq!(center_rows_on_ink(&img, 0).size, [4, 1]);
    assert_eq!(center_rows_on_ink(&egui::ColorImage::filled([0, 0], paper), 10).size, [0, 0]);
}

/// Every loaded face's name fits its font-menu row: faces with tall line metrics (the
/// craft-fonts Arabic and Japanese faces) were cut off at the bottom.
#[test]
fn font_preview_shows_the_whole_name_in_every_loaded_face() {
    let ppp = 2.0;
    let rows = (FONT_PREVIEW_H * ppp).round() as usize;
    for family in wordcraft_fonts::FontDb::with_font_dirs(Vec::new()).families() {
        let face = wordcraft_fonts::FontDb::global().face(&family, "Regular");
        let tall = wordcraft_render::render_text_line(&face, &family, 13.0, 244.0, FONT_PREVIEW_RENDER_H, 2.0, ppp);
        let tall = egui::ColorImage::from_rgba_unmultiplied([tall.width as usize, tall.height as usize], &tall.to_straight());
        let img = center_rows_on_ink(&tall, rows);
        let [w, h] = img.size;
        assert_eq!(h, rows, "{family}");
        let background = img.pixels[0];
        let inked = |y: usize| img.pixels[y * w..(y + 1) * w].iter().any(|p| *p != background);
        assert!((0..h).any(inked), "{family}: the name is drawn");
        assert!(!inked(0) && !inked(h - 1), "{family}: the name touches the edge of its row");
        // Nothing of the name is left outside the cut.
        let all = (0..tall.size[1]).filter(|y| tall.pixels[y * w..(y + 1) * w].iter().any(|p| *p != tall.pixels[0])).count();
        assert_eq!((0..h).filter(|y| inked(*y)).count(), all, "{family}: part of the name is cut off");
    }
}
