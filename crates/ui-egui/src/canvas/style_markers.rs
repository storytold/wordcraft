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
use egui::{Color32, CornerRadius, Pos2, Rect, Response, Ui, pos2, vec2};
use wordcraft_doc::props::{Rgb, TextDirection};
use wordcraft_doc::{Document, Path, StoryRef};
use wordcraft_engine::cmd::{inspector, style_markers as engine};
use wordcraft_geom::{Rect as PageRect, Spin};
use wordcraft_layout::ParaLayout;
use wordcraft_layout::display::ItemDisplay;
use wordcraft_layout::para::Line;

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
    pub story: StoryRef,
    /// Where the text to the left of the paragraph ends, if there is any: the marker stays right of it.
    pub room: Option<f32>,
    pub spin: Turned,
}

/// The turn of the text box a mark is in, with the point it turns about.
pub(in crate::canvas) type Turned = Option<(f32, f32, Spin)>;

/// A marked area: `rect`, turned with its text box.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(in crate::canvas) struct Area {
    pub rect: PageRect,
    pub spin: Turned,
}

/// Text with a character style.
#[derive(Clone, Debug, PartialEq)]
pub(in crate::canvas) struct CharMark {
    pub area: Area,
    pub style: String,
    pub number: Option<usize>,
}

/// The marks of one page, in page points.
#[derive(Clone, Debug, Default, PartialEq)]
pub(in crate::canvas) struct PageMarks {
    pub paras: Vec<ParaMark>,
    pub chars: Vec<CharMark>,
    /// Text and paragraphs with direct formatting.
    pub direct: Vec<Area>,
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

/// A line item's place on its page.
struct Piece<'a> {
    laid: &'a ParaLayout,
    lines: &'a [Line],
    /// The item's first and last line in the paragraph's.
    l0: usize,
    l1: usize,
    x: f32,
    y: f32,
    turn: TextDirection,
    /// The cell area it is cut off at.
    clip: Option<PageRect>,
    spin: Turned,
}

impl<'a> Piece<'a> {
    fn of(shown: &ItemDisplay<'_>, it: &'a Placed) -> Option<Piece<'a>> {
        let Placed::Lines { para: laid, l0, l1, x, y, turn, .. } = it else { return None };
        let lines = laid.lines.get(*l0..*l1).filter(|l| !l.is_empty())?;
        let (clip, frame) = shown.line_frame(it);
        let spin = frame.map(|(r, spin)| (r.x + r.w / 2.0, r.y + r.h / 2.0, spin));
        Some(Piece { laid, lines, l0: *l0, l1: *l1, x: *x, y: *y, turn: *turn, clip, spin })
    }

    /// The part of `r`, in the lines' own frame, that shows on the page.
    fn on_page(&self, r: PageRect) -> Option<PageRect> {
        let r = wordcraft_layout::turn_rect(self.turn, self.x, self.y, r);
        let Some(c) = self.clip else { return Some(r) };
        let (x, y) = (r.x.max(c.x), r.y.max(c.y));
        let (w, h) = (r.right().min(c.right()) - x, r.bottom().min(c.bottom()) - y);
        (w > 0.0 && h > 0.0).then(|| PageRect::new(x, y, w, h))
    }

    fn area(&self, r: PageRect) -> Option<Area> {
        self.on_page(r).map(|rect| Area { rect, spin: self.spin })
    }

    /// Line `l`'s text.
    fn line(&self, l: &Line) -> PageRect {
        PageRect::new(l.left, l.top - self.lines[0].top, (l.right - l.left).max(0.0), l.height)
    }

    /// The areas of a byte range of the paragraph; of an empty one, which stands for the paragraph
    /// mark ([`engine::ranges`]), the mark's.
    fn areas(&self, range: &std::ops::Range<usize>) -> Vec<Area> {
        if range.is_empty() {
            return self.mark().into_iter().collect();
        }
        let mut out = Vec::new();
        for (li, l) in self.lines.iter().enumerate() {
            let (from, to) = (range.start.max(l.start), range.end.min(l.stop));
            if from >= to {
                continue;
            }
            let spans = self.laid.x_spans(self.l0 + li, from, to).into_iter().filter(|(x0, x1)| x1 > x0);
            out.extend(spans.filter_map(|(x0, x1)| self.area(PageRect { x: x0, w: x1 - x0, ..self.line(l) })));
        }
        out
    }

    /// The area of the paragraph mark, when the paragraph ends here.
    fn mark(&self) -> Option<Area> {
        let last = self.lines.last().filter(|_| self.l1 == self.laid.lines.len())?;
        let (x, w) = last.mark_box();
        self.area(PageRect { x, w, ..self.line(last) })
    }
}

