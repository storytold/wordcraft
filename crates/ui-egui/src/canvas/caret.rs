//! The caret and the input method's composition, painted after the tool host ran, so this
//! pass's press and keys have moved the caret before it is looked at. The marks are an app
//! canvas control, so they paint through the pipeline's `Draw` with theme stroke widths.

use craft::behavior::kurbo::Point;
use craft::behavior::motion::MotionMode;
use craft::behavior::{Input, Metrics};
use craft::pages::ui::{PageBody, PlacedPage};
use craft::ui::canvas::ToolPass;
use craft::ui::contract::{Access, Common, Component, Cx, MeasureCx, NoValue, Outcome, PaintUi, Props as _, Role, Show as _};
use craft::ui::fonts::FaceBytes;
use craft::ui::primitives::{FaceRun, PaintShape, StrokeWidth, TextRun};
use craft::ui::runtime::env::Label;
use craft::ui::style::{ComponentStyle, DataColor, StyleColor, StyleCx};
use egui::{Color32, Pos2, Rect, Response, Ui, pos2, vec2};
use wordcraft_doc::props::TextDirection;
use wordcraft_layout::DocLayout;

use super::cursor::{caret_color_at, preedit_cursor_chars};
use super::story::dims_body;
use super::{WordApp, preview_sel};
use crate::caret_glide::{Bar, Look, LookRequest, blink_fading, look};

/// Where the caret stands on screen in this pass's placement, and what the painters need of it.
struct Placement {
    /// The caret's bar, pixel-snapped.
    bar: Bar,
    /// The page the caret is on.
    page: usize,
    /// The page point whose paper colour the caret contrasts with.
    probe: (f32, f32),
    /// The caret's height on screen.
    height: f32,
    /// The caret's left edge before snapping: where a composition starts.
    left: f32,
    /// The caret's bottom edge.
    bottom: f32,
    /// The caret is inside the equation being edited.
    in_equation: bool,
    /// The selection is collapsed, so a caret is drawn.
    collapsed: bool,
    /// The face, size and baseline on screen text typed at the caret takes, which a composition is drawn in. `None`
    /// in an equation and without a style run. In turned text the baseline is unused.
    typing: Option<TypingFace>,
    /// The direction the caret's line reads in; turned text has a composition running down or up the page.
    turn: TextDirection,
    /// Turned text: the caret's top on screen, where the composition starts, and the line's width across the page.
    y0: f32,
    across: f32,
}

/// The face text typed at the caret asks for, its size and its baseline on screen (`DocLayout::typing_style`).
#[derive(Clone, Copy)]
struct TypingFace {
    /// The face the run's font resolves to, not a fallback face that drew the character before the caret.
    face: wordcraft_fonts::FaceRef,
    /// The run's size times the page's scale on screen.
    size: f32,
    /// The run's baseline on screen.
    baseline: f32,
}

/// The one rule for where the caret is, for the candidate window and the painter alike. `None`
/// without a caret on a placed page.
fn place(app: &WordApp, doc: &DocLayout, pages: &[PlacedPage]) -> Option<Placement> {
    if let Some(m) = app.session.math.clone()
        && let Some(bx) = doc.equation_box(&m.at, app.session.page_hint)
        && let Some(pr) = pages.iter().find(|p| p.page == bx.page)
        && let Some(slot) = bx.math.slot(&m.pos.path, m.pos.off)
    {
        let s = pr.scale as f32;
        let x = (pr.rect.min.x + (bx.x + slot.x) * s).round() + 0.5;
        let y0 = pr.rect.min.y + (bx.base - slot.y - slot.a) * s;
        let y1 = pr.rect.min.y + (bx.base - slot.y + slot.d) * s;
        return Some(Placement {
            bar: [pos2(x, y0), pos2(x, y1)],
            page: bx.page,
            probe: (bx.x + slot.x, bx.base - slot.y + (slot.d - slot.a) / 2.0),
            height: y1 - y0,
            left: x,
            bottom: y1,
            in_equation: true,
            collapsed: true,
            typing: None,
            turn: TextDirection::Horizontal,
            y0,
            across: 0.0,
        });
    }
    let sel = preview_sel(app).unwrap_or(&app.session.sel);
    let c = doc.caret_on(&sel.focus, app.session.page_hint)?;
    // A caret whose page is scrolled out of view still has a place: the input method keeps its context and
    // surroundings there (production placed it from every laid page), from the page's rect in the whole layout.
    let unplaced;
    let pr = match pages.iter().find(|p| p.page == c.page) {
        Some(pr) => pr,
        None => {
            let rect = *app.canvas.shown.laid.get(c.page)?;
            let scale = match pages.first() {
                Some(p) => p.scale,
                None => f64::from(rect.width() / doc.pages.get(c.page)?.w.max(1.0)),
            };
            unplaced = PlacedPage::new(c.page, rect, scale, (0.0, rect.height()));
            &unplaced
        }
    };
    let scale = pr.scale as f32;
    let x = pr.rect.min.x + c.x * scale;
    let y0 = pr.rect.min.y + c.top * scale;
    let y1 = y0 + c.height * scale;
    let bar = if c.width > 0.0 {
        // Turned text (a table cell's text direction): the caret lies across the page.
        [pos2(x, y0.round() + 0.5), pos2(x + c.width * scale, y0.round() + 0.5)]
    } else {
        [pos2(x.round() + 0.5, y0), pos2(x.round() + 0.5, y1)]
    };
    // Word draws a composition in the font and size of the text it goes into, along the line (turned text: down or up
    // the page).
    let turned = c.width > 0.0;
    let typing = doc
        .typing_style(&sel.focus, app.session.page_hint)
        .filter(|(run, base)| run.size.is_finite() && run.size > 0.0 && (turned || base.is_finite()))
        .map(|(run, base)| TypingFace {
            face: run.requested_face,
            size: run.size * scale,
            baseline: if turned { 0.0 } else { pr.rect.min.y + base * scale },
        });
    Some(Placement {
        bar,
        page: c.page,
        probe: (c.x + c.width / 2.0, c.top + c.height / 2.0),
        height: y1 - y0,
        left: x,
        bottom: y1,
        in_equation: false,
        collapsed: sel.is_collapsed(),
        typing,
        turn: c.turn,
        y0,
        across: c.width * scale,
    })
}

