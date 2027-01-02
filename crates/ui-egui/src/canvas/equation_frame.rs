//! The frame around the equation being edited: Word's outline, the grip at its top left, the
//! shading of the argument the caret is in and the options strip inside its right edge, whose
//! click asks for the equation menu (cv.A6's one menu mechanism).

use craft::behavior::kurbo::Point;
use craft::behavior::{CursorIcon, HitLevel, HitPriority, HitShape, Metrics, PartKey, PartRef, PointerButton, PressPhase, Sense};
use craft::pages::ui::{PageBody, PlacedPage};
use craft::ui::contract::{
    Access, Common, Component, Cx, Entry, MeasureCx, Name, NoValue, Outcome, PaintUi, PartsCx, Pointer as _, Props as _, Role, Show as _,
};
use craft::ui::primitives::{PaintShape, StrokeWidth};
use craft::ui::runtime::env::Label;
use craft::ui::style::{ComponentStyle, StyleColor, StyleCx};
use egui::{CornerRadius, Pos2, Rect, Response, Ui, Vec2, pos2, vec2};
use serde_json::json;

use super::{DocLayout, WordApp};

/// The grip: a press on it keeps the equation open; dragging it moves the equation to where it is
/// dropped (Ctrl or Option copies), and a click selects the equation.
const GRIP: PartKey = PartKey::new("grip");
/// The options strip: its click asks for the equation menu.
const STRIP: PartKey = PartKey::new("strip");

/// The frame around the equation being edited, on screen: Word's outline, the grip at its top
/// left and the options strip inside its right edge.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EquationFrame {
    pub outline: Rect,
    pub grip: Rect,
    pub strip: Rect,
}

/// A press on the equation frame's grip: whether the pointer moved off it (a drag, not a click)
/// and the page and text position the equation would be dropped at.
#[derive(Clone, Debug, Default)]
pub(crate) struct GripDrag {
    pub(crate) moved: bool,
    pub(crate) drop: Option<(usize, wordcraft_doc::Pos)>,
}

enum GripEvent {
    Down,
    Move(Pos2),
    Release { pos: Pos2, click: bool, alt: bool, ctrl: bool },
    Cancel,
}
/// The frame's measures in screen points, which stay the same at every zoom.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct FrameSizes {
    /// How far the outline stands off the equation.
    pub pad: f32,
    /// The options strip's width.
    pub strip: f32,
    /// The grip's size; it is centred on the outline's top left corner.
    pub grip: Vec2,
}

/// Lay the frame out around `bx` on `page`: the equation's width and its line's height, plus the
/// strip.
pub(in crate::canvas) fn equation_frame(page: &PlacedPage, bx: &wordcraft_layout::hit::EquationBox, sizes: &FrameSizes) -> EquationFrame {
    let at = |x: f32, y: f32| page.to_screen(Point::new(f64::from(x), f64::from(y)));
    let (top_left, bottom_right) = (at(bx.x, bx.top), at(bx.x + bx.math.width, bx.bottom));
    let (x0, x1) = (top_left.x - sizes.pad, bottom_right.x + sizes.pad);
    let (top, bottom) = (top_left.y - sizes.pad, bottom_right.y + sizes.pad);
    let outline = Rect::from_min_max(pos2(x0, top), pos2(x1 + sizes.strip, bottom));
    let strip = Rect::from_min_max(pos2(x1, top), pos2(x1 + sizes.strip, bottom));
    let grip = Rect::from_center_size(outline.left_top(), sizes.grip);
    EquationFrame { outline, grip, strip }
}

/// The frame's sizes and colours, from the tokens.
#[derive(Clone, Debug, PartialEq, ComponentStyle)]
pub(crate) struct EquationFrameStyle {
    #[style(metrics)]
    metrics: Metrics,
    sizes: FrameSizes,
    radius: f32,
    chevron: f32,
    dot: f32,
    line: StyleColor,
    accent: StyleColor,
    soft: StyleColor,
    /// Painted over the equation's text (so must stay translucent): the argument the caret is in.
    shade: StyleColor,
    handle_fill: StyleColor,
    handle_stroke: StyleColor,
}

