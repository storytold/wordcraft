use std::sync::Arc;

use craft::behavior::CursorIcon;
use craft::behavior::cursor::{Cursor, PaintedCursor};
use craft::behavior::value::CancelReason;
use craft::host::target::{Os, Runtime, ShellInfo};
use craft::pages::ui::{PageBody, PlacedPage};
use craft::ui::canvas::{CanvasTool, ToolAction, ToolContext, ToolPath, ToolPointer};
use craft::ui::primitives::{Draw, IconMark};
use craft::ui::style::DataColor;

use super::links::{field_showing_code, follow_link, is_generated_bookmark_link, link_under};
use super::revision_tip::revision_under;
use super::story::{double_click_leaves, enters_header_footer, in_text_box, part_kind, text_box_host};
use super::{CanvasState, DocLayout, PartKind, Pos, Pos2, StoryRef, WordApp, json};
use crate::objects::ObjectGesture;

/// See [`CanvasState::unit_drag`].
pub(super) struct UnitDrag {
    pub(super) unit: &'static str,
    /// A paragraph drag can start in the selection bar or in the text. Only the bar uses the arrow.
    from_bar: bool,
    /// Clicks in a row that made it (2 or 3; 1 for Ctrl/⌘+click).
    clicks: u8,
    start: Pos,
    end: Pos,
    last: Pos,
}

/// After a whole-document selection from a press (not a line, so it can't grow): holds the press
/// so its release isn't a caret click.
pub(crate) fn hold_document_selection(app: &mut WordApp, clicks: u8) {
    let (start, end) = app.session.sel.ordered();
    app.canvas.unit_drag = Some(UnitDrag { unit: "document", from_bar: true, clicks, start, last: end.clone(), end });
    app.canvas.dragging = true;
}

/// The release of a press that [`hold_document_selection`] held: the hold ends. A table's selection part takes
/// that press and its release (the page's text tool sees neither), so without this the hold would stay and the next
/// click would be read as part of it.
pub(crate) fn release_document_selection(app: &mut WordApp) {
    if app.canvas.unit_drag.as_ref().is_some_and(|d| d.unit == "document") {
        app.canvas.unit_drag = None;
        app.canvas.dragging = false;
    }
}

impl CanvasState {
    /// True while the mouse drags out a selection or drags selected text (the mini toolbar waits
    /// for mouse-up).
    pub fn drag_selecting(&self) -> bool {
        self.dragging || self.dragging_text()
    }
}

/// Paint the selection with the Format Painter's formatting, when it is armed and something is
/// selected.
fn apply_format_painter(app: &mut WordApp, selected: bool) {
    // An armed painter takes the release alone: its pointer is the one showing, not the pen.
    if app.session.painter.is_some() {
        let _ = app.run("edit.pasteFormat", json!({}));
        return;
    }
    // Highlighter mode highlights what the pointer selected and stays on, as in Word (#6461):
    // only when this press and release ran a text selection, so a click that leaves an earlier
    // selection alone (one in the header or footer band) highlights nothing.
    if selected {
        apply_highlighter(app);
    }
}

/// In highlighter mode, highlights the selection the pointer just made (#6461). When highlighting
/// is refused there, the mode goes off and says why, so the pen doesn't go on doing nothing.
pub(super) fn apply_highlighter(app: &mut WordApp) {
    let Some(color) = app.canvas.highlighter.clone() else { return };
    if app.session.sel.is_collapsed() || app.session.painter.is_some() {
        return;
    }
    if let Err(e) = app.run("format.highlight", json!({"color": color})) {
        app.canvas.highlighter = None;
        let msg = crate::i18n::fmt(crate::tl!("Highlighter off: {error}"), &[("error", &e)]);
        app.status(msg.clone());
        crate::announce::say(app, msg);
    }
}

/// The text cursor a `ShellInfo` uses over page text: native Windows paints its own I-beam so it
/// contrasts with dark pages, while other native shells and Web shells use the system text cursor.
pub(crate) fn text_cursor(shell: &ShellInfo) -> Cursor {
    if shell.os == Os::Windows && shell.runtime == Runtime::Native { Cursor::Painted(PaintedCursor::IBeam) } else { Cursor::System(CursorIcon::Text) }
}

/// The page's text tool: selection, caret placement and the page's editor input of one pass. Built
/// inside the page-view body and dropped there, so nothing outlives the pass; `body` is this
/// pass's placement, never the last pass's record.
pub(crate) struct PageTextTool<'a> {
    app: &'a mut WordApp,
    layout: Arc<DocLayout>,
    body: &'a PageBody<'a>,
    /// The cursor over page text for the active shell.
    text_cursor: Cursor,
    /// The modifier a link tip names for following the link.
    link_key: &'static str,
}

