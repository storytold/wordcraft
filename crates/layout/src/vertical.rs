//! Vertical sections (Layout › Text Direction, `w:textDirection` in `w:sectPr`).
//!
//! A vertical section is laid out unturned on a page turned onto its side — lines as long as the
//! page's text area is tall, stacking across its width — and each finished page is then turned
//! onto the real page, as a table cell's turned text is: top-to-bottom lines stack from the right
//! (`tbRl`), bottom-to-top ones from the left (`btLr`). Pictures, shapes and text boxes keep
//! standing upright where the turn carries them; headers and footers stay horizontal.

use wordcraft_doc::StoryRef;
use wordcraft_doc::props::{Borders, TextDirection};
use wordcraft_doc::section::SectionProps;
use wordcraft_geom::{Point, Rect};

use crate::{Page, Placed, turn_point, turn_rect};

/// The page a section running `turn` is laid out on, unturned: the real page `s` on its side,
/// its margins turned with it. `body_top` is where the real page's body starts (below a tall
/// header). Columns divide the turned page's width, so they stack down the real page.
pub(crate) fn unturned_sect(s: &SectionProps, body_top: f32) -> SectionProps {
    let mut v = s.clone();
    v.page_w = s.page_h;
    v.page_h = s.page_w;
    v.gutter = 0.0;
    let (top, right, bottom, left) = (body_top, s.margin_right, s.margin_bottom.abs(), s.margin_left + s.gutter);
    // The unturned frame's (u, v) lands at (W - v, u) for `Down` and (v, H - u) for `Up`: its
    // top edge is the real right edge (left for `Up`), its left edge the real top (bottom).
    match s.text_direction {
        TextDirection::Horizontal => return v,
        TextDirection::Down => {
            (v.margin_top, v.margin_left, v.margin_bottom, v.margin_right) = (right, top, left, bottom);
            v.page_borders = s.page_borders.as_ref().map(|b| Borders { top: b.right, left: b.top, bottom: b.left, right: b.bottom, ..*b });
        }
        TextDirection::Up => {
            (v.margin_top, v.margin_left, v.margin_bottom, v.margin_right) = (left, bottom, right, top);
            v.page_borders = s.page_borders.as_ref().map(|b| Borders { top: b.left, left: b.bottom, bottom: b.right, right: b.top, ..*b });
        }
    }
    v
}

/// Where the unturned frame's origin lands on the real `w` × `h` page.
fn origin(turn: TextDirection, w: f32, h: f32) -> (f32, f32) {
    match turn {
        TextDirection::Horizontal => (0.0, 0.0),
        TextDirection::Down => (w, 0.0),
        TextDirection::Up => (0.0, h),
    }
}

