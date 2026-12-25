//! Style markers (Home › Styles pane): beside each paragraph a bar in its style's colour with the
//! style's number and, where the margin has room, its name; an outline round text with a character
//! style; and a dashed outline round formatting applied by hand. Display only. The number, the name
//! and the tip say what the colour shows, so colour is never the only signal.

use std::collections::HashMap;
use std::rc::Rc;
use std::sync::{Arc, Weak};

use craft::behavior::kurbo::Point;
use craft::behavior::{Input, Metrics};
use craft::pages::ui::PageBody;
use craft::theme::{Contrast, Oklch, Rgba, contrast_ratio, ensure_contrast, non_text_contrast_min};
use craft::ui::contract::{Common, Component, Cx, MeasureCx, PaintUi, Props as _, Role, Show as _};
use craft::ui::primitives::{PaintShape, StrokeWidth, TextRun};
use craft::ui::runtime::env::{Env, Label};
use craft::ui::style::{ComponentStyle, DataColor, StyleColor, StyleCx, TypeRole};
use egui::{Color32, CornerRadius, Rect, Response, Ui, pos2, vec2};
use wordcraft_doc::props::TextDirection;
use wordcraft_doc::{Document, Path};
use wordcraft_engine::cmd::{inspector, style_markers as engine};
use wordcraft_geom::Rect as PageRect;

use super::{DocLayout, Page, Placed, Pos, WordApp, page_doc};

/// A paragraph's marker, in page points.
#[derive(Clone, Debug, PartialEq)]
pub(in crate::canvas) struct ParaMark {
    /// The left edge of the paragraph's text or list label: the marker stands left of it.
    pub left: f32,
    pub top: f32,
    pub bottom: f32,
    pub style: String,
    pub number: Option<usize>,
    /// Only the page's margin lies left of the paragraph, so the style's name may show there.
    pub in_margin: bool,
}

/// The marks of one page, in page points.
#[derive(Clone, Debug, Default, PartialEq)]
pub(in crate::canvas) struct PageMarks {
    pub paras: Vec<ParaMark>,
    /// Text with a character style, with the style's number.
    pub chars: Vec<(PageRect, Option<usize>)>,
    /// Text and paragraphs with direct formatting.
    pub direct: Vec<PageRect>,
}

/// What is marked: the styles, direct formatting.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::canvas) struct Shown {
    pub styles: bool,
    pub direct: bool,
}

impl Shown {
    fn of(app: &WordApp) -> Option<Shown> {
        let v = &app.session.view;
        (v.style_markers || v.direct_markers).then_some(Shown { styles: v.style_markers, direct: v.direct_markers })
    }
}

/// The marks of the pages shown so far of one layout. An edit makes a new layout, and with it new
/// marks; scrolling and blinking reuse them.
pub(crate) struct Cache {
    layout: Weak<DocLayout>,
    shown: Shown,
    pages: HashMap<usize, Rc<PageMarks>>,
}

/// Whether the paragraph at `path` stands in the first cell of its row in every table it is in.
/// The marker of any other cell's paragraph would lie over the cell before it.
fn in_first_cells(path: &Path) -> bool {
    // A path runs block, then row, cell, block for each table around it.
    path.0.iter().skip(2).step_by(3).all(|cell| *cell == 0)
}