/// What the page tool needs of a press, resolved once.
#[derive(Clone, Copy)]
struct PagePointer<'a> {
    layout: &'a DocLayout,
    page: usize,
    x: f32,
    y: f32,
    story: StoryRef,
    clicks: u8,
}

/// The modifiers of a tool's pointer as egui's.
fn egui_mods(m: craft::keymap::Mods) -> egui::Modifiers {
    egui::Modifiers { alt: m.alt, ctrl: m.ctrl, shift: m.shift, mac_cmd: false, command: m.cmd }
}

/// The page under `p` and the point on it. With Hide White Space the pages' rects overlap in the margins it hides: a
/// point there belongs to the page whose shown band is nearest, so a click just past one page's text is still on it.
pub(super) fn page_of(pages: &[PlacedPage], p: Pos2) -> Option<(usize, f32, f32)> {
    let away = |pl: &PlacedPage| {
        let y = p.y - pl.rect.min.y;
        (pl.band.0 - y).max(0.0).max(y - pl.band.1)
    };
    let placed = pages.iter().filter(|pl| pl.rect.contains(p)).min_by(|a, b| away(a).total_cmp(&away(b)))?;
    let at = placed.to_page(p);
    Some((placed.page, at.x as f32, at.y as f32))
}

impl<'a> PageTextTool<'a> {
    /// The tool for this pass over `app`'s document. The shell facts say whether the I-beam is
    /// drawn (Windows, native: on the web the host OS is the browser's) and which key follows a link.
    // PLAN: the sheet's `pass` and `ctx` parameters are not taken: the page's keys run from `run_page_tool` (S-L240) and the tip goes through `ToolContext::tip`; canvas-w9 drops both from its call.
    pub(crate) fn new(app: &'a mut WordApp, layout: Arc<DocLayout>, body: &'a PageBody<'a>, shell: &ShellInfo) -> Self {
        let text_cursor = text_cursor(shell);
        let link_key = if shell.os == Os::Mac { "⌘" } else { "Ctrl" };
        PageTextTool { app, layout, body, text_cursor, link_key }
    }

    fn pointer_at(&self, pos: Pos2, clicks: u32) -> Option<(usize, f32, f32, u8)> {
        let (page, x, y) = page_of(self.body.pages, pos)?;
        Some((page, x, y, clicks.min(3) as u8))
    }

    fn hf_zone(&self, page: usize, y: f32) -> Option<(Option<StoryRef>, bool)> {
        if self.app.session.view.mode == wordcraft_layout::ViewMode::Print && !self.app.session.view.read_mode {
            self.layout.header_footer_zone(page, y)
        } else {
            None
        }
    }

    /// Grows the selection to where the dragging pointer is.
    fn drag_select(&mut self, p: Pos2) {
        let layout = self.layout.clone();
        let Some((page, x, y)) = page_of(self.body.pages, p) else { return };
        let story = self.app.session.sel.focus.story;
        let app = &mut *self.app;
        if let Some((from, last)) = app.canvas.column_drag {
            if last != (page, x, y) {
                app.canvas.column_drag = Some((from, (page, x, y)));
                let _ = app.run(
                    "select.column",
                    json!({"from": {"page": from.0, "x": from.1, "y": from.2}, "to": {"page": page, "x": x, "y": y}, "story": story}),
                );
            }
        } else if let Some(d) = app.canvas.unit_drag.as_mut() {
            // Lines grow line by line wherever the pointer is across; the whole document can't grow.
            let target = match d.unit {
                "line" => layout.body_line_at(page, y),
                "document" => None,
                _ => layout.hit(page, x, y, story),
            };
            if let Some(pos) = target
                && pos != d.last
            {
                d.last = pos.clone();
                let params = json!({"unit": d.unit, "start": d.start, "end": d.end, "pos": pos});
                let _ = app.run("select.dragUnit", params);
                app.session.set_page_hint(page);
                app.canvas.glide.restart(craft::platform::clock::monotonic_ms());
            }
        } else if let Some(pos) = layout.hit(page, x, y, story)
            && pos != app.session.sel_ends().focus
        {
            // Through the command, so from one table cell into another the drag takes whole cells
            // (Word); straight to the session, as the app's `run` would scroll on every frame.
            let pj = serde_json::to_value(&pos).unwrap_or_default();
            let _ = app.session.run("caret.set", &json!({"pos": pj, "extend": true}));
            app.session.set_page_hint(page);
            app.canvas.glide.restart(craft::platform::clock::monotonic_ms());
        }
    }