/// The candidate window's rect for a caret bar: at least a point across each way.
fn report_rect(bar: Bar) -> Rect {
    let r = Rect::from_two_pos(bar[0], bar[1]);
    Rect::from_min_max(r.min, pos2(r.max.x.max(r.min.x + 1.0), r.max.y.max(r.min.y + 1.0)))
}

fn step(app: &mut WordApp, request: LookRequest) -> Look {
    let mut glide = std::mem::take(&mut app.canvas.glide);
    let l = look(&mut glide, app, request);
    app.canvas.glide = glide;
    l
}

/// Paints the caret, its glide and fade, and the composition, over the pages of `body`; reports
/// the editor to the input method with this pass's final caret.
pub(crate) fn paint_caret(app: &mut WordApp, ui: &mut Ui, pass: &ToolPass, body: &PageBody<'_>, motion: MotionMode) {
    let ctx = ui.ctx().clone();
    let focused = app.canvas.focused(&ctx);
    crate::dialogs_smart_art::end_typing_run(app, focused);
    // The page keeps the keyboard focus while another window is active, but the caret shows and blinks only in the
    // active window: a window in the background asks for no frames to blink it (#7674).
    let active = focused && ctx.input(|input| input.focused);
    let doc = app.session.layout();
    let Some(pl) = place(app, &doc, body.pages) else { return };

    let zoom_key = body.view.zoom.to_bits();
    // The glide runs in content space: where the document's origin lands on screen.
    let content_origin = body.view.to_screen(Point::ZERO);
    let now = craft::ui::runtime::pointer::frame(&ctx).time;
    let since_ms = app.canvas.glide.since_restart_ms(craft::platform::clock::monotonic_ms());
    let on = ((since_ms / 530.0) as u64).is_multiple_of(2);
    let dim_body = dims_body(app, &doc);
    let frame_nr = ctx.cumulative_frame_nr();
    let keys = !pass.editor_input.is_empty();
    // PLAN: assumed `ToolPass::press.phase` readable here (`PressPhase::Idle` when no button is involved).
    let pointer = !matches!(pass.press.phase, craft::behavior::press::PressPhase::Idle);
    // The view this pass shows: the page view reports its view on every pass, changed or not, so the glide compares
    // where the document lies on screen and at what zoom with the last pass's.
    let view = {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        (zoom_key, content_origin.x.to_bits(), content_origin.y.to_bits()).hash(&mut h);
        h.finish()
    };
    let request = |target: Bar, shown: bool| LookRequest {
        content_origin,
        target,
        shown,
        since_ms,
        on,
        now,
        frame_nr,
        viewport: pass.rect,
        keys,
        pointer,
        motion,
        view,
    };
    let ink = |app: &mut WordApp| caret_color_at(app, &doc, pl.page, pl.probe.0, pl.probe.1, zoom_key, dim_body);

    let shown = pl.collapsed && active;
    let mut bars: Vec<(Bar, Color32)> = Vec::new();
    let mut composition = None;
    if focused && !pl.in_equation && !app.canvas.ime_preedit.is_empty() {
        // The caret is steady inside the composition, so the glide stands down while it shows.
        app.canvas.glide.reset();
        let text = app.canvas.ime_preedit.clone();
        let cursor = preedit_cursor_chars(&text, app.canvas.ime_preedit_range.as_ref());
        composition = Some(Composition {
            left: pl.left,
            bottom: pl.bottom,
            height: pl.height,
            room: (pass.rect.right() - pl.left).max(0.0),
            text,
            cursor,
            color: ink(app),
            typing: pl.typing,
            turn: pl.turn,
            y0: pl.y0,
            across: pl.across,
        });
    } else {
        let look = step(app, request(pl.bar, shown));
        if shown && look.opacity > 0.0 {
            bars.push((look.bar, ink(app).gamma_multiply(look.opacity)));
        }
        if look.moving {
            ctx.request_repaint();
        } else if shown && blink_fading(since_ms / 1000.0, app.canvas.glide.secs()) {
            ctx.request_repaint_after(std::time::Duration::from_millis(16));
        } else if active {
            ctx.request_repaint_after(std::time::Duration::from_millis(530 - (since_ms as u64 % 530)));
        }
    }
    let mut report = report_rect(pl.bar);
    if !bars.is_empty() || composition.is_some() {
        // Over the whole view, as the other marks on the page: the marks measure nothing, so a flow placement would give
        // them an empty rect that clips their strokes away.
        let out = CaretMarks::new(tl!("Text cursor").to_string(), bars, composition).show_at(ui, pass.rect);
        // The candidate window sits at the input method's cursor inside the composition, as production placed it.
        if let Some(r) = out.composition_caret {
            report = if pl.turn.is_turned() { r } else { Rect::from_min_max(pos2(r.min.x, report.min.y), pos2(r.min.x + 1.0, report.max.y)) };
        }
    }
    // Reported after the marks, which lay the composition out: this pass's final caret for the input method.
    crate::keys::report_editor(app, pass, &ctx, report);
}