/// The marks of `page`, laid out from `doc`.
pub(in crate::canvas) fn page_marks(doc: &Document, page: &Page, shown: Shown) -> PageMarks {
    let numbers = engine::numbers(&doc.styles);
    let mut out = PageMarks::default();
    for it in page.items.iter().chain(&page.header).chain(&page.footer) {
        let Placed::Lines { story, path, para: laid, l0, l1, x, y, turn } = it else { continue };
        let Some(para) = doc.para(*story, path) else { continue };
        let Some(lines) = laid.lines.get(*l0..*l1).filter(|l| !l.is_empty()) else { continue };
        let first_top = lines[0].top;
        let height = lines.iter().map(|l| l.top + l.height - first_top).fold(0.0, f32::max);
        let left = lines.iter().map(|l| l.left).fold(f32::INFINITY, f32::min);
        let right = lines.iter().map(|l| l.right).fold(f32::NEG_INFINITY, f32::max);
        if ![*x, *y, height, left, right].iter().all(|v| v.is_finite()) {
            continue;
        }
        let style = engine::para_style(&para.props);
        let on_page = |r: PageRect| wordcraft_layout::turn_rect(*turn, *x, *y, r);
        // The rects of a byte range on the lines placed here.
        let rects = |range: std::ops::Range<usize>, out: &mut dyn FnMut(PageRect)| {
            for (li, l) in lines.iter().enumerate() {
                let (from, to) = (range.start.max(l.start), range.end.min(l.stop));
                if from >= to {
                    continue;
                }
                for (x0, x1) in laid.x_spans(l0 + li, from, to) {
                    if x1 > x0 {
                        out(on_page(PageRect::new(x0, l.top - first_top, x1 - x0, l.height)));
                    }
                }
            }
        };
        if shown.styles {
            if *turn == TextDirection::Horizontal && in_first_cells(path) {
                let label = laid.label.as_ref().filter(|_| *l0 == 0).map_or(left, |l| l.x);
                let edge = x + left.min(label);
                out.paras.push(ParaMark {
                    left: edge,
                    top: *y,
                    bottom: y + height,
                    style: style.to_string(),
                    number: numbers.get(style).copied(),
                    in_margin: path.0.len() == 1 && *x <= page.body.x + 1.0,
                });
            }
            for (range, id) in engine::ranges(para, |c| c.style.clone()) {
                let number = numbers.get(id.as_str()).copied();
                rects(range, &mut |r| out.chars.push((r, number)));
            }
        }
        if shown.direct {
            if engine::para_is_direct(&doc.styles, &para.props) {
                out.direct.push(on_page(PageRect::new(left, 0.0, (right - left).max(0.0), height)));
            }
            for (range, ()) in engine::ranges(para, |c| engine::chars_are_direct(&doc.styles, style, c).then_some(())) {
                rects(range, &mut |r| out.direct.push(r));
            }
        }
    }
    out
}

/// The marks of page `at` of `layout`, worked out once per layout.
fn cached(app: &mut WordApp, layout: &Arc<DocLayout>, shown: Shown, at: usize) -> Option<Rc<PageMarks>> {
    let current = app.canvas.style_marks.as_ref().is_some_and(|c| c.shown == shown && c.layout.upgrade().is_some_and(|l| Arc::ptr_eq(&l, layout)));
    if !current {
        app.canvas.style_marks = Some(Cache { layout: Arc::downgrade(layout), shown, pages: HashMap::new() });
    }
    if let Some(marks) = app.canvas.style_marks.as_ref().and_then(|c| c.pages.get(&at)) {
        return Some(Rc::clone(marks));
    }
    let marks = Rc::new(page_marks(page_doc(app), layout.pages.get(at)?, shown));
    if let Some(cache) = app.canvas.style_marks.as_mut() {
        cache.pages.insert(at, Rc::clone(&marks));
    }
    Some(marks)
}

/// The styles a document uses.
pub(crate) struct UsedStyles {
    /// Each style's id, with the paragraphs and runs that have it.
    pub ids: HashMap<String, usize>,
    /// The place in [`palette`] of each marker number in use.
    places: HashMap<usize, usize>,
}

impl UsedStyles {
    fn of(doc: &Document) -> UsedStyles {
        let ids = engine::in_use(doc);
        let numbers = engine::numbers(&doc.styles);
        let places = places(ids.keys().filter_map(|id| numbers.get(id.as_str()).copied()).collect());
        UsedStyles { ids, places }
    }