/// The marks of `page`, laid out from `doc`.
pub(in crate::canvas) fn page_marks(doc: &Document, page: &Page, shown: Shown) -> PageMarks {
    let numbers = engine::numbers(&doc.styles);
    let display = ItemDisplay::new(doc, page);
    let mut out = PageMarks::default();
    // Each line of text on the page: what a paragraph's marker must not cover.
    let mut text: Vec<(StoryRef, Turned, PageRect)> = Vec::new();
    for it in page.items.iter().chain(&page.header).chain(&page.footer) {
        let Placed::Lines { story, path, x, turn, .. } = it else { continue };
        let Some(para) = doc.para(*story, path) else { continue };
        let Some(at) = Piece::of(&display, it) else { continue };
        let height = at.lines.iter().map(|l| l.top + l.height - at.lines[0].top).fold(0.0, f32::max);
        let left = at.lines.iter().map(|l| l.left).fold(f32::INFINITY, f32::min);
        let right = at.lines.iter().map(|l| l.right).fold(f32::NEG_INFINITY, f32::max);
        if ![at.x, at.y, height, left, right].iter().all(|v| v.is_finite()) {
            continue;
        }
        let style = engine::para_style(&para.props);
        if shown.styles {
            text.extend(at.lines.iter().filter_map(|l| Some((*story, at.spin, at.on_page(at.line(l)).filter(|r| r.w > 0.0)?))));
            if *turn == TextDirection::Horizontal && in_first_cells(path) {
                let label = at.laid.label.as_ref().filter(|_| at.l0 == 0).map_or(left, |l| l.x);
                let (top, bottom) = at.clip.map_or((at.y, at.y + height), |c| (at.y.max(c.y), (at.y + height).min(c.bottom())));
                if bottom > top {
                    out.paras.push(ParaMark {
                        left: x + left.min(label),
                        top,
                        bottom,
                        style: style.to_string(),
                        number: numbers.get(style).copied(),
                        in_margin: path.0.len() == 1 && *x <= page.body.x + 1.0,
                        story: *story,
                        room: None,
                        spin: at.spin,
                    });
                }
            }
            for (range, id) in engine::ranges(para, |c| c.style.clone()) {
                let number = numbers.get(id.as_str()).copied();
                out.chars.extend(at.areas(&range).into_iter().map(|area| CharMark { area, style: id.clone(), number }));
            }
        }
        if shown.direct {
            if engine::para_is_direct(&doc.styles, &para.props) {
                out.direct.extend(at.area(PageRect::new(left, 0.0, (right - left).max(0.0), height)));
            }
            for (range, ()) in engine::ranges(para, |c| engine::chars_are_direct(&doc.styles, style, c).then_some(())) {
                out.direct.extend(at.areas(&range));
            }
        }
    }
    for m in &mut out.paras {
        m.room = room(m, &text);
    }
    out
}

