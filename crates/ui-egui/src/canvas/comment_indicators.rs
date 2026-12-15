//! Collapsed comment indicator icons in the page margin (#10943): shown when comments exist and
//! markup is enabled, while margin balloons are not displayed (Show Comments toggled off or List
//! mode). Clicking an indicator reveals and focuses that comment.

use craft::behavior::kurbo::Point;
use craft::behavior::{CursorIcon, HitLevel, HitPriority, HitShape, IconId, Metrics, PartKey, PointerButton, PressPhase, Sense};
use craft::pages::ui::PageBody;
use craft::ui::contract::{
    Access, Common, Component, Cx, MeasureCx, Name, NoValue, Outcome, PaintUi, PartsCx, Pointer as _, Props as _, Role, Show as _,
};
use craft::ui::primitives::{IconSpec, PaintShape, StrokeWidth};
use craft::ui::style::{ComponentStyle, StyleColor, StyleCx};
use egui::{CornerRadius, Rect, Response, Ui, Vec2, pos2, vec2};
use serde_json::json;
use wordcraft_doc::{Pos, StoryRef};
use wordcraft_engine::CommentViewMode;

use super::{CommentDisplay, DocLayout, WordApp, comment_mark};

/// Part key family for each collapsed margin comment indicator (indexed by comment id).
const INDICATOR: PartKey = PartKey::new("comment-indicator");

/// One indicator icon placed in a page's trailing margin.
#[derive(Clone, Debug)]
struct Indicator {
    id: u32,
    pos: Pos,
    rect: Rect,
    active: bool,
    label: String,
}

#[derive(Clone, Debug, PartialEq, ComponentStyle)]
struct IndicatorsStyle {
    #[style(metrics)]
    metrics: Metrics,
    icon_side: f32,
    hit_side: f32,
    gap: f32,
    radius: f32,
    accent: StyleColor,
    muted: StyleColor,
    hover: StyleColor,
}

#[derive(Debug)]
struct IndicatorsOutput {
    response: Response,
    clicked: Option<(u32, Pos)>,
}

impl Outcome for IndicatorsOutput {
    type Value = NoValue;

    fn response(&self) -> &Response {
        &self.response
    }
}

#[derive(craft::ui::contract::Component, craft::ui::contract::Props)]
#[component(canvas_control)]
struct CommentIndicators {
    #[common]
    common: Common,
    items: Vec<Indicator>,
    clicked: Option<(u32, Pos)>,
}

impl Component for CommentIndicators {
    const ROLE: Role = Role::GROUP;
    const OVERLAYS: bool = false;
    type Style = IndicatorsStyle;
    type Output = IndicatorsOutput;

    fn style(cx: &StyleCx<'_>, _: CommentIndicatorsStyleKey) -> IndicatorsStyle {
        let t = cx.tokens;
        IndicatorsStyle {
            metrics: Metrics::new(),
            icon_side: t.size.icon.sm,
            hit_side: t.size.control.sm,
            gap: t.space.gap.tight,
            radius: t.shape.radius.sm,
            accent: cx.color(t.color.accent.solid),
            muted: cx.color(t.color.text.muted),
            hover: cx.color(t.color.state.hover),
        }
    }

    fn measure(&mut self, _: &MeasureCx<'_, Self>) -> Vec2 {
        Vec2::ZERO
    }

    fn parts(&mut self, _rect: Rect, cx: &mut PartsCx<'_, Self>) {
        let handle = HitPriority::new(HitLevel::Handle, 0);
        for item in &self.items {
            cx.part(INDICATOR.at(u64::from(item.id)), HitShape::Rect(item.rect))
                .sense(Sense::CLICK)
                .priority(handle)
                .cursor(CursorIcon::PointingHand)
                .pointer_only("comments are also reachable via Review › Previous/Next Comment");
        }
    }

    fn update(&mut self, cx: &mut Cx<'_, Self>) {
        for item in &self.items {
            let hit = cx
                .part_if_declared(INDICATOR.at(u64::from(item.id)))
                .is_some_and(|r| matches!(&r.press.phase, PressPhase::Release { start, click: true, .. } if start.button == PointerButton::Primary));
            if hit {
                self.clicked = Some((item.id, item.pos.clone()));
                break;
            }
        }
    }

    fn paint(&mut self, ui: &mut PaintUi<'_>, cx: &Cx<'_, Self>) {
        let style = cx.style;
        let corner = CornerRadius::from(style.radius);
        for item in &self.items {
            let part = INDICATOR.at(u64::from(item.id));
            let hovered = cx.part_if_declared(part).is_some_and(|r| r.hovered);
            let draw = ui.draw();
            if hovered {
                draw.fill(&PaintShape::Rect(item.rect, corner), style.hover);
            }
            let (color, stroke_width) = if item.active { (style.accent, StrokeWidth::Medium) } else { (style.muted, StrokeWidth::Thin) };
            draw.stroke(&PaintShape::Rect(item.rect, corner), stroke_width, color);
            let icon_rect = Rect::from_center_size(item.rect.center(), Vec2::splat(style.icon_side));
            draw.icon(icon_rect, &IconSpec::svg(IconId::new("comment")).color(color));
        }
    }

