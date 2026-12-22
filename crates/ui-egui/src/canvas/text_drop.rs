//! Dragging selected text to move or copy it (#2449). A press on the selection holds it; past the
//! click distance the page's text tool drags it, showing a dashed drop caret where it would land
//! (the view scrolls at its edges), and the release runs `edit.moveText` there, copying with Ctrl
//! (Option on a Mac). A release without a drag, or back on the selection, is a click there; a
//! release outside the page area, a selection changed during the drag, or Escape leaves everything
//! as it was.

use std::collections::BTreeSet;

use craft::behavior::kurbo::Point;
use craft::pages::ui::{PageBody, PlacedPage};
use craft::ui::primitives::{Draw, StrokeColor, StrokeWidth};
use craft::ui::style::DataColor;
use egui::Pos2;

use super::input::page_of;
use super::story::part_kind;
use super::{CanvasState, DocLayout, PartKind, Pos, StoryRef, WordApp, json};

/// See [`CanvasState::text_drop`].
pub(crate) struct TextDrop {
    /// The text position under the press, and its page: where a click puts the caret.
    at: Pos,
    page: usize,
    /// The press was a Ctrl+click, which selects a sentence when it ends without a drag.
    sentence: bool,
    /// The pointer moved past the click distance: the text is being dragged.
    pub(super) started: bool,
    /// Where the text would land, and that page: the drop caret.
    pub(super) to: Option<(Pos, usize)>,
    /// The open document and its revision when `to` was found: any edit since (an agent's, say)
    /// may have put other text at `to`, even a copy whose paragraphs keep the same change counters
    /// as the ones they were copied from, so `to` no longer marks the spot the user saw.
    to_at: Option<(u64, u64)>,
    /// The copy key (Ctrl, Option on a Mac) is held.
    pub(super) copy: bool,
    /// The text boxes and notes the dragged text carries: it can't land in them.
    carried: BTreeSet<u32>,
    /// The selection that was picked up: a release moves it only while it is still the selection.
    held: (Pos, Pos),
    /// What it held then: an edit during the drag (an agent's, say) that replaced it, even within
    /// the same ends, leaves nothing to move, so the release moves nothing.
    picked: wordcraft_doc::edit::Fragment,
}

impl CanvasState {
    /// Selected text is being dragged (past the click distance).
    pub(crate) fn dragging_text(&self) -> bool {
        self.text_drop.as_ref().is_some_and(|d| d.started)
    }
}

/// Whether the window runs on a Mac, the browser build on one included: the platform the copy key
/// follows.
pub(super) fn mac(app: &WordApp) -> bool {
    app.ctx.as_ref().map_or(cfg!(target_os = "macos"), |ctx| craft::ui::runtime::windows::os_of(ctx) == craft::host::target::Os::Mac)
}

/// Whether `m` holds the key that turns a text drag into a copy: Ctrl, or Option on a Mac.
pub(super) fn copy_key(m: egui::Modifiers, mac: bool) -> bool {
    if mac { m.alt } else { m.command }
}

/// Whether a press with `m` held may pick up selected text: not Shift (extend), nor Alt (column
/// select) or ⌘ (sentence) where those keys mean that. The copy key is allowed.
pub(super) fn picks_up(m: egui::Modifiers, mac: bool) -> bool {
    let other = if mac { m.command || m.ctrl } else { m.alt };
    !m.shift && !other
}

/// Whether the point (page points) is on selected text that a press there would pick up to drag:
/// inside its highlight, with File › Options › Advanced allowing it and `edit.moveText` enabled (not
/// in a read-only protected document, where every drop is refused). A press on the highlight's left
/// or right edge (the caret place at either end) starts a new selection there, as a press does.
pub(super) fn on_selected_text(app: &WordApp, layout: &DocLayout, page: usize, x: f32, y: f32) -> bool {
    let s = &app.session;
    // With the Format Painter or the highlighter (#6461) in hand a press selects text for it instead.
    let tool = s.painter.is_some() || app.canvas.highlighter.is_some();
    if !s.prefs.drag_and_drop || s.view.read_mode || tool || s.math.is_some() || s.why_disabled("edit.moveText").is_some() {
        return false;
    }
    let (a, b) = s.sel.ordered();
    let inside = |r: &wordcraft_geom::Rect| r.x < x && x < r.x + r.w && r.y <= y && y <= r.y + r.h;
    layout.selection_rects(&s.doc, &a, &b, page).into_iter().any(|(pi, r)| pi == page && inside(&r))
}

/// Holds the selected text under a press at `at` on `page` (#2449).
pub(super) fn hold(app: &mut WordApp, at: Pos, page: usize, mods: egui::Modifiers) {
    app.canvas.column_drag = None;
    let mac = mac(app);
    let (a, b) = app.session.sel.ordered();
    app.canvas.text_drop = Some(TextDrop {
        at,
        page,
        sentence: !mac && mods.command,
        started: false,
        to: None,
        to_at: None,
        copy: copy_key(mods, mac),
        carried: BTreeSet::new(),
        held: (a.clone(), b.clone()),
        picked: app.session.doc.copy_range(&a, &b),
    });
    app.session.set_page_hint(page);
}

