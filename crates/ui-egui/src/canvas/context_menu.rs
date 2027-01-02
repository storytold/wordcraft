use std::cell::RefCell;
use std::sync::Arc;

use craft::behavior::overlay::{Align, Side};
use craft::behavior::{Metrics, Sense};
use craft::keymap::CommandRef;
use craft::theme::TypeRole;
use craft::ui::contract::overlay::{Anchor, Dismiss, Outside, Place};
use craft::ui::contract::{
    Bind, BindMut, BodyCx, Common, Component, Container, ContainerProps, Cx, Gap, InBar, Mount, NoValue, Outcome, Overlay, Pad, Props as _, Role,
    Show as _, ShowContainer as _, Sizing, TooltipSpec, Trigger,
};
use craft::ui::display::{Divider, Icon, Text};
use craft::ui::layout::RowAlign;
use craft::ui::layout_components::Row;
use craft::ui::menu::{Menu, MenuIcon, MenuIconRow, MenuItem, MenuItemOutput};
use craft::ui::runtime::commands::ClipboardHandle;
use craft::ui::runtime::env::Label;
use craft::ui::runtime::focus::FocusPolicy;
use craft::ui::style::{ComponentStyle, StyleCx, SurfaceKind};
use egui::{Pos2, Rect, Response, Ui, pos2, vec2};
use serde_json::{Value, json};

use super::Pos;
use crate::WordApp;

/// Comfort spacing (in screen points) between the context menu and its companion mini toolbar,
/// matching Microsoft Word 365.
pub(crate) const COMPANION_GAP: f32 = 10.0;

/// Estimated height of the companion mini toolbar (screen points) used for viewport-edge fallback
/// checks before the toolbar has measured itself.
const ESTIMATED_TOOLBAR_H: f32 = 72.0;

/// Typical vertical room (screen points) below the pointer that lets the context menu open downward
/// on the very first frame before `OpenEntry.side` is recorded.
const ESTIMATED_MENU_H: f32 = 280.0;

/// Where the canvas context menu opens. The framework's `ContextRequest` cannot be stored by the
/// app, so the pass's one ask is this.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum ContextAsk {
    /// At a point on screen: a right click, or the equation strip's lower left corner.
    AtPointer(Pos2),
    /// Below the caret: the Menu key, Shift+F10 or `ui.contextMenu`.
    AtCaret,
}

/// Which input most recently drove the Paste Options live preview.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum PreviewSource {
    #[default]
    Pointer,
    Focus,
}

/// Tracks whether pointer movement or keyboard-focus movement happened most recently in the Paste
/// Options row so neither input has a fixed precedence over the other.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct PreviewTracker {
    source: PreviewSource,
    last_pointer: Option<Pos2>,
    last_hovered: Option<PasteChoice>,
    last_focused: Option<PasteChoice>,
    /// A key was pressed in this menu. The focus an opening menu gives its first row is not a choice.
    keyed: bool,
}

impl PreviewTracker {
    fn pick(&mut self, pointer: Option<Pos2>, hovered: Option<PasteChoice>, focused: Option<PasteChoice>, key: bool) -> Option<PasteChoice> {
        self.keyed |= key;
        let focused = focused.filter(|_| self.keyed);
        let pointer_moved = pointer != self.last_pointer || hovered != self.last_hovered;
        let focus_moved = focused != self.last_focused;
        if focus_moved && !pointer_moved {
            self.source = PreviewSource::Focus;
        } else if pointer_moved {
            self.source = PreviewSource::Pointer;
        }
        self.last_pointer = pointer;
        self.last_hovered = hovered;
        self.last_focused = focused;
        match self.source {
            PreviewSource::Pointer => hovered,
            PreviewSource::Focus => focused,
        }
    }
}

/// Clipboard snapshot captured when the right-click context menu opens so the menu can show
/// dynamic Word 365 Paste Options icons and live hover previews without hitting the OS clipboard
/// on every repaint frame.
#[derive(Clone, Debug)]
pub(crate) struct ContextPasteState {
    pub(crate) snapshot: crate::system_clipboard::ClipboardMenuSnapshot,
    /// Whether the captured clipboard payload contains a table (for table-specific Paste Options).
    pub(crate) has_table: bool,
    /// The clipboard's own picture as a base64 PNG, read when first needed (inner `None`: there is
    /// none to read).
    clipboard_b64: Option<Option<String>>,
    /// Cached base64 PNG for the "Picture" paste option (the clipboard's picture, or the copied rich
    /// fragment rasterized) from the first hover or click (inner `None`: it couldn't be made).
    pub(crate) picture_b64: Option<Option<String>>,
    /// Which capture this is ([`super::CanvasState::context_paste_serial`]).
    serial: u64,
    /// The option previewed last, for [`paste_preview`].
    previewed: Option<PasteChoice>,
    /// Most-recent-input state for hover vs. keyboard focus live preview.
    preview: PreviewTracker,
}

impl ContextPasteState {
    fn capture(app: &WordApp) -> Self {
        let snapshot = crate::system_clipboard::snapshot_for_menu(app);
        let mut state = Self {
            snapshot,
            has_table: false,
            clipboard_b64: None,
            picture_b64: None,
            serial: app.canvas.context_paste_serial,
            previewed: None,
            preview: PreviewTracker::default(),
        };
        // Table detection parses the rich payload, so run it only when the menu can offer Paste as Nested Table.
        let in_table_cell = app.session.sel.focus.path.cell().is_some() && app.session.math.is_none();
        if in_table_cell && state.has_rich() {
            state.has_table = wordcraft_engine::cmd::paste::clipboard_has_table(&app.session, &state.paste_preview_params("edit.pasteNestedTable"));
        }
        state
    }

    /// Whether the clipboard carries rich formatted content (WordCraft's own fragment, HTML or RTF).
    pub(crate) fn has_rich(&self) -> bool {
        self.snapshot.owned || self.snapshot.html.is_some() || self.snapshot.rtf.is_some()
    }

    /// Whether the clipboard carries any plain text.
    pub(crate) fn has_text(&self) -> bool {
        self.snapshot.text.as_deref().is_some_and(|t| !t.is_empty())
    }

    /// Whether the clipboard holds a native bitmap/image file.
    pub(crate) fn has_picture(&self) -> bool {
        self.snapshot.has_bitmap || !self.snapshot.picture_files.is_empty()
    }

    /// Whether the clipboard has anything pasteable.
    pub(crate) fn has_content(&self) -> bool {
        self.has_rich() || self.has_text() || self.has_picture()
    }

    /// Pre-filled params for live-previewing paste commands inside `Session::preview_layout`
    /// without touching the system clipboard.
    fn paste_preview_params(&self, id: &str) -> Value {
        let mut obj = serde_json::Map::new();
        obj.insert("privateClipboard".into(), Value::Bool(self.snapshot.owned));
        if let Some(text) = &self.snapshot.text {
            obj.insert("text".into(), Value::String(text.clone()));
        }
        if id != "edit.pasteText" {
            if let Some(html) = &self.snapshot.html {
                obj.insert("html".into(), Value::String(html.clone()));
            }
            if let Some(rtf) = &self.snapshot.rtf {
                obj.insert("rtf".into(), Value::String(rtf.clone()));
            }
        }
        Value::Object(obj)
    }

    /// Explicit plain-text params for `edit.pasteText` so it cannot fall back to `session.clipboard`.
    fn paste_text_preview_params(&self) -> Option<Value> {
        self.snapshot.text.as_deref().filter(|t| !t.is_empty()).map(|t| json!({"text": t}))
    }

    /// Commit params for `edit.pasteText` using strictly the captured plain text.
    fn paste_text_commit_params(&self) -> Option<Value> {
        self.snapshot.text.as_deref().filter(|t| !t.is_empty()).map(|t| json!({"text": t, crate::system_clipboard::CAPTURED_CLIPBOARD: true}))
    }

    /// Params for committing a paste command using strictly the captured clipboard payload.
    fn paste_commit_params(&mut self, id: &str, clip: Option<&ClipboardHandle>) -> Value {
        let mut val = self.paste_preview_params(id);
        if let Some(obj) = val.as_object_mut() {
            obj.insert(crate::system_clipboard::CAPTURED_CLIPBOARD.into(), Value::Bool(true));
            if id == "edit.paste" {
                self.insert_captured_pictures(obj, clip);
            }
        }
        val
    }