/// The paint and parts of the frame: outline, grip, argument shading and the strip that asks for the
/// equation menu.
#[derive(craft::ui::contract::Component, craft::ui::contract::Props)]
#[component(canvas_control)]
struct EquationFrameControl<'a> {
    #[common]
    common: Common,
    page: &'a PlacedPage,
    bx: &'a wordcraft_layout::hit::EquationBox,
    /// The screen rect of the argument the caret is in.
    argument: Option<Rect>,
    /// Dashed caret bar showing where a grip drag would drop the equation.
    drop_preview: Option<[Pos2; 2]>,
    clicked: Option<Pos2>,
    grip: Option<GripEvent>,
}

impl<'a> EquationFrameControl<'a> {
    fn new(
        label: impl Into<Label>,
        page: &'a PlacedPage,
        bx: &'a wordcraft_layout::hit::EquationBox,
        argument: Option<Rect>,
        drop_preview: Option<[Pos2; 2]>,
    ) -> Self {
        EquationFrameControl { common: Common::new(), page, bx, argument, drop_preview, clicked: None, grip: None }.label(label)
    }
}

/// What the frame reports: where the strip was clicked, as the menu's anchor.
struct EquationFrameOutput {
    response: Response,
    clicked: Option<Pos2>,
    grip: Option<GripEvent>,
}

impl Outcome for EquationFrameOutput {
    type Value = NoValue;

    fn response(&self) -> &Response {
        &self.response
    }
}

impl Component for EquationFrameControl<'_> {
    const ROLE: Role = Role::GROUP;
    const OVERLAYS: bool = false;
    type Style = EquationFrameStyle;
    type Output = EquationFrameOutput;

    fn style(cx: &StyleCx<'_>, _: EquationFrameControlStyleKey) -> EquationFrameStyle {
        let t = cx.tokens;
        EquationFrameStyle {
            metrics: Metrics::new(),
            sizes: FrameSizes { pad: t.space.gap.tight, strip: t.size.handle.md, grip: vec2(t.size.handle.sm, t.size.control.sm) },
            radius: t.shape.radius.sm,
            chevron: t.size.handle.sm,
            dot: t.stroke.medium,
            line: cx.color(t.color.overlay.line),
            accent: cx.color(t.color.accent.solid),
            soft: cx.color(t.color.accent.soft),
            shade: cx.color(t.color.state.text_selection),
            handle_fill: cx.color(t.color.overlay.handle_fill),
            handle_stroke: cx.color(t.color.overlay.handle_stroke),
        }
    }

    fn measure(&mut self, _: &MeasureCx<'_, Self>) -> Vec2 {
        Vec2::ZERO
    }

    fn parts(&mut self, _rect: Rect, cx: &mut PartsCx<'_, Self>) {
        let frame = equation_frame(self.page, self.bx, &cx.style.sizes);
        let handle = HitPriority::new(HitLevel::Handle, 0);
        cx.part(PartRef::from(GRIP), HitShape::Rect(frame.grip))
            .sense(Sense::CLICK | Sense::DRAG)
            .priority(handle)
            .cursor(CursorIcon::Grab)
            .drag_cursor(CursorIcon::Grabbing)
            .pointer_only("the equation.moveTo command moves the equation");
        cx.part(PartRef::from(STRIP), HitShape::Rect(frame.strip))
            .sense(Sense::CLICK)
            .priority(handle)
            .cursor(CursorIcon::PointingHand)
            .pointer_only("the context menu key opens the same equation menu");
    }

    fn update(&mut self, cx: &mut Cx<'_, Self>) {
        let released = cx
            .part_if_declared(PartRef::from(STRIP))
            .is_some_and(|r| matches!(&r.press.phase, PressPhase::Release { start, click: true, .. } if start.button == PointerButton::Primary));
        if released {
            self.clicked = Some(equation_frame(self.page, self.bx, &cx.style.sizes).strip.left_bottom());
        }
        if let Some(r) = cx.part_if_declared(PartRef::from(GRIP)) {
            let press = r.press;
            self.grip = match press.phase {
                PressPhase::Down { start, .. } if start.button == PointerButton::Primary => Some(GripEvent::Down),
                PressPhase::DragStart { pos, .. } | PressPhase::Drag { pos, .. } => Some(GripEvent::Move(pos)),
                PressPhase::Release { start, pos, click, .. } if start.button == PointerButton::Primary => {
                    // Off macOS craft reports the Ctrl key as `cmd`; its `ctrl` stays false there.
                    Some(GripEvent::Release { pos, click, alt: press.mods.alt, ctrl: press.mods.cmd })
                }
                PressPhase::Cancel { .. } => Some(GripEvent::Cancel),
                _ => None,
            };
        }
    }

    fn paint(&mut self, ui: &mut PaintUi<'_>, cx: &Cx<'_, Self>) {
        let draw = ui.draw();
        let style = cx.style;
        let EquationFrame { outline, grip, strip } = equation_frame(self.page, self.bx, &style.sizes);
        let corner = CornerRadius::from(style.radius);
        if let Some(arg) = self.argument {
            draw.fill(&PaintShape::Rect(arg, CornerRadius::ZERO), style.shade);
        }
        draw.fill(&PaintShape::Rect(strip, CornerRadius::ZERO), style.soft);
        let (c, w) = (strip.center(), style.chevron / 2.0);
        draw.fill(&PaintShape::Polygon(vec![pos2(c.x - w, c.y - w / 2.0), pos2(c.x + w, c.y - w / 2.0), pos2(c.x, c.y + w / 2.0)]), style.accent);
        draw.stroke(&PaintShape::Rect(outline, corner), StrokeWidth::Thin, style.line);
        draw.fill(&PaintShape::Rect(grip, corner), style.handle_fill);
        draw.stroke(&PaintShape::Rect(grip, corner), StrokeWidth::Thin, style.handle_stroke);
        for k in 0..3 {
            let at = pos2(grip.center().x, grip.min.y + grip.height() * (k as f32 + 1.0) / 4.0);
            draw.fill(&PaintShape::Circle(at, style.dot), style.accent);
        }
        if let Some(bar) = self.drop_preview {
            draw.dashed(&bar, draw.dashes(), StrokeWidth::Medium, style.accent);
        }
    }

    fn access(&self, access: &mut Access, _: &Cx<'_, Self>) {
        access.node(PartRef::from(STRIP), Role::BUTTON).name = Name::Text(tl!("Equation options").to_string());
    }

    fn finish(self, cx: Cx<'_, Self>) -> EquationFrameOutput {
        EquationFrameOutput { response: cx.response.clone(), clicked: self.clicked, grip: self.grip }
    }
}