    /// The hyperlink under `pos`: an object or text-box link when `allow_object` is true, or a text link.
    fn link_at(&self, pos: Pos2, allow_object: bool) -> Option<String> {
        let app = &*self.app;
        let (page, x, y) = page_of(self.body.pages, pos)?;
        let layout = &*self.layout;
        // A linked picture or shape under the pointer comes first: it lies over the text (#5267).
        // The text is the story under the pointer, as for the tracked change tip that follows.
        let story = pointer_story(app, layout, page, x, y, app.session.sel.focus.story);
        let object = allow_object.then(|| crate::objects::link_at(app, layout, self.body, pos)).flatten();
        object.or_else(|| layout.hit(page, x, y, story).and_then(|at| link_under(app, layout, page, x, y, &at)))
    }

    /// The tip for the link under `pos`: where it goes and how to follow it.
    fn link_tip(&self, pos: Pos2) -> Option<String> {
        let link = self.link_at(pos, true)?;
        let target = if is_generated_bookmark_link(&link) { tl!("Current Document").to_string() } else { link };
        Some(format!("{target}\n{}", crate::i18n::fmt(tl!("{key}+Click to follow link"), &[("key", self.link_key)])))
    }

    /// The tip for the tracked change under `pos`: its kind, author and time (#7887).
    fn revision_tip(&self, pos: Pos2) -> Option<String> {
        let (page, x, y) = page_of(self.body.pages, pos)?;
        let layout = &*self.layout;
        // The story under the pointer, as a click there takes it: a note or text box over the body.
        let story = pointer_story(&*self.app, layout, page, x, y, self.app.session.sel.focus.story);
        let at = layout.hit(page, x, y, story)?;
        revision_under(&*self.app, layout, page, x, y, &at)
    }

    /// Highlighter mode over page text (not over an object handle, off the page, in the selection
    /// bar, or while the Format Painter is armed): the colour name and pointer position (#6461).
    fn highlighter_at(&self, pointer: &ToolPointer) -> Option<(&str, Pos2)> {
        let name = self.app.canvas.highlighter.as_deref()?;
        if self.app.session.painter.is_some()
            || !(pointer.pos.x.is_finite() && pointer.pos.y.is_finite())
            || ObjectGesture::cursor(&*self.app, &self.layout, self.body, pointer.pos, pointer.mods).is_some()
            || (pointer.mods.cmd && self.link_at(pointer.pos, !pointer.mods.shift).is_some())
        {
            return None;
        }
        // Off the paper the pen still follows a drag that began on the page (not one from the
        // selection bar, which keeps its arrow, as `cursor` shows).
        let Some((page, x, y)) = page_of(self.body.pages, pointer.pos) else {
            let held = self.app.canvas.unit_drag.as_ref().map_or(self.app.canvas.dragging, |drag| !drag.from_bar);
            return held.then_some((name, pointer.pos));
        };
        if self.app.session.sel.focus.story == StoryRef::Body && !pointer.mods.alt && self.layout.selection_bar_at(page, x, y).is_some() {
            return None;
        }
        Some((name, pointer.pos))
    }
}

/// In highlighter mode (#6461), draws the app's highlight icon with its working point (the nib's
/// corner) at `p`, the bar under it in the mode's colour (No Color has its own icon and no bar).
fn paint_highlighter_pen(draw: &Draw<'_>, p: Pos2, name: &str) {
    /// The icon's side in points, and its working point in the icon's own 20-unit box.
    const SIDE: f32 = 24.0;
    const NIB: (f32, f32) = (3.5, 15.0);
    let (icon_name, bar, _) = crate::colors::highlight_button_appearance(name);
    let mut icon = crate::icons::for_command(if icon_name == "highlightNoColor" { "format.highlightNoColor" } else { "format.highlight" });
    if let Some(c) = bar {
        icon = icon.with_mark(IconMark::bar(DataColor::new(c)));
    }
    let icon = icon.color(draw.role(|c| c.overlay.stroke));
    let scale = SIDE / 20.0;
    let rect = egui::Rect::from_min_size(egui::pos2(p.x - NIB.0 * scale, p.y - NIB.1 * scale), egui::vec2(SIDE, SIDE));
    draw.icon(rect, &icon);
}