    /// The clipboard's own picture as a base64 PNG, read and encoded once.
    fn clipboard_picture(&mut self, clip: Option<&ClipboardHandle>) -> Option<&String> {
        let Self { snapshot, clipboard_b64, .. } = self;
        clipboard_b64.get_or_insert_with(|| Some(wordcraft_engine::cmd::insert::base64_encode(&snapshot.read_picture(clip?)?))).as_ref()
    }

    /// Adds the captured picture files, and the bitmap when the paste would use it: a copied web
    /// picture whose HTML only names it.
    fn insert_captured_pictures(&mut self, obj: &mut serde_json::Map<String, Value>, clip: Option<&ClipboardHandle>) {
        if !self.snapshot.picture_files.is_empty() {
            let files = self.snapshot.picture_files.iter().map(|p| Value::String(p.to_string_lossy().into_owned()));
            obj.insert(crate::system_clipboard::CAPTURED_FILES.into(), Value::Array(files.collect()));
        }
        let names_picture = !self.snapshot.owned
            && self.snapshot.html.as_deref().is_some_and(|html| crate::system_clipboard::single_image_offer(html, self.snapshot.text.as_deref()));
        if names_picture && let Some(data) = self.clipboard_picture(clip) {
            obj.insert(crate::system_clipboard::CAPTURED_BITMAP.into(), Value::String(data.clone()));
        }
    }

    /// Params for the ordinary Paste choice `Picture`: the whole captured file list goes through the
    /// multi-file paste. `None` when the clipboard held no picture files.
    fn picture_files_commit_params(&self) -> Option<Value> {
        if self.snapshot.picture_files.is_empty() {
            return None;
        }
        let mut obj = serde_json::Map::new();
        obj.insert("privateClipboard".into(), Value::Bool(false));
        obj.insert(crate::system_clipboard::CAPTURED_CLIPBOARD.into(), Value::Bool(true));
        let files = self.snapshot.picture_files.iter().map(|p| Value::String(p.to_string_lossy().into_owned()));
        obj.insert(crate::system_clipboard::CAPTURED_FILES.into(), Value::Array(files.collect()));
        Some(Value::Object(obj))
    }

    /// Params for opening Paste Special from the captured clipboard payload, including a captured picture.
    fn paste_special_params(&mut self, clip: Option<&ClipboardHandle>) -> Value {
        let mut val = self.paste_commit_params("edit.pasteSpecial", clip);
        if let Some(obj) = val.as_object_mut()
            && let Some(data) = self.clipboard_picture(clip).filter(|d| d.len() <= wordcraft_engine::cmd::paste::MAX_PICTURE_BYTES)
        {
            obj.insert("picture".into(), Value::String(data.clone()));
        }
        val
    }

    fn choice_enabled(&self, ctx: &egui::Context, can_paste: bool, in_math: bool, choice: PasteChoice) -> bool {
        match choice {
            PasteChoice::KeepSource | PasteChoice::PlainPaste => can_paste,
            PasteChoice::MergeFormatting => can_paste && craft::ui::runtime::commands::resolve(ctx, CommandRef::new("edit.pasteMerge")).enabled,
            PasteChoice::NestedTable => can_paste && craft::ui::runtime::commands::resolve(ctx, CommandRef::new("edit.pasteNestedTable")).enabled,
            PasteChoice::KeepTextOnly => {
                can_paste && self.has_text() && craft::ui::runtime::commands::resolve(ctx, CommandRef::new("edit.pasteText")).enabled
            }
            // Off once the copy turned out not to make a picture.
            PasteChoice::Picture => can_paste && !in_math && !matches!(self.picture_b64, Some(None)),
        }
    }

    /// Lazily resolves a base64 PNG for the "Picture" paste option: uses the native clipboard image
    /// when present, or rasterizes the copied rich content to a tightly cropped PNG once and caches
    /// it for the lifetime of the open menu.
    fn ensure_picture_b64(&mut self, session: &wordcraft_engine::Session, clip: Option<&ClipboardHandle>) -> Option<String> {
        if let Some(cached) = &self.picture_b64 {
            return cached.clone();
        }
        let encoded = self.clipboard_picture(clip).cloned().or_else(|| {
            let png = rasterize_clipboard_as_png(session, &self.paste_preview_params("edit.paste"))?;
            Some(wordcraft_engine::cmd::insert::base64_encode(&png))
        });
        self.picture_b64 = Some(encoded.clone());
        encoded
    }
}

/// The key of a paste option's preview params: they name the capture and the option, and the
/// clipboard's content is looked up only when the preview is laid out, not on every frame.
const PASTE_PREVIEW: &str = "contextPaste";

/// Whether `params` stand for a hovered paste option ([`paste_preview`] has the real ones).
pub(super) fn is_paste_preview(params: &Value) -> bool {
    params.get(PASTE_PREVIEW).is_some()
}

/// The params that preview the paste option hovered in the open context menu.
pub(super) fn paste_preview(app: &mut WordApp) -> Option<Value> {
    let clip = crate::system_clipboard::handle(app);
    let state = app.canvas.context_paste.as_mut()?;
    match state.previewed? {
        PasteChoice::KeepTextOnly => state.paste_text_preview_params(),
        PasteChoice::Picture => {
            state.picture_files_commit_params().or_else(|| state.ensure_picture_b64(&app.session, clip.as_ref()).map(|data| json!({"data": data})))
        }
        choice => Some(state.paste_preview_params(choice.command())),
    }
}

/// Captures the clipboard for a menu being opened. The equation's menu has no paste rows.
fn capture_paste(app: &mut WordApp) {
    app.canvas.context_paste_serial = app.canvas.context_paste_serial.wrapping_add(1);
    app.canvas.context_paste = app.session.math.is_none().then(|| ContextPasteState::capture(app));
}

/// Renders the clipboard's pasted content into a tightly cropped PNG image for the Word 365
/// "Paste as Picture" option and its live hover preview.
fn rasterize_clipboard_as_png(session: &wordcraft_engine::Session, paste_params: &Value) -> Option<Vec<u8>> {
    let mut base = wordcraft_doc::Document::new();
    base.styles = session.doc.styles.clone();
    base.numbering = session.doc.numbering.clone();
    base.last_section.page_w = 500.0;
    base.last_section.page_h = 800.0;
    base.last_section.margin_left = 8.0;
    base.last_section.margin_right = 8.0;
    base.last_section.margin_top = 8.0;
    base.last_section.margin_bottom = 8.0;
    let mut temp = session.for_clipboard(base, paste_params);
    if temp.run("edit.paste", paste_params).is_err() {
        return None;
    }
    let layout = temp.layout();
    let pad = 4.0;
    let mut page_areas: Vec<(&wordcraft_layout::Page, wordcraft_geom::Rect)> = Vec::new();
    for page in &layout.pages {
        let (mut min_x, mut min_y, mut max_x, mut max_y) = (f32::INFINITY, f32::INFINITY, 0.0f32, 0.0f32);
        for item in &page.items {
            if let Some(r) = placed_bounds(item)
                && (r.w > 0.0 || r.h > 0.0)
            {
                min_x = min_x.min(r.x);
                min_y = min_y.min(r.y);
                max_x = max_x.max(r.x + r.w);
                max_y = max_y.max(r.y + r.h);
            }
        }
        if min_x.is_finite() && min_y.is_finite() && max_x > min_x && max_y > min_y {
            let x = (min_x - pad).max(0.0);
            let y = (min_y - pad).max(0.0);
            let w = (max_x + pad - x).max(16.0);
            let h = (max_y + pad - y).max(16.0);
            page_areas.push((page, wordcraft_geom::Rect::new(x, y, w, h)));
        }
    }
    if page_areas.is_empty() {
        return None;
    }
    let total_w = page_areas.iter().map(|(_, a)| a.w).fold(0.0f32, f32::max).max(1.0);
    let total_h = page_areas.iter().map(|(_, a)| a.h).sum::<f32>().max(1.0);
    let max_side = wordcraft_render::MAX_SIDE.saturating_sub(page_areas.len() as u32).max(1) as f32;
    let max_pixels = wordcraft_geom::MAX_RASTER_PIXELS.min(50_000_000) as f32;
    let max_scale_w = max_side / total_w;
    let max_scale_h = max_side / total_h;
    let max_scale_area = (max_pixels / (total_w * (total_h + page_areas.len() as f32))).sqrt();
    let scale = 2.0f32.min(max_scale_w).min(max_scale_h).min(max_scale_area);
    if !scale.is_finite() || scale <= 0.0 {
        return None;
    }
    let opts = super::screen_render_options();
    let mut rendered: Vec<wordcraft_render::Rendered> = Vec::with_capacity(page_areas.len());
    for (page, area) in page_areas {
        rendered.push(wordcraft_render::render_area(&temp.doc, page, area, scale, &opts));
    }
    if rendered.len() == 1 {
        let img = &rendered[0];
        return crate::paste_picture::png_from_rgba(img.width as usize, img.height as usize, img.to_straight()).ok();
    }
    let total_w_px = rendered.iter().map(|r| r.width).max().unwrap_or(0);
    let total_h_px = rendered.iter().map(|r| r.height).sum::<u32>();
    if total_w_px == 0 || total_h_px == 0 {
        return None;
    }
    let bg = [opts.paper.0, opts.paper.1, opts.paper.2, 255];
    let stride = total_w_px as usize * 4;
    let mut rgba = bg.repeat(total_w_px as usize * total_h_px as usize);
    let mut y_off = 0usize;
    for img in rendered {
        let straight = img.to_straight();
        let row_bytes = img.width as usize * 4;
        for row in 0..img.height as usize {
            let src = &straight[row * row_bytes..(row + 1) * row_bytes];
            let dst = &mut rgba[(y_off + row) * stride..(y_off + row) * stride + row_bytes];
            dst.copy_from_slice(src);
        }
        y_off += img.height as usize;
    }
    crate::paste_picture::png_from_rgba(total_w_px as usize, total_h_px as usize, rgba).ok()
}

