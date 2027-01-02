//! While a header or footer is edited: the dashed line across each page that shows it, at the
//! top of the body (labelled "Header") and at its bottom (labelled "Footer"), marking where the
//! header and footer areas end. The port onto the craft framework (#7101) dropped it.

use craft::behavior::kurbo::Point;
use craft::behavior::{Input, Metrics};
use craft::pages::ui::PageBody;
use craft::ui::contract::{Common, Component, Cx, MeasureCx, PaintUi, Props as _, Role, Show as _};
use craft::ui::primitives::{PaintShape, StrokeWidth, TextRun};
use craft::ui::runtime::env::Label;
use craft::ui::style::{ComponentStyle, StyleColor, StyleCx, TypeRole};
use egui::{CornerRadius, Pos2, Rect, Response, Ui, pos2, vec2};

use super::story::{editing_header_footer, text_box_host};
use super::{DocLayout, StoryRef, WordApp};

/// One boundary on a page: its page, its height on the page in points and whether it closes the
/// header (true: the top of the body) or the footer (false: the bottom of the body).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(in crate::canvas) struct Boundary {
    pub page: usize,
    pub y: f32,
    pub header: bool,
}

/// The boundaries of the header and footer being edited (or holding the text box being edited),
/// on the pages `pages` that show it. None outside header/footer editing.
pub(in crate::canvas) fn boundaries(app: &WordApp, layout: &DocLayout, pages: impl IntoIterator<Item = usize>) -> Vec<Boundary> {
    if !editing_header_footer(app, layout) {
        return Vec::new();
    }
    let StoryRef::Part(id) = text_box_host(app, layout).unwrap_or(app.session.sel.focus.story) else { return Vec::new() };
    let mut out = Vec::new();
    for i in pages {
        let Some(page) = layout.pages.get(i) else { continue };
        if page.header_story != Some(id) && page.footer_story != Some(id) {
            continue;
        }
        if !(page.body.y.is_finite() && page.body.bottom().is_finite()) {
            continue;
        }
        out.push(Boundary { page: i, y: page.body.y, header: true });
        out.push(Boundary { page: i, y: page.body.bottom(), header: false });
    }
    out
}

/// A boundary on screen: the line's ends, where the body's text starts across (the tab stays left
/// of it) and whether it is the header's.
#[derive(Clone, Copy, Debug)]
pub(in crate::canvas) struct ScreenBoundary {
    from: Pos2,
    to: Pos2,
    body_left: f32,
    header: bool,
    section: Option<usize>,
}

/// The look of the boundaries.
#[derive(Clone, Debug, PartialEq, ComponentStyle)]
pub(in crate::canvas) struct HeaderFooterBoundariesStyle {
    #[style(metrics)]
    metrics: Metrics,
    /// Space between the line and the body's edge, screen points: the line sits just outside the body.
    offset: f32,
    tab_height: f32,
    pad: f32,
    radius: f32,
    line: StyleColor,
    tab: StyleColor,
    ink: StyleColor,
}

/// The dashed boundaries and their "Header" and "Footer" tabs. Display only: the presses that
/// enter and leave the header and footer are the page tool's.
#[derive(craft::ui::contract::Component, craft::ui::contract::Props)]
#[component(canvas_control)]
pub(in crate::canvas) struct HeaderFooterBoundaries<'a> {
    #[common]
    common: Common,
    lines: &'a [ScreenBoundary],
}

impl<'a> HeaderFooterBoundaries<'a> {
    /// The boundaries named `label` along `lines`.
    pub fn new(label: impl Into<Label>, lines: &'a [ScreenBoundary]) -> Self {
        HeaderFooterBoundaries { common: Common::new(), lines }.label(label)
    }
}

/// The tab's text for a boundary.
fn tab_label(header: bool) -> String {
    if header { tl!("Header").to_string() } else { tl!("Footer").to_string() }
}

