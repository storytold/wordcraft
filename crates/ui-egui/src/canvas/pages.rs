use std::fmt::Write as _;

use super::{DocLayout, Hash, Hasher, Page, Placed, Pos, Rect, WordApp, json};

/// Streams `Debug` formatting directly into a [`Hasher`] without intermediate `String` allocations.
struct HashFmt<'a>(&'a mut std::collections::hash_map::DefaultHasher);

impl std::fmt::Write for HashFmt<'_> {
    fn write_str(&mut self, s: &str) -> std::fmt::Result {
        self.0.write(s.as_bytes());
        Ok(())
    }
}

/// Fingerprint of everything outside the layout that changes how pages render: the view's
/// marks and markup, dark mode, the page colour and watermark, header/body dimming, the media,
/// and (while a drag lasts) the object left out of the page.
/// Taken once per pass.
// lean: a hash of the view inputs stands in for the page-raster revision; the upgrade is an engine render-inputs
// revision that the pages' pictures key on directly.
pub(super) fn view_key(app: &WordApp, dim_body: bool, hidden: Option<&Pos>) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    let v = &app.session.view;
    (v.marks, app.session.prefs.marks, v.show_markup, v.dark_mode, wordcraft_render::DARK_PAPER, v.hide_ink, v.draw.replay).hash(&mut h);
    (v.read_mode, v.read_page_color, app.session.prefs.paper_color).hash(&mut h);
    app.session.prefs.markup.hash(&mut h);
    dim_body.hash(&mut h);
    app.session.doc.settings.page_color.map(|c| (c.0, c.1, c.2)).hash(&mut h);
    let _ = write!(HashFmt(&mut h), "{:?}|{:?}", app.session.doc.settings.page_picture, app.session.doc.settings.watermark);
    app.session.doc.media.len().hash(&mut h);
    // A page drawn without a dragged object must not pass for the page with it: the drag starts
    // and ends change the key once each, so the page is rendered again then and only then.
    hidden.hash(&mut h);
    h.finish()
}

/// Fingerprint of a page's laid-out content. A layout never changes once made, so this is
/// taken once per page and layout ([`PageKeys`]), not every frame.
pub(super) fn page_content_key(page: &Page) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    (page.w.to_bits(), page.h.to_bits()).hash(&mut h);
    for list in [&page.items, &page.header, &page.footer] {
        list.len().hash(&mut h);
        for it in list.iter() {
            std::mem::discriminant(it).hash(&mut h);
            match it {
                Placed::Lines { para, l0, l1, x, y, turn, .. } => {
                    (std::sync::Arc::as_ptr(para) as usize, l0, l1, x.to_bits(), y.to_bits(), turn).hash(&mut h);
                }
                Placed::Fill { rect, color } => {
                    (rect.x.to_bits(), rect.y.to_bits(), rect.w.to_bits(), rect.h.to_bits(), color.0, color.1, color.2).hash(&mut h);
                }
                Placed::Rule { x0, y0, x1, y1, border } => {
                    (x0.to_bits(), y0.to_bits(), x1.to_bits(), y1.to_bits()).hash(&mut h);
                    let _ = write!(HashFmt(&mut h), "{border:?}");
                }
                Placed::Image { rect, media, crop, spin, fx, .. } => {
                    (rect.x.to_bits(), rect.y.to_bits(), rect.w.to_bits(), rect.h.to_bits()).hash(&mut h);
                    media.hash(&mut h);
                    for c in crop {
                        c.to_bits().hash(&mut h);
                    }
                    let _ = write!(HashFmt(&mut h), "{spin:?}|{fx:?}");
                }
                Placed::Shape { rect, kind, fill, stroke, stroke_width, effects, freeform, spin, extra, .. } => {
                    (rect.x.to_bits(), rect.y.to_bits(), rect.w.to_bits(), rect.h.to_bits(), stroke_width.to_bits()).hash(&mut h);
                    freeform.as_ref().map(|f| std::sync::Arc::as_ptr(f) as usize).hash(&mut h);
                    let _ = write!(HashFmt(&mut h), "{kind:?}|{fill:?}|{stroke:?}|{effects:?}|{spin:?}|{extra:?}");
                }
                Placed::Graphic { rect, graphic, spin, .. } => {
                    (std::sync::Arc::as_ptr(graphic) as usize, rect.x.to_bits(), rect.y.to_bits(), rect.w.to_bits(), rect.h.to_bits()).hash(&mut h);
                    let _ = write!(HashFmt(&mut h), "{spin:?}");
                }
                Placed::Clip { rect, spin, items } => {
                    (rect.x.to_bits(), rect.y.to_bits(), rect.w.to_bits(), rect.h.to_bits()).hash(&mut h);
                    let _ = write!(HashFmt(&mut h), "{spin:?}|{items:?}");
                }
                Placed::Cell { .. } | Placed::Object { .. } => {}
            }
        }
    }
    h.finish()
}