impl CanvasTool for PageTextTool<'_> {
    fn press(&mut self, pointer: &ToolPointer, cx: &mut ToolContext<'_>) -> ToolAction {
        let layout = self.layout.clone();
        let object = ObjectGesture::press(self.app, &layout, self.body, pointer, cx);
        // A press on a Behind Text object is also a press on the text under it until it becomes a drag.
        // PLAN: assumed `ObjectGesture::pending_behind(&self) -> bool` (canvas-w11).
        let over_text = object.as_ref().is_some_and(ObjectGesture::pending_behind);
        if let Some(g) = object {
            self.app.canvas.object_gesture = Some(g);
            if !over_text {
                return ToolAction::Claimed;
            }
        }
        let ended = || if over_text { ToolAction::Claimed } else { ToolAction::Done };
        let Some((page, x, y, clicks)) = self.pointer_at(pointer.pos, pointer.clicks) else {
            return if over_text { ToolAction::Claimed } else { ToolAction::Ignored };
        };
        let story = self.app.session.sel.focus.story;
        let pp = PagePointer { layout: &layout, page, x, y, story, clicks };
        let mods = egui_mods(pointer.mods);
        if skip_equation_or_outline(self.app, &pp) {
            return ended();
        }
        let hf_zone = self.hf_zone(page, y);
        let hf_enter = enters_header_footer(self.app, story, hf_zone);
        handle_primary_press(self.app, &pp, mods, hf_zone, hf_enter);
        // A press in the header or footer band keeps the gesture: its release decides a double-click there
        // (`handle_completed_click` enters the header or footer), and a tool that is done gets no release.
        let held = self.app.canvas.text_drop.is_some();
        // Held selected text wins over a Behind Text object under it: the drag moves the text (#2449).
        if held {
            self.app.canvas.object_gesture = None;
        }
        if over_text || held || self.app.canvas.dragging || hf_zone.is_some() { ToolAction::Claimed } else { ToolAction::Done }
    }

    fn drag(&mut self, pointer: &ToolPointer, cx: &mut ToolContext<'_>) {
        let layout = self.layout.clone();
        if let Some(mut g) = self.app.canvas.object_gesture.take() {
            g.drag(self.app, &layout, self.body, pointer, cx);
            self.app.canvas.object_gesture = Some(g);
            return;
        }
        // Held selected text follows the pointer, inside the view so the edge autoscroll moves the drop point on.
        if self.app.canvas.text_drop.is_some() {
            let mods = egui_mods(pointer.mods);
            super::text_drop::drag(self.app, &layout, self.body.pages, cx.rect.clamp(pointer.pos), mods);
            return;
        }
        if !self.app.canvas.dragging {
            return;
        }
        // Past the viewport's edge the pointer hits where it would be inside the view, so the host's
        // edge autoscroll keeps growing the selection under a stationary pointer (#688).
        let p = cx.rect.clamp(pointer.pos);
        self.drag_select(p);
    }

    fn release(&mut self, pointer: &ToolPointer, cx: &mut ToolContext<'_>) {
        let layout = self.layout.clone();
        let selected = self.app.canvas.dragging;
        if let Some(g) = self.app.canvas.object_gesture.take() {
            // `false`: a click on the text under a Behind Text object, finished as a text click below.
            if g.release(self.app, &layout, self.body, pointer, cx) {
                self.app.canvas.dragging = false;
                self.app.canvas.column_drag = None;
                self.app.canvas.unit_drag = None;
                return;
            }
        }
        let mods = egui_mods(pointer.mods);
        if super::text_drop::release(self.app, self.body.pages, pointer.pos, mods, self.body.view.rect) {
            return;
        }
        if let Some((page, x, y, clicks)) = self.pointer_at(pointer.pos, pointer.clicks) {
            let story = self.app.session.sel.focus.story;
            let pp = PagePointer { layout: &layout, page, x, y, story, clicks };
            let completed = handle_completed_click(self.app, &pp);
            self.app.canvas.dragging = false;
            self.app.canvas.column_drag = None;
            self.app.canvas.unit_drag = None;
            if completed {
                return;
            }
        }
        self.app.canvas.dragging = false;
        self.app.canvas.column_drag = None;
        self.app.canvas.unit_drag = None;
        apply_format_painter(self.app, selected);
    }

    fn hover(&mut self, pointer: &ToolPointer, cx: &mut ToolContext<'_>) {
        // PLAN: assumed `ToolContext::tip(&mut self, tip: impl Into<Tooltip>)` (canvas-w1, S-L238).
        // A link's tip comes first: following the link is what a click there can do.
        if let Some(tip) = self.link_tip(pointer.pos).or_else(|| self.revision_tip(pointer.pos)) {
            cx.tip(tip);
        }
    }

    fn cancel(&mut self, _reason: CancelReason, _cx: &mut ToolContext<'_>) {
        if let Some(g) = self.app.canvas.object_gesture.take() {
            g.cancel(self.app);
        }
        // Escape during a text drag: the text stays where it was (#2449).
        self.app.canvas.text_drop = None;
        self.app.canvas.dragging = false;
        self.app.canvas.column_drag = None;
        self.app.canvas.unit_drag = None;
    }

    fn paint(&self, draw: &Draw<'_>, cx: &ToolContext<'_>) {
        if let Some(g) = self.app.canvas.object_gesture() {
            g.paint(&*self.app, draw, self.body);
        }
        super::text_drop::paint(&*self.app, &self.layout, self.body, draw);
        if let Some(pointer) = cx.pointer
            && let Some((name, p)) = self.highlighter_at(&pointer)
        {
            paint_highlighter_pen(draw, p, name);
        }
    }

    fn cursor(&self, cx: &ToolContext<'_>) -> Cursor {
        let text = || self.text_cursor.clone();
        let Some(pointer) = cx.pointer else { return text() };
        if let Some(c) = ObjectGesture::cursor(&*self.app, &self.layout, self.body, pointer.pos, pointer.mods) {
            return c;
        }
        // Dragged text shows Move, or Copy with the copy key held (#2449).
        if self.app.canvas.dragging_text() {
            let copy = super::text_drop::copy_key(egui_mods(cx.mods), super::text_drop::mac(&*self.app));
            return Cursor::System(if copy { CursorIcon::Copy } else { CursorIcon::Move });
        }
        // Off the paper a held drag keeps its pointer. The selection bar takes precedence
        // over the Format Painter there too (#8434).
        let arrow = if let Some((page, x, y)) = page_of(self.body.pages, pointer.pos) {
            self.app.session.sel.focus.story == StoryRef::Body && !pointer.mods.alt && self.layout.selection_bar_at(page, x, y).is_some()
        } else {
            self.app.canvas.unit_drag.as_ref().map_or(!self.app.canvas.dragging, |drag| drag.from_bar)
        };
        if arrow {
            return Cursor::System(CursorIcon::Default);
        }
        if self.app.session.painter.is_some() {
            return Cursor::System(CursorIcon::Copy);
        }
        // Word: Ctrl/⌘ held over a link shows the hand, as a click there follows it.
        // A text box's own link only follows when Shift is not held; inner text links follow either way.
        if pointer.mods.cmd && self.link_at(pointer.pos, !pointer.mods.shift).is_some() {
            return Cursor::System(CursorIcon::PointingHand);
        }
        // Over selected text that can be dragged, the arrow shows, as in Word (#2449).
        if !self.app.canvas.dragging
            && self.app.canvas.text_drop.is_none()
            && page_of(self.body.pages, pointer.pos)
                .is_some_and(|(page, x, y)| super::text_drop::on_selected_text(&*self.app, &self.layout, page, x, y))
        {
            return Cursor::System(CursorIcon::Default);
        }
        // Highlighter mode: hide the system pointer while `paint` draws the highlighter pen (#6461).
        if self.app.canvas.highlighter.is_some() && pointer.pos.x.is_finite() && pointer.pos.y.is_finite() {
            return Cursor::Painted(PaintedCursor::Hidden);
        }
        text()
    }

    fn command_form(&self) -> ToolPath {
        ToolPath::Command("the caret.set command")
    }
}