fn placed_bounds(it: &wordcraft_layout::Placed) -> Option<wordcraft_geom::Rect> {
    use wordcraft_geom::Rect as GRect;
    use wordcraft_layout::Placed;
    match it {
        Placed::Lines { para, l0, l1, x, y, .. } => {
            let first = para.lines.get(*l0)?;
            let last = para.lines.get(l1.checked_sub(1)?)?;
            // Where the text is, not the room the lines have (`Line::left` and `right`).
            let text = para.lines.get(*l0..*l1).unwrap_or(&[]).iter().filter(|l| l.c1 > l.c0).flat_map(|l| {
                let clusters = (l.c0..l.c1).flat_map(|k| [l.cl_left(k), l.cl_right(k)]).flatten();
                clusters.chain(std::iter::once(l.end_x()))
            });
            let label = para.label.as_ref().filter(|_| *l0 == 0).map(|l| [l.x, l.x + l.width]);
            let (left, right) = text.chain(label.into_iter().flatten()).fold((f32::INFINITY, f32::NEG_INFINITY), |(a, b), x| (a.min(x), b.max(x)));
            (left <= right).then(|| GRect::new(*x + left, *y, right - left, last.top + last.height - first.top))
        }
        Placed::Fill { rect, .. }
        | Placed::Image { rect, .. }
        | Placed::Shape { rect, .. }
        | Placed::Graphic { rect, .. }
        | Placed::Clip { rect, .. }
        | Placed::Cell { rect, .. }
        | Placed::Object { rect, .. } => Some(*rect),
        Placed::Rule { x0, y0, x1, y1, .. } => Some(GRect::new(x0.min(*x1), y0.min(*y1), (x1 - x0).abs(), (y1 - y0).abs())),
    }
}

/// Which side of the context menu the companion mini toolbar prefers, matching Microsoft Word 365:
/// - When the context menu opens **below** the pointer (`Side::Below`), the mini toolbar opens
///   **above** the menu (right next to the pointer).
/// - When the context menu flips **above** the pointer (`Side::Above`, e.g. near the bottom of the
///   viewport), the mini toolbar opens **below** the menu so it stays closest to the pointer.
/// - If the preferred side has insufficient room inside `viewport` and the opposite vertical side has
///   more, it flips to the opposite vertical side.
/// - If neither above nor below has room for `toolbar_h`, it falls back to `Side::Start` / `Side::End`
///   beside the menu (picking the horizontal side with more room) so both cards remain
///   non-overlapping and inside `viewport` without depending on vertical stacking.
pub(crate) fn companion_side(menu_side: Option<Side>, menu_rect: Option<Rect>, at: Pos2, viewport: Rect, toolbar_h: f32, rtl: bool) -> Side {
    let preferred = match menu_side {
        Some(Side::Above) => Side::Below,
        Some(Side::Below) => Side::Above,
        _ => {
            if viewport.bottom() - at.y >= ESTIMATED_MENU_H {
                Side::Above
            } else {
                Side::Below
            }
        }
    };
    let anchor = menu_rect.unwrap_or_else(|| Rect::from_center_size(at, egui::Vec2::ZERO));
    let room_above = anchor.top() - viewport.top() - COMPANION_GAP;
    let room_below = viewport.bottom() - anchor.bottom() - COMPANION_GAP;
    if room_above >= toolbar_h || room_below >= toolbar_h {
        return match preferred {
            Side::Above if room_above < toolbar_h && room_below > room_above => Side::Below,
            Side::Below if room_below < toolbar_h && room_above > room_below => Side::Above,
            other => other,
        };
    }
    let room_left = anchor.left() - viewport.left() - COMPANION_GAP;
    let room_right = viewport.right() - anchor.right() - COMPANION_GAP;
    if room_left.max(room_right) >= room_above.max(room_below) {
        let prefer_right = room_right >= room_left;
        if prefer_right != rtl { Side::End } else { Side::Start }
    } else if room_above >= room_below {
        Side::Above
    } else {
        Side::Below
    }
}

/// The spelling suggestions and synonyms the context menu offers for the selection or the word
/// at the caret, or with `clicked` ([`clicked_in_selection`]) for the word there.
pub(super) fn context_suggestions(app: &mut WordApp, clicked: Option<Pos>) {
    app.canvas.context_issue = app.session.run("review.suggestions", &json!({"pos": clicked})).ok().filter(|v| !v.is_null());
    // The thesaurus takes a word, not a place; without one it is the caret's.
    let word = clicked.as_ref().and_then(|at| {
        let (a, b) = wordcraft_engine::cmd::review::thesaurus_word(&app.session, at)?;
        app.session.doc.para_at(&a)?.text.get(a.off..b.off).map(str::to_string)
    });
    let synonyms = app.session.run("review.thesaurus", &json!({"word": word})).ok().and_then(|v| v.get("synonyms").cloned());
    // A word without synonyms has no row, so none can go.
    app.canvas.context_synonyms = synonyms.filter(|words| words.as_array().is_some_and(|words| !words.is_empty()));
    app.canvas.context_text = paragraph_text(app, clicked.as_ref().unwrap_or(&app.session.sel.focus));
    app.canvas.context_click = clicked;
    app.canvas.context_basis = (Arc::downgrade(&app.session.layout()), app.session.sel.clone());
}

/// The text of the paragraph at `at`.
fn paragraph_text(app: &WordApp, at: &Pos) -> Option<String> {
    app.session.doc.para_at(at).map(|para| para.text.to_string())
}

/// Takes each row out of the open menu that is no longer for the word it was looked up for: the word or its mark has
/// changed, the text of its paragraph has changed (the same place may hold another occurrence of the word), or the
/// caret, which the rows follow when no place was clicked, is in another word. The menu stays open while
/// its bar gives the page the keyboard back and while an agent works in the document, and an old row would change
/// whatever is there now.
fn drop_stale_rows(app: &mut WordApp, ui: &Ui) {
    let (layout, sel) = &app.canvas.context_basis;
    if layout.ptr_eq(&Arc::downgrade(&app.session.layout())) && *sel == app.session.sel {
        return;
    }
    let clicked = app.canvas.context_click.clone();
    // An issue has its place in it, but the same word elsewhere has the same synonyms.
    let word = |at| wordcraft_engine::cmd::review::thesaurus_word(&app.session, at);
    let elsewhere = clicked.is_none() && word(&sel.focus) != word(&app.session.sel.focus);
    // The word is told by its place and its paragraph's text: edits elsewhere may put another occurrence there.
    let replaced = paragraph_text(app, clicked.as_ref().unwrap_or(&sel.focus)) != app.canvas.context_text;
    let (issue, synonyms) = (app.canvas.context_issue.take(), app.canvas.context_synonyms.take());
    context_suggestions(app, clicked);
    app.canvas.context_issue.take_if(|now| replaced || issue.as_ref() != Some(now));
    app.canvas.context_synonyms.take_if(|now| elsewhere || replaced || synonyms.as_ref() != Some(now));
    if app.canvas.context_issue != issue || app.canvas.context_synonyms != synonyms {
        app.canvas.context_rows_went = Some(ui.ctx().cumulative_pass_nr());
    }
    ui.ctx().request_repaint();
}