    /// The place in [`palette`] of the style numbered `number`, on the page and in the Styles pane.
    pub fn place(&self, number: usize) -> usize {
        self.places.get(&number).copied().unwrap_or_else(|| own_place(number))
    }
}

/// The styles the document uses, found once per document revision: it walks every paragraph.
pub(crate) fn styles_in_use(app: &mut WordApp) -> Rc<UsedStyles> {
    let key = (app.session.document_id(), app.session.rev());
    if let Some((at, used)) = &app.canvas.styles_used
        && *at == key
    {
        return Rc::clone(used);
    }
    let used = Rc::new(UsedStyles::of(&app.session.doc));
    app.canvas.styles_used = Some((key, Rc::clone(&used)));
    used
}

/// How many colours styles have.
pub(in crate::canvas) const COLORS: usize = 32;

/// The colours of styles on `ground` (the paper, or the pane): the theme's eight data colours, then each
/// of them a step further from the ground's lightness, then the hues halfway between them, then those a
/// step further. Each stands out from the ground, so on a dark pane a colour may be a lighter shade of
/// the one on white paper; its hue is the same.
pub(crate) fn palette(series: &[Rgba; 8], ground: Rgba) -> [DataColor; COLORS] {
    shades(series, ground).map(|c| DataColor::new(Color32::from_rgb(c.0[0], c.0[1], c.0[2])))
}

pub(in crate::canvas) fn shades(series: &[Rgba; 8], ground: Rgba) -> [Rgba; COLORS] {
    const HALF_STEP: f64 = 360.0 / 8.0 / 2.0;
    const STEP: f64 = 0.14;
    let least = non_text_contrast_min(Contrast::Standard);
    // The side of the ground with more room: darker on white, lighter on a dark pane.
    let away = if contrast_ratio(Rgba::BLACK, ground) > contrast_ratio(Rgba::WHITE, ground) { -STEP } else { STEP };
    std::array::from_fn(|at| {
        let base = series[at % 8].to_oklch();
        let hue = if at / 16 == 1 { base.h + HALF_STEP } else { base.h };
        let near = ensure_contrast(Oklch { h: hue, ..base }.to_rgba(), ground, least);
        if at / 8 % 2 == 0 {
            return near;
        }
        let near = near.to_oklch();
        Oklch { l: near.l + away, c: base.c, h: hue }.to_rgba()
    })
}

fn own_place(number: usize) -> usize {
    number.saturating_sub(1) % COLORS
}

/// A place in the palette for each marker number: its own, or the next free one when a lower number
/// has that. Only past [`COLORS`] styles do two share a colour; their numbers still differ.
pub(in crate::canvas) fn places(mut numbers: Vec<usize>) -> HashMap<usize, usize> {
    numbers.sort_unstable();
    numbers.dedup();
    let mut taken = [false; COLORS];
    let mut out = HashMap::new();
    for n in numbers {
        let own = own_place(n);
        let place = (0..COLORS).map(|step| (own + step) % COLORS).find(|at| !taken[*at]).unwrap_or(own);
        taken[place] = true;
        out.insert(n, place);
    }
    out
}

/// A style's name in the interface language; its id when the document doesn't define it.
fn name_of(doc: &Document, id: &str) -> String {
    doc.styles.get(id).map_or_else(|| id.to_string(), crate::i18n::style_name)
}