/// A right click on the page, before its menu opens, so the menu acts on what was clicked: a table cell selection it
/// misses drops; in an equation the caret goes there and the equation is edited (off it, an equation being edited is
/// left); a picture, shape or text box under it is selected; otherwise a selection it lands in stays and the caret
/// goes there.
pub(crate) fn handle_secondary_selection(app: &mut WordApp, body: &PageBody<'_>, layout: &DocLayout, at: Pos2) {
    let Some((page, x, y)) = page_of(body.pages, at) else { return };
    let point = wordcraft_geom::Point::new(x, y);
    // Selected table cells: a right-click off them drops them, even between the selection's ends
    // (beside a selected column), so the menu acts on the cell clicked.
    if let Some(range) = app.session.cell_range() {
        let on_cells =
            wordcraft_engine::cmd::table_mouse::cell_rects(layout, &app.session.doc, range).iter().any(|(pi, r)| *pi == page && r.contains(point));
        // On a selected cell the cells stay selected for the menu.
        if on_cells {
            return;
        }
        if let Some(pos) = layout.hit(page, x, y, app.session.sel.focus.story) {
            app.session.set_selection(wordcraft_engine::Selection::caret(pos));
            app.session.set_page_hint(page);
        }
    }
    match layout.equation_hit(page, x, y, app.session.sel.focus.story) {
        Some((pos, inner)) => {
            app.session.set_selection(wordcraft_engine::Selection::caret(pos));
            let _ = app.run("equation.edit", json!({"pos": serde_json::to_value(&inner).unwrap_or_default()}));
            return;
        }
        None if app.session.math.is_some() => {
            let _ = app.run("equation.exit", json!({}));
        }
        None => {}
    }
    if app.session.math.is_some() {
        return;
    }
    if crate::objects::select_at(app, layout, body, at) {
        app.canvas.context_issue = None;
        app.canvas.context_synonyms = None;
        return;
    }
    if !app.session.sel.is_collapsed() {
        let (from, to) = app.session.sel.ordered();
        if layout.selection_rects(&app.session.doc, &from, &to, page).into_iter().any(|(pi, r)| pi == page && r.contains(point)) {
            return;
        }
    }
    if let Some(pos) = layout.hit(page, x, y, app.session.sel.focus.story) {
        app.session.set_selection(wordcraft_engine::Selection::caret(pos));
        app.session.set_page_hint(page);
    }
}