/// What a right click at a point is for, with a selection.
enum Clicked {
    /// The menu is for what is selected, or for the caret's word: no click in the selection, table
    /// cells, an object, or one proofing issue exactly, as F7 selects it (a longer issue may cover it).
    Selection,
    /// The word at this place in the selection.
    Word(Pos),
    /// A selection of spaces and line breaks only: there is no word in it, so no proofing rows.
    NoWord,
}

/// Where in the text a right click at `p` landed inside the selection (on the selection's end, the
/// character before it): one that misses the selection has moved the caret there.
fn clicked_in_selection(app: &mut WordApp, p: Pos2) -> Clicked {
    let s = &mut app.session;
    if s.sel.is_collapsed() || s.cell_range().is_some() || wordcraft_engine::cmd::objects::object_selection(s).is_some() {
        return Clicked::Selection;
    }
    let (from, to) = s.sel.ordered();
    let issue = s.run("review.suggestions", &json!({})).unwrap_or_default();
    if issue["start"] == json!(from) && issue["end"] == json!(to) {
        return Clicked::Selection;
    }
    let text = s.selected_text();
    if !text.is_empty() && text.chars().all(char::is_whitespace) {
        return Clicked::NoWord;
    }
    let Some(at) = super::pos_from_screen(app, p) else { return Clicked::Selection };
    // The selection's end is also where the next word starts (a double-click takes the spaces after
    // a word): a point on the end is for the selected text before it, so step back one character
    // and then over the spaces before that, to the end of the word, but not out of the selection.
    if at == to
        && let Some(before) = app.session.doc.para_at(&at).and_then(|para| para.text.get(..at.off))
        && let Some((prev, _)) = before.char_indices().next_back()
    {
        let floor = if from.story == at.story && from.path == at.path { from.off } else { 0 };
        let end = if before.get(prev..) == Some(" ") { before.get(..prev).unwrap_or("").trim_end_matches(' ').len().max(floor) } else { prev };
        return Clicked::Word(Pos { off: end, ..at });
    }
    Clicked::Word(at)
}

/// Hands the keyboard back to the page from a menu action, in this same pass, and asks for a
/// repaint so the page redraws with the focused caret (#6715).
fn refocus_canvas(app: &mut WordApp, ui: &Ui) {
    app.canvas.focus_page(ui.ctx());
    ui.ctx().request_repaint();
}

/// The heading of a proofing issue's context menu, in the interface language like the rest of
/// the menu: a spelling issue's own message is in the text's language (craft-proof's, "Faute
/// d'orthographe possible" for French text), so it says Possible spelling mistake instead.
/// English grammar rules' messages are catalog keys; other languages' rules explain in their own.
pub(crate) fn issue_heading(issue: &serde_json::Value) -> String {
    if issue.get("kind").and_then(|k| k.as_str()) == Some("spelling") {
        return tl!("Possible spelling mistake").to_string();
    }
    crate::i18n::proof_message(issue.get("message").and_then(|m| m.as_str()).unwrap_or(""))
}

/// Shows the canvas context menu, opened from `opener` (the page view's canvas) by `ask`; `None`
/// opens nothing new and keeps an open menu up. The open state is `CanvasState::context_menu_open`
/// and its point `CanvasState::context_menu_at`: the framework keeps an anchor only for a context
/// opening, and this menu opens by the app's one ask.
pub(crate) fn show(app: &mut WordApp, ui: &mut Ui, opener: &Response, ask: Option<ContextAsk>) {
    let was_open = app.canvas.context_menu_open;
    let mut open = was_open;
    let rows_went = app.canvas.context_rows_went.is_some_and(|pass| pass + 1 == ui.ctx().cumulative_pass_nr());
    match ask {
        Some(ContextAsk::AtCaret) => {
            context_suggestions(app, None);
            capture_paste(app);
            if let Some((p, h)) = super::cursor::caret_screen(app) {
                app.canvas.context_menu_at = Some(p + vec2(0.0, h));
            }
            open = true;
        }
        Some(ContextAsk::AtPointer(p)) => {
            app.canvas.context_menu_at = Some(p);
            capture_paste(app);
            // The equation strip's menu is the equation's own: it has no proofing rows.
            if app.session.math.is_none() {
                match clicked_in_selection(app, p) {
                    Clicked::Word(at) => context_suggestions(app, Some(at)),
                    Clicked::Selection if wordcraft_engine::cmd::objects::selected(&app.session).is_none() => context_suggestions(app, None),
                    Clicked::Selection | Clicked::NoWord => {
                        app.canvas.context_issue = None;
                        app.canvas.context_synonyms = None;
                        app.canvas.context_click = None;
                    }
                }
            }
            open = true;
        }
        None if open => drop_stale_rows(app, ui),
        None => {}
    }
    if !open || app.modal_open() {
        if std::mem::take(&mut app.canvas.context_preview_owned) {
            app.canvas.command_preview = None;
            if app.canvas.command_previewed.is_some() {
                ui.ctx().request_repaint();
            }
        } else if was_open && app.canvas.command_previewed.is_some() {
            ui.ctx().request_repaint();
        }
        app.canvas.context_menu_open = false;
        app.canvas.context_menu_at = None;
        app.canvas.context_paste = None;
        return;
    }
    if ask.is_some() && !was_open {
        app.canvas.command_preview = None;
        app.canvas.context_preview_owned = false;
    }
    if app.canvas.context_paste.is_none() && app.session.math.is_none() {
        capture_paste(app);
    }
    let at = app.canvas.context_menu_at.unwrap_or(opener.rect.left_top());
    let menu = Menu::new(tl!("Context Menu").to_string()).opened_by(opener, Trigger::Manual).anchor(Anchor::Point(at)).open(Bind::bound(&mut open));

    if app.session.math.is_some() {
        let rows = super::equation_frame::equation_menu_rows(app);
        let pick = menu.pick(ui, &rows);
        if let Some(act) = pick.picked {
            super::equation_frame::run_equation_act(app, &act);
            refocus_canvas(app, ui);
        }
    } else {
        let bar_visible = crate::mini_toolbar::context_menu_visible(app);
        let cell = RefCell::new(&mut *app);
        let mut close_menu = false;
        let _ = menu.show(ui, |ui, cx| {
            if let Ok(mut app) = cell.try_borrow_mut() {
                if rows_went && !craft::ui::runtime::focus::has_any(ui.ctx()) {
                    // The keyboard was on a row when some of them went: the first one left gets it.
                    let ctx = ui.ctx().clone();
                    let (page, _) = craft::ui::runtime::focus::request_first_in(&ctx, || {
                        if show_rows(&mut app, ui, cx.is_exiting()) {
                            close_menu = true;
                        }
                        app.canvas.focused(&ctx)
                    });
                    // A row that ran in this pass gave the page the keyboard: the request for the first row came after it.
                    if page {
                        app.canvas.focus_page(&ctx);
                    }
                } else if show_rows(&mut app, ui, cx.is_exiting()) {
                    close_menu = true;
                }
                if bar_visible && !cx.is_exiting() {
                    let place = companion_placement(ui, at);
                    let _ = ContextMiniToolbar::new(place).show(ui, |ui, _| {
                        if crate::mini_toolbar::members(&mut app, ui, false) {
                            close_menu = true;
                        }
                    });
                }
            }
        });
        if close_menu {
            open = false;
        }
        if !open && std::mem::take(&mut app.canvas.context_preview_owned) {
            app.canvas.command_preview = None;
        }
        if app.canvas.command_preview != app.canvas.command_previewed {
            ui.ctx().request_repaint();
        }
    }
    app.canvas.context_menu_open = open;
    if !open {
        app.canvas.context_menu_at = None;
        app.canvas.context_paste = None;
        if std::mem::take(&mut app.canvas.context_preview_owned) {
            app.canvas.command_preview = None;
        }
        if app.canvas.command_previewed.is_some() {
            ui.ctx().request_repaint();
        }
    }
}