/// The content fingerprints of one layout's pages, taken when a page is first needed (#811).
/// Hashing every item of every page each frame cost tens of milliseconds a frame in a long
/// table (thousands of cell borders per page), idle or scrolling.
#[derive(Default)]
pub(crate) struct PageKeys {
    /// The layout these are for; held so its address can't be reused by another one.
    pub(super) layout: Option<std::sync::Arc<DocLayout>>,
    keys: Vec<Option<u64>>,
    /// Pages fingerprinted since the layout last changed.
    pub(crate) hashed: usize,
}

impl PageKeys {
    pub(super) fn content(&mut self, layout: &std::sync::Arc<DocLayout>, i: usize) -> u64 {
        if !self.layout.as_ref().is_some_and(|l| std::sync::Arc::ptr_eq(l, layout)) {
            self.layout = Some(layout.clone());
            self.keys = vec![None; layout.pages.len()];
            self.hashed = 0;
        }
        if let Some(Some(k)) = self.keys.get(i) {
            return *k;
        }
        let k = layout.pages.get(i).map_or(0, page_content_key);
        if let Some(slot) = self.keys.get_mut(i) {
            *slot = Some(k);
            self.hashed += 1;
        }
        k
    }
}

/// What page `i` shows, whatever its size: its content and the view (`view_key`). The page's picture is versioned
/// by it.
pub(super) fn page_shows(keys: &mut PageKeys, layout: &std::sync::Arc<DocLayout>, i: usize, view: u64) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    (view, keys.content(layout, i)).hash(&mut h);
    h.finish()
}

pub(crate) fn page_screen_scale(rect: Rect, page: &Page, fallback: f32) -> f32 {
    if page.w > 0.0 { rect.width() / page.w } else { fallback }
}

/// The layout the page shows: the document's own, or with the table Insert › Table's grid is
/// hovering over (#3931). The preview is laid out on a copy, so the document and its undo history
/// change only when a square is clicked.
pub(super) fn shown_layout(app: &mut WordApp) -> std::sync::Arc<DocLayout> {
    let table = app.canvas.table_preview.take().map(|(rows, cols)| ("insert.table".to_string(), json!({"rows": rows, "cols": cols})));
    let command = app.canvas.command_preview.take();
    app.canvas.command_previewed = command.clone().filter(|_| table.is_none());
    let Some((id, params)) = table.or(command) else {
        app.canvas.table_preview_layout = None;
        return ime_shown_layout(app);
    };
    // A command preview takes over the page; the composition goes back to being painted as an
    // overlay so the two previews never fight over the same layout.
    app.canvas.ime_preview = None;
    // The caret can move, or the view change, with the grid still hovered: the table then goes
    // somewhere else, or the page is laid out to another width.
    let key = ((id.clone(), params.clone(), app.session.document_id(), app.session.rev(), app.session.sel.clone()), app.session.layout());
    if let Some((k, _, _, l)) = &app.canvas.table_preview_layout
        && k.0 == key.0
        && std::sync::Arc::ptr_eq(&k.1, &key.1)
    {
        return l.clone();
    }
    match app.session.preview_layout(&id, &params) {
        Some((doc, sel, l)) => {
            app.canvas.table_preview_layout = Some((key, doc, sel, l.clone()));
            l
        }
        None => {
            app.canvas.table_preview_layout = None;
            app.session.layout()
        }
    }
}

/// The layout shown while an input method composes in the body: the document with the pre-edit
/// inserted at the caret so the text on its right reflows right. Built on a copy and cached by
/// everything that can change it, so an idle composition frame does not lay the document out
/// again. Falls back to the document's own layout outside a body composition.
fn ime_shown_layout(app: &mut WordApp) -> std::sync::Arc<DocLayout> {
    let preedit = app.canvas.ime_preedit.clone();
    // A pointer press clears the pre-edit before the platform winds the composition down, so the
    // empty check already keeps a dismissed composition from being laid out at the new caret.
    if preedit.is_empty() || app.session.math.is_some() {
        app.canvas.ime_preview = None;
        return app.session.layout();
    }
    let cursor = super::cursor::preedit_cursor_chars(&preedit, app.canvas.ime_preedit_range.as_ref());
    let document = app.session.document_id();
    let rev = app.session.rev();
    let real_sel = app.session.sel.clone();
    let base = app.session.layout();
    if let Some(p) = &app.canvas.ime_preview
        && p.preedit == preedit
        && p.cursor_chars == cursor
        && p.document == document
        && p.rev == rev
        && p.real_sel == real_sel
        && std::sync::Arc::ptr_eq(&p.base, &base)
    {
        return p.layout.clone();
    }
    match app.session.ime_preview_layout(&preedit, cursor) {
        Some((doc, sel, layout)) => {
            app.canvas.ime_preview =
                Some(super::ImePreview { preedit, cursor_chars: cursor, document, rev, real_sel, base, doc, sel, layout: layout.clone() });
            layout
        }
        None => {
            app.canvas.ime_preview = None;
            base
        }
    }
}