/// The tip for the text under the pointer while markers show: its styles, and what was formatted by
/// hand. `pos` is the caret position the point (x, y) on `page` hits.
pub(super) fn tip(app: &WordApp, layout: &DocLayout, page: usize, x: f32, y: f32, pos: &Pos) -> Option<String> {
    let shown = Shown::of(app)?;
    let doc = &app.session.doc;
    let para = doc.para_at(pos)?;
    let at = wordcraft_geom::Point::new(x, y);
    // The caret falls between characters: the one under the point is on either side of it.
    let (off, _) =
        [(pos.off, para.next_boundary(pos.off)), (para.prev_boundary(pos.off), pos.off)].into_iter().filter(|(a, b)| a < b).find(|&(a, b)| {
            let (from, to) = (Pos { off: a, ..pos.clone() }, Pos { off: b, ..pos.clone() });
            layout.selection_rects(doc, &from, &to, page).into_iter().any(|(pi, r)| pi == page && r.contains(at))
        })?;
    let props = para.props_of_char(off);
    let style = engine::para_style(&para.props);
    let mut lines = Vec::new();
    if shown.styles {
        lines.push(format!("{}: {}", tl!("Paragraph style"), name_of(doc, style)));
        if let Some(id) = &props.style {
            lines.push(format!("{}: {}", tl!("Character style"), name_of(doc, id)));
        }
    }
    if shown.direct {
        let mut direct = inspector::direct_para(&doc.styles, &para.props);
        direct.extend(inspector::direct_chars(&doc.styles, style, props));
        if !direct.is_empty() {
            lines.push(format!("{}: {}", tl!("Direct formatting"), crate::panes::describe_props(&direct).join(", ")));
        }
    }
    (!lines.is_empty()).then(|| lines.join("\n"))
}

/// A paragraph's marker on screen.
struct ScreenPara {
    /// Where the paragraph starts and its height.
    edge: Rect,
    /// The left edge of the room the badge has.
    room: f32,
    number: Option<usize>,
    color: Option<DataColor>,
    name: Option<String>,
}

#[derive(Clone, Debug, PartialEq, ComponentStyle)]
pub(in crate::canvas) struct StyleMarkersStyle {
    #[style(metrics)]
    metrics: Metrics,
    /// Space between the text, the bar and the badge, and the bar's width.
    gap: f32,
    pad: f32,
    radius: f32,
    badge: StyleColor,
    ink: StyleColor,
    direct: StyleColor,
}

/// The markers of the visible pages.
#[derive(craft::ui::contract::Component, craft::ui::contract::Props)]
#[component(canvas_control)]
struct StyleMarkers<'a> {
    #[common]
    common: Common,
    paras: &'a [ScreenPara],
    chars: &'a [(Rect, Option<DataColor>)],
    direct: &'a [Rect],
}

impl<'a> StyleMarkers<'a> {
    fn new(label: impl Into<Label>, paras: &'a [ScreenPara], chars: &'a [(Rect, Option<DataColor>)], direct: &'a [Rect]) -> Self {
        StyleMarkers { common: Common::new(), paras, chars, direct }.label(label)
    }
}

