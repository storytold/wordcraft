//! Content controls on the page: the frame and title tab of the control the caret is in (every
//! control in Design Mode), check boxes that tick on a click or Space, and the list or calendar of a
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
use serde_json::{Value, json};
use wordcraft_doc::Pos;
use wordcraft_doc::control::{ControlKind, ControlRange};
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

/// The control's content on screen, one rect per page it is on.
fn frames(app: &WordApp, layout: &DocLayout, body: &PageBody<'_>, r: &ControlRange) -> Vec<Rect> {
    let a = r.content_start();
    let mut out: Vec<(usize, Rect)> = Vec::new();
    for (pi, sr) in layout.selection_rects(&app.session.doc, &a, &r.end, app.session.page_hint) {
        let Some(page) = body.pages.iter().find(|p| p.page == pi) else { continue };
        let at = |x: f32, y: f32| page.to_screen(Point::new(f64::from(x), f64::from(y)));
        let s = Rect::from_two_pos(at(sr.x, sr.y), at(sr.x + sr.w, sr.y + sr.h));
        match out.iter_mut().find(|(p, _)| *p == pi) {
            Some((_, u)) => *u = u.union(s),
            None => out.push((pi, s)),
        }
    }
    if out.is_empty()
        && let Some(c) = layout.caret_on(&a, app.session.page_hint)
        && let Some(page) = body.pages.iter().find(|p| p.page == c.page)
    {
        let top = page.to_screen(Point::new(f64::from(c.x), f64::from(c.top)));
        out.push((c.page, Rect::from_min_size(top, vec2(0.0, c.height * page.scale as f32))));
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
    label: String,
    locked: bool,
    radio: bool,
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
                .pointer_only("Space ticks the check box the caret is at");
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
            let access_click = !target.locked && matches!(cx.part_activated(part), Some(FireSource::Access));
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
            let role = if target.radio { Role::RADIO_BUTTON } else { Role::CHECK_BOX };
            let node = access.node(part, role);
            node.name = Name::Text(target.label.clone());
            node.flags.set(Flags::CHECKED, target.checked);
            node.enabled = !target.locked;
        }
        if self.button.is_some() {
            access.node(PartRef::from(BUTTON), Role::BUTTON).name = Name::Text(tl!("Choose item").to_string());
        }
    }

    fn finish(self, cx: Cx<'_, Self>) -> ContentControlsOutput {
        ContentControlsOutput { response: cx.response.clone(), toggled: self.toggled, opened: self.opened, button: self.button_at }
    }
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
    let mut check_at = Vec::new();
    let perm_editable = matches!(app.session.doc.settings.protection.as_deref(), Some("readOnly" | "comments"))
        .then(|| wordcraft_engine::cmd::protect::editable_ranges(&app.session).unwrap_or_default());
    for r in all.iter().filter(|r| matches!(r.control.kind, ControlKind::CheckBox { .. })).take(MAX_FRAMED) {
        if let Some(rect) = frames(app, layout, body, r).first().copied() {
            let checked = matches!(r.control.kind, ControlKind::CheckBox { checked: true, .. });
            let radio = r.control.radio_state().is_some();
            let label = if !r.control.title.is_empty() {
                r.control.title.clone()
            } else if radio {
                tl!("Radio choice").to_string()
            } else {
                tl!("Check box").to_string()
            };
            let in_editable = perm_editable
                .as_ref()
                .is_none_or(|ranges| ranges.iter().any(|(start, end)| start.story == r.start.story && *start <= r.start && r.end <= *end));
            let locked = !r.control.lock.can_edit() || !in_editable;
            checks.push(CheckTarget { rect, checked, label, locked, radio });
            check_at.push(r.content_start());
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
        // The caret goes to the box, as it does to a text or list control that is clicked, so the next keys are for the
        // box and the view stays here instead of following a caret elsewhere. The toggle names the box too: a click never
        // ticks another one, wherever the caret is.
        let _ = app.run_keep_view("caret.set", json!({"pos": at}));
        let _ = toggle(app, at, WordApp::run_keep_view);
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

/// Ticks or clears the check box whose content starts at `at`, and leaves the caret in front of its mark. Choosing a radio
/// choice clears the one that was on. That can move the chosen one, if both stand in one paragraph and the two symbols
/// differ in length: it is the one of its group that is on now.
fn toggle(app: &mut WordApp, at: &Pos, run: fn(&mut WordApp, &str, Value) -> Result<Value, String>) -> Result<Value, String> {
    let controls = |app: &WordApp| app.session.doc.control_ranges(at.story).into_iter();
    let radio = controls(app).find(|r| r.content_start() == *at).and_then(|r| r.control.radio);
    let answer = run(app, "developer.toggleCheckBox", json!({"at": at}))?;
    if let Some(radio) = radio {
        let chosen = |r: &ControlRange| {
            matches!(r.control.kind, ControlKind::CheckBox { checked: true, .. })
                && r.control.radio_state().is_some_and(|state| state.form == radio.form && state.group == radio.group)
        };
        if let Some(now) = controls(app).find(chosen).map(|r| r.content_start()).filter(|now| now != at) {
            let _ = run(app, "caret.set", json!({"pos": now}));
        }
    }
    Ok(answer)
}

/// Space with the caret in front of a check box's mark, where a click on the box puts it: ticks or clears the box and
/// says so. `false` when the caret is elsewhere, and Space is typed; also behind the mark, where a click beside the box
/// puts it. A box that refuses takes the key as well, so that nothing is typed beside it.
pub(crate) fn space(app: &mut WordApp) -> bool {
    let sel = &app.session.sel;
    let at_box = |r: &ControlRange| matches!(r.control.kind, ControlKind::CheckBox { .. }) && sel.is_collapsed() && sel.focus == r.content_start();
    let Some(r) = app.session.doc.control_at(&sel.focus).filter(at_box) else { return false };
    let answer = toggle(app, &r.content_start(), WordApp::run);
    if let Some(on) = answer.ok().and_then(|state| state["checked"].as_bool()) {
        // The page has the keyboard, so a screen reader hears nothing from the box itself.
        let name = if r.control.title.is_empty() { tl!("Check box") } else { r.control.title.as_str() };
        crate::announce::say(app, format!("{name} {}", if on { tl!("On") } else { tl!("Off") }));
    }
    true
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

    /// #11893: check box controls match radio choices in the accessibility tree: titled by their
    /// title (falling back to "Check box"), toggled by assistive-technology Click, and disabled
    /// with no Click action when locked.
    #[test]
    fn check_box_access_node_uses_title_lock_and_accesskit_click() {
        use egui::accesskit::{Action, Role, Toggled};

        let mut app = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::from_text("One\nTwo")), Default::default());
        app.run("caret.set", json!({"pos": Pos::body(0, 0)})).unwrap();
        app.run("developer.checkBox", json!({"tag": "terms", "title": "Accept terms"})).unwrap();
        app.run("caret.set", json!({"pos": Pos::body(1, 0)})).unwrap();
        app.run("developer.checkBox", json!({"tag": "plain"})).unwrap();
        let mut h = harness(app);

        let terms = h.get_by_role_and_label(Role::CheckBox, "Accept terms");
        assert!(!terms.accesskit_node().is_disabled());
        assert!(terms.accesskit_node().data().supports_action(Action::Click));
        assert_eq!(terms.accesskit_node().toggled(), Some(Toggled::False));
        let plain = h.get_by_role_and_label(Role::CheckBox, "Check box");
        assert!(!plain.accesskit_node().is_disabled());
        assert!(plain.accesskit_node().data().supports_action(Action::Click));
        assert_eq!(plain.accesskit_node().toggled(), Some(Toggled::False));

        focus_font_size(&mut h);
        let depth = h.state().session.undo_depth();
        h.get_by_role_and_label(Role::CheckBox, "Accept terms").click_accesskit();
        crate::test_harness::frames(&mut h, 3);
        let terms = h.get_by_role_and_label(Role::CheckBox, "Accept terms");
        assert_eq!(terms.accesskit_node().toggled(), Some(Toggled::True));
        assert!(page_focused(&h));
        assert_eq!(h.state().session.undo_depth(), depth + 1);
        h.state_mut().run("edit.undo", json!({})).unwrap();
        crate::test_harness::frames(&mut h, 2);
        assert_eq!(h.get_by_role_and_label(Role::CheckBox, "Accept terms").accesskit_node().toggled(), Some(Toggled::False));

        h.state_mut().run("developer.properties", json!({"control": "terms", "lockEdit": true})).unwrap();
        crate::test_harness::frames(&mut h, 2);
        let locked = h.get_by_role_and_label(Role::CheckBox, "Accept terms");
        assert!(locked.accesskit_node().is_disabled(), "a locked check box is disabled in the access tree");
        assert!(!locked.accesskit_node().data().supports_action(Action::Click), "a locked check box offers no Click action");
        assert_eq!(locked.accesskit_node().toggled(), Some(Toggled::False));

        // Read-only protection disables unlocked boxes outside editable ranges too.
        h.state_mut().run("review.restrict", json!({"mode": "readOnly"})).unwrap();
        crate::test_harness::frames(&mut h, 2);
        let plain = h.get_by_role_and_label(Role::CheckBox, "Check box");
        assert!(plain.accesskit_node().is_disabled(), "read-only protection disables an unlocked check box outside editable ranges");
        assert!(!plain.accesskit_node().data().supports_action(Action::Click), "read-only protection removes Click from an uneditable box");

        // In forms mode, unlocked boxes remain enabled while locked boxes stay disabled.
        h.state_mut().run("review.restrict", json!({"stop": true})).unwrap();
        h.state_mut().run("review.restrict", json!({"mode": "forms"})).unwrap();
        crate::test_harness::frames(&mut h, 2);
        let plain = h.get_by_role_and_label(Role::CheckBox, "Check box");
        assert!(!plain.accesskit_node().is_disabled(), "forms mode keeps an unlocked check box enabled");
        assert!(plain.accesskit_node().data().supports_action(Action::Click), "forms mode keeps Click on an unlocked check box");
        let locked = h.get_by_role_and_label(Role::CheckBox, "Accept terms");
        assert!(locked.accesskit_node().is_disabled(), "forms mode keeps a locked check box disabled");
        assert!(!locked.accesskit_node().data().supports_action(Action::Click), "forms mode offers no Click on a locked check box");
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
        // Space at a choice that is on changes nothing, and is not typed.
        press_space(&mut h);
        check(&h, "North");
        assert_eq!(said(&h).as_deref(), Some("North On"));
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

    /// `text` with a check box at the end of each of `paragraphs`, on a page that has the keyboard.
    fn check_box_harness(text: &str, paragraphs: &[usize]) -> egui_kittest::Harness<'static, WordApp> {
        let mut app = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::from_text(text)), Default::default());
        for &i in paragraphs {
            app.run("caret.set", json!({"pos": Pos::body(i, 0)})).unwrap();
            app.run("caret.end", json!({})).unwrap();
            app.run("developer.checkBox", json!({})).unwrap();
        }
        let mut h = harness(app);
        focus_page(&mut h);
        h
    }

    fn click_check_box(h: &mut egui_kittest::Harness<'static, WordApp>, nth: usize) {
        let at = h.get_all_by_role_and_label(egui::accesskit::Role::CheckBox, "Check box").nth(nth).unwrap().rect().center();
        click_at(h, at);
    }

    /// Space as a keyboard sends it: the key, and its text.
    fn press_space(h: &mut egui_kittest::Harness<'static, WordApp>) {
        let key = |pressed| egui::Event::Key { key: egui::Key::Space, physical_key: None, pressed, repeat: false, modifiers: Default::default() };
        h.input_mut().events.extend([key(true), egui::Event::Text(" ".into()), key(false)]);
        crate::test_harness::frames(h, 2);
    }

    /// The text, with each check box as [ ] or [x].
    fn body(h: &egui_kittest::Harness<'static, WordApp>) -> String {
        let text = h.state().session.doc.plain_text(wordcraft_doc::StoryRef::Body);
        text.replace('\u{2610}', "[ ]").replace('\u{2612}', "[x]")
    }

    /// The announcement for screen readers.
    fn said(h: &egui_kittest::Harness<'static, WordApp>) -> Option<String> {
        let live = Some(egui::accesskit::Live::Polite);
        h.get_by(|n| n.role() == egui::accesskit::Role::Label && n.data().live() == live).accesskit_node().value()
    }

    #[test]
    fn space_after_a_click_on_a_check_box_ticks_that_box_and_leaves_the_text() {
        let mut h = check_box_harness("Keep this\nOne\nTwo", &[1, 2]);
        h.state_mut().run("select.range", json!({"anchor": Pos::body(0, 0), "focus": Pos::body(0, 4)})).unwrap();
        click_check_box(&mut h, 1);
        assert_eq!(body(&h), "Keep this\nOne[ ]\nTwo[x]", "the click ticks the box");
        press_space(&mut h);
        assert_eq!(body(&h), "Keep this\nOne[ ]\nTwo[ ]", "Space clears the box that was clicked");
        assert_eq!(said(&h).as_deref(), Some("Check box Off"));
        h.state_mut().run("edit.undo", json!({})).unwrap();
        assert_eq!(body(&h), "Keep this\nOne[ ]\nTwo[x]", "Undo takes back the Space alone");
        h.state_mut().run("edit.redo", json!({})).unwrap();
        press_space(&mut h);
        assert_eq!(body(&h), "Keep this\nOne[ ]\nTwo[x]", "after Undo and Redo, the caret is still at the box");
        assert_eq!(said(&h).as_deref(), Some("Check box On"));
        assert!(page_focused(&h));
    }

    /// Nothing refuses `caret.set` at a box that is on the page, so the test makes the command unavailable.
    #[test]
    fn a_click_ticks_the_check_box_it_is_on_even_when_the_caret_stays_at_another() {
        let mut h = check_box_harness("One\nTwo", &[0, 1]);
        let mut specs = h.state().session.registry.all().to_vec();
        specs.iter_mut().find(|spec| spec.id == "caret.set").unwrap().enabled = |_| Some("refused by the test");
        h.state_mut().session.registry = std::sync::Arc::new(wordcraft_engine::Registry::new(specs));
        let caret = h.state().session.sel.clone();
        click_check_box(&mut h, 0);
        assert_eq!(h.state().session.sel, caret, "the caret is still at the second box");
        assert_eq!(body(&h), "One[x]\nTwo[ ]");
    }

    #[test]
    fn the_arrow_keys_reach_a_check_box_and_space_ticks_it() {
        let mut h = check_box_harness("One", &[0]);
        h.state_mut().run("caret.set", json!({"pos": Pos::body(0, 3)})).unwrap();
        press_space(&mut h);
        assert_eq!(body(&h), "One [ ]", "the caret is in front of the control, not in it");
        h.key_press(egui::Key::ArrowRight);
        crate::test_harness::frames(&mut h, 2);
        press_space(&mut h);
        assert_eq!(body(&h), "One [x]");
    }

    /// The choice that is cleared stands in front of the other one in the same line, and its two symbols differ in length.
    #[test]
    fn the_caret_stays_at_a_radio_choice_that_moves_when_the_other_is_cleared() {
        for click in [true, false] {
            let mut app = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::from_text("a b")), Default::default());
            for (at, title, on) in [(3, "South", false), (1, "North", true)] {
                app.run("caret.set", json!({"pos": Pos::body(0, at)})).unwrap();
                app.run("developer.checkBox", json!({"title": title, "checked": on})).unwrap();
                app.run("developer.properties", json!({"checkedSymbol": "x"})).unwrap();
                let start = app.session.doc.control_at(&app.session.sel.focus).unwrap().start;
                app.session.doc.control_mut(&start).unwrap().radio = Some(Default::default());
            }
            let south = app.session.doc.control_ranges(wordcraft_doc::StoryRef::Body)[1].content_start();
            let mut h = harness(app);
            focus_page(&mut h);
            assert_eq!(body(&h), "ax b[ ]");
            if click {
                let at = h.get_by_role_and_label(egui::accesskit::Role::RadioButton, "South").rect().center();
                click_at(&mut h, at);
            } else {
                h.state_mut().run("caret.set", json!({"pos": south})).unwrap();
                press_space(&mut h);
            }
            assert_eq!(body(&h), "a[ ] bx");
            press_space(&mut h);
            assert_eq!(body(&h), "a[ ] bx", "Space at the choice that is on is not typed; chosen with a click: {click}");
            assert_eq!(said(&h).as_deref(), Some("South On"));
        }
    }

    #[test]
    fn space_is_typed_when_the_caret_is_not_at_a_check_box() {
        let mut h = check_box_harness("Keep this\nOne\n", &[1]);
        h.state_mut().run("caret.set", json!({"pos": Pos::body(0, 4)})).unwrap();
        let (top, height) = crate::canvas::caret_screen(h.state_mut()).unwrap();
        let text = top + vec2(0.0, height / 2.0);
        click_check_box(&mut h, 0);
        h.key_press(egui::Key::ArrowRight);
        crate::test_harness::frames(&mut h, 2);
        press_space(&mut h);
        assert_eq!(body(&h), "Keep this\nOne[x] \n", "an arrow key took the caret past the mark");
        click_check_box(&mut h, 0);
        click_at(&mut h, text);
        press_space(&mut h);
        assert_eq!(body(&h), "Keep  this\nOne[ ] \n", "a click took it to other text");
        click_check_box(&mut h, 0);
        for pressed in [true, false] {
            h.event(egui::Event::PointerButton { pos: text, button: egui::PointerButton::Secondary, pressed, modifiers: Default::default() });
            crate::test_harness::frames(&mut h, 2);
        }
        h.key_press(egui::Key::Escape);
        crate::test_harness::frames(&mut h, 2);
        press_space(&mut h);
        assert_eq!(body(&h), "Keep   this\nOne[x] \n", "so did a right click, whose menu was closed again");
        click_check_box(&mut h, 0);
        for at in [Pos::body(1, 0), Pos::body(0, 4)] {
            h.state_mut().execute("caret.set", json!({"pos": at})).unwrap();
        }
        press_space(&mut h);
        assert_eq!(body(&h), "Keep    this\nOne[ ] \n", "so did an agent, to where it was before the click");
        let at = h.state().session.doc.control_ranges(wordcraft_doc::StoryRef::Body)[0].content_start();
        h.state_mut().run("select.range", json!({"anchor": Pos::body(1, 0), "focus": at})).unwrap();
        press_space(&mut h);
        assert_eq!(body(&h), "Keep    this\n [ ] \n", "text selected up to the box is replaced");
        h.state_mut().run("caret.docEnd", json!({})).unwrap();
        h.state_mut().run("developer.plainText", json!({})).unwrap();
        press_space(&mut h);
        assert_eq!(body(&h), "Keep    this\n [ ] \n ", "the caret is in a text control");
    }

    #[test]
    fn text_other_than_the_space_key_is_typed_in_front_of_the_check_box() {
        let mut h = check_box_harness("One", &[0]);
        let commit = egui::Event::Ime(egui::ImeEvent::Commit(" ".into()));
        let replace =
            |before_chars| vec![egui::Event::Ime(egui::ImeEvent::DeleteSurrounding { before_chars, after_chars: 0 }), egui::Event::Text(" ".into())];
        let steps = [
            (vec![egui::Event::Text("x".into())], "Onex[x]", "a letter"),
            (vec![commit], "Onex [ ]", "an input method's space"),
            (replace(2), "One [x]", "a space in place of what an input method erased"),
        ];
        for (events, text, what) in steps {
            click_check_box(&mut h, 0);
            h.input_mut().events.extend(events);
            crate::test_harness::frames(&mut h, 2);
            assert_eq!(body(&h), text, "{what}");
        }
        // The text in front of the box is locked now, so the deletion is refused.
        h.state_mut().run("select.range", json!({"anchor": Pos::body(0, 0), "focus": Pos::body(0, 4)})).unwrap();
        h.state_mut().run("developer.plainText", json!({})).unwrap();
        h.state_mut().run("developer.properties", json!({"lockEdit": true})).unwrap();
        let at = h.state().session.doc.control_ranges(wordcraft_doc::StoryRef::Body)[1].content_start();
        h.state_mut().run("caret.set", json!({"pos": at})).unwrap();
        h.input_mut().events.extend(replace(1));
        crate::test_harness::frames(&mut h, 2);
        assert_eq!(body(&h), "One  [x]", "a space for text that an input method could not erase");
    }

    #[test]
    fn space_after_a_click_on_a_check_box_is_not_typed_into_an_open_equation() {
        let mut h = check_box_harness("\nOne", &[1]);
        h.state_mut().run("caret.docStart", json!({})).unwrap();
        h.state_mut().run("insert.equation", json!({"linear": "x"})).unwrap();
        crate::test_harness::frames(&mut h, 2);
        click_check_box(&mut h, 0);
        assert!(h.state().session.math.is_none(), "the caret has left the equation");
        press_space(&mut h);
        assert_eq!(body(&h), "x\nOne[ ]", "ticked and cleared");
        // An open equation would refuse this deletion and drop the text that comes with it.
        let replace = [egui::ImeEvent::DeleteSurroundingBytes { before_bytes: 1, after_bytes: 0 }, egui::ImeEvent::Commit(" ".into())];
        h.input_mut().events.extend(replace.map(egui::Event::Ime));
        crate::test_harness::frames(&mut h, 2);
        assert_eq!(body(&h), "x\nOn [ ]", "an input method's replacement goes to the text");
    }

    #[test]
    fn space_after_a_click_on_a_locked_check_box_types_nothing() {
        let mut h = check_box_harness("Keep this\nOne", &[1]);
        h.state_mut().run("developer.properties", json!({"lockEdit": true})).unwrap();
        h.state_mut().run("select.range", json!({"anchor": Pos::body(0, 0), "focus": Pos::body(0, 4)})).unwrap();
        click_check_box(&mut h, 0);
        press_space(&mut h);
        assert_eq!(body(&h), "Keep this\nOne[ ]");
    }

    #[test]
    fn a_check_box_ticked_far_from_the_caret_stays_in_view() {
        let mut h = check_box_harness(&"Line\n".repeat(160), &[120]);
        h.state_mut().session.set_selection(wordcraft_engine::Selection::caret(Pos::body(0, 0)));
        let shown = h.state().canvas.view.offset;
        click_check_box(&mut h, 0);
        assert!(check_box_is_ticked(&h));
        assert_eq!(h.state().canvas.view.offset, shown, "the click leaves the view, with the caret pages away");
        h.state_mut().canvas.view.offset = Default::default();
        crate::test_harness::frames(&mut h, 2);
        press_space(&mut h);
        crate::test_harness::frames(&mut h, 4);
        assert!(!check_box_is_ticked(&h));
        let shown = h.query_by_role_and_label(egui::accesskit::Role::CheckBox, "Check box").is_some();
        assert!(shown, "Space brings the view back to the box it clears");
    }
}