/// Computes the anchored placement for `ContextMiniToolbar` relative to its parent context menu:
/// expands the menu's rect along the placement axis by `COMPANION_GAP` so whichever side it lands
/// on (`Side::Above`, `Side::Below`, `Side::Start`, or `Side::End`) preserves exact comfort spacing
/// and never overlaps the menu.
fn companion_placement(ui: &Ui, at: Pos2) -> Place {
    let ctx = ui.ctx();
    let viewport = ctx.content_rect();
    let rtl = craft::ui::runtime::env::Env::of(ui).layer_direction().is_rtl();
    let menu_entry = craft::ui::runtime::overlay::drawing_parent(ctx).and_then(|id| craft::ui::runtime::overlay::entry(ctx, id));
    let menu_side = menu_entry.as_ref().and_then(|e| e.side);
    let menu_rect = menu_entry.as_ref().map(|e| e.rect).filter(|r| r.is_positive());
    let side = companion_side(menu_side, menu_rect, at, viewport, ESTIMATED_TOOLBAR_H, rtl);
    if let Some(screen_rect) = menu_rect {
        let local = ctx.layer_transform_from_global(ui.layer_id()).map_or(screen_rect, |t| t * screen_rect);
        let expanded = match side {
            Side::Start | Side::End => {
                Rect::from_min_max(pos2(local.min.x - COMPANION_GAP, local.min.y), pos2(local.max.x + COMPANION_GAP, local.max.y))
            }
            _ => Rect::from_min_max(pos2(local.min.x, local.min.y - COMPANION_GAP), pos2(local.max.x, local.max.y + COMPANION_GAP)),
        };
        Place::anchored(Anchor::Rect(expanded), side, Align::Start)
    } else {
        let offset = match side {
            Side::Above => vec2(0.0, -COMPANION_GAP),
            Side::Start => vec2(if rtl { COMPANION_GAP } else { -COMPANION_GAP }, 0.0),
            Side::End => vec2(if rtl { -COMPANION_GAP } else { COMPANION_GAP }, 0.0),
            _ => vec2(0.0, COMPANION_GAP),
        };
        Place::anchored(Anchor::Parent, side, Align::Start).offset(offset)
    }
}

/// Style of the WordCraft-local companion mini toolbar layer: surface comes from the container.
#[derive(Clone, Debug, Default, PartialEq, ComponentStyle)]
#[non_exhaustive]
struct ContextMiniToolbarStyle {
    #[style(metrics)]
    metrics: Metrics,
}

/// Output of `ContextMiniToolbar`.
#[derive(Debug)]
struct ContextMiniToolbarOutput {
    response: Response,
}

impl Outcome for ContextMiniToolbarOutput {
    type Value = NoValue;

    fn response(&self) -> &Response {
        &self.response
    }
}

/// Modeless floating layer for the context menu's companion mini toolbar, rendered inside the menu's
/// body so it joins the menu's press family while placing itself with Word 365 comfort spacing and
/// cursor-proximity side selection.
#[derive(Component)]
#[component(container, unregistered)]
struct ContextMiniToolbar {
    #[common]
    common: Common,
    #[container]
    props: ContainerProps,
    open: Bind<'static, bool>,
}

impl ContextMiniToolbar {
    fn new(place: Place) -> Self {
        let overlay =
            Overlay::floating().modeless().body_scroll(false).focus(FocusPolicy::NONE).dismiss(Dismiss::new().outside(Outside::Keep)).place(place);
        let props = ContainerProps::new().mount(Mount::Layer(overlay)).surface(SurfaceKind::Floating).pad(Pad::Tight).sizing(Sizing::Content);
        ContextMiniToolbar { common: Common::new(), props, open: Bind::given(true) }
            .label(tl!("Formatting").to_string())
            .id_salt("context-mini-toolbar")
    }
}

impl Component for ContextMiniToolbar {
    const ROLE: Role = Role::GROUP;
    const PARTS: bool = false;
    const STOPS: bool = false;
    type Style = ContextMiniToolbarStyle;
    type Output = ContextMiniToolbarOutput;

    fn style(_: &StyleCx<'_>, _: ContextMiniToolbarStyleKey) -> ContextMiniToolbarStyle {
        ContextMiniToolbarStyle::default()
    }

    fn sense(&self) -> Sense {
        Sense::empty()
    }

    fn content_env(&self, _: &Cx<'_, Self>, values: &mut craft::ui::runtime::env::AppValues) {
        values.set(InBar(true));
    }

    fn finish(self, cx: Cx<'_, Self>) -> ContextMiniToolbarOutput {
        ContextMiniToolbarOutput { response: cx.response.clone() }
    }
}

impl Container for ContextMiniToolbar {
    fn open(&mut self) -> Option<BindMut<'_, bool>> {
        Some(self.open.reborrow())
    }
}

/// Shows the text menu's rows, all with new ids once some of them have gone. The ids follow the order of the rows, and a
/// release, a typed letter or a screen reader's click runs the row with the id it was for: with the old ids, that could be
/// another row by then.
fn show_rows(app: &mut WordApp, ui: &mut Ui, exiting: bool) -> bool {
    let ids = egui::Id::unique(("context menu rows", app.canvas.context_rows_went));
    // Not `push_id`, which would take the rows out of the menu's flow: they would be only as wide as their text.
    craft::ui::runtime::env::with_env(ui, |env| env.id_salt = Some(ids), |ui| rows(app, ui, exiting))
}

/// A menu row for `edit.paste` that runs `WordApp::run("edit.paste", ...)` directly when the page
/// canvas has focus instead of `MenuItem::command`: `edit.paste` is linked to the framework's
/// `EditCommands::Paste`, which routes through `ViewportCommand::RequestPaste` when the page canvas
/// has focus and silently does nothing if the platform paste event never arrives or carries no text
/// (#8849). When focus returned to another control (such as a comment box), fire
/// `EditCommands::Paste` so the framework routes it to the focused text field instead of pasting
/// into the main document (#12051).
pub(crate) fn paste_menu_item(app: &mut WordApp, ui: &mut Ui) {
    let resolved = craft::ui::runtime::commands::resolve(ui.ctx(), CommandRef::new("edit.paste"));
    let mut row = MenuItem::new(tl!("Paste").to_string()).icon(crate::icons::spec("paste")).enabled(resolved.enabled);
    if let Some(chord) = &resolved.chord {
        row = row.shortcut(chord.display(craft::ui::runtime::windows::os_of(ui.ctx())));
    }
    if !resolved.enabled
        && let Some(hint) = &resolved.hint
    {
        row = row.tooltip(TooltipSpec::new(hint.clone()).disabled_text(hint.clone()));
    }
    if row.show(ui).ran {
        if app.canvas.focused(ui.ctx()) {
            let _ = app.run("edit.paste", json!({}));
            refocus_canvas(app, ui);
        } else {
            let _ = craft::ui::runtime::commands::fire(ui.ctx(), CommandRef::new("edit.paste"), craft::ui::runtime::commands::FireSource::Menu);
        }
    }
}

/// A row labelled `label` with icon `icon` that runs command `id` with `params`; its chord,
/// enabled state and action come from the command, its wording from the menu.
fn item(app: &mut WordApp, ui: &mut Ui, label: &str, icon: &'static str, id: &str, params: Value) {
    // `MenuItem::command`, not `new(..).command(..)`: only the row's own binding shows the command's chord.
    if MenuItem::command(CommandRef::with_params(id, params)).label(tl!(label).to_string()).icon(crate::icons::spec(icon)).show(ui).ran
        && !id.starts_with("ui.")
        && id != "review.newComment"
    {
        refocus_canvas(app, ui);
    }
}

/// `Menu::submenu_row` with an icon in the menu's lead column: the framework opens and tracks the submenu.
fn submenu(ui: &mut Ui, label: &str, icon: &'static str, body: impl FnMut(&mut Ui, &mut BodyCx<'_>)) -> MenuItemOutput {
    let text = Label::from(tl!(label).to_string());
    let head = MenuItem::submenu(text.clone()).icon(crate::icons::spec(icon)).show(ui);
    Menu::show_submenu_for(ui, text, head, body)
}

fn rule(ui: &mut Ui) {
    let _ = Divider::horizontal().show(ui);
}

/// Which Word 365 Paste Options icon was hovered or clicked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PasteChoice {
    KeepSource,
    MergeFormatting,
    NestedTable,
    Picture,
    KeepTextOnly,
    PlainPaste,
}

impl PasteChoice {
    /// The command that pastes this way; for `Picture`, the one that pastes copied picture files.
    fn command(self) -> &'static str {
        match self {
            PasteChoice::KeepSource | PasteChoice::PlainPaste | PasteChoice::Picture => "edit.paste",
            PasteChoice::MergeFormatting => "edit.pasteMerge",
            PasteChoice::NestedTable => "edit.pasteNestedTable",
            PasteChoice::KeepTextOnly => "edit.pasteText",
        }
    }
}