/// A press. `true` when it was handled and the pointer is done.
fn handle_primary_press(
    app: &mut WordApp,
    pointer: &PagePointer<'_>,
    mods: egui::Modifiers,
    hf_zone: Option<(Option<StoryRef>, bool)>,
    hf_enter: bool,
) -> bool {
    let PagePointer { layout, page, x, y, story, clicks, .. } = *pointer;
    app.canvas.dragging = false;
    app.canvas.unit_drag = None;
    if clicks <= 1 {
        app.canvas.hf_press_switched = false;
    }
    // A double-click that enters or leaves a header/footer is handled on release.
    let hf_switch = hf_enter || app.canvas.hf_press_switched || (double_click_leaves(app, story) && hf_zone.is_none());
    // Clicking into a footnote/endnote or a text box edits it; clicking outside a text box goes
    // back to where it is. While editing a header/footer, only its own text boxes are in reach.
    let story = pointer_story(app, layout, page, x, y, story);
    // While editing a header/footer, a press in another one (the footer while editing the
    // header, or another page's own) edits that one, with the caret at the press. Hit-tested
    // against the story being edited, the press put the caret back in it, scrolling the view
    // away from the band that was clicked.
    if !mods.shift
        && matches!(part_kind(app, story), Some(PartKind::Header | PartKind::Footer))
        && let Some((_, header)) = hf_zone
        && enters_header_footer(app, story, hf_zone)
    {
        app.canvas.column_drag = None;
        app.canvas.hf_press_switched = true;
        let id = if header { "insert.editHeader" } else { "insert.editFooter" };
        if app.run(id, json!({ "page": page })).is_ok() {
            let to = app.session.sel.focus.story;
            if let Some(pos) = app.session.layout().hit(page, x, y, to) {
                app.session.set_selection(wordcraft_engine::Selection::caret(pos));
            }
            app.session.set_page_hint(page);
        }
        return true;
    }
    // A press in the header/footer area from the body leaves the caret where it is, as in
    // Word (#2103): moving it to the nearest body text scrolled the view there, away from the
    // footer the double-click was aiming at.
    if hf_switch && !mods.shift && hf_zone.is_some() && story == StoryRef::Body && app.session.sel.focus.story == StoryRef::Body {
        app.canvas.column_drag = None;
        return true;
    }
    if !mods.shift
        && let Some((at, inner)) = layout.equation_hit(page, x, y, story)
    {
        app.session.set_selection(wordcraft_engine::Selection::caret(at));
        let _ = app.run("equation.edit", json!({"pos": serde_json::to_value(&inner).unwrap_or_default()}));
        app.session.set_page_hint(page);
        return true;
    }
    if app.session.math.is_some() {
        let _ = app.run("equation.exit", json!({}));
    }
    // The selection bar (the left margin beside body text, #856): a click selects the line,
    // a double-click the paragraph, a triple-click or Ctrl/⌘+click the document; Shift+click
    // extends by lines; dragging grows the selection by the clicked unit.
    if story == StoryRef::Body
        && !mods.alt
        && let Some(line) = layout.selection_bar_at(page, x, y)
    {
        app.canvas.column_drag = None;
        app.session.set_page_hint(page);
        let lj = serde_json::to_value(&line).unwrap_or_default();
        let (unit, start, end) = if mods.shift {
            let anchor = app.session.sel.anchor.clone();
            let aj = serde_json::to_value(&anchor).unwrap_or_default();
            let _ = app.run("select.dragUnit", json!({"unit": "line", "start": aj, "end": aj, "pos": lj}));
            ("line", anchor.clone(), anchor)
        } else {
            let unit = match clicks {
                _ if mods.command => "document",
                3.. => "document",
                2 => "paragraph",
                _ => "line",
            };
            let _ = app.run("caret.set", json!({"pos": lj}));
            let id = match unit {
                "document" => "select.all",
                "paragraph" => "select.paragraph",
                _ => "select.line",
            };
            let params = if id == "select.all" { json!({"whole": true}) } else { json!({}) };
            let _ = app.run(id, params);
            let (start, end) = app.session.sel.ordered();
            (unit, start, end)
        };
        app.canvas.unit_drag = Some(UnitDrag { unit, from_bar: true, clicks, start, end, last: line });
        app.canvas.dragging = true;
        return true;
    }
    let Some(pos) = layout.hit(page, x, y, story) else { return true };
    // Ctrl/⌘+click follows a hyperlink.
    if mods.command
        && let Some(link) = link_under(app, layout, page, x, y, &pos)
    {
        follow_link(app, link);
        return true;
    }
    // A press on the selected text holds it: a drag moves it, a click puts the caret there (#2449).
    if clicks == 1
        && story == app.session.sel.focus.story
        && super::text_drop::picks_up(mods, super::text_drop::mac(app))
        && super::text_drop::on_selected_text(app, layout, page, x, y)
    {
        super::text_drop::hold(app, pos, page, mods);
        return true;
    }
    let pj = serde_json::to_value(&pos).unwrap_or_default();
    // Alt+drag selects a column (block) of text.
    if mods.alt && !mods.shift && !mods.command {
        let _ = app.run("caret.set", json!({"pos": pj}));
        app.session.set_page_hint(page);
        app.canvas.column_drag = Some(((page, x, y), (page, x, y)));
        app.canvas.dragging = true;
        return true;
    }
    app.canvas.column_drag = None;
    let previous_story = app.session.sel.focus.story;
    let _ = app.run("caret.set", json!({"pos": pj, "extend": mods.shift}));
    // Open Shape Format on entry when it has a target. Further clicks keep a tab the user chose.
    if !mods.shift
        && !mods.command
        && app.session.sel.focus.story != previous_story
        && in_text_box(app)
        && crate::ribbon::has_shape_selected(&app.session)
    {
        app.ui.tab = "Shape Format".into();
    }
    // Double-click selects a word, triple-click a paragraph, Ctrl/⌘+click a sentence; holding
    // the button and dragging then extends by whole units (Word, #549).
    let unit = match clicks {
        _ if mods.shift => None,
        3 if !hf_switch => Some("paragraph"),
        2 if !hf_switch => Some("word"),
        1 if mods.command => Some("sentence"),
        _ => None,
    };
    if let Some(unit) = unit {
        let _ = app.run(&format!("select.{unit}"), json!({}));
        let (start, end) = app.session.sel.ordered();
        app.canvas.unit_drag = Some(UnitDrag { unit, from_bar: false, clicks, start, end, last: pos });
    }
    app.session.set_page_hint(page);
    app.canvas.dragging = true;
    // Format painter applies on mouse up
    false
}

