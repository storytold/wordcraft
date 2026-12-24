//! Content controls on the page: the frame and title tab of the control the caret is in (every
//! control in Design Mode), check boxes that tick on click, and the list or calendar of a
//! drop-down, combo box or date picker. Everything ends in a `developer.*` command.

use craft::behavior::kurbo::Point;
use craft::behavior::{CursorIcon, HitLevel, HitPriority, HitShape, Metrics, PartKey, PartRef, PointerButton, PressPhase, Sense};
use craft::pages::ui::PageBody;
use craft::ui::buttons::Button;
use craft::ui::contract::overlay::Anchor;
use craft::ui::contract::{
    Access, Bind, Common, Component, Cx, Entry, MeasureCx, Name, NoValue, Outcome, PaintUi, PartsCx, Pointer as _, Props as _, Role, Show as _,
    ShowContainer as _, Trigger,
};
use craft::ui::menu::Menu;
use craft::ui::pickers::{Calendar, CalendarView, DatePrecision, PickedDate};
use craft::ui::popover::Popover;
use craft::ui::primitives::{PaintShape, StrokeWidth, TextRun};
use craft::ui::runtime::commands::FireSource;
use craft::ui::runtime::env::{Env, Label};
use craft::ui::style::{ComponentStyle, Flags, StyleColor, StyleCx, TypeRole};
use egui::{CornerRadius, Rect, Response, Ui, Vec2, pos2, vec2};
use serde_json::json;
use wordcraft_doc::control::{ControlKind, ControlRange};
use wordcraft_doc::legacy_form::LegacyForm;
use wordcraft_doc::para::OBJ;
use wordcraft_doc::{InlineObject, Pos, StoryRef};
use wordcraft_layout::DocLayout;

use crate::WordApp;

/// Most controls framed at once (Design Mode in a long form).
const MAX_FRAMED: usize = 400;

/// A check box's part: `CHECK.at(i)`.
const CHECK: PartKey = PartKey::new("check");
/// The list or calendar button of the control the caret is in.
const BUTTON: PartKey = PartKey::new("button");

/// The open list or calendar of the window's caret control, kept in `CanvasState::control_popup` while it is open.
#[derive(Clone, Debug)]
pub(crate) struct ControlPopup {
    /// Content start of the control it belongs to.
    pub(crate) at: Pos,
    /// The document it was opened in: a document switch closes it.
    pub(crate) document: u64,
    /// Calendar page shown, for a date control.
    pub(crate) view: Option<CalendarView>,
}

/// Whether a control's list or calendar is open.
#[cfg(test)]
pub(crate) fn popup_open(app: &WordApp) -> bool {
    app.canvas.control_popup.is_some()
}

/// The control's content on screen, one rect per page it is on; an empty control's caret.
fn frames(app: &WordApp, layout: &DocLayout, body: &PageBody<'_>, r: &ControlRange) -> Vec<Rect> {
    let a = r.content_start();
    let mut out = spans(app, layout, body, &a, &r.end);
    if out.is_empty()
        && let Some(c) = layout.caret_on(&a, app.session.page_hint)
        && let Some(page) = body.pages.iter().find(|p| p.page == c.page)
    {
        let top = page.to_screen(Point::new(f64::from(c.x), f64::from(c.top)));
        out.push(Rect::from_min_size(top, vec2(0.0, c.height * page.scale as f32)));
    }
    out
}

/// The text from `a` to `end` on screen, one rect per page it is on; none for text not drawn
/// (hidden, or on a page not shown).
fn spans(app: &WordApp, layout: &DocLayout, body: &PageBody<'_>, a: &Pos, end: &Pos) -> Vec<Rect> {
    let mut out: Vec<(usize, Rect)> = Vec::new();
    for (pi, sr) in layout.selection_rects(&app.session.doc, a, end, app.session.page_hint) {
        let Some(page) = body.pages.iter().find(|p| p.page == pi) else { continue };
        let at = |x: f32, y: f32| page.to_screen(Point::new(f64::from(x), f64::from(y)));
        let s = Rect::from_two_pos(at(sr.x, sr.y), at(sr.x + sr.w, sr.y + sr.h));
        match out.iter_mut().find(|(p, _)| *p == pi) {
            Some((_, u)) => *u = u.union(s),
            None => out.push((pi, s)),
        }
    }
    out.into_iter().map(|(_, r)| r).collect()
}

/// One framed control: its content rects on screen, one per page, and its title tab.
struct ControlFrame {
    rects: Vec<Rect>,
    title: String,
    current: bool,
}

struct CheckTarget {
    rect: Rect,
    checked: bool,
    /// Whether a click can change it (the access tree says so); a refused one is still a target,
    /// so a click shows why in the status bar.
    enabled: bool,
    radio: Option<RadioAccess>,
}

struct RadioAccess {
    label: String,
    locked: bool,
}

/// The sizes and colours of the content controls' frames, tabs and list button.
#[derive(Clone, Debug, PartialEq, ComponentStyle)]
pub(crate) struct ContentControlsStyle {
    #[style(metrics)]
    metrics: Metrics,
    /// How far a frame stands off its content.
    margin: f32,
    /// The tab's height and the list button's width.
    tab_height: f32,
    /// The tab's text inset.
    pad: f32,
    radius: f32,
    arrow_width: f32,
    arrow_height: f32,
    line: StyleColor,
    accent: StyleColor,
    soft: StyleColor,
    strong: StyleColor,
    on_strong: StyleColor,
    ink: StyleColor,
}