impl Component for StyleMarkers<'_> {
    // Named by the styles on the visible pages.
    const ROLE: Role = Role::GRAPHICS_OBJECT;
    const INPUT: Input = Input::Display;
    const PARTS: bool = false;
    const STOPS: bool = false;
    const OVERLAYS: bool = false;
    type Style = StyleMarkersStyle;
    type Output = Response;

    fn style(cx: &StyleCx<'_>, _: StyleMarkersStyleKey) -> StyleMarkersStyle {
        let t = cx.tokens;
        StyleMarkersStyle {
            metrics: Metrics::new(),
            gap: t.space.gap.tight,
            pad: t.space.pad.chip,
            radius: t.shape.radius.sm,
            badge: cx.color(t.color.surface.raised),
            ink: cx.color(t.color.text.normal),
            direct: cx.color(t.color.accent.solid),
        }
    }

    fn measure(&mut self, _: &MeasureCx<'_, Self>) -> egui::Vec2 {
        egui::Vec2::ZERO
    }

    fn paint(&mut self, ui: &mut PaintUi<'_>, cx: &Cx<'_, Self>) {
        let draw = ui.draw();
        let style = cx.style;
        let corner = CornerRadius::from(style.radius);
        let color = |own: Option<DataColor>| own.unwrap_or(DataColor::new(style.ink.egui()));
        for r in self.direct {
            let corners = [r.left_top(), r.right_top(), r.right_bottom(), r.left_bottom(), r.left_top()];
            draw.dashed(&corners, draw.dashes(), StrokeWidth::Thin, style.direct);
        }
        for (r, own) in self.chars {
            draw.stroke(&PaintShape::Rect(*r, corner), StrokeWidth::Medium, color(*own));
        }
        for p in self.paras {
            let color = color(p.color);
            let right = p.edge.left() - style.gap;
            let bar = Rect::from_min_max(pos2(right - style.gap, p.edge.top()), pos2(right, p.edge.bottom()));
            draw.data_fill(&PaintShape::Rect(bar, CornerRadius::ZERO), color);
            // The number with the name, else the number alone, else only the bar: whatever fits beside
            // the paragraph without covering the ones above and below it.
            let number = p.number.map(|n| n.to_string());
            let full = p.name.as_ref().map(|name| number.as_ref().map_or_else(|| name.clone(), |n| format!("{n} {name}")));
            for text in [full, number].into_iter().flatten() {
                let run = TextRun::new(text).role(TypeRole::Caption).color(style.ink);
                let size = draw.layout(&run, f32::INFINITY).galley.size() + vec2(2.0 * style.pad, 0.0);
                let min = pos2(bar.left() - style.gap - size.x, p.edge.top());
                if min.x < p.room || size.y > p.edge.height() {
                    continue;
                }
                let badge = Rect::from_min_size(min, size);
                draw.fill(&PaintShape::Rect(badge, corner), style.badge);
                draw.stroke(&PaintShape::Rect(badge, corner), StrokeWidth::Thin, color);
                draw.text(badge.shrink2(vec2(style.pad, 0.0)), &run);
                break;
            }
        }
    }

    fn finish(self, cx: Cx<'_, Self>) -> Response {
        cx.response.clone()
    }
}

/// Draws the markers of the visible pages.
pub(super) fn show(app: &mut WordApp, ui: &mut Ui, layout: &Arc<DocLayout>, body: &PageBody<'_>) {
    let Some(shown) = Shown::of(app) else { return };
    let (mut paras, mut chars, mut direct) = (Vec::new(), Vec::new(), Vec::new());
    let mut names: Vec<String> = Vec::new();
    let show_names = app.session.view.style_marker_names;
    let used = shown.styles.then(|| styles_in_use(app));
    let palette = palette(&Env::of(ui).tokens.color.data.series, Rgba::from(super::paper_color(app)));
    let color = |number: Option<usize>| Some(palette[used.as_ref()?.place(number?)]);
    for placed in body.pages {
        let Some(marks) = cached(app, layout, shown, placed.page) else { continue };
        let doc = page_doc(app);
        let at = |x: f32, y: f32| placed.to_screen(Point::new(f64::from(x), f64::from(y)));
        let rect = |r: &PageRect| Rect::from_two_pos(at(r.x, r.y), at(r.x + r.w, r.y + r.h));
        for m in &marks.paras {
            let name = name_of(doc, &m.style);
            if !names.contains(&name) {
                names.push(name.clone());
            }
            let edge = Rect::from_min_max(at(m.left, m.top), at(m.left, m.bottom));
            paras.push(ScreenPara {
                edge,
                room: at(0.0, 0.0).x,
                number: m.number,
                color: color(m.number),
                name: (show_names && m.in_margin).then_some(name),
            });
        }
        chars.extend(marks.chars.iter().map(|(r, n)| (rect(r), color(*n))));
        direct.extend(marks.direct.iter().map(rect));
    }
    if paras.is_empty() && chars.is_empty() && direct.is_empty() {
        return;
    }
    let mut label = if shown.styles { tl!("Style Markers") } else { tl!("Direct Formatting Markers") }.to_string();
    if !names.is_empty() {
        label = format!("{label}: {}", names.join(", "));
    }
    StyleMarkers::new(label, &paras, &chars, &direct).show_at(ui, body.rect);
}