/// Menu row for `edit.pasteSpecial` that constructs its captured clipboard payload only when
/// activated, avoiding per-frame snapshot cloning.
fn paste_special_menu_item(app: &mut WordApp, ui: &mut Ui) {
    let resolved = craft::ui::runtime::commands::resolve(ui.ctx(), CommandRef::new("edit.pasteSpecial"));
    let mut row = MenuItem::new(tl!("Paste Special…").to_string()).icon(crate::icons::spec("pasteSpecial")).enabled(resolved.enabled);
    if let Some(chord) = &resolved.chord {
        row = row.shortcut(chord.display(craft::ui::runtime::windows::os_of(ui.ctx())));
    }
    if !resolved.enabled
        && let Some(hint) = &resolved.hint
    {
        row = row.tooltip(TooltipSpec::new(hint.clone()).disabled_text(hint.clone()));
    }
    if row.show(ui).ran {
        let clip = crate::system_clipboard::handle(app);
        if std::mem::take(&mut app.canvas.context_preview_owned) {
            app.canvas.command_preview = None;
        }
        let params = app.canvas.context_paste.as_mut().map_or_else(|| json!({}), |st| st.paste_special_params(clip.as_ref()));
        let _ = app.run("edit.pasteSpecial", params);
        ui.ctx().request_repaint();
    }
}

/// Word 365 "Paste Options:" section with clipboard header icon, dynamic clipboard-aware icon strip
/// (1 icon for plain/image-only paste, 4 icons including Picture for rich formatted content, plus
/// Paste as Nested Table when pasting a table into a cell), and live hover/focus preview on the
/// document page. Returns `true` when a paste icon was clicked.
fn paste_options_section(app: &mut WordApp, ui: &mut Ui, exiting: bool) -> bool {
    let resolved = craft::ui::runtime::commands::resolve(ui.ctx(), CommandRef::new("edit.paste"));
    let Some(paste_state) = app.canvas.context_paste.as_ref() else {
        paste_menu_item(app, ui);
        return false;
    };
    let can_paste = resolved.enabled && paste_state.has_content();
    let has_rich = paste_state.has_rich();
    let has_picture_only = paste_state.has_picture() && !has_rich && !paste_state.has_text();
    let in_math = app.session.math.is_some();
    let in_table_cell = app.session.sel.focus.path.cell().is_some() && !in_math;

    // Header: clipboard icon + bold "Paste Options:" label (matching Word 365), start-indented for LTR/RTL.
    let _ = Row::new().fill_width().indent(1).gap(Gap::Item).align(RowAlign::Center).show(ui, |ui, _| {
        let _ = Icon::new(crate::icons::spec("paste")).show(ui);
        let _ = Text::new(tl!("Paste Options:").to_string()).role(TypeRole::BodyStrong).show(ui);
    });

    // Dynamic options strip based on clipboard contents and selection context:
    // - Rich formatted content -> Keep Source Formatting, Merge Formatting, (Paste as Nested Table
    //   when in a table cell with a table on the clipboard), Picture, Keep Text Only
    // - Picture-only clipboard -> 1 icon: Paste (Picture)
    // - Plain text / empty clipboard -> 1 icon: Paste
    let choices: Vec<(PasteChoice, &'static str, String, String)> = if has_rich {
        let mut list = vec![
            (
                PasteChoice::KeepSource,
                "pasteKeepSource",
                tl!("Paste — Keep Source Formatting").to_string(),
                tl!("Keep Source Formatting").to_string(),
            ),
            (PasteChoice::MergeFormatting, "pasteMerge", tl!("Merge Formatting").to_string(), tl!("Merge Formatting").to_string()),
        ];
        if in_table_cell && paste_state.has_table {
            list.push((PasteChoice::NestedTable, "table", tl!("Paste as Nested Table").to_string(), tl!("Paste as Nested Table").to_string()));
        }
        list.push((PasteChoice::Picture, "pastePicture", tl!("Picture").to_string(), tl!("Picture").to_string()));
        list.push((PasteChoice::KeepTextOnly, "pasteTextOnly", tl!("Keep Text Only").to_string(), tl!("Keep Text Only").to_string()));
        list
    } else if has_picture_only {
        vec![(PasteChoice::Picture, "pastePicture", tl!("Paste").to_string(), tl!("Picture").to_string())]
    } else {
        vec![(PasteChoice::PlainPaste, "paste", tl!("Paste").to_string(), tl!("Paste").to_string())]
    };

    let ctx = ui.ctx();
    let enabled_flags: Vec<bool> = choices.iter().map(|(choice, _, _, _)| paste_state.choice_enabled(ctx, can_paste, in_math, *choice)).collect();
    let icons: Vec<MenuIcon<'_>> = choices
        .iter()
        .zip(&enabled_flags)
        .map(|((_, icon, label, _), &enabled)| MenuIcon::new(crate::icons::spec(icon), label.clone()).enabled(enabled))
        .collect();

    let row_out = MenuIconRow::new(tl!("Paste Options:").to_string(), &icons).show(ui);

    // Determine hovered icon index using the same Flow geometry as MenuIconRow::parts.
    let env = craft::ui::runtime::env::Env::of(ui);
    let rtl = env.direction.is_rtl();
    let pad = env.tokens.space.pad.regular;
    let gap = env.tokens.space.gap.item;
    let rect = row_out.response.rect;
    let cell = rect.height();
    let content = Rect::from_min_max(pos2(rect.min.x + pad, rect.min.y), pos2(rect.max.x - pad, rect.max.y));
    let mut flow = craft::behavior::Flow::new(content, rtl);
    let pointer = ui.ctx().pointer_hover_pos().filter(|p| rect.contains(*p));
    let mut hovered: Option<PasteChoice> = None;
    for ((choice, _, _, _), &enabled) in choices.iter().zip(&enabled_flags) {
        let (slot, rest) = flow.take_start(cell);
        flow = rest.take_start(gap).1;
        if enabled && pointer.is_some_and(|p| slot.contains(p)) {
            hovered = Some(*choice);
            break;
        }
    }

    let focused: Option<PasteChoice> = craft::ui::runtime::focus::focused_rec(ui.ctx())
        .filter(|rec| rec.stop.id == row_out.response.id)
        .and_then(|rec| rec.stop.part)
        .and_then(|part| part.index)
        .and_then(|i| usize::try_from(i).ok())
        .and_then(|i| choices.get(i).map(|(c, _, _, _)| *c));

    let clicked: Option<PasteChoice> = row_out.picked.and_then(|i| choices.get(i).map(|(c, _, _, _)| *c));

    let key = craft::ui::runtime::keys::pass_events(ui.ctx()).iter().any(|(_, event)| matches!(event, egui::Event::Key { pressed: true, .. }));
    // Live hover or keyboard-focus preview directly on the document page without mutating undo history.
    if !exiting
        && clicked.is_none()
        && let Some(state) = app.canvas.context_paste.as_mut()
        && let Some(choice) = state.preview.pick(pointer, hovered, focused, key)
    {
        state.previewed = Some(choice);
        let id = if choice == PasteChoice::Picture && state.snapshot.picture_files.is_empty() { "insert.picture" } else { choice.command() };
        app.canvas.command_preview = Some((id.to_string(), json!({PASTE_PREVIEW: state.serial, "option": format!("{choice:?}")})));
        app.canvas.context_preview_owned = true;
    }

    if let Some(choice) = clicked {
        if std::mem::take(&mut app.canvas.context_preview_owned) {
            app.canvas.command_preview = None;
        }
        let clip = crate::system_clipboard::handle(app);
        let Some(state) = app.canvas.context_paste.as_mut() else { return true };
        let files = state.picture_files_commit_params().filter(|_| choice == PasteChoice::Picture);
        match choice {
            PasteChoice::Picture if files.is_none() => {
                if let Some(data) = state.ensure_picture_b64(&app.session, clip.as_ref()) {
                    let r = app.execute("insert.picture", json!({"data": data}));
                    app.select_inserted_picture(&r);
                } else {
                    app.status(tl!("The clipboard couldn't be pasted as a picture."));
                }
            }
            _ => {
                let params = match choice {
                    PasteChoice::Picture => files,
                    PasteChoice::KeepTextOnly => state.paste_text_commit_params(),
                    _ => Some(state.paste_commit_params(choice.command(), clip.as_ref())),
                };
                if let Some(params) = params {
                    let _ = app.run(choice.command(), params);
                }
            }
        }
        refocus_canvas(app, ui);
        return true;
    }

    paste_special_menu_item(app, ui);
    false
}