/// Turn a page laid out unturned (see [`unturned_sect`]) onto the real `phys` page.
pub(crate) fn turn_page(page: &mut Page, turn: TextDirection, phys: &SectionProps) {
    if !turn.is_turned() {
        return;
    }
    let (ox, oy) = origin(turn, phys.page_w, phys.page_h);
    page.w = phys.page_w;
    page.h = phys.page_h;
    page.body = turn_rect(turn, ox, oy, page.body);
    // Pictures, shapes and text boxes stand upright: their centres move with the turn. A text
    // box's text moves with its box (it runs as the box says, not as the page does).
    let upright = |r: Rect| {
        let (cx, cy) = turn_point(turn, ox, oy, r.x + r.w / 2.0, r.y + r.h / 2.0);
        Rect::new(cx - r.w / 2.0, cy - r.h / 2.0, r.w, r.h)
    };
    let mut boxes: Vec<(u32, Rect, (f32, f32))> = Vec::new();
    let mut cell_rects: Vec<Rect> = Vec::new();
    let mut body_cells: Vec<Rect> = Vec::new();
    let mut box_cells: Vec<(Rect, (f32, f32))> = Vec::new();
    for it in &mut page.items {
        match it {
            Placed::Object { rect, origin, text_box, group_boxes, .. } => {
                let r = upright(*rect);
                let d = (r.x - rect.x, r.y - rect.y);
                if let Some(id) = text_box {
                    boxes.push((*id, *rect, d));
                }
                for &mut (_, id) in group_boxes {
                    boxes.push((id, *rect, d));
                }
                *rect = r;
                (origin.x, origin.y) = turn_point(turn, ox, oy, origin.x, origin.y);
            }
            Placed::Cell { rect, story, .. } => {
                cell_rects.push(*rect);
                if *story == StoryRef::Body {
                    body_cells.push(*rect);
                }
            }
            _ => {}
        }
    }
    let delta = |id: u32| boxes.iter().find(|(b, _, _)| *b == id).map(|(_, _, d)| *d);
    for it in &page.items {
        if let Placed::Cell { rect, story: StoryRef::Part(id), .. } = it
            && let Some(d) = delta(*id)
        {
            box_cells.push((*rect, d));
        }
    }
    let contains_rect = |outer: Rect, tol: f32, inner: Rect| {
        let e = outer.expand(tol);
        e.contains(Point::new(inner.x, inner.y)) && e.contains(Point::new(inner.right(), inner.bottom()))
    };
    let story_delta = |it: &Placed| -> Option<Option<(f32, f32)>> {
        match it {
            Placed::Lines { story, .. } | Placed::Cell { story, .. } | Placed::Image { story, .. } | Placed::Graphic { story, .. } => {
                Some(match story {
                    StoryRef::Part(id) => delta(*id),
                    _ => None,
                })
            }
            Placed::Shape { object: Some(pos), .. } => Some(match pos.story {
                StoryRef::Part(id) => delta(id),
                _ => None,
            }),
            _ => None,
        }
    };
    let deltas: Vec<Option<(f32, f32)>> = (0..page.items.len())
        .map(|i| {
            let it = &page.items[i];
            if let Some(d) = story_delta(it) {
                return d;
            }
            if let Placed::Clip { items, .. } = it {
                return items.iter().find_map(|c| story_delta(c).flatten());
            }
            let r = bounds(it)?;
            boxes.iter().find(|(_, b, _)| contains_rect(*b, 0.5, r))?;
            match it {
                Placed::Fill { rect, .. } => {
                    if let Some((_, d)) = box_cells.iter().find(|(cr, _)| contains_rect(*cr, 0.5, *rect)) {
                        return Some(*d);
                    }
                    if body_cells.iter().any(|cr| contains_rect(*cr, 0.5, *rect)) {
                        return None;
                    }
                    page.items[i + 1..].iter().find(|n| !matches!(n, Placed::Fill { .. })).and_then(|n| story_delta(n).flatten())
                }
                Placed::Rule { .. } => {
                    if let Some((_, d)) = box_cells.iter().find(|(cr, _)| contains_rect(*cr, 1.5, r)) {
                        return Some(*d);
                    }
                    if body_cells.iter().any(|cr| contains_rect(*cr, 1.5, r)) {
                        return None;
                    }
                    page.items[..i].iter().rev().find(|p| !matches!(p, Placed::Rule { .. })).and_then(|p| story_delta(p).flatten())
                }
                _ => None,
            }
        })
        .collect();
    for (it, d) in page.items.iter_mut().zip(deltas) {
        if matches!(it, Placed::Object { .. }) {
            continue;
        }
        if let Some((dx, dy)) = d {
            it.translate(dx, dy);
            continue;
        }
        turn_item(it, turn, (ox, oy), &cell_rects, &upright);
    }
}

fn turn_item(it: &mut Placed, turn: TextDirection, (ox, oy): (f32, f32), cell_rects: &[Rect], upright: &dyn Fn(Rect) -> Rect) {
    match it {
        Placed::Image { rect, .. } | Placed::Shape { rect, .. } | Placed::Graphic { rect, .. } => *rect = upright(*rect),
        Placed::Clip { rect, items, .. } => {
            *rect = if cell_rects.contains(rect) { turn_rect(turn, ox, oy, *rect) } else { upright(*rect) };
            for inner in items {
                turn_item(inner, turn, (ox, oy), cell_rects, upright);
            }
        }
        _ => it.turn(turn, ox, oy),
    }
}

/// An item's unturned page area (lines: their band; `None` for turned lines, which a text box
/// in the section holds).
fn bounds(it: &Placed) -> Option<Rect> {
    match it {
        Placed::Lines { para, l0, l1, x, y, turn, .. } if !turn.is_turned() => {
            let first = para.lines.get(*l0)?;
            let last = para.lines.get(l1.checked_sub(1)?)?;
            let right = para.lines.get(*l0..*l1).unwrap_or(&[]).iter().map(|l| l.right).fold(0.0f32, f32::max);
            Some(Rect::new(*x, *y, right, last.top + last.height - first.top))
        }
        Placed::Lines { .. } => it.turned_bounds(),
        Placed::Fill { rect, .. }
        | Placed::Image { rect, .. }
        | Placed::Shape { rect, .. }
        | Placed::Graphic { rect, .. }
        | Placed::Clip { rect, .. }
        | Placed::Cell { rect, .. }
        | Placed::Object { rect, .. } => Some(*rect),
        Placed::Rule { x0, y0, x1, y1, .. } => Some(Rect::new(x0.min(*x1), y0.min(*y1), (x1 - x0).abs(), (y1 - y0).abs())),
    }
}