/// A frame's rect grown by the margin.
fn grown(r: Rect, style: &ContentControlsStyle) -> Rect {
    r.expand(style.margin)
}

/// The list button hanging at the right of the last rect of the current control.
fn button_rect(last: Rect, style: &ContentControlsStyle) -> Rect {
    let g = grown(last, style);
    Rect::from_min_size(pos2(g.max.x, g.min.y), vec2(style.tab_height, g.height().max(style.tab_height)))
}

fn clicked(phase: &PressPhase) -> bool {
    matches!(phase, PressPhase::Release { start, click: true, .. } if start.button == PointerButton::Primary)
}

/// The frames and title tabs of the content controls, their check boxes and the list or date button of the control
/// the caret is in. The check boxes and the button are parts, so a press on one never reaches the page tool, and it
/// keeps the page's keyboard focus: a list or calendar opened from the page gives the focus back to it as it closes.
#[derive(craft::ui::contract::Component, craft::ui::contract::Props)]
#[component(canvas_control)]
struct ContentControls<'a> {
    #[common]
    common: Common,
    frames: &'a [ControlFrame],
    checks: &'a [CheckTarget],
    /// The last content rect of the control that has a list or calendar button.
    button: Option<Rect>,
    toggled: Option<usize>,
    opened: bool,
    button_at: Option<Rect>,
}

impl<'a> ContentControls<'a> {
    fn new(label: impl Into<Label>, frames: &'a [ControlFrame], checks: &'a [CheckTarget], button: Option<Rect>) -> Self {
        ContentControls { common: Common::new(), frames, checks, button, toggled: None, opened: false, button_at: None }.label(label)
    }
}

/// What the controls report: the check box clicked, whether the list button was clicked, and where the button is.
struct ContentControlsOutput {
    response: Response,
    toggled: Option<usize>,
    opened: bool,
    button: Option<Rect>,
}

impl Outcome for ContentControlsOutput {
    type Value = NoValue;

    fn response(&self) -> &Response {
        &self.response
    }
}

impl Component for ContentControls<'_> {
    const ROLE: Role = Role::GROUP;
    const OVERLAYS: bool = false;
    type Style = ContentControlsStyle;
    type Output = ContentControlsOutput;

    fn style(cx: &StyleCx<'_>, _: ContentControlsStyleKey) -> ContentControlsStyle {
        let t = cx.tokens;
        ContentControlsStyle {
            metrics: Metrics::new(),
            margin: t.space.gap.tight,
            tab_height: t.size.control.sm,
            pad: t.space.pad.chip,
            radius: t.shape.radius.sm,
            arrow_width: t.size.icon.sm,
            arrow_height: t.size.handle.sm,
            line: cx.color(t.color.overlay.line),
            accent: cx.color(t.color.accent.solid),
            soft: cx.color(t.color.accent.soft),
            strong: cx.color(t.color.accent.strong),
            on_strong: cx.color(t.color.text.on_strong),
            ink: cx.color(t.color.text.normal),
        }
    }

    fn measure(&mut self, _: &MeasureCx<'_, Self>) -> Vec2 {
        Vec2::ZERO
    }

    fn parts(&mut self, _rect: Rect, cx: &mut PartsCx<'_, Self>) {
        let handle = HitPriority::new(HitLevel::Handle, 0);
        for (i, target) in self.checks.iter().enumerate() {
            cx.part(CHECK.at(i as u64), HitShape::Rect(grown(target.rect, cx.style)))
                .sense(Sense::CLICK | Sense::KEEP_FOCUS)
                .priority(handle)
                .cursor(CursorIcon::PointingHand)
                .pointer_only("Developer > Check Box ticks the control the caret is in");
        }
        if let Some(b) = self.button.map(|last| button_rect(last, cx.style)) {
            cx.part(PartRef::from(BUTTON), HitShape::Rect(b))
                .sense(Sense::CLICK | Sense::KEEP_FOCUS)
                .priority(handle)
                .cursor(CursorIcon::PointingHand)
                .pointer_only("Developer > Choose Item and Set Date run the same commands");
        }
    }

    fn update(&mut self, cx: &mut Cx<'_, Self>) {
        self.button_at = self.button.map(|last| button_rect(last, cx.style));
        for (i, target) in self.checks.iter().enumerate() {
            let part = CHECK.at(i as u64);
            let primary_click = cx.part_if_declared(part).is_some_and(|r| clicked(&r.press.phase));
            // A screen reader's Click ticks a box as a pointer click does; only a locked radio
            // choice ignores it.
            let access_click =
                !target.radio.as_ref().is_some_and(|radio| radio.locked) && matches!(cx.part_activated(part), Some(FireSource::Access));
            if primary_click || access_click {
                self.toggled = Some(i);
            }
        }
        if cx.part_if_declared(PartRef::from(BUTTON)).is_some_and(|r| clicked(&r.press.phase)) {
            self.opened = true;
        }
    }

    fn paint(&mut self, ui: &mut PaintUi<'_>, cx: &Cx<'_, Self>) {
        let draw = ui.draw();
        let style = cx.style;
        let corner = CornerRadius::from(style.radius);
        for f in self.frames {
            let color = if f.current { style.accent } else { style.line };
            for r in &f.rects {
                draw.stroke(&PaintShape::Rect(grown(*r, style), corner), StrokeWidth::Thin, color);
            }
            let Some(first) = f.rects.first().map(|r| grown(*r, style)) else { continue };
            if f.title.is_empty() {
                continue;
            }
            let (fill, ink) = if f.current { (style.strong, style.on_strong) } else { (style.soft, style.accent) };
            let run = TextRun::new(f.title.as_str()).role(TypeRole::Caption).color(ink);
            let width = (draw.layout(&run, f32::INFINITY).galley.size().x + 2.0 * style.pad).min(cx.rect.width());
            let tab = Rect::from_min_size(pos2(first.min.x, first.min.y - style.tab_height), vec2(width, style.tab_height));
            draw.fill(&PaintShape::Rect(tab, corner), fill);
            draw.text(tab.shrink2(vec2(style.pad, 0.0)), &run);
        }
        if let Some(b) = self.button_at {
            draw.fill(&PaintShape::Rect(b, corner), style.soft);
            draw.stroke(&PaintShape::Rect(b, corner), StrokeWidth::Thin, style.accent);
            let (c, w, h) = (b.center(), style.arrow_width / 2.0, style.arrow_height / 2.0);
            draw.fill(&PaintShape::Polygon(vec![pos2(c.x - w, c.y - h), pos2(c.x + w, c.y - h), pos2(c.x, c.y + h)]), style.ink);
        }
    }

    fn access(&self, access: &mut Access, _: &Cx<'_, Self>) {
        for (i, target) in self.checks.iter().enumerate() {
            let part = CHECK.at(i as u64);
            if let Some(radio) = &target.radio {
                let node = access.node(part, Role::RADIO_BUTTON);
                node.name = Name::Text(radio.label.clone());
                node.flags.set(Flags::CHECKED, target.checked);
                node.enabled = !radio.locked;
            } else {
                let node = access.node(part, Role::CHECK_BOX);
                node.name = Name::Text(tl!("Check box").to_string());
                node.flags.set(Flags::CHECKED, target.checked);
                node.enabled = target.enabled;
            }
        }
        if self.button.is_some() {
            access.node(PartRef::from(BUTTON), Role::BUTTON).name = Name::Text(tl!("Choose item").to_string());
        }
    }

    fn finish(self, cx: Cx<'_, Self>) -> ContentControlsOutput {
        ContentControlsOutput { response: cx.response.clone(), toggled: self.toggled, opened: self.opened, button: self.button_at }
    }
}