/// Draws the frame of the equation being edited. Returns the strip's bottom left corner when its click
/// asks for the equation menu in this pass; the caller opens the menu.
pub(crate) fn show(app: &mut WordApp, ui: &mut Ui, layout: &DocLayout, body: &PageBody<'_>) -> Option<Pos2> {
    let Some(m) = app.session.math.clone() else {
        // Editing ended mid-drag: the grip is gone and won't see the release.
        app.canvas.eq_grip = None;
        return None;
    };
    let shown = layout.equation_box(&m.at, app.session.page_hint).and_then(|bx| body.pages.iter().find(|p| p.page == bx.page).map(|page| (bx, page)));
    let Some((bx, page)) = shown else {
        // The equation's page scrolled out of view mid-drag: the grip no longer sees the release,
        // so once the button is up say why nothing moved instead of dropping the move silently.
        if app.canvas.eq_grip.is_some() && !ui.input(|i| i.pointer.any_down()) {
            app.canvas.eq_grip = None;
            app.status(tl!("The equation wasn't moved: its page scrolled out of view. Drag it again."));
        }
        return None;
    };
    let argument = if m.pos.path.is_empty() {
        None
    } else {
        bx.math.arg_extent(&m.pos.path).map(|(x0, x1, up, down)| {
            let at = |x: f32, y: f32| page.to_screen(Point::new(f64::from(x), f64::from(y)));
            Rect::from_two_pos(at(bx.x + x0, bx.base - up), at(bx.x + x1, bx.base + down))
        })
    };
    let drop_preview = app.canvas.eq_grip.as_ref().and_then(|g| g.drop.as_ref()).and_then(|(page, to)| {
        let c = layout.caret_on(to, *page)?;
        let dp = body.pages.iter().find(|p| p.page == c.page)?;
        let x = dp.to_screen(Point::new(f64::from(c.x), f64::from(c.top))).x.round() + 0.5;
        let y0 = dp.to_screen(Point::new(f64::from(c.x), f64::from(c.top))).y;
        let y1 = dp.to_screen(Point::new(f64::from(c.x), f64::from(c.top + c.height))).y;
        Some([pos2(x, y0), pos2(x, y1)])
    });
    let out = EquationFrameControl::new(tl!("Equation frame").to_string(), page, &bx, argument, drop_preview).show_at(ui, body.rect);
    match out.grip {
        Some(GripEvent::Down) => app.canvas.eq_grip = Some(GripDrag::default()),
        Some(GripEvent::Move(pos)) => {
            if let Some(g) = app.canvas.eq_grip.as_mut() {
                g.moved = true;
                g.drop = super::input::page_of(body.pages, pos).and_then(|(p, x, y)| layout.hit(p, x, y, m.at.story).map(|to| (p, to)));
            }
        }
        Some(GripEvent::Release { pos, click, alt, ctrl }) => {
            // Option copies on a Mac, Ctrl elsewhere; the window knows the platform even in a browser.
            let mac =
                app.ctx.as_ref().map_or(cfg!(target_os = "macos"), |ctx| craft::ui::runtime::windows::os_of(ctx) == craft::host::target::Os::Mac);
            let copy = if mac { alt } else { ctrl };
            if let Some(g) = app.canvas.eq_grip.take() {
                if g.moved {
                    // The drop is where the pointer let go, which may be later than the last move.
                    let to = super::input::page_of(body.pages, pos).and_then(|(p, x, y)| layout.hit(p, x, y, m.at.story));
                    match to {
                        Some(to) => {
                            if let Err(e) = app.run("equation.moveTo", json!({"to": to, "copy": copy})) {
                                app.status(e);
                            }
                        }
                        None => app.status(tl!("The equation wasn't moved: drop it on the text of a page.")),
                    }
                } else if click {
                    let _ = app.run("equation.exit", json!({"before": true}));
                    let end = wordcraft_doc::Pos { off: m.at.off + wordcraft_doc::para::OBJ.len_utf8(), ..m.at.clone() };
                    app.session.set_selection(wordcraft_engine::Selection { anchor: m.at, focus: end });
                }
            }
        }
        Some(GripEvent::Cancel) => app.canvas.eq_grip = None,
        None => {}
    }
    out.clicked
}