/// Where dragged text would land under the point: in the selection's story, or in the body, a text
/// box or a note when the text comes from one of those (but not one it carries).
fn drop_point(app: &WordApp, layout: &DocLayout, carried: &BTreeSet<u32>, page: usize, x: f32, y: f32) -> Option<Pos> {
    let from = app.session.sel.focus.story;
    let under = super::input::header_footer_box_under(app, layout, page, x, y, from).or_else(|| layout.story_at(page, x, y));
    let open = |s: StoryRef| {
        let carried = matches!(s, StoryRef::Part(id) if carried.contains(&id));
        (s == StoryRef::Body || matches!(part_kind(app, s), Some(PartKind::TextBox | PartKind::Footnote | PartKind::Endnote))) && !carried
    };
    let story = match under {
        Some(s) if s == from || (open(s) && open(from)) => s,
        _ => from,
    };
    layout.hit(page, x, y, story)
}

/// Whether `to` is on the selection (or at either end): text dropped there stays put.
fn on_selection(app: &WordApp, to: &Pos) -> bool {
    let (a, b) = app.session.sel.ordered();
    to.story == a.story && a <= *to && *to <= b
}

/// The held text dragged to `p` (screen, inside the view) with `mods` held: the drop caret follows.
pub(super) fn drag(app: &mut WordApp, layout: &DocLayout, pages: &[PlacedPage], p: Pos2, mods: egui::Modifiers) {
    let Some(d) = app.canvas.text_drop.as_ref() else { return };
    let carried = if d.started {
        None
    } else {
        let (a, b) = app.session.sel.ordered();
        Some(wordcraft_engine::cmd::drag_drop::carried_stories(&app.session.doc, &a, &b))
    };
    let carried_now = carried.as_ref().unwrap_or(&d.carried);
    let on_page = page_of(pages, p);
    let to = on_page.and_then(|(page, x, y)| Some((drop_point(app, layout, carried_now, page, x, y)?, page)));
    let mac = mac(app);
    let Some(d) = app.canvas.text_drop.as_mut() else { return };
    if let Some(c) = carried {
        d.started = true;
        d.carried = c;
    }
    d.copy = copy_key(mods, mac);
    // Over a margin with no text to hit, the caret stays where it last was; off the pages, in the
    // grey around them, there is none, as a release there drops nothing.
    if to.is_some() || on_page.is_none() {
        d.to_at = Some((app.session.document_id(), app.session.rev()));
        d.to = to;
    }
}

/// The release of the held text at `p` (screen) with `mods` held; `view` is the area the `pages` show
/// in. Returns whether there was held text.
pub(super) fn release(app: &mut WordApp, pages: &[PlacedPage], p: Pos2, mods: egui::Modifiers, view: egui::Rect) -> bool {
    let Some(d) = app.canvas.text_drop.take() else { return false };
    let click = |app: &mut WordApp, at: &Pos, page: usize| {
        let _ = app.run("caret.set", json!({ "pos": at }));
        app.session.set_page_hint(page);
    };
    if !d.started {
        click(app, &d.at, d.page);
        if d.sentence {
            let _ = app.run("select.sentence", json!({}));
        }
        return true;
    }
    // Let go over the ruler, the ribbon, a pane, the grey around the pages or outside the window: nothing moves. Nor does it
    // when the selection changed during the drag (Shift+arrow), or what it holds did: the text
    // picked up is not selected any more.
    if !view.contains(p)
        || page_of(pages, p).is_none()
        || app.session.sel.ordered() != d.held
        || app.session.doc.copy_range(&d.held.0, &d.held.1) != d.picked
    {
        return true;
    }
    match d.to {
        // The document changed since the drop caret was placed: it may no longer mark the spot the
        // user saw, so nothing lands.
        Some(_) if d.to_at != Some((app.session.document_id(), app.session.rev())) => {}
        Some((to, page)) if on_selection(app, &to) => click(app, &to, page),
        Some((to, page)) => {
            let copy = copy_key(mods, mac(app));
            let _ = app.run("edit.moveText", json!({ "to": to, "copy": copy }));
            app.session.set_page_hint(page);
            app.canvas.glide.restart(craft::platform::clock::monotonic_ms());
        }
        None => {}
    }
    true
}

/// The drop caret: a dashed line where dragged text would land, in the caret's colour there.
pub(super) fn paint(app: &WordApp, layout: &DocLayout, body: &PageBody<'_>, draw: &Draw<'_>) {
    let Some((to, page)) = app.canvas.text_drop.as_ref().filter(|d| d.started).and_then(|d| d.to.clone()) else { return };
    if on_selection(app, &to) {
        return;
    }
    let Some(c) = layout.caret_on(&to, page) else { return };
    let Some(placed) = body.pages.iter().find(|pl| pl.page == c.page) else { return };
    let start = placed.to_screen(Point::new(f64::from(c.x), f64::from(c.top)));
    // Turned text (a table cell's text direction) has its caret across the page: a width, no height.
    let end = placed.to_screen(Point::new(f64::from(c.x + c.width), f64::from(c.top + c.height)));
    let color = super::caret_color_on(app, layout, c.page, c.x + c.width / 2.0, c.top + c.height / 2.0);
    draw.dashed(&[start, end], draw.dashes(), StrokeWidth::Medium, StrokeColor::Data(DataColor::new(color)));
}