/// Every legacy form check box in `story` drawn as a box, in order: where it is and whether it is
/// ticked. With field codes shown (`field_codes`), a field showing its code is drawn as text, as
/// layout draws it, so it is left out.
fn legacy_check_boxes(doc: &wordcraft_doc::Document, story: StoryRef, field_codes: bool) -> Vec<(Pos, bool)> {
    let mut out = Vec::new();
    for path in doc.para_paths(story) {
        let Some(para) = doc.para(story, &path) else { continue };
        for (off, object) in para.objects_with_offsets() {
            if let InlineObject::Field { form, code, .. } = object
                && *code == field_codes
                && let Some(LegacyForm::CheckBox { checked, .. }) = LegacyForm::parse(form)
            {
                out.push((Pos::new(story, path.clone(), off), checked));
            }
        }
    }
    out
}

/// Draws the frames and title tabs, ticks check boxes on a click and runs the list or calendar
/// of the current control (inside the canvas body, after the selection).
pub(crate) fn show(app: &mut WordApp, ui: &mut Ui, layout: &DocLayout, body: &PageBody<'_>) {
    let story = app.session.sel.focus.story;
    let current = app.session.doc.control_at(&app.session.sel.focus);
    let design = app.session.view.design_mode;
    let document = app.session.document_id();
    // A document switch, or the caret leaving the control, closes the popup.
    if app.canvas.control_popup.as_ref().is_some_and(|p| p.document != document || current.as_ref().is_none_or(|c| c.content_start() != p.at)) {
        app.canvas.control_popup = None;
    }
    let mut shown: Vec<ControlRange> =
        if design { app.session.doc.control_ranges(story).into_iter().take(MAX_FRAMED).collect() } else { current.clone().into_iter().collect() };
    // Check boxes are clickable wherever they are, framed or not.
    let all = if design { shown.clone() } else { app.session.doc.control_ranges(story) };
    let mut checks = Vec::new();
    // What the toggle refuses, gathered once for every box shown; a refused box is reported as
    // not changeable.
    let edits = wordcraft_engine::cmd::controls::CheckBoxEdits::of(&app.session, story);
    let mut check_at = Vec::new();
    for r in all.iter().filter(|r| matches!(r.control.kind, ControlKind::CheckBox { .. })).take(MAX_FRAMED) {
        if let Some(rect) = frames(app, layout, body, r).first().copied() {
            let checked = matches!(r.control.kind, ControlKind::CheckBox { checked: true, .. });
            let radio = r.control.radio_state().map(|_| RadioAccess {
                label: if r.control.title.is_empty() { tl!("Radio choice").to_string() } else { r.control.title.clone() },
                locked: !r.control.lock.can_edit(),
            });
            let enabled = edits.allows(&r.content_start(), &r.end, false);
            checks.push(CheckTarget { rect, checked, enabled, radio });
            check_at.push(r.content_start());
        }
    }
    // Legacy form check boxes (`FORMCHECKBOX` fields) tick on a click too.
    // The limit counts the boxes on the pages shown, so a box after the first few hundred in a
    // long form still takes a click.
    for (at, checked) in legacy_check_boxes(&app.session.doc, story, app.session.view.field_codes) {
        if checks.len() >= MAX_FRAMED {
            break;
        }
        let end = Pos { off: at.off + OBJ.len_utf8(), ..at.clone() };
        if let Some(rect) = spans(app, layout, body, &at, &end).into_iter().find(|r| r.width() > 0.0) {
            let enabled = edits.allows(&at, &end, true);
            checks.push(CheckTarget { rect, checked, enabled, radio: None });
            check_at.push(at);
        }
    }
    shown.sort_by_key(|r| r.depth);
    let mut framed = Vec::new();
    // The list/calendar button sits at the right of the current control. With a table tool on, the pen
    // owns the pointer, so no button takes the press.
    let mut button: Option<(Rect, ControlRange)> = None;
    for r in &shown {
        let is_current = current.as_ref().is_some_and(|c| c.start == r.start);
        let rects = frames(app, layout, body, r);
        // The title tab above the first line (its tag in Design Mode when it has no title).
        let title = if r.control.title.is_empty() && design { r.control.tag.clone() } else { r.control.title.clone() };
        if is_current
            && app.canvas.table_tool.is_none()
            && matches!(r.control.kind, ControlKind::ComboBox { .. } | ControlKind::DropDown { .. } | ControlKind::Date { .. })
            && let Some(last) = rects.last()
        {
            button = Some((*last, r.clone()));
        }
        framed.push(ControlFrame { rects, title, current: is_current });
    }
    let out =
        ContentControls::new(tl!("Content controls").to_string(), &framed, &checks, button.as_ref().map(|(last, _)| *last)).show_at(ui, body.rect);
    // The pointer parts preserve the caret. Give the page focus before a popup opens so closing it
    // returns to the page even when another field had the keyboard before the click.
    if (out.toggled.is_some() || out.opened) && !app.canvas.focused(ui.ctx()) {
        app.canvas.focus_page(ui.ctx());
    }
    if let Some(at) = out.toggled.and_then(|i| check_at.get(i)) {
        let at = serde_json::to_value(at).unwrap_or_default();
        let _ = app.run("developer.toggleCheckBox", json!({"at": at}));
    }
    let Some((_, range)) = button else {
        app.canvas.control_popup = None;
        return;
    };
    if out.opened {
        app.canvas.control_popup =
            if app.canvas.control_popup.is_some() { None } else { Some(ControlPopup { at: range.content_start(), document, view: None }) };
    }
    let (Some(popup), Some(anchor)) = (app.canvas.control_popup.clone(), out.button) else {
        app.canvas.control_popup = None;
        return;
    };
    let at = serde_json::to_value(&popup.at).unwrap_or_default();
    let mut open = true;
    match &range.control.kind {
        ControlKind::ComboBox { items, .. } | ControlKind::DropDown { items, .. } => {
            let entries: Vec<Entry<usize>> = items.iter().enumerate().map(|(i, item)| Entry::new(i, item.display.clone())).collect();
            let shown = Menu::new(tl!("Choose item").to_string())
                .open(Bind::bound(&mut open))
                .opened_by(&out.response, Trigger::Manual)
                .anchor(Anchor::Rect(anchor))
                .pick(ui, &entries);
            if let Some(index) = shown.picked {
                let _ = app.run("developer.chooseItem", json!({"at": at, "index": index}));
                open = false;
            }
        }
        ControlKind::Date { .. } => {
            let (y, m, d) = today();
            let now = PickedDate::day(y as i32, m as u8, d as u8);
            let value = date_of(app, &popup.at).map(|(y, m, d)| PickedDate::day(y as i32, m as u8, d as u8));
            let dates = Env::of(ui).dates();
            let mut view = popup.view.unwrap_or_else(|| CalendarView::open(value, Some(now), &[DatePrecision::Day], &dates));
            let mut picked = None;
            Popover::new(tl!("Choose date").to_string(), Bind::bound(&mut open))
                .opened_by(&out.response)
                .overlay(|overlay| overlay.opener_anchor(Anchor::Rect(anchor)))
                .show(ui, |ui, _| {
                    let shown = Calendar::new(tl!("Calendar").to_string(), view, value).today(now).show(ui);
                    if let Some(moved) = shown.moved {
                        view = moved;
                    }
                    picked = picked.or(shown.picked);
                    if Button::new(tl!("Today").to_string()).show(ui).clicked() {
                        picked = Some(now);
                    }
                });
            if let Some(p) = app.canvas.control_popup.as_mut() {
                p.view = Some(view);
            }
            if let Some(day) = picked {
                let _ = app.run("developer.setDate", json!({"at": at, "date": day.iso()}));
                open = false;
            }
        }
        _ => open = false,
    }
    if !open {
        app.canvas.control_popup = None;
    }
}