/// How far right the text beside `m` reaches, on its left: the text column before its own, or text
/// that wraps round its text box. The lines above and below it may touch it.
fn room(m: &ParaMark, text: &[(StoryRef, Turned, PageRect)]) -> Option<f32> {
    const TOUCH: f32 = 1.0;
    text.iter()
        .filter(|(story, spin, r)| {
            // Another story's text that goes on under the paragraph is behind its text box.
            let beside = r.x < m.left - TOUCH && (*story == m.story || r.right() <= m.left + TOUCH);
            *spin == m.spin && beside && r.y < m.bottom - TOUCH && r.bottom() > m.top + TOUCH
        })
        .map(|(.., r)| r.right().min(m.left))
        .reduce(f32::max)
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
        // On a mid-tone ground a colour can lie on the side with less room, and the step takes it back.
        ensure_contrast(Oklch { l: near.l + away, c: base.c, h: hue }.to_rgba(), ground, least)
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
    let char_at =
        [(pos.off, para.next_boundary(pos.off)), (para.prev_boundary(pos.off), pos.off)].into_iter().filter(|(a, b)| a < b).find(|&(a, b)| {
            let (from, to) = (Pos { off: a, ..pos.clone() }, Pos { off: b, ..pos.clone() });
            layout.selection_rects(doc, &from, &to, page).into_iter().any(|(pi, r)| pi == page && r.contains(at))
        });
    let props = match char_at {
        Some((off, _)) => para.props_of_char(off),
        // Or the paragraph mark, all there is of an empty paragraph.
        None if pos.off == para.len() => {
            let page = layout.pages.get(page)?;
            let display = ItemDisplay::new(doc, page);
            let on_mark = |it: &Placed| {
                matches!(it, Placed::Lines { story, path, .. } if *story == pos.story && *path == pos.path)
                    && Piece::of(&display, it).and_then(|p| p.mark()).is_some_and(|m| m.rect.contains(at))
            };
            page.items.iter().chain(&page.header).chain(&page.footer).any(on_mark).then_some(&para.mark)?
        }
        None => return None,
    };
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

/// The turn of a mark's text box, about a point on screen.
type ScreenTurn = Option<(Pos2, Spin)>;

fn turned(turn: ScreenTurn, p: Pos2) -> Pos2 {
    turn.map_or(p, |(c, spin)| spin.apply(c.x, c.y, p.x, p.y).into())
}

/// The corners of `r` once turned, clockwise from its top left.
fn corners(turn: ScreenTurn, r: Rect) -> [Pos2; 4] {
    [r.left_top(), r.right_top(), r.right_bottom(), r.left_bottom()].map(|p| turned(turn, p))
}

fn shape(turn: ScreenTurn, r: Rect, corner: CornerRadius) -> PaintShape {
    if turn.is_some() { PaintShape::Polygon(corners(turn, r).to_vec()) } else { PaintShape::Rect(r, corner) }
}

/// A paragraph's marker on screen.
struct ScreenPara {
    /// Where the paragraph starts and its height.
    edge: Rect,
    /// Where the text to the left of the paragraph ends.
    room: Option<f32>,
    page: Rect,
    turn: ScreenTurn,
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
}

/// The markers of the visible pages.
#[derive(craft::ui::contract::Component, craft::ui::contract::Props)]
#[component(canvas_control)]
struct StyleMarkers<'a> {
    #[common]
    common: Common,
    paras: &'a [ScreenPara],
    chars: &'a [(Rect, ScreenTurn, Option<DataColor>)],
    direct: &'a [(Rect, ScreenTurn)],
    direct_color: DataColor,
}