impl Component for HeaderFooterBoundaries<'_> {
    // Named by its label, "Header, Footer": the tabs' own words.
    const ROLE: Role = Role::GRAPHICS_OBJECT;
    const INPUT: Input = Input::Display;
    const PARTS: bool = false;
    const STOPS: bool = false;
    const OVERLAYS: bool = false;
    type Style = HeaderFooterBoundariesStyle;
    type Output = Response;

    fn style(cx: &StyleCx<'_>, _: HeaderFooterBoundariesStyleKey) -> HeaderFooterBoundariesStyle {
        let t = cx.tokens;
        HeaderFooterBoundariesStyle {
            metrics: Metrics::new(),
            offset: t.space.gap.tight,
            tab_height: t.size.control.sm,
            pad: t.space.pad.chip,
            radius: t.shape.radius.sm,
            line: cx.color(t.color.accent.solid),
            tab: cx.color(t.color.accent.strong),
            ink: cx.color(t.color.text.on_strong),
        }
    }

    fn measure(&mut self, _: &MeasureCx<'_, Self>) -> egui::Vec2 {
        egui::Vec2::ZERO
    }

    fn paint(&mut self, ui: &mut PaintUi<'_>, cx: &Cx<'_, Self>) {
        let draw = ui.draw();
        let style = cx.style;
        let corner = CornerRadius::from(style.radius);
        for b in self.lines {
            // Just outside the body, so the line never crosses the body's first or last line of text.
            let y = if b.header { b.from.y - style.offset } else { b.from.y + style.offset };
            draw.dashed(&[pos2(b.from.x, y), pos2(b.to.x, y)], draw.dashes(), StrokeWidth::Thin, style.line);
            let top = if b.header { y } else { y - style.tab_height };
            // The tab hangs from the line toward the body, in the left margin, so it covers neither the
            // header's or footer's text nor the body's. Where the margin is too narrow for it (a narrow
            // margin, zoomed far out) only the line shows; the status bar still names the part edited.
            let run = TextRun::new(tab_label(b.header)).role(TypeRole::Caption).color(style.ink);
            let width = draw.layout(&run, f32::INFINITY).galley.size().x + 2.0 * style.pad;
            if b.from.x + width + style.offset <= b.body_left {
                let tab = Rect::from_min_size(pos2(b.from.x, top), vec2(width, style.tab_height));
                draw.fill(&PaintShape::Rect(tab, corner), style.tab);
                draw.text(tab.shrink2(vec2(style.pad, 0.0)), &run);
            }
            if let Some(section) = b.section {
                let label = crate::i18n::fmt(tl!("Section {n}"), &[("n", &section.saturating_add(1).to_string())]);
                let run = TextRun::new(label).role(TypeRole::Caption).color(style.ink);
                let width = draw.layout(&run, f32::INFINITY).galley.size().x + 2.0 * style.pad;
                let badge = Rect::from_min_size(pos2(b.to.x - width, top), vec2(width, style.tab_height));
                draw.fill(&PaintShape::Rect(badge, corner), style.tab);
                draw.text(badge.shrink2(vec2(style.pad, 0.0)), &run);
            }
        }
    }

    fn finish(self, cx: Cx<'_, Self>) -> Response {
        cx.response.clone()
    }
}

/// Draws the boundaries of the header or footer being edited on the visible pages.
pub(crate) fn show(app: &WordApp, ui: &mut Ui, layout: &DocLayout, body: &PageBody<'_>) {
    let found = boundaries(app, layout, body.pages.iter().map(|p| p.page));
    if found.is_empty() {
        return;
    }
    let multi_section = app.session.doc.sections().len() > 1;
    let lines: Vec<ScreenBoundary> = found
        .iter()
        .filter_map(|b| {
            let placed = body.pages.iter().find(|p| p.page == b.page)?;
            let page = layout.pages.get(b.page)?;
            let at = |x: f32| placed.to_screen(Point::new(f64::from(x), f64::from(b.y)));
            Some(ScreenBoundary {
                from: at(0.0),
                to: at(page.w - page.markup),
                body_left: at(page.body.x).x,
                header: b.header,
                section: multi_section.then_some(page.section),
            })
        })
        .collect();
    if !lines.is_empty() {
        let label = format!("{}, {}", tab_label(true), tab_label(false));
        HeaderFooterBoundaries::new(label, &lines).show_at(ui, body.rect);
    }
}