/// The document the page's layout belongs to: the previewed copy while the page shows Insert ›
/// Table's preview, whose paragraph paths are the layout's (#3931). This is also the document
/// a11y and non-caret selection drawing use; an input method's composition is *not* a document
/// change, so it must not leak into those paths.
pub(crate) fn page_doc(app: &WordApp) -> &wordcraft_doc::Document {
    app.canvas.table_preview_layout.as_ref().map_or(&app.session.doc, |(_, doc, _, _)| doc)
}

/// The document the page pixels are drawn from. While an input method composes in the body this
/// is the copy with the pre-edit inserted, so the text on its right reflows right; `page_doc`
/// stays the real document for everything that is not a page raster or its caret.
pub(crate) fn shown_doc(app: &WordApp) -> &wordcraft_doc::Document {
    if let Some(p) = &app.canvas.ime_preview {
        return &p.doc;
    }
    page_doc(app)
}

/// The previewed copy's selection while the page shows Insert › Table's preview: the caret and
/// selection are drawn from it, as the document's own name other places in the preview's layout.
/// An input method's composition is not a selection change: a11y and find keep the real one.
pub(crate) fn preview_sel(app: &WordApp) -> Option<&wordcraft_engine::Selection> {
    app.canvas.table_preview_layout.as_ref().map(|(_, _, sel, _)| sel)
}

/// The selection whose caret is drawn on the page: the input method's cursor inside its
/// composition when there is one, otherwise the table preview's or the document's own.
pub(crate) fn shown_sel(app: &WordApp) -> Option<&wordcraft_engine::Selection> {
    if let Some(p) = &app.canvas.ime_preview {
        return Some(&p.sel);
    }
    preview_sel(app)
}

/// Whether the pages are drawn dark: View › Switch Modes, or in Read Mode the Page color's
/// Inverse (Switch Modes is ignored there). Drawing over the pages (ink, drag previews) follows it.
pub(crate) fn dark_page(app: &WordApp) -> bool {
    use wordcraft_engine::cmd::view::ReadPageColor;
    let v = &app.session.view;
    if v.read_mode { v.read_page_color == ReadPageColor::Inverse } else { v.dark_mode }
}

/// Render options for this view's page rasters: marks, markup, dark page, header/body dimming.
pub(super) fn page_render_options(app: &WordApp, dim_body: bool) -> wordcraft_render::RenderOptions {
    let mut opts = screen_render_options();
    opts.display.marks = app.session.view.marks;
    opts.display.always = app.session.prefs.marks;
    opts.display.placeholders = true;
    opts.display.markup = app.session.view.show_markup;
    // Ink Replay draws the ink itself, stroke by stroke, over pages without it.
    opts.display.hide_ink = app.session.view.hide_ink || app.session.view.draw.replay;
    opts.display.revisions = app.session.prefs.markup.clone();
    opts.dark = dark_page(app);
    opts.dark_paper = wordcraft_render::DARK_PAPER;
    // A screen tint (View › Paper color) paints the page, unless the page is drawn dark.
    if !opts.dark {
        opts.paper = app.session.prefs.paper_color.color();
    }
    // In Read Mode the Page color sets the paper: Sepia and Inverse as before, None the
    // selected screen tint (white without one).
    if app.session.view.read_mode {
        use wordcraft_engine::cmd::view::ReadPageColor;
        opts.read_paper = Some(match app.session.view.read_page_color {
            ReadPageColor::None => app.session.prefs.paper_color.color(),
            ReadPageColor::Sepia => wordcraft_render::SEPIA_PAPER,
            ReadPageColor::Inverse => wordcraft_doc::props::Rgb::WHITE,
        });
    }
    opts.display.dim_header = !dim_body;
    opts.display.dim_body = dim_body;
    opts
}

/// Render options for page rasters shown on screen, so a page looks as text does in the
/// platform's other apps (exports never change): on macOS, text is darkened the way the system
/// draws it; on Linux and the BSDs it is hinted lightly, as FreeType's `hintslight` draws it
/// there (not darkened: hinted text already has FreeType's weight, and darkening made it
/// look semi-bold).
pub(crate) fn screen_render_options() -> wordcraft_render::RenderOptions {
    wordcraft_render::RenderOptions {
        text_darkening: cfg!(target_os = "macos"),
        hinting: cfg!(all(unix, not(target_os = "macos"))),
        ..Default::default()
    }
}