/// An input method's composition drawn from the caret.
struct Composition {
    left: f32,
    bottom: f32,
    height: f32,
    /// The width from `left` to the canvas's right edge.
    room: f32,
    text: String,
    /// Where the caret stands in the composition, in characters from its start.
    cursor: usize,
    color: Color32,
    /// The face, size and baseline it is drawn in; without them, the interface font from the caret's bottom.
    typing: Option<TypingFace>,
    /// The line's direction; turned, the composition's characters stack upright down or up from `y0`, in a column
    /// `across` wide starting at `left`.
    turn: TextDirection,
    y0: f32,
    across: f32,
}

/// The style of the caret marks: the composition's ink.
#[derive(Clone, Debug, PartialEq, ComponentStyle)]
#[non_exhaustive]
pub(crate) struct CaretMarksStyle {
    #[style(metrics)]
    metrics: Metrics,
    /// The composition's text.
    ink: StyleColor,
}

/// The caret bars and the composition underline, which contrast with the paper they lie on.
#[derive(craft::ui::contract::Component, craft::ui::contract::Props)]
#[component(canvas_control)]
pub(crate) struct CaretMarks {
    #[common]
    common: Common,
    bars: Vec<(Bar, Color32)>,
    composition: Option<Composition>,
    /// Where the paint put the caret inside the composition (a bar in screen points; turned text: the rect the
    /// composition fills), measured from the laid-out text.
    composition_caret: Option<Rect>,
}

impl CaretMarks {
    /// The marks named `label`: caret bars in screen points with their colours, and a composition.
    fn new(label: impl Into<Label>, bars: Vec<(Bar, Color32)>, composition: Option<Composition>) -> Self {
        CaretMarks { common: Common::new(), bars, composition, composition_caret: None }.label(label)
    }
}

/// What the marks report: the caret's place inside the composition they drew, for the candidate window.
pub(crate) struct CaretMarksOutput {
    response: Response,
    composition_caret: Option<Rect>,
}

impl Outcome for CaretMarksOutput {
    type Value = NoValue;

    fn response(&self) -> &Response {
        &self.response
    }
}

/// The key a document face is drawn under among the context's document faces: one per loaded face, whose id is unique
/// in the process and stands for its file, index and variation setting.
pub(crate) fn face_key(face: wordcraft_fonts::FaceRef) -> String {
    format!("wordcraft-face:{}", face.id())
}

/// The bytes, index and variation setting of `face`, read the first time it is drawn. The framework's document-face
/// registry keeps the faces within its byte budget.
fn face_bytes(face: wordcraft_fonts::FaceRef) -> Option<FaceBytes> {
    let data = face.data();
    Some(FaceBytes::new(std::sync::Arc::from(data), face.index()).coords(face.coords.iter().copied()))
}

impl Component for CaretMarks {
    const ROLE: Role = Role::GRAPHICS_OBJECT;
    const ALT_ROLES: &'static [Role] = &[Role::None];
    const INPUT: Input = Input::Display;
    const PARTS: bool = false;
    const STOPS: bool = false;
    const OVERLAYS: bool = false;
    type Style = CaretMarksStyle;
    type Output = CaretMarksOutput;