    fn access(&self, access: &mut Access, _: &Cx<'_, Self>) {
        for item in &self.items {
            let node = access.node(INDICATOR.at(u64::from(item.id)), Role::BUTTON);
            node.name = Name::Text(item.label.clone());
            node.flags.set(craft::theme::Flags::SELECTED, item.active);
        }
    }

    fn finish(self, cx: Cx<'_, Self>) -> IndicatorsOutput {
        IndicatorsOutput { response: cx.response.clone(), clicked: self.clicked }
    }
}

/// Shows compact speech-bubble indicators in the trailing margin of each page for comments whose
/// margin balloon is not currently displayed (Show Comments toggled off, List mode, or excluded by
/// `CommentDisplay::Selected`).
pub(super) fn show(app: &mut WordApp, ui: &mut Ui, layout: &DocLayout, body: &PageBody<'_>) {
    let s = &app.session;
    if !s.view.show_markup || !s.prefs.markup.comments || s.doc.comments.is_empty() {
        return;
    }
    let balloons_active = s.balloons_shown() && s.view.show_comments;
    let only_selected_balloon = s.prefs.markup.comment_display == CommentDisplay::Selected;
    // When every comment already has a margin balloon beside the page, indicators are redundant.
    if balloons_active && !only_selected_balloon {
        return;
    }
    let visible_balloon_id = if balloons_active { super::geometry::shown_comment(app) } else { None };
    let env = craft::ui::runtime::env::Env::of(ui);
    let rtl = env.direction.is_rtl();
    let side = env.tokens.size.control.sm;
    let gap = env.tokens.space.gap.tight;
    let margin_inset = env.tokens.space.pad.regular + side / 2.0;

    let comments_by_id = &s.doc.comments;
    let is_reply = |c: &wordcraft_doc::Comment| c.parent.is_some_and(|p| comments_by_id.contains_key(&p));
    let active_id = app
        .canvas
        .selected_balloon()
        .or_else(|| app.canvas.pane_comment.filter(|(doc, _)| *doc == s.document_id()).map(|(_, id)| id))
        .or_else(|| wordcraft_engine::cmd::review::comment_range_at_caret(s));

    let mut raw: Vec<(usize, f32, u32, Pos, String)> = Vec::new();
    for (id, pos) in wordcraft_engine::cmd::review::comment_list(s) {
        let Some(pos) = pos else { continue };
        let Some(c) = comments_by_id.get(&id) else { continue };
        if is_reply(c) || visible_balloon_id == Some(id) {
            continue;
        }
        let Some(caret) = layout.caret_on(&pos, s.page_hint) else { continue };
        let Some(page) = body.pages.iter().find(|p| p.page == caret.page) else { continue };
        let center_y = page.to_screen(Point::new(f64::from(caret.x), f64::from(caret.top + caret.height * 0.5))).y;
        let text = s.doc.plain_text(StoryRef::Part(c.part));
        let preview = text.trim();
        let label = if preview.is_empty() {
            tl!("Comment").to_string()
        } else {
            format!("{}: {preview}", if c.author.is_empty() { tl!("Author") } else { c.author.as_str() })
        };
        raw.push((page.page, center_y, id, pos, label));
    }
    if raw.is_empty() {
        return;
    }
    raw.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.total_cmp(&b.1)).then(a.2.cmp(&b.2)));

    let mut items: Vec<Indicator> = Vec::with_capacity(raw.len());
    let mut last_on_page: Option<(usize, f32)> = None;
    for (page_idx, center_y, id, pos, label) in raw {
        let Some(page) = body.pages.iter().find(|p| p.page == page_idx) else { continue };
        let mut top = center_y - side / 2.0;
        if let Some((prev_page, prev_bottom)) = last_on_page
            && prev_page == page_idx
        {
            top = top.max(prev_bottom + gap);
        }
        let x = if rtl { page.rect.min.x + margin_inset } else { page.rect.max.x - margin_inset };
        let rect = Rect::from_center_size(pos2(x, top + side / 2.0), vec2(side, side));
        last_on_page = Some((page_idx, rect.max.y));
        if !rect.intersects(body.rect) {
            continue;
        }
        items.push(Indicator { id, pos, rect, active: active_id == Some(id), label });
    }
    if items.is_empty() {
        return;
    }
    let out = CommentIndicators { common: Common::new(), items, clicked: None }.label(tl!("Comment indicators").to_string()).show_at(ui, body.rect);
    if let Some((id, pos)) = out.clicked {
        let _ = app.run("review.showComments", json!({"value": true}));
        app.session.set_selection(wordcraft_engine::Selection::caret(pos));
        if app.session.view.comments_mode == CommentViewMode::List || app.session.view.comments_pane {
            comment_mark::select_pane_comment(app, id, true);
            app.canvas.pending_comment_card = Some((app.session.document_id(), id));
        } else {
            super::balloons::select_balloon(app, id);
            comment_mark::announce(app);
        }
    }
}