/// What a row of the equation menu does.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) enum EquationAct {
    /// A structure's action at a nesting level.
    Structure { action: String, level: u64 },
    /// Display (`true`) or inline (`false`).
    Display(bool),
    /// Professional or linear form.
    Convert(&'static str),
    /// Equation Number.
    Number,
    /// Close Equation.
    Close,
}

/// The rows of the equation menu: the structures' actions, display and conversion, with a separator between
/// nesting levels.
// PLAN: the ruling gives `app: &WordApp`, but `Session::run` takes `&mut self`, so this takes `&mut WordApp`.
pub(crate) fn equation_menu_rows(app: &mut WordApp) -> Vec<Entry<EquationAct>> {
    let acts = app.session.run("equation.structureActions", &json!({})).ok().and_then(|v| v.get("actions").cloned()).unwrap_or_default();
    let mut rows = Vec::new();
    let mut last_level = None;
    for a in acts.as_array().into_iter().flatten() {
        let (Some(action), Some(label), Some(level)) =
            (a.get("action").and_then(|v| v.as_str()), a.get("label").and_then(|v| v.as_str()), a.get("level").and_then(|v| v.as_u64()))
        else {
            continue;
        };
        if last_level.is_some_and(|l| l != level) {
            rows.push(Entry::separator());
        }
        last_level = Some(level);
        rows.push(Entry::new(EquationAct::Structure { action: action.to_string(), level }, tl!(label).to_string()));
    }
    if last_level.is_some() {
        rows.push(Entry::separator());
    }
    // Read, not run: a command would consume an input method's pending replacement join.
    let display = wordcraft_engine::cmd::equation::at_caret(&app.session).is_some_and(|(display, _)| display);
    let items = [
        (if display { "Change to Inline" } else { "Change to Display" }, EquationAct::Display(!display)),
        ("Professional", EquationAct::Convert("professional")),
        ("Linear", EquationAct::Convert("linear")),
        ("Equation Number", EquationAct::Number),
        ("Close Equation", EquationAct::Close),
    ];
    rows.extend(items.into_iter().map(|(label, act)| Entry::new(act, tl!(label).to_string())));
    rows
}

/// Runs the command a row of [`equation_menu_rows`] stands for.
pub(crate) fn run_equation_act(app: &mut WordApp, act: &EquationAct) {
    let _ = match act {
        EquationAct::Structure { action, level } => app.run("equation.structure", json!({"action": action, "level": level})),
        EquationAct::Display(on) => app.run("equation.display", json!({"value": on})),
        EquationAct::Convert(to) => app.run("equation.convert", json!({"to": to})),
        EquationAct::Number => app.run("equation.number", json!({})),
        EquationAct::Close => app.run("equation.exit", json!({})),
    };
}