    fn style(cx: &StyleCx<'_>, _: CaretMarksStyleKey) -> CaretMarksStyle {
        // Without a typing face the composition is an interface text run, which takes a theme colour: its glyphs use the
        // overlay ink while its underline and caret use the paper contrast.
        CaretMarksStyle { metrics: Metrics::new(), ink: cx.color(cx.tokens.color.overlay.stroke) }
    }

    fn measure(&mut self, _: &MeasureCx<'_, Self>) -> egui::Vec2 {
        egui::Vec2::ZERO
    }

    fn paint(&mut self, ui: &mut PaintUi<'_>, cx: &Cx<'_, Self>) {
        let draw = ui.draw();
        for (bar, color) in &self.bars {
            draw.stroke(&PaintShape::Path(bar.to_vec()), StrokeWidth::Medium, DataColor::new(*color));
        }
        let Some(c) = &self.composition else { return };
        let color = DataColor::new(c.color);
        if c.turn.is_turned()
            && let Some(t) = &c.typing
        {
            self.composition_caret = Some(paint_turned(&draw, c, t, color));
            return;
        }
        let (layout, top, bottom) = match &c.typing {
            // In the text's own face and size, its first baseline on the line's, as typed text would sit. Characters the
            // face lacks (CJK in a Latin font) come from the interface fonts; a size past the font atlas is capped.
            Some(t) => {
                let key = face_key(t.face);
                let layout = draw.face_run(pos2(c.left, t.baseline), &FaceRun::new(c.text.as_str(), &key, t.size, color), || face_bytes(t.face));
                let top = t.baseline - layout.first_baseline;
                let bottom = top + layout.size().y;
                (layout, top, bottom)
            }
            None => {
                let rect = Rect::from_min_size(pos2(c.left, c.bottom - c.height), vec2(c.room, c.height));
                (draw.text(rect, &TextRun::new(c.text.as_str()).color(cx.style.ink)), c.bottom - c.height, c.bottom)
            }
        };
        let width = layout.size().x;
        let underline: Vec<Pos2> = vec![pos2(c.left, bottom), pos2(c.left + width, bottom)];
        draw.stroke(&PaintShape::Path(underline), StrokeWidth::Thin, color);
        let x = (c.left + layout.char_x(c.cursor)).round() + 0.5;
        draw.stroke(&PaintShape::Path(vec![pos2(x, top), pos2(x, bottom)]), StrokeWidth::Medium, color);
        self.composition_caret = Some(Rect::from_min_max(pos2(x, top), pos2(x, bottom)));
    }

    fn access(&self, access: &mut Access, _: &Cx<'_, Self>) {
        access.role(Role::None);
    }

    fn finish(self, cx: Cx<'_, Self>) -> CaretMarksOutput {
        CaretMarksOutput { response: cx.response.clone(), composition_caret: self.composition_caret }
    }
}

/// A composition in turned text: its characters upright, each in a cell of the run's size, stacked from the caret down
/// the page (`Down`) or up it (`Up`) in a column across the line, with the underline along the column's left edge and
/// the input method's cursor across it. Returns the rect the composition fills, which the candidate window avoids.
fn paint_turned(draw: &craft::ui::primitives::Draw<'_>, c: &Composition, t: &TypingFace, color: DataColor) -> Rect {
    let key = face_key(t.face);
    let sign = if c.turn == TextDirection::Up { -1.0 } else { 1.0 };
    // The cell's edge `i` characters from the start.
    let edge = |i: usize| c.y0 + sign * t.size * i as f32;
    let n = c.text.chars().count();
    for (i, ch) in c.text.chars().enumerate() {
        let mut buf = [0; 4];
        let s: &str = ch.encode_utf8(&mut buf);
        // Centred in the column as an em-wide ideograph; the baseline sits at 0.86 em in the cell, where its body lies.
        let top = edge(i).min(edge(i + 1));
        let at = pos2(c.left + (c.across - t.size) / 2.0, top + 0.86 * t.size);
        draw.face_run(at, &FaceRun::new(s, &key, t.size, color), || face_bytes(t.face));
    }
    let end = edge(n);
    draw.stroke(&PaintShape::Path(vec![pos2(c.left, c.y0), pos2(c.left, end)]), StrokeWidth::Thin, color);
    let at = edge(c.cursor.min(n)).round() + 0.5;
    draw.stroke(&PaintShape::Path(vec![pos2(c.left, at), pos2(c.left + c.across, at)]), StrokeWidth::Medium, color);
    Rect::from_two_pos(pos2(c.left, c.y0), pos2(c.left + c.across, end))
}