impl<'a> StyleMarkers<'a> {
    fn new(
        label: impl Into<Label>,
        paras: &'a [ScreenPara],
        chars: &'a [(Rect, ScreenTurn, Option<DataColor>)],
        direct: &'a [(Rect, ScreenTurn)],
        direct_color: DataColor,
    ) -> Self {
        StyleMarkers { common: Common::new(), paras, chars, direct, direct_color }.label(label)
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
        for (r, turn) in self.direct {
            let [a, b, c, d] = corners(*turn, *r);
            draw.dashed(&[a, b, c, d, a], draw.dashes(), StrokeWidth::Thin, self.direct_color);
        }
        for (r, turn, own) in self.chars {
            draw.stroke(&shape(*turn, *r, corner), StrokeWidth::Medium, color(*own));
        }
        for p in self.paras {
            let color = color(p.color);
            let right = p.edge.left() - style.gap;
            let bar = Rect::from_min_max(pos2(right - style.gap, p.edge.top()), pos2(right, p.edge.bottom()));
            // In columns with hardly a gap there is no place for a marker that wouldn't cover text.
            if p.room.is_some_and(|room| bar.left() < room) {
                continue;
            }
            draw.data_fill(&shape(p.turn, bar, CornerRadius::ZERO), color);
            // The number with the name, else the number alone, else only the bar: whatever fits beside
            // the paragraph without covering the ones above and below it.
            let number = p.number.map(|n| n.to_string());
            let full = p.name.as_ref().map(|name| number.as_ref().map_or_else(|| name.clone(), |n| format!("{n} {name}")));
            for text in [full, number].into_iter().flatten() {
                let run = TextRun::new(text).role(TypeRole::Caption).color(style.ink);
                let size = draw.layout(&run, f32::INFINITY).galley.size() + vec2(2.0 * style.pad, 0.0);
                // The badge stays upright beside turned text: `room_for` is what it takes along and
                // across the paragraph.
                let room_for = p.turn.map_or(size, |(_, spin)| spin.extent(size.x, size.y).into());
                let place = Rect::from_min_size(pos2(bar.left() - style.gap - room_for.x, p.edge.top()), room_for);
                let badge = Rect::from_center_size(turned(p.turn, place.center()), size);
                let on_page = badge.left() >= p.page.left() && (p.turn.is_none() || p.page.contains_rect(badge));
                if !on_page || p.room.is_some_and(|room| place.left() < room) || place.height() > p.edge.height() {
                    continue;
                }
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
    // The paper as drawn, with the document's page color.
    let Rgb(r, g, b) = super::page_render_options(app, false).paper_of(page_doc(app));
    let paper = Rgba::from(Color32::from_rgb(r, g, b));
    let accent = ensure_contrast(Env::of(ui).tokens.color.accent.solid, paper, non_text_contrast_min(Contrast::Standard));
    let direct_color = DataColor::new(Color32::from_rgb(accent.0[0], accent.0[1], accent.0[2]));
    let palette = palette(&Env::of(ui).tokens.color.data.series, paper);
    let color = |number: Option<usize>| Some(palette[used.as_ref()?.place(number?)]);
    for placed in body.pages {
        let Some(marks) = cached(app, layout, shown, placed.page) else { continue };
        let doc = page_doc(app);
        let at = |x: f32, y: f32| placed.to_screen(Point::new(f64::from(x), f64::from(y)));
        let rect = |r: &PageRect| Rect::from_two_pos(at(r.x, r.y), at(r.x + r.w, r.y + r.h));
        let turn = |spin: Turned| spin.map(|(x, y, spin)| (at(x, y), spin));
        let size = layout.pages.get(placed.page).map_or((0.0, 0.0), |p| (p.w, p.h));
        let sheet = Rect::from_two_pos(at(0.0, 0.0), at(size.0, size.1));
        for id in marks.paras.iter().map(|m| &m.style).chain(marks.chars.iter().map(|m| &m.style)) {
            let name = name_of(doc, id);
            if !names.contains(&name) {
                names.push(name);
            }
        }
        for m in &marks.paras {
            let name = name_of(doc, &m.style);
            let edge = Rect::from_min_max(at(m.left, m.top), at(m.left, m.bottom));
            paras.push(ScreenPara {
                edge,
                room: m.room.map(|x| at(x, m.top).x),
                page: sheet,
                turn: turn(m.spin),
                number: m.number,
                color: color(m.number),
                name: (show_names && m.in_margin).then_some(name),
            });
        }
        chars.extend(marks.chars.iter().map(|m| (rect(&m.area.rect), turn(m.area.spin), color(m.number))));
        direct.extend(marks.direct.iter().map(|a| (rect(&a.rect), turn(a.spin))));
    }
    if paras.is_empty() && chars.is_empty() && direct.is_empty() {
        return;
    }
    let mut label = if shown.styles { tl!("Style Markers") } else { tl!("Direct Formatting Markers") }.to_string();
    if !names.is_empty() {
        label = format!("{label}: {}", names.join(", "));
    }
    StyleMarkers::new(label, &paras, &chars, &direct, direct_color).show_at(ui, body.rect);
}