/// The text menu's rows. Returns `true` if a custom interactive control (such as a Paste Options
/// icon button) ran and requests closing the menu.
fn rows(app: &mut WordApp, ui: &mut Ui, exiting: bool) -> bool {
    if let Some(issue) = app.canvas.context_issue.clone() {
        let sugg: Vec<String> = issue
            .get("suggestions")
            .and_then(|v| v.as_array())
            .map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect())
            .unwrap_or_default();
        let _ = MenuItem::heading(issue_heading(&issue)).show(ui);
        if sugg.is_empty() {
            let _ = MenuItem::heading(tl!("(no suggestions)").to_string()).show(ui);
        }
        for sgt in sugg {
            if MenuItem::new(sgt.clone()).show(ui).ran {
                // The command changes the issue at the caret.
                let before = app.session.sel.clone();
                let moved = app
                    .canvas
                    .context_click
                    .clone()
                    .inspect(|at| app.session.set_selection(wordcraft_engine::Selection::caret(at.clone())))
                    .is_some();
                // A refused edit leaves the selection as the menu found it.
                if app.run("review.applySuggestion", json!({"text": sgt})).is_err() && moved {
                    app.session.set_selection(before);
                }
                refocus_canvas(app, ui);
            }
        }
        if issue.get("kind").and_then(|k| k.as_str()) == Some("spelling") {
            // These two can be given the word, so the selection stays. Without one the row shows the
            // command's own shortcut, which is for the word at the caret.
            let word = if app.canvas.context_click.is_some() { json!({"word": issue["text"]}) } else { json!({}) };
            item(app, ui, "Ignore All", "check", "review.ignoreAll", word.clone());
            item(app, ui, "Add to Dictionary", "spelling", "review.addToDictionary", word);
        }
        rule(ui);
    }
    item(app, ui, "Cut", "cut", "edit.cut", json!({}));
    item(app, ui, "Copy", "copy", "edit.copy", json!({}));
    let pasted = paste_options_section(app, ui, exiting);
    rule(ui);
    item(app, ui, "Font…", "fontMenu", "ui.dialog", json!({"name": "font"}));
    item(app, ui, "Paragraph…", "paragraph", "ui.dialog", json!({"name": "paragraph"}));
    rule(ui);
    if let Some(syn) = app.canvas.context_synonyms.clone().and_then(|v| v.as_array().cloned()).filter(|a| !a.is_empty()) {
        let _ = submenu(ui, "Synonyms", "thesaurus", |ui, _cx| {
            for w in syn.iter().filter_map(|x| x.as_str()) {
                if MenuItem::new(w.to_string()).show(ui).ran {
                    // The word the synonyms were looked up for: quotes around it stay (#6517).
                    let at = app.canvas.context_click.as_ref().unwrap_or(&app.session.sel.focus);
                    if let Some((a, b)) = wordcraft_engine::cmd::review::thesaurus_word(&app.session, at) {
                        let before = app.session.sel.clone();
                        app.session.set_selection(wordcraft_engine::Selection { anchor: a, focus: b });
                        // A refused edit leaves the selection as the menu found it.
                        if app.run("text.insert", json!({"text": w, "raw": true})).is_err() {
                            app.session.set_selection(before);
                        }
                        refocus_canvas(app, ui);
                    }
                }
            }
        });
    }
    item(app, ui, "Read Aloud", "readAloud", "review.readAloud", json!({}));
    rule(ui);
    item(app, ui, "Link…", "link", "ui.dialog", json!({"name": "link"}));
    item(app, ui, "New Comment", "newComment", "review.newComment", json!({}));
    if !wordcraft_engine::cmd::fields::selected(&app.session).is_empty() {
        rule(ui);
        item(app, ui, "Update Field", "update", "references.updateFields", json!({}));
        item(app, ui, "Edit Field…", "pencil", "fields.setCode", json!({}));
        item(app, ui, "Toggle Field Codes", "highlightFields", "fields.toggleCode", json!({}));
    } else if wordcraft_engine::cmd::references::caret_in_toc(&app.session) {
        // The TOC field sits in the table's heading; its entries are plain paragraphs.
        rule(ui);
        item(app, ui, "Update Field", "update", "references.updateToc", json!({}));
        item(app, ui, "Remove Table of Contents", "toc", "references.removeToc", json!({}));
    }
    let selected_object = wordcraft_engine::cmd::objects::selected(&app.session).is_some();
    if selected_object || app.session.sel.focus.path.cell().is_some() {
        item(app, ui, "View Alt Text…", "altText", "view.altTextPane", json!({"value": true}));
    }
    // A selected picture, shape, text box or chart: its own items, then Wrap Text (#513).
    let picture = crate::ribbon::has_picture_selected(&app.session);
    let object = wordcraft_engine::cmd::objects::object_selection(&app.session).is_some();
    if picture || object {
        rule(ui);
    }
    if picture {
        item(app, ui, "Change Picture…", "picture", "ui.changePicture", json!({}));
        item(app, ui, "Reset Picture", "resetGraphic", "picture.reset", json!({}));
        item(app, ui, "Size and Crop…", "size", "ui.tab", json!({"tab": "Picture Format"}));
        item(app, ui, "Crop", "crop", "ui.crop", json!({}));
        // A picture that shows an embedded object: open the file it holds in an app the user
        // picks, where this system has a chooser and the file is a document, or save it (#8823).
        if let Ok(file) = wordcraft_engine::cmd::objects::embedded_file(&app.session) {
            if crate::open_with::AVAILABLE && crate::open_with::openable(&file.name, &file.bytes) {
                item(app, ui, "Open Embedded File With…", "open", "ui.openEmbeddedWith", json!({}));
            }
            item(app, ui, "Save Embedded File As…", "saveAs", "object.saveEmbedded", json!({}));
        }
    }
    if picture || object {
        // A numbered caption under (or over) the picture, shape, text box or chart (#1230).
        item(app, ui, "Insert Caption…", "caption", "references.caption", json!({}));
    }
    if object {
        let mut ran = false;
        let _ = submenu(ui, "Wrap Text", "wrapText", |ui, _cx| {
            ran = crate::ribbon::wrap_text_items(ui, app);
        });
        if ran {
            refocus_canvas(app, ui);
        }
    }
    if craft::ui::runtime::commands::resolve(ui.ctx(), CommandRef::new("shape.fill")).enabled {
        item(app, ui, "Format Shape…", "shapes", "view.formatShapePane", json!({"value": true}));
    }
    if app.session.sel.focus.path.cell().is_some() {
        // The table's items follow what is selected, as in Word (2019, Windows).
        let pick = table_pick(&app.session);
        rule(ui);
        let _ = submenu(ui, "Insert", "table", |ui, _cx| {
            item(app, ui, "Insert Columns to the Left", "insertLeft", "table.insertColumnLeft", json!({}));
            item(app, ui, "Insert Columns to the Right", "insertRight", "table.insertColumnRight", json!({}));
            item(app, ui, "Insert Rows Above", "insertAbove", "table.insertRowAbove", json!({}));
            item(app, ui, "Insert Rows Below", "insertBelow", "table.insertRowBelow", json!({}));
        });
        // Every Delete is there whatever is selected, as on Word's Delete button: with the caret
        // in a cell, Delete Table is how the table goes (#1198).
        let _ = submenu(ui, "Delete", "deleteTable", |ui, _cx| {
            item(app, ui, "Delete Cells", "deleteTable", "table.deleteCells", json!({}));
            item(app, ui, "Delete Columns", "deleteTable", "table.deleteColumn", json!({}));
            item(app, ui, "Delete Rows", "deleteTable", "table.deleteRow", json!({}));
            item(app, ui, "Delete Table", "deleteTable", "table.deleteTable", json!({}));
        });
        if pick == TablePick::Cell {
            item(app, ui, "Split Cells", "splitCells", "table.split", json!({}));
        }
        if matches!(pick, TablePick::Cells | TablePick::Rows | TablePick::Columns) {
            item(app, ui, "Merge Cells", "merge", "table.merge", json!({}));
        }
        if matches!(pick, TablePick::Rows | TablePick::Columns | TablePick::Table) {
            item(app, ui, "Distribute Rows", "distributeRows", "table.distributeRows", json!({}));
            item(app, ui, "Distribute Columns", "distributeCols", "table.distributeColumns", json!({}));
        }
        if pick == TablePick::Table {
            let _ = submenu(ui, "AutoFit", "autofit", |ui, _cx| {
                item(app, ui, "AutoFit Contents", "autofit", "table.autofit", json!({"mode": "contents"}));
                item(app, ui, "AutoFit Window", "autofit", "table.autofit", json!({"mode": "window"}));
                item(app, ui, "Fixed Column Width", "autofit", "table.autofit", json!({"mode": "fixed"}));
            });
        }
        item(app, ui, "Text Direction", "textDirection", "table.textDirection", json!({}));
        if pick == TablePick::Table {
            item(app, ui, "Insert Caption…", "caption", "references.caption", json!({}));
        }
        item(app, ui, "Table Properties…", "properties", "table.properties", json!({}));
    }
    pasted
}