/// The header or footer text box under the point, when `story` is in a header or footer (or a text
/// box there): `DocLayout::story_at` leaves header and footer objects out.
pub(super) fn header_footer_box_under(app: &WordApp, layout: &DocLayout, page: usize, x: f32, y: f32, story: StoryRef) -> Option<StoryRef> {
    let host = if part_kind(app, story) == Some(PartKind::TextBox) { text_box_host(app, layout).unwrap_or(StoryRef::Body) } else { story };
    let in_hf = matches!(part_kind(app, host), Some(PartKind::Header | PartKind::Footer));
    if in_hf { layout.header_footer_text_box_at(page, x, y).map(StoryRef::Part) } else { None }
}

fn pointer_story(app: &WordApp, layout: &DocLayout, page: usize, x: f32, y: f32, story: StoryRef) -> StoryRef {
    let is_note = |s| matches!(part_kind(app, s), Some(PartKind::Footnote | PartKind::Endnote));
    let is_box = |s| part_kind(app, s) == Some(PartKind::TextBox);
    let host = if is_box(story) { text_box_host(app, layout).unwrap_or(StoryRef::Body) } else { story };
    let in_hf = matches!(part_kind(app, host), Some(PartKind::Header | PartKind::Footer));
    let hf_box = header_footer_box_under(app, layout, page, x, y, story);
    match (hf_box, layout.story_at(page, x, y)) {
        (Some(b), _) => b,
        (None, Some(s)) if is_note(s) => s,
        (None, Some(s)) if is_box(s) && !in_hf => s,
        (None, Some(StoryRef::Body)) if is_note(story) => StoryRef::Body,
        (None, None) if is_note(story) && above_note(layout, page, x, y, story) => StoryRef::Body,
        _ if is_box(story) => host,
        _ => story,
    }
}