fn date_of(app: &WordApp, at: &Pos) -> Option<(i64, u32, u32)> {
    let r = app.session.doc.control_at(at)?;
    match &r.control.kind {
        ControlKind::Date { full_date, .. } => wordcraft_engine::cmd::controls::parse_date(full_date),
        _ => None,
    }
}

fn today() -> (i64, u32, u32) {
    // The local day, as Word's date picker shows it (#1707).
    let (y, m, d, ..) = wordcraft_engine::cmd::local_now();
    (y, m, d)
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::kittest::{NodeT, Queryable};

    /// A harness showing a drop-down control followed by text, with the caret in the control and
    /// its list button on screen.
    fn dropdown_harness() -> egui_kittest::Harness<'static, WordApp> {
        let mut app = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), Default::default());
        app.run("text.insert", json!({"text": "tail text"})).unwrap();
        app.run("caret.docStart", json!({})).unwrap();
        app.run("developer.dropDown", json!({"items": ["A", "B"]})).unwrap();
        let h = harness(app);
        let before = h.state().session.sel.focus.clone();
        assert!(h.state().session.doc.control_at(&before).is_some(), "the caret starts in the control");
        h
    }

    /// `app` in a window, with the comments pane closed.
    fn harness(mut app: WordApp) -> egui_kittest::Harness<'static, WordApp> {
        app.run("view.commentsPane", json!({"value": false})).unwrap();
        let mut h = crate::test_harness::builder().with_size(egui::vec2(1440.0, 900.0)).with_step_dt(1.0 / 60.0).build_ui_state(
            |ui, app: &mut WordApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            app,
        );
        for _ in 0..6 {
            h.step();
        }
        h
    }

    /// Presses and releases the primary button over `at` as a person does: the pointer arrives a
    /// frame before the press, and the release is a frame of its own.
    fn click_at(h: &mut egui_kittest::Harness<'static, WordApp>, at: egui::Pos2) {
        let button = |pressed| egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() };
        h.event(egui::Event::PointerMoved(at));
        crate::test_harness::frames(h, 1);
        h.event(button(true));
        crate::test_harness::frames(h, 1);
        h.event(button(false));
        crate::test_harness::frames(h, 3);
    }

    /// Gives the page the keyboard without moving the caret.
    fn focus_page(h: &mut egui_kittest::Harness<'static, WordApp>) {
        let ctx = h.ctx.clone();
        h.state_mut().canvas.focus_page(&ctx);
        crate::test_harness::frames(h, 2);
        assert!(page_focused(h), "the page has the keyboard");
    }

    /// Whether the page has the keyboard, for the framework and in the access tree a screen reader reads.
    fn page_focused(h: &egui_kittest::Harness<'static, WordApp>) -> bool {
        let document = egui_kittest::kittest::By::new().role(egui::accesskit::Role::Canvas).label("Document");
        h.state().canvas.focused(&h.ctx) && h.query_all(document).any(|n| n.is_focused())
    }

    /// #5389: pressing a drop-down's list button opens the list and leaves the caret in the
    /// control, even when text follows the control and the button hangs over it.
    #[test]
    fn pressing_the_list_button_keeps_the_caret_in_the_control() {
        let mut h = dropdown_harness();
        h.get_by_label("Choose item").click();
        for _ in 0..3 {
            h.step();
        }
        let after = h.state().session.sel.focus.clone();
        assert!(h.state().session.doc.control_at(&after).is_some(), "the caret stays in the control");
        assert!(popup_open(h.state()), "the list is open");
    }

    /// A table tool owns the pointer: a press, drag and release that start over the list button
    /// draw a table and leave the popup closed.
    #[test]
    fn the_draw_table_tool_starts_a_stroke_over_the_list_button() {
        let mut h = dropdown_harness();
        let at = h.get_by_label("Choose item").rect().center();
        h.state_mut().canvas.table_tool = Some(crate::table_pen::TableTool::Draw);
        h.step();
        let depth = h.state().session.undo_depth();
        h.event(egui::Event::PointerMoved(at));
        h.step();
        h.event(egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed: true, modifiers: Default::default() });
        h.step();
        for i in 1..=4 {
            h.event(egui::Event::PointerMoved(at + vec2(12.0, 8.0) * i as f32));
            h.step();
        }
        h.event(egui::Event::PointerButton {
            pos: at + vec2(48.0, 32.0),
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: Default::default(),
        });
        for _ in 0..3 {
            h.step();
        }
        assert!(!popup_open(h.state()), "the press did not open the list");
        assert!(h.state().session.undo_depth() > depth, "the stroke ran table.draw");
    }

    fn focus_font_size(h: &mut egui_kittest::Harness<'static, WordApp>) {
        h.get_by_role_and_label(egui::accesskit::Role::ComboBox, "Font Size").focus();
        crate::test_harness::frames(h, 2);
        assert!(h.get_by_role_and_label(egui::accesskit::Role::ComboBox, "Font Size").is_focused(), "the ribbon field has the keyboard");
    }

    fn assert_list_close_returns_focus_to_page(h: &mut egui_kittest::Harness<'static, WordApp>) {
        let caret = h.state().session.sel.focus.clone();
        let button = h.get_by_label("Choose item").rect().center();
        click_at(h, button);
        assert!(popup_open(h.state()), "the list is open");
        assert_eq!(h.state().session.sel.focus, caret, "the list button leaves the caret in place");
        h.key_press(egui::Key::Escape);
        crate::test_harness::frames(h, 2);
        assert!(!popup_open(h.state()), "Escape closes the list");
        assert!(page_focused(h), "Escape gives the keyboard back to the page");

        click_at(h, button);
        assert!(popup_open(h.state()), "the list opens again");
        let row = h.get_by_role_and_label(egui::accesskit::Role::MenuItem, "B").rect().center();
        click_at(h, row);
        assert!(!popup_open(h.state()), "the pick closes the list");
        assert!(page_focused(h), "the pick gives the keyboard back to the page");
    }

    /// #7862 and #8407: closing the list returns focus to the page even when a ribbon field held it
    /// before the list opened. Clicking the list button still leaves the caret in place.
    #[test]
    fn closing_the_list_returns_focus_to_the_page_from_a_ribbon_field() {
        let mut h = dropdown_harness();
        focus_font_size(&mut h);
        assert_list_close_returns_focus_to_page(&mut h);
    }

    fn check_box_is_ticked(h: &egui_kittest::Harness<'static, WordApp>) -> bool {
        h.state()
            .session
            .doc
            .control_ranges(wordcraft_doc::StoryRef::Body)
            .iter()
            .any(|r| matches!(r.control.kind, ControlKind::CheckBox { checked: true, .. }))
    }

    /// #7862: a click on a check box control ticks it and leaves the keyboard with the page.
    #[test]
    fn ticking_a_check_box_leaves_the_keyboard_with_the_page() {
        let mut app = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), Default::default());
        app.run("developer.checkBox", json!({})).unwrap();
        let mut h = harness(app);
        focus_page(&mut h);
        let tick = h.get_by_role_and_label(egui::accesskit::Role::CheckBox, "Check box").rect().center();
        click_at(&mut h, tick);
        assert!(check_box_is_ticked(&h), "the click ticks the box");
        assert!(page_focused(&h), "the page keeps the keyboard");
    }

    /// A legacy form check box (a `FORMCHECKBOX` field) ticks and clears on a click, or on a screen
    /// reader's Click, as a check box control does, and says in the access tree whether it is
    /// ticked; with field codes shown it offers no box. A click did nothing.
    #[test]
    fn a_click_ticks_and_clears_a_legacy_form_check_box() {
        use egui::accesskit::{Role, Toggled};
        let mut doc = wordcraft_doc::Document::from_text("Agree");
        let form = r#"<w:ffData><w:name w:val="Check1"/><w:checkBox><w:sizeAuto/><w:default w:val="0"/></w:checkBox></w:ffData>"#.to_string();
        let field = InlineObject::Field { instr: " FORMCHECKBOX ".into(), result: String::new(), locked: false, dirty: false, code: false, form };
        doc.para_mut(StoryRef::Body, &wordcraft_doc::Path::top(0)).unwrap().insert_object(0, field, &Default::default()).unwrap();
        let mut h = harness(WordApp::new(wordcraft_engine::Session::new(doc), Default::default()));
        let ticked =
            |h: &egui_kittest::Harness<'static, WordApp>| legacy_check_boxes(&h.state().session.doc, StoryRef::Body, false).first().map(|b| b.1);
        for now in [true, false] {
            let at = h.get_by_role_and_label(Role::CheckBox, "Check box").rect().center();
            click_at(&mut h, at);
            assert_eq!(ticked(&h), Some(now), "the click turns the box {}", if now { "on" } else { "off" });
            let toggled = h.get_by_role_and_label(Role::CheckBox, "Check box").accesskit_node().toggled();
            assert_eq!(toggled, Some(if now { Toggled::True } else { Toggled::False }));
        }
        // A screen reader's Click ticks it once, as a pointer click does.
        h.get_by_role_and_label(Role::CheckBox, "Check box").click_accesskit();
        crate::test_harness::frames(&mut h, 3);
        assert_eq!(ticked(&h), Some(true), "the Click ticks the box");
        // With field codes shown the field is drawn as its code, so there is no box to click.
        h.state_mut().run("view.fieldCodes", json!({})).unwrap();
        crate::test_harness::frames(&mut h, 3);
        assert!(h.query_by_role_and_label(Role::CheckBox, "Check box").is_none(), "no box is offered over the field code");
    }

    /// A legacy check box in hidden text is not drawn, so it offers no box to click (it took the
    /// text after it before); one the toggle would refuse, while changes are tracked or in a read
    /// only document outside an exception, says in the access tree that it can't be changed.
    #[test]
    fn a_hidden_legacy_check_box_offers_no_box_and_a_refused_one_says_so() {
        use egui::accesskit::Role;
        let with_box = |hidden: bool| {
            let mut doc = wordcraft_doc::Document::from_text("Agree");
            let form = r#"<w:ffData><w:name w:val="Check1"/><w:checkBox><w:sizeAuto/><w:default w:val="0"/></w:checkBox></w:ffData>"#.to_string();
            let field = InlineObject::Field { instr: " FORMCHECKBOX ".into(), result: String::new(), locked: false, dirty: false, code: false, form };
            let props = wordcraft_doc::props::CharProps { hidden: hidden.then_some(true), ..Default::default() };
            doc.para_mut(StoryRef::Body, &wordcraft_doc::Path::top(0)).unwrap().insert_object(0, field, &props).unwrap();
            harness(WordApp::new(wordcraft_engine::Session::new(doc), Default::default()))
        };
        let h = with_box(true);
        assert!(h.query_by_role_and_label(Role::CheckBox, "Check box").is_none(), "no box over the text after a hidden one");
        let mut h = with_box(false);
        assert!(!h.get_by_role_and_label(Role::CheckBox, "Check box").accesskit_node().is_disabled());
        h.state_mut().session.doc.settings.track_changes = true;
        crate::test_harness::frames(&mut h, 3);
        assert!(h.get_by_role_and_label(Role::CheckBox, "Check box").accesskit_node().is_disabled(), "tracked, it can't be changed");
        // Read only: the box can't be changed, unless an exception the author may edit covers it.
        for covered in [false, true] {
            let mut h = with_box(false);
            let s = &mut h.state_mut().session;
            s.run("select.all", &json!({})).unwrap();
            if covered {
                s.run("review.restrict", &json!({"exception": "add"})).unwrap();
            }
            s.run("review.restrict", &json!({"mode": "readOnly"})).unwrap();
            crate::test_harness::frames(&mut h, 3);
            let disabled = h.get_by_role_and_label(Role::CheckBox, "Check box").accesskit_node().is_disabled();
            assert_eq!(disabled, !covered, "read only, {} an exception", if covered { "inside" } else { "without" });
        }
    }

    /// #11882: a screen reader learns from a check box's node whether the box is ticked.
    #[test]
    fn a_check_box_reports_in_the_access_tree_whether_it_is_ticked() {
        use egui::accesskit::{Role, Toggled};
        type Window = egui_kittest::Harness<'static, WordApp>;
        let mut app = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::from_text("One\nTwo")), Default::default());
        for (i, tag) in ["one", "two"].into_iter().enumerate() {
            app.run("caret.set", json!({"pos": Pos::body(i, 0)})).unwrap();
            app.run("developer.checkBox", json!({"tag": tag, "checked": tag == "one"})).unwrap();
        }
        let mut h = harness(app);
        let click = |h: &mut Window, i: usize| {
            let at = h.get_all_by_role_and_label(Role::CheckBox, "Check box").nth(i).unwrap().rect().center();
            click_at(h, at);
        };
        let reported = |h: &Window| -> Vec<Option<Toggled>> {
            h.get_all_by_role_and_label(Role::CheckBox, "Check box").map(|n| n.accesskit_node().toggled()).collect()
        };
        let (on, off) = (Some(Toggled::True), Some(Toggled::False));
        assert_eq!(reported(&h), [on, off], "as the document has them");
        click(&mut h, 1);
        assert_eq!(reported(&h), [on, on], "after a click on the second");
        h.state_mut().run("edit.undo", json!({})).unwrap();
        crate::test_harness::frames(&mut h, 2);
        assert_eq!(reported(&h), [on, off], "after Undo");

        // A box that refuses the click stays as it is, and says so.
        h.state_mut().run("developer.properties", json!({"control": "one", "lockEdit": true})).unwrap();
        click(&mut h, 0);
        assert_eq!(reported(&h), [on, off], "the first is locked");
        h.state_mut().run("review.restrict", json!({"mode": "readOnly"})).unwrap();
        crate::test_harness::frames(&mut h, 2);
        click(&mut h, 1);
        assert_eq!(reported(&h), [on, off], "the document is protected");
    }

    #[test]
    fn pointer_and_accesskit_clicks_select_an_imported_radio_through_one_undo_step() {
        let input = br#"<office:document xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0"
            xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0" xmlns:form="urn:oasis:names:tc:opendocument:xmlns:form:1.0"
            xmlns:draw="urn:oasis:names:tc:opendocument:xmlns:drawing:1.0" xmlns:svg="urn:oasis:names:tc:opendocument:xmlns:svg-compatible:1.0"
            office:mimetype="application/vnd.oasis.opendocument.text" office:version="1.3">
            <office:body><office:text><office:forms><form:form form:name="Form">
                <form:radio form:id="north" form:name="Direction" form:label="North" form:selected="true" form:current-selected="false"/>
                <form:radio form:id="south" form:name="Direction" form:label="South" form:selected="false" form:current-selected="true"/>
            </form:form></office:forms><text:p><draw:control text:anchor-type="as-char" draw:control="north"/></text:p>
            <text:p><draw:control text:anchor-type="as-char" draw:control="south"/></text:p></office:text></office:body></office:document>"#;
        let document = wordcraft_engine::io::open_bytes("choices.fodt", input).unwrap();
        let app = WordApp::new(wordcraft_engine::Session::new(document), Default::default());
        let mut h = harness(app);
        focus_page(&mut h);
        let north = h.get_by_role_and_label(egui::accesskit::Role::RadioButton, "North").rect().center();
        let check = |h: &egui_kittest::Harness<'static, WordApp>, selected: &str| {
            let node = h.get_by_role_and_label(egui::accesskit::Role::RadioButton, selected);
            assert_eq!(node.accesskit_node().toggled(), Some(egui::accesskit::Toggled::True));
            let other = h.get_by_role_and_label(egui::accesskit::Role::RadioButton, if selected == "North" { "South" } else { "North" });
            assert_eq!(other.accesskit_node().toggled(), Some(egui::accesskit::Toggled::False));
            let ranges = h.state().session.doc.control_ranges(wordcraft_doc::StoryRef::Body);
            let checked: Vec<_> = ranges.iter().filter(|r| matches!(r.control.kind, ControlKind::CheckBox { checked: true, .. })).collect();
            assert_eq!(checked.len(), 1);
            assert_eq!(checked[0].control.title, selected);
        };
        check(&h, "South");
        let depth = h.state().session.undo_depth();

        h.event(egui::Event::PointerMoved(north));
        h.step();
        for pressed in [true, false] {
            h.event(egui::Event::PointerButton { pos: north, button: egui::PointerButton::Secondary, pressed, modifiers: Default::default() });
            h.step();
        }
        check(&h, "South");
        assert_eq!(h.state().session.undo_depth(), depth);
        h.key_press(egui::Key::Escape);
        crate::test_harness::frames(&mut h, 2);

        click_at(&mut h, north);
        check(&h, "North");
        assert!(page_focused(&h));
        assert_eq!(h.state().session.undo_depth(), depth + 1);
        h.state_mut().run("edit.undo", json!({})).unwrap();
        crate::test_harness::frames(&mut h, 2);
        check(&h, "South");

        focus_font_size(&mut h);
        h.get_by_role_and_label(egui::accesskit::Role::RadioButton, "North").click_accesskit();
        crate::test_harness::frames(&mut h, 3);
        check(&h, "North");
        assert!(page_focused(&h));
        assert_eq!(h.state().session.undo_depth(), depth + 1);
        h.state_mut().run("edit.undo", json!({})).unwrap();
        crate::test_harness::frames(&mut h, 2);
        check(&h, "South");
    }

    /// Verifies that a real key reaches the document after the control's popup closes.
    fn end_key_reaches_page(h: &mut egui_kittest::Harness<'static, WordApp>) {
        assert!(page_focused(h), "the page has the keyboard");
        let end = h.state().session.doc.end_of(wordcraft_doc::StoryRef::Body);
        assert_ne!(h.state().session.sel.focus, end, "the trailing text leaves room for the caret to move");
        h.key_press(egui::Key::End);
        crate::test_harness::frames(h, 2);
        assert_eq!(h.state().session.sel.focus, end, "the next key moves the document caret");
    }

    /// #9420: the list also returns the keyboard when the page already had it before opening.
    #[test]
    fn closing_the_list_returns_focus_to_the_already_focused_page() {
        for choose_item in [false, true] {
            let mut h = dropdown_harness();
            focus_page(&mut h);
            let story = wordcraft_doc::StoryRef::Body;
            let original = h.state().session.doc.plain_text(story);
            let caret_before = h.state().session.sel.focus.clone();
            let button = h.get_by_label("Choose item").rect().center();
            click_at(&mut h, button);
            assert!(popup_open(h.state()), "the list is open");
            assert_eq!(h.state().session.sel.focus, caret_before, "opening the list leaves the caret in place");

            if choose_item {
                let row = h.get_by_role_and_label(egui::accesskit::Role::MenuItem, "B").rect().center();
                click_at(&mut h, row);
                assert_eq!(h.state().session.doc.plain_text(story), "Btail text", "the pick changes the list value");
            } else {
                h.key_press(egui::Key::Escape);
                crate::test_harness::frames(&mut h, 2);
                assert_eq!(h.state().session.doc.plain_text(story), original, "Escape keeps the list value");
            }

            assert!(!popup_open(h.state()), "the list is closed");
            end_key_reaches_page(&mut h);
        }
    }

    /// #9384: the calendar uses a popover and gives the document the keyboard after a pick.
    #[test]
    fn closing_the_calendar_returns_focus_to_the_page_from_a_ribbon_field() {
        let mut app = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), Default::default());
        app.run("text.insert", json!({"text": "tail text"})).unwrap();
        app.run("caret.docStart", json!({})).unwrap();
        app.run("developer.datePicker", json!({"date": "2000-01-15", "format": "yyyy-MM-dd"})).unwrap();
        let mut h = harness(app);
        focus_font_size(&mut h);
        let story = wordcraft_doc::StoryRef::Body;
        let opener = h.get_by_label("Choose item").rect().center();
        click_at(&mut h, opener);
        assert!(popup_open(h.state()), "the calendar is open");
        assert_eq!(h.state().session.doc.plain_text(story), "2000-01-15tail text", "the date starts at the fixture value");
        let today_button = h.get_by_label("Today").rect().center();
        let text_for_today = || {
            let (year, month, day) = today();
            format!("{year:04}-{month:02}-{day:02}tail text")
        };
        // The button uses the date of its click frame, which can cross local midnight.
        let before_click = text_for_today();
        click_at(&mut h, today_button);
        let after_click = text_for_today();
        assert!(!popup_open(h.state()), "picking Today closes the calendar");
        let text = h.state().session.doc.plain_text(story);
        assert_ne!(text, "2000-01-15tail text", "the pick changes the date");
        assert!(text == before_click || text == after_click, "Today picked {text:?}; expected {before_click:?} or {after_click:?}");
        end_key_reaches_page(&mut h);
    }

    /// #9384: the check box also takes the keyboard from a ribbon field.
    #[test]
    fn ticking_a_check_box_returns_focus_to_the_page_from_a_ribbon_field() {
        let mut app = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), Default::default());
        app.run("developer.checkBox", json!({})).unwrap();
        let mut h = harness(app);
        focus_font_size(&mut h);
        assert!(!check_box_is_ticked(&h), "the box starts unchecked");
        let tick = h.get_by_role_and_label(egui::accesskit::Role::CheckBox, "Check box").rect().center();
        click_at(&mut h, tick);
        assert!(check_box_is_ticked(&h), "the click ticks the box");
        assert!(page_focused(&h), "the click gives the keyboard back to the page");
    }
}