/// What of a table the selection is: Word's context menu offers different table items for each.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TablePick {
    /// The caret or text in one cell, or that one cell.
    Cell,
    /// Cells of more than one row or column, but not whole rows or columns.
    Cells,
    Rows,
    Columns,
    Table,
}

fn table_pick(s: &wordcraft_engine::Session) -> TablePick {
    if let Some(r) = s.cell_range()
        && let Some(t) = s.doc.table(r.story, &r.table)
    {
        let all_rows = r.rows == (0, t.rows.len().saturating_sub(1));
        let all_cols = r.cols == (0, t.cols().saturating_sub(1));
        return match (all_rows, all_cols) {
            (true, true) => TablePick::Table,
            (true, false) => TablePick::Columns,
            (false, true) => TablePick::Rows,
            _ if r.cells(t).len() > 1 => TablePick::Cells,
            _ => TablePick::Cell,
        };
    }
    // Text running from one cell into another of the same table.
    match (s.sel.anchor.path.cell(), s.sel.focus.path.cell()) {
        (Some((ta, ra, ca)), Some((tb, rb, cb))) if ta == tb && (ra, ca) != (rb, cb) => TablePick::Cells,
        _ => TablePick::Cell,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use wordcraft_doc::{Document, Path, Pos};
    use wordcraft_engine::{CellRange, ColumnBlock, Selection, Session};

    fn table_session() -> Session {
        let mut s = Session::new(Document::new());
        s.run("insert.table", &json!({"rows": 2, "cols": 3})).unwrap();
        s
    }

    #[test]
    fn table_pick_follows_selection() {
        let mut s = table_session();
        assert_eq!(table_pick(&s), TablePick::Cell, "caret in a cell");

        let table = s.sel.focus.path.cell().unwrap().0;
        let story = s.sel.focus.story;
        let t_idx = table.0[0];

        s.run("table.selectCell", &json!({})).unwrap();
        assert_eq!(table_pick(&s), TablePick::Cell, "single-cell selection");

        s.column = Some(ColumnBlock {
            sel: s.sel.clone(),
            anchor_x: 0.0,
            focus_x: 0.0,
            segments: Vec::new(),
            cells: Some(CellRange { story, table, rows: (0, 0), cols: (0, 1), stream: true }),
        });
        assert_eq!(table_pick(&s), TablePick::Cells, "partial-row cell range");

        s.run("table.selectRow", &json!({})).unwrap();
        assert_eq!(table_pick(&s), TablePick::Rows, "whole row selected");

        s.column = None;
        s.sel = Selection::caret(Pos::new(story, Path(vec![t_idx, 0, 0, 0]), 0));
        s.run("table.selectColumn", &json!({})).unwrap();
        assert_eq!(table_pick(&s), TablePick::Columns, "whole column selected");

        s.run("table.selectTable", &json!({})).unwrap();
        assert_eq!(table_pick(&s), TablePick::Table, "whole table selected");

        s.column = None;
        s.sel = Selection { anchor: Pos::new(story, Path(vec![t_idx, 0, 0, 0]), 0), focus: Pos::new(story, Path(vec![t_idx, 1, 2, 0]), 0) };
        assert_eq!(table_pick(&s), TablePick::Cells, "cross-cell text selection");
    }

    #[test]
    fn companion_side_falls_back_horizontally_when_vertical_sides_lack_room() {
        let viewport = Rect::from_min_max(pos2(0.0, 0.0), pos2(1000.0, 320.0));
        let menu_rect = Rect::from_min_max(pos2(120.0, 10.0), pos2(320.0, 310.0));
        // Neither above (0 px) nor below (0 px) fits ESTIMATED_TOOLBAR_H (72 px); right side has 670 px.
        assert_eq!(companion_side(Some(Side::Below), Some(menu_rect), pos2(120.0, 10.0), viewport, ESTIMATED_TOOLBAR_H, false), Side::End);
        assert_eq!(companion_side(Some(Side::Below), Some(menu_rect), pos2(120.0, 10.0), viewport, ESTIMATED_TOOLBAR_H, true), Side::Start);

        // Menu near right edge -> left side has more room.
        let right_menu = Rect::from_min_max(pos2(760.0, 10.0), pos2(960.0, 310.0));
        assert_eq!(companion_side(Some(Side::Below), Some(right_menu), pos2(760.0, 10.0), viewport, ESTIMATED_TOOLBAR_H, false), Side::Start);
        assert_eq!(companion_side(Some(Side::Below), Some(right_menu), pos2(760.0, 10.0), viewport, ESTIMATED_TOOLBAR_H, true), Side::End);
    }

    #[test]
    fn rasterize_clipboard_as_png_preserves_full_multipage_content_and_scales_within_limits() {
        let text = (0..120).map(|i| format!("Paragraph line {i} for full capture")).collect::<Vec<_>>().join("\n");
        let mut session = Session::new(Document::from_text(&text));
        session.run("select.all", &json!({})).unwrap();
        session.run("edit.copy", &json!({})).unwrap();

        let png = rasterize_clipboard_as_png(&session, &json!({"privateClipboard": true})).expect("multi-page PNG renders");
        let img = image::load_from_memory(&png).expect("valid PNG");
        // 120 lines span well beyond 480 pt (multiple pages); unclipped height at 2x exceeds 2000 px.
        assert!(img.height() > 1600, "expected full multi-page height > 1600 px (not clamped to 480 pt), got {}x{}", img.width(), img.height());
        assert!(img.width() <= wordcraft_render::MAX_SIDE && img.height() <= wordcraft_render::MAX_SIDE);
    }

    fn picture_of_copy(session: &mut Session) -> image::DynamicImage {
        session.run("select.all", &json!({})).unwrap();
        session.run("edit.copy", &json!({})).unwrap();
        let png = rasterize_clipboard_as_png(session, &json!({"privateClipboard": true})).expect("the copy renders");
        image::load_from_memory(&png).expect("valid PNG")
    }

    /// The picture of a copy is as wide as its text, list label included, not as its page's column.
    #[test]
    fn a_copy_pasted_as_a_picture_is_cropped_to_its_text() {
        let word = picture_of_copy(&mut Session::new(Document::from_text("Hi")));
        let line = picture_of_copy(&mut Session::new(Document::from_text(&"many words ".repeat(30))));
        assert!(word.width() * 4 < line.width(), "{} vs {}", word.width(), line.width());
        let mut list = Session::new(Document::from_text("Hi\nHi"));
        list.run("select.all", &json!({})).unwrap();
        list.run("para.numbering", &json!({})).unwrap();
        assert!(picture_of_copy(&mut list).width() > word.width(), "the number is in the picture");
    }

    /// A copy keeps the look of the document it came from when another document is open.
    #[test]
    fn a_copy_pasted_as_a_picture_keeps_its_own_styles() {
        let mut session = Session::new(Document::from_text("Hi"));
        let plain = picture_of_copy(&mut session);
        session.run("styles.modify", &json!({"style": "Normal", "chr": {"size": 60.0}})).unwrap();
        let large = picture_of_copy(&mut session);
        assert!(large.height() > plain.height());
        session.doc = Document::from_text("Other");
        let png = rasterize_clipboard_as_png(&session, &json!({"privateClipboard": true})).unwrap();
        assert_eq!(image::load_from_memory(&png).unwrap().height(), large.height());
    }

    #[test]
    fn context_paste_state_counts_picture_files_without_bitmap_as_pasteable_picture() {
        let state = ContextPasteState {
            snapshot: crate::system_clipboard::ClipboardMenuSnapshot {
                picture_files: vec![std::path::PathBuf::from("/tmp/large.png")],
                ..Default::default()
            },
            has_table: false,
            clipboard_b64: None,
            picture_b64: None,
            serial: 0,
            previewed: None,
            preview: PreviewTracker::default(),
        };
        assert!(state.has_picture());
        assert!(state.has_content());
        assert!(!state.has_rich());
        assert!(!state.has_text());
        assert!(state.picture_files_commit_params().is_some());
    }
}