/// Whether (x, y) on `page`, on no story's text, lies above the text of `note` on that page and
/// there is body text there: blank space beside or below the body text, which is the body's, as the
/// notes sit below the body. Blank space beside or between the note's own lines stays the note's.
fn above_note(layout: &DocLayout, page: usize, x: f32, y: f32, note: StoryRef) -> bool {
    // The note's topmost line on the page: the one nearest the page's top-left corner.
    let note_top = layout.hit(page, 0.0, 0.0, note).and_then(|pos| layout.caret_on(&pos, page)).filter(|c| c.page == page).map(|c| c.top);
    note_top.is_none_or(|top| y < top - 2.0) && layout.hit(page, x, y, StoryRef::Body).is_some()
}

/// A release that completes a multi-click. The press already selected the word or paragraph (and a
/// drag may have grown it). `false` for a plain click or drag.
fn handle_completed_click(app: &mut WordApp, pointer: &PagePointer<'_>) -> bool {
    let PagePointer { layout, page, x, y, story, clicks, .. } = *pointer;
    let released_clicks = if clicks >= 2 { clicks } else { 0 };
    if released_clicks > 0 && app.canvas.unit_drag.as_ref().is_some_and(|d| d.clicks == released_clicks) {
        let selected = app.canvas.dragging;
        app.canvas.unit_drag = None;
        app.canvas.dragging = false;
        // Double-clicking a word (or triple-clicking a paragraph) with the Format Painter armed
        // paints it, as dragging across it does (#4410).
        apply_format_painter(app, selected);
        return true;
    }
    // Double-click in the header/footer area edits it (creating it when the page has none, #960);
    // double-click in the body leaves it. Print Layout only: the other views show no margins.
    let hf_zone = if app.session.view.mode == wordcraft_layout::ViewMode::Print && !app.session.view.read_mode {
        layout.header_footer_zone(page, y)
    } else {
        None
    };
    let hf_enter = enters_header_footer(app, story, hf_zone);
    if clicks == 2 {
        // Its first press already moved into the header/footer and placed the caret.
        if app.canvas.hf_press_switched {
            return true;
        }
        if let Some((_, header)) = hf_zone
            && hf_enter
        {
            let id = if header { "insert.editHeader" } else { "insert.editFooter" };
            if app.run(id, json!({ "page": page })).is_ok()
                && let Some(pos) = app.session.layout().hit(page, x, y, app.session.sel.focus.story)
            {
                app.session.set_selection(wordcraft_engine::Selection::caret(pos));
            }
            return true;
        }
        if double_click_leaves(app, story) && hf_zone.is_none() {
            let _ = app.run("insert.closeHeader", json!({}));
            if let Some(pos) = layout.hit(page, x, y, StoryRef::Body) {
                app.session.set_selection(wordcraft_engine::Selection::caret(pos));
            }
            return true;
        }
        // Double-click a field showing its code: edit the code.
        if let Some(pos) = layout.hit(page, x, y, story)
            && let Some(field) = field_showing_code(app, &pos)
        {
            app.session.set_selection(wordcraft_engine::Selection::caret(field));
            let _ = app.run("fields.setCode", json!({}));
            return true;
        }
        let _ = app.run("select.word", json!({}));
        // Shift+double-click made no unit drag above, but it selected a word all the same: the
        // armed Format Painter paints it (#1455) and highlighter mode highlights it.
        apply_format_painter(app, true);
        return true;
    }
    if clicks >= 3 {
        let _ = app.run("select.paragraph", json!({"cell": true}));
        apply_format_painter(app, true);
        return true;
    }
    false
}

/// A press the equation or the outline takes whole.
fn skip_equation_or_outline(app: &mut WordApp, pointer: &PagePointer<'_>) -> bool {
    let PagePointer { layout, page, x, y, story, clicks } = *pointer;
    // Inside an equation, clicks place the caret in it (and double-clicks don't select words).
    if clicks >= 2 && layout.equation_hit(page, x, y, story).is_some() {
        return true;
    }
    // Outline view: a paragraph's symbol selects it with what is under it; a double-click
    // expands or collapses the heading.
    if app.session.view.mode == wordcraft_layout::ViewMode::Outline
        && let Some(block) = layout.outline_symbol_at(page, x, y)
    {
        if clicks >= 2 {
            let _ = app.run("outline.toggle", json!({ "block": block }));
        } else {
            let _ = app.run("outline.selectSubtree", json!({ "block": block }));
            app.session.set_page_hint(page);
        }
        return true;
    }
    false
}
