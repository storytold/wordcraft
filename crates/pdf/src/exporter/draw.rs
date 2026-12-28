use super::super::NormalizedF32;
use super::text::GlyphPaint;
use super::{
    ContentTag, Draw, Exporter, Fill, FillRule, LineCap, LineJoin, LineStyle, PathBuilder, Rect, Rgb, Role, ShapeKind, Size, SpanTag, Stroke,
    StrokeDash, Surface, Transform, append_path, fill, grown, krilla, norm, ok, paint_fill, pdf_line_cap, rect_path, rgb, shape_effects, shape_path,
    vector_picture,
};
use wordcraft_doc::picfx::PicFx;

pub(super) struct TextClip<'a> {
    rect: kurbo::Rect,
    transform: kurbo::Affine,
    parent: Option<&'a TextClip<'a>>,
}

impl<'a> TextClip<'a> {
    pub(super) fn new(rect: &Rect, transform: kurbo::Affine, parent: Option<&'a Self>) -> Self {
        let [x0, y0, x1, y1] = [rect.x, rect.y, rect.right(), rect.bottom()].map(f64::from);
        Self { rect: kurbo::Rect::new(x0, y0, x1, y1), transform, parent }
    }
}

#[derive(Clone, Copy)]
pub(super) struct TextFrame<'a> {
    /// The transform from local drawing coordinates to the layout page.
    transform: kurbo::Affine,
    paragraph: Option<usize>,
    turned: bool,
    clip: Option<&'a TextClip<'a>>,
}

impl<'a> TextFrame<'a> {
    fn new(paragraph: Option<usize>, clip: Option<&'a TextClip<'a>>) -> Self {
        Self { transform: kurbo::Affine::IDENTITY, paragraph, turned: false, clip }
    }

    fn inside(self, matrix: [f32; 6]) -> Self {
        Self { transform: self.transform * kurbo::Affine::new(matrix.map(f64::from)), ..self }
    }

    pub(super) fn project_link(self, mut rect: kurbo::Rect) -> Option<(kurbo::Rect, Option<krilla::geom::Quadrilateral>)> {
        // In the glyphs' frame a cell's clip follows the same surrounding rotation as its text.
        // Intersect before taking the page bounding box, so a rotated box cannot restore hidden text.
        let to_text = self.transform.inverse();
        let mut clip = self.clip;
        while let Some(active) = clip {
            rect = rect.intersect((to_text * active.transform).transform_rect_bbox(active.rect));
            if rect.is_zero_area() {
                return None;
            }
            clip = active.parent;
        }
        let [a, b, c, d, ..] = self.transform.as_coeffs();
        // A right-angle rotation from the display list can carry f32 trigonometric roundoff.
        let axis_aligned = b.abs().max(c.abs()) < 1e-6 || a.abs().max(d.abs()) < 1e-6;
        let quad = (!axis_aligned).then(|| {
            // Preserve the clipped rectangle's four corners so a neighboring diagonal link
            // cannot claim the empty area of its bounding box. Krilla maps these to PDF space.
            let mut corners = [(rect.x0, rect.y1), (rect.x1, rect.y1), (rect.x1, rect.y0), (rect.x0, rect.y0)];
            if self.transform.determinant() < 0.0 {
                corners.swap(0, 1);
                corners.swap(2, 3);
            }
            krilla::geom::Quadrilateral(corners.map(|corner| {
                let p = self.transform * kurbo::Point::from(corner);
                krilla::geom::Point::from_xy(p.x as f32, p.y as f32)
            }))
        });
        Some((self.transform.transform_rect_bbox(rect), quad))
    }
}

fn has_linked_glyphs(draw: &Draw) -> bool {
    match draw {
        Draw::Glyphs { link, .. } => link.is_some(),
        Draw::Clip { items, .. } | Draw::Rotated { items, .. } | Draw::Turned { items, .. } => items.iter().any(has_linked_glyphs),
        _ => false,
    }
}

pub(super) fn has_turned_link(draw: &Draw) -> bool {
    match draw {
        Draw::Turned { items, .. } => items.iter().any(has_linked_glyphs),
        Draw::Clip { items, .. } | Draw::Rotated { items, .. } => items.iter().any(has_turned_link),
        _ => false,
    }
}

impl Exporter<'_> {
    fn draw_glyphs_item(&mut self, s: &mut Surface, d: &Draw, para_tag: Option<usize>, turn: Option<TextFrame<'_>>) {
        let Draw::Glyphs { face, size, glyphs, color, alpha, synth_bold, synth_italic, text, link, ranges, x_scale, .. } = d else {
            return;
        };
        let paint = GlyphPaint { color: *color, alpha: *alpha, bold: *synth_bold, italic: *synth_italic };
        let scale = if x_scale.is_finite() && *x_scale > 0.0 && (x_scale - 1.0).abs() > 1e-4 { *x_scale } else { 1.0 };
        match glyphs.first().map(|g| g.1).filter(|_| scale != 1.0) {
            // Scaled letters (`w:w`): drawn stretched across from the run's start, their
            // positions brought back so the stretch puts each where the layout has it.
            Some(x0) => {
                let moved: Vec<(u32, f32, f32)> = glyphs.iter().map(|&(g, x, y)| (g, x0 + (x - x0) / scale, y)).collect();
                s.push_transform(&Transform::from_row(scale, 0.0, 0.0, 1.0, x0 * (1.0 - scale), 0.0));
                self.glyphs(s, (face, *size), &moved, paint, (text, ranges), para_tag);
                s.pop();
            }
            None => self.glyphs(s, (face, *size), glyphs, paint, (text, ranges), para_tag),
        }
        if self.opts.links
            && let Some(l) = link
        {
            self.link_rect(face, *size, glyphs, l, turn, scale);
        }
    }

    pub(super) fn draw_line_glyphs(&mut self, s: &mut Surface, d: &Draw, idx: usize, turn: Option<TextFrame<'_>>) {
        if self.opts.tagged && self.opts.links && matches!(d, Draw::Glyphs { link: Some(_), .. }) {
            self.last_link = None;
            let id = s.start_tagged(ContentTag::Span(SpanTag::empty()));
            self.draw_glyphs_item(s, d, None, turn);
            s.end_tagged();
            self.attach_para_link(idx, id);
        } else {
            self.draw_glyphs_item(s, d, Some(idx), turn);
        }
    }

    pub(super) fn draw_linked_turn(&mut self, s: &mut Surface, d: &Draw, idx: usize, clip: Option<&TextClip<'_>>) {
        let paragraph = self.opts.tagged.then_some(idx);
        self.draw_in_frame(s, d, Some(TextFrame::new(paragraph, clip)));
    }

    pub(super) fn draw(&mut self, s: &mut Surface, d: &Draw) {
        self.draw_in_frame(s, d, None);
    }

    /// Paint one display item on the PDF surface in its current point-coordinate system.
    /// Nested clips and turns are pushed and popped around their child items. Shape and path
    /// outlines set their own dash and cap state, then clear their fill and stroke; ink retains
    /// round caps independently of the optional shape-outline setting.
    fn draw_in_frame(&mut self, s: &mut Surface, d: &Draw, frame: Option<TextFrame<'_>>) {
        let paragraph = frame.and_then(|frame| frame.paragraph);
        if let Some(idx) = paragraph
            && !matches!(d, Draw::Glyphs { .. } | Draw::Clip { .. } | Draw::Turned { .. } | Draw::Rotated { .. })
        {
            self.tagged(s, Role::Para(idx), None, |me, s| me.draw(s, d));
            return;
        }
        match d {
            Draw::Figure { draws, .. } => {
                for d in draws {
                    self.draw(s, d);
                }
            }
            Draw::Glyphs { .. } => {
                let turn = frame.filter(|frame| frame.turned);
                if let Some(idx) = paragraph {
                    self.draw_line_glyphs(s, d, idx, turn);
                } else {
                    self.draw_glyphs_item(s, d, None, turn);
                }
            }
            Draw::Fill { rect, color, alpha, .. } => {
                if let Some(p) = rect_path(rect) {
                    s.set_stroke(None);
                    s.set_fill(Some(fill(*color, *alpha)));
                    s.draw_path(&p);
                    s.set_fill(None);
                }
            }
            Draw::Line { x0, y0, x1, y1, width, color, stroke, alpha, .. } => self.line(s, (*x0, *y0, *x1, *y1), *width, *color, *stroke, *alpha),
            Draw::Image { rect, media, crop, alpha, fx, .. } => {
                if let Some(&li) = self.picture_link_at.get(&std::ptr::from_ref(d).addr()) {
                    self.figure_links.push(li);
                }
                self.picture(s, rect, media, crop, *alpha, *fx);
            }
            Draw::Path { segs, fill: f, stroke, stroke_width, dash, cap } => {
                let mut pb = PathBuilder::new();
                append_path(&mut pb, &wordcraft_layout::display::seg_path(segs));
                let Some(p) = pb.finish() else { return };
                s.set_fill(f.as_ref().map(paint_fill));
                s.set_stroke(stroke.map(|c| Stroke {
                    paint: rgb::Color::new(c.0, c.1, c.2).into(),
                    // Width 0 (or none) is a hairline.
                    width: if stroke_width.is_finite() && *stroke_width > 0.0 { stroke_width.clamp(0.25, 200.0) } else { 0.75 },
                    dash: (!dash.is_empty()).then(|| StrokeDash { array: dash.clone(), offset: 0.0 }),
                    line_cap: pdf_line_cap(*cap),
                    ..Default::default()
                }));
                if f.is_some() || stroke.is_some() {
                    s.draw_path(&p);
                }
                s.set_fill(None);
                s.set_stroke(None);
            }
            Draw::Ink { pts, color, width, alpha } => {
                let mut pb = PathBuilder::new();
                let mut used = 0usize;
                let mut last = (0.0, 0.0);
                for &(x, y) in pts.iter().filter(|(x, y)| ok(*x) && ok(*y)) {
                    if used > 0 {
                        pb.line_to(x, y);
                    } else {
                        pb.move_to(x, y);
                    }
                    used += 1;
                    last = (x, y);
                }
                // A tap (one usable point): a zero-length line, which round caps draw as a dot.
                if used == 1 {
                    pb.line_to(last.0, last.1);
                }
                let Some(p) = pb.finish() else { return };
                s.set_fill(None);
                s.set_stroke(Some(Stroke {
                    paint: rgb::Color::new(color.0, color.1, color.2).into(),
                    width: if width.is_finite() { width.clamp(0.25, 200.0) } else { 1.0 },
                    opacity: norm(*alpha),
                    line_cap: LineCap::Round,
                    line_join: LineJoin::Round,
                    ..Default::default()
                }));
                s.draw_path(&p);
                s.set_stroke(None);
            }
            Draw::Shape { rect, kind, fill: f, stroke, stroke_width, effects, corner, dash, cap } => {
                let Some(p) = shape_path(*kind, rect, *corner) else { return };
                let can_fill = *kind != ShapeKind::Line;
                let fx = effects.sanitized();
                if !fx.is_empty() && (f.is_some() && can_fill || stroke.is_some()) {
                    shape_effects(s, (*kind, *corner), rect, &fx, (f.is_some() && can_fill, stroke.is_some(), *stroke_width));
                }
                // Soft edges: the fill fades out toward the outline (which fades with it).
                if let (Some(rad), Some(c), true) = (fx.soft_edge, f.as_ref(), can_fill) {
                    let rad = rad.min(rect.w.min(rect.h) / 2.0).max(0.0);
                    s.set_stroke(None);
                    for (g, paint) in c.soft_bands(rad) {
                        if let Some(p) = shape_path(*kind, &grown(rect, g, 0.0, 0.0), *corner) {
                            s.set_fill(Some(paint_fill(&paint)));
                            s.draw_path(&p);
                        }
                    }
                    s.set_fill(None);
                    return;
                }
                s.set_fill(f.as_ref().filter(|_| can_fill).map(paint_fill));
                s.set_stroke(stroke.map(|c| Stroke {
                    paint: rgb::Color::new(c.0, c.1, c.2).into(),
                    width: if stroke_width.is_finite() { stroke_width.clamp(0.25, 200.0) } else { 0.75 },
                    dash: (!dash.is_empty()).then(|| StrokeDash { array: dash.clone(), offset: 0.0 }),
                    line_cap: pdf_line_cap(*cap),
                    ..Default::default()
                }));
                if f.is_some() && can_fill || stroke.is_some() {
                    s.draw_path(&p);
                }
                s.set_fill(None);
                s.set_stroke(None);
            }
            Draw::Art { path, fx, color, alpha, .. } => {
                for l in wordcraft_layout::wordart::art_layers(path, fx, *color, *alpha) {
                    let mut pb = PathBuilder::new();
                    append_path(&mut pb, &l.path);
                    let Some(p) = pb.finish() else { continue };
                    let Fill { paint, opacity, .. } = paint_fill(&l.paint);
                    match l.stroke {
                        Some(w) => {
                            s.set_fill(None);
                            s.set_stroke(Some(Stroke {
                                paint,
                                width: w.clamp(0.1, 400.0),
                                opacity,
                                line_join: LineJoin::Round,
                                ..Default::default()
                            }));
                        }
                        None => {
                            s.set_stroke(None);
                            s.set_fill(Some(Fill { paint, opacity, rule: FillRule::NonZero }));
                        }
                    }
                    s.draw_path(&p);
                }
                s.set_fill(None);
                s.set_stroke(None);
            }
            Draw::Mark { .. } | Draw::MarkText { .. } => {}
            Draw::Clip { rect, items } => {
                let Some(path) = rect_path(rect) else { return };
                s.push_clip_path(&path, &FillRule::NonZero);
                let parent = frame.unwrap_or(TextFrame::new(None, None));
                let clip = TextClip::new(rect, parent.transform, parent.clip);
                let frame = self.opts.links.then_some(TextFrame { clip: Some(&clip), ..parent });
                for it in items {
                    self.draw_in_frame(s, it, frame);
                }
                s.pop();
            }
            Draw::Turned { x, y, turn, items } => {
                if !ok(*x) || !ok(*y) {
                    return;
                }
                let [a, b, c, d, e, f] = Draw::turn_matrix(*turn, *x, *y);
                s.push_transform(&Transform::from_row(a, b, c, d, e, f));
                let frame = self.opts.links.then(|| {
                    let frame = frame.unwrap_or(TextFrame::new(None, None)).inside([a, b, c, d, e, f]);
                    TextFrame { turned: true, ..frame }
                });
                for it in items {
                    self.draw_in_frame(s, it, frame);
                }
                s.pop();
            }
            Draw::Rotated { cx, cy, spin, items } => {
                if !ok(*cx) || !ok(*cy) {
                    return;
                }
                let [a, b, c, d, e, f] = spin.matrix(*cx, *cy);
                s.push_transform(&Transform::from_row(a, b, c, d, e, f));
                let frame = self.opts.links.then(|| frame.unwrap_or(TextFrame::new(None, None)).inside([a, b, c, d, e, f]));
                for it in items {
                    self.draw_in_frame(s, it, frame);
                }
                s.pop();
            }
        }
    }

    fn line(&mut self, s: &mut Surface, (x0, y0, x1, y1): (f32, f32, f32, f32), width: f32, c: Rgb, style: LineStyle, alpha: f32) {
        if ![x0, y0, x1, y1].iter().all(|v| ok(*v)) {
            return;
        }
        let w = if width.is_finite() { width.clamp(0.1, 100.0) } else { 0.5 };
        let paint: krilla::paint::Paint = rgb::Color::new(c.0, c.1, c.2).into();
        let stroke = |width: f32, dash: Option<StrokeDash>, cap: LineCap| Stroke {
            paint: paint.clone(),
            width,
            opacity: norm(alpha),
            dash,
            line_cap: cap,
            ..Default::default()
        };
        let seg = |s: &mut Surface, dx: f32, dy: f32| {
            let mut pb = PathBuilder::new();
            pb.move_to(x0 + dx, y0 + dy);
            pb.line_to(x1 + dx, y1 + dy);
            if let Some(p) = pb.finish() {
                s.draw_path(&p);
            }
        };
        s.set_fill(None);
        match style {
            LineStyle::Solid => {
                s.set_stroke(Some(stroke(w, None, LineCap::Butt)));
                seg(s, 0.0, 0.0);
            }
            LineStyle::Dotted | LineStyle::Dashed | LineStyle::BorderDotted | LineStyle::BorderDashed | LineStyle::BorderDotDash => {
                let array = style.dashes().unwrap_or(&[]).iter().map(|k| k * w).collect();
                s.set_stroke(Some(stroke(w, Some(StrokeDash { array, offset: 0.0 }), LineCap::Butt)));
                seg(s, 0.0, 0.0);
            }
            LineStyle::Double => {
                // Two thinner lines either side of the centre line.
                let (dx, dy) = (x1 - x0, y1 - y0);
                let len = (dx * dx + dy * dy).sqrt().max(1e-3);
                let (nx, ny) = (-dy / len * w * 0.9, dx / len * w * 0.9);
                s.set_stroke(Some(stroke(w * 0.6, None, LineCap::Butt)));
                seg(s, nx, ny);
                seg(s, -nx, -ny);
            }
            LineStyle::Triple => {
                // Three thin lines, spaced as a double's, across the line's direction.
                let (dx, dy) = (x1 - x0, y1 - y0);
                let len = (dx * dx + dy * dy).sqrt().max(1e-3);
                let (nx, ny) = (-dy / len * w * 1.8, dx / len * w * 1.8);
                s.set_stroke(Some(stroke(w * 0.6, None, LineCap::Butt)));
                seg(s, nx, ny);
                seg(s, 0.0, 0.0);
                seg(s, -nx, -ny);
            }
            LineStyle::Wave => {
                let amp = (w * 1.2).max(0.8);
                let step = amp * 2.0;
                let (dx, dy) = (x1 - x0, y1 - y0);
                let len = (dx * dx + dy * dy).sqrt();
                if len >= 1e-3 {
                    let (ux, uy) = (dx / len, dy / len);
                    let (nx, ny) = (-uy, ux);
                    let mut pb = PathBuilder::new();
                    pb.move_to(x0, y0);
                    let mut t = 0.0;
                    let mut up = true;
                    while t < len && t < 20_000.0 {
                        let nt = (t + step).min(len);
                        let mid_t = (t + nt) / 2.0;
                        let sign = if up { -1.0 } else { 1.0 };
                        let cx = x0 + ux * mid_t + nx * amp * sign;
                        let cy = y0 + uy * mid_t + ny * amp * sign;
                        let ex = x0 + ux * nt;
                        let ey = y0 + uy * nt;
                        pb.quad_to(cx, cy, ex, ey);
                        t = nt;
                        up = !up;
                    }
                    s.set_stroke(Some(stroke(w * 0.8, None, LineCap::Round)));
                    if let Some(p) = pb.finish() {
                        s.draw_path(&p);
                    }
                }
            }
        }
        s.set_stroke(None);
    }

    /// The page's linear gradient fill, its stops' transparencies carried into the shading.
    pub(super) fn page_gradient(&mut self, s: &mut Surface, g: &wordcraft_doc::fill::Gradient, w: f32, h: f32) {
        if !(ok(w) && ok(h) && w > 0.0 && h > 0.0) || !gradient_paints(g) {
            return;
        }
        let Some(p) = rect_path(&Rect::new(0.0, 0.0, w, h)) else { return };
        // A `scaled` line takes the angle of the page squashed to a square, as a shape fill's
        // gradient does; a path gradient or no angle runs top to bottom, as it did.
        let (dx, dy) = g.kind.linear_direction(w, h).unwrap_or((0.0, 1.0));
        let len = w * dx.abs() + h * dy.abs();
        let (cx, cy) = (w / 2.0, h / 2.0);
        let mut ordered: Vec<&wordcraft_doc::wordart::GradStop> = g.stops.iter().filter(|s| s.pos.is_finite()).collect();
        ordered.sort_by(|a, b| a.pos.total_cmp(&b.pos));
        let stops: Vec<krilla::paint::Stop> = ordered
            .into_iter()
            .map(|s| krilla::paint::Stop {
                offset: norm(s.pos / 100.0),
                color: rgb::Color::new(s.color.0, s.color.1, s.color.2).into(),
                opacity: norm(1.0 - s.transparency / 100.0),
            })
            .collect();
        let paint: krilla::paint::Paint = krilla::paint::LinearGradient {
            x1: cx - dx * len / 2.0,
            y1: cy - dy * len / 2.0,
            x2: cx + dx * len / 2.0,
            y2: cy + dy * len / 2.0,
            transform: Transform::default(),
            spread_method: krilla::paint::SpreadMethod::Pad,
            stops,
            anti_alias: true,
        }
        .into();
        s.set_fill(Some(Fill { paint, opacity: NormalizedF32::ONE, rule: FillRule::NonZero }));
        s.draw_path(&p);
        s.set_fill(None);
    }

    /// The page's pattern fill: the preset's unit tile at 8 points, repeated over the page (the
    /// same geometry the raster renderer uses).
    pub(super) fn page_pattern(&mut self, s: &mut Surface, p: &wordcraft_doc::PagePattern, w: f32, h: f32) {
        const TILE: f32 = 8.0;
        const MAX_TILES: f32 = 40_000.0;
        if !(ok(w) && ok(h) && w > 0.0 && h > 0.0) {
            return;
        }
        let p = p.sanitized();
        let alpha = 1.0 - p.transparency / 100.0;
        if alpha <= 0.0 {
            return;
        }
        let (cols, rows) = ((w / TILE).ceil(), (h / TILE).ceil());
        if !(cols.is_finite() && rows.is_finite()) || cols * rows > MAX_TILES {
            // Too many tiles to draw: keep the pattern's back colour over the page rather than
            // losing the background entirely (the page colour is its fallback, not painted).
            if let Some(back) = rect_path(&Rect::new(0.0, 0.0, w, h)) {
                s.set_fill(Some(fill(p.back, alpha)));
                s.draw_path(&back);
                s.set_fill(None);
            }
            return;
        }
        let Some(back) = rect_path(&Rect::new(0.0, 0.0, w, h)) else { return };
        // The back and the marks are one pattern: draw both opaque in a group and fade the group
        // once, so a partly transparent pattern doesn't show its back through its own marks.
        // Clipped to the page: marks are laid out on whole tiles, which can overhang the page.
        let grouped = alpha < 1.0;
        if grouped {
            s.push_opacity(norm(alpha));
        }
        s.push_clip_path(&back, &FillRule::NonZero);
        s.set_fill(Some(fill(p.back, 1.0)));
        s.draw_path(&back);
        s.set_fill(None);
        let tile = p.tile();
        let (cols, rows) = (cols.max(1.0) as usize, rows.max(1.0) as usize);
        if !tile.rects.is_empty() {
            let mut pb = PathBuilder::new();
            for ty in -1..=rows as i32 {
                for tx in -1..=cols as i32 {
                    let (ox, oy) = (tx as f32 * TILE, ty as f32 * TILE);
                    for [x, y, rw, rh] in &tile.rects {
                        if let Some(r) = krilla::geom::Rect::from_xywh(ox + x * TILE, oy + y * TILE, rw * TILE, rh * TILE) {
                            pb.push_rect(r);
                        }
                    }
                }
            }
            if let Some(path) = pb.finish() {
                s.set_fill(Some(fill(p.fore, 1.0)));
                s.draw_path(&path);
                s.set_fill(None);
            }
        }
        if !tile.dots.is_empty() {
            // All dots share one path: subpaths of one fill draw the same marks as one path per
            // dot, with one path operation per page instead of one per dot per tile.
            const K: f32 = 0.552_284_8;
            let mut pb = PathBuilder::new();
            for ty in -1..=rows as i32 {
                for tx in -1..=cols as i32 {
                    let (ox, oy) = (tx as f32 * TILE, ty as f32 * TILE);
                    for [cx, cy, r] in &tile.dots {
                        let (cx, cy, rx, ry) = (ox + cx * TILE, oy + cy * TILE, r * TILE, r * TILE);
                        pb.move_to(cx + rx, cy);
                        pb.cubic_to(cx + rx, cy + ry * K, cx + rx * K, cy + ry, cx, cy + ry);
                        pb.cubic_to(cx - rx * K, cy + ry, cx - rx, cy + ry * K, cx - rx, cy);
                        pb.cubic_to(cx - rx, cy - ry * K, cx - rx * K, cy - ry, cx, cy - ry);
                        pb.cubic_to(cx + rx * K, cy - ry, cx + rx, cy - ry * K, cx + rx, cy);
                        pb.close();
                    }
                }
            }
            if let Some(path) = pb.finish() {
                s.set_fill(Some(fill(p.fore, 1.0)));
                s.draw_path(&path);
                s.set_fill(None);
            }
        }
        if let Some(width) = tile.strokes.first().map(|s| s[4]) {
            let stroke = Stroke {
                paint: rgb::Color::new(p.fore.0, p.fore.1, p.fore.2).into(),
                width: (width * TILE).clamp(0.05, 8.0),
                opacity: norm(1.0),
                dash: None,
                line_cap: LineCap::Butt,
                ..Default::default()
            };
            // All stroke segments share one stroked path: one path operation per page.
            let mut pb = PathBuilder::new();
            for ty in -1..=rows as i32 {
                for tx in -1..=cols as i32 {
                    let (ox, oy) = (tx as f32 * TILE, ty as f32 * TILE);
                    for [x0, y0, x1, y1, _] in &tile.strokes {
                        pb.move_to(ox + x0 * TILE, oy + y0 * TILE);
                        pb.line_to(ox + x1 * TILE, oy + y1 * TILE);
                    }
                }
            }
            if let Some(path) = pb.finish() {
                s.set_stroke(Some(stroke));
                s.draw_path(&path);
                s.set_stroke(None);
            }
        }
        s.pop();
        if grouped {
            s.pop();
        }
    }

    /// The page's picture or texture fill: tiled at 96 dpi for a `tile` fill as a PDF tiling
    /// pattern, else stretched over the page.
    pub(super) fn page_picture(&mut self, s: &mut Surface, pic: &wordcraft_doc::PagePicture, w: f32, h: f32) {
        if !(w.is_finite() && h.is_finite() && w > 0.0 && h > 0.0) {
            return;
        }
        let dims = self.doc.media.get(&pic.media).and_then(|b| wordcraft_geom::picture::dimensions(b.as_slice()));
        // Centred once at its natural size (an ODT page background that doesn't repeat).
        if let Some((pw, ph)) = dims.filter(|_| pic.fill_type.eq_ignore_ascii_case("center")) {
            let (iw, ih) = centred_size(pw, ph, w, h);
            self.picture(s, &Rect::new((w - iw) / 2.0, (h - ih) / 2.0, iw, ih), &pic.media, &[0.0; 4], 1.0, PicFx::default());
            return;
        }
        if let Some((pw, ph)) = dims.filter(|_| pic.fill_type.eq_ignore_ascii_case("tile")) {
            let (tw, th) = (pw as f32 * 0.75, ph as f32 * 0.75);
            if tw > 0.0 && th > 0.0 && tw.is_finite() && th.is_finite() {
                let Some(rect) = rect_path(&Rect::new(0.0, 0.0, w, h)) else { return };
                // A tiling pattern repeats the one tile in the viewer: it handles tiny tiles and
                // pages needing more than any fixed tile budget without stretching the picture.
                let stream = {
                    let mut builder = s.stream_builder();
                    let mut pattern_surface = builder.surface();
                    self.picture(&mut pattern_surface, &Rect::new(0.0, 0.0, tw, th), &pic.media, &[0.0; 4], 1.0, PicFx::default());
                    pattern_surface.finish();
                    builder.finish()
                };
                let pattern = krilla::paint::Pattern { stream, transform: Transform::default(), width: tw, height: th };
                s.set_fill(Some(Fill { paint: pattern.into(), opacity: NormalizedF32::ONE, rule: FillRule::NonZero }));
                s.draw_path(&rect);
                s.set_fill(None);
                return;
            }
        }
        self.picture(s, &Rect::new(0.0, 0.0, w, h), &pic.media, &[0.0; 4], 1.0, PicFx::default());
    }

    fn picture(&mut self, s: &mut Surface, rect: &Rect, media: &str, crop: &[f32; 4], alpha: f32, fx: PicFx) {
        let Some(clip) = rect_path(rect) else { return };
        if let Some(v) = self.vector(media) {
            vector_picture(self, s, &v, rect, crop, &clip, alpha);
            return;
        }
        let Some(img) = self.image(media, fx) else {
            s.set_stroke(None);
            s.set_fill(Some(fill(Rgb(0xD0, 0xD0, 0xD0), 1.0)));
            s.draw_path(&clip);
            s.set_fill(None);
            return;
        };
        let [cl, ct, vis_w, vis_h] = wordcraft_layout::crop_window(*crop).map(|v| v as f32);
        let (fw, fh) = (rect.w / vis_w, rect.h / vis_h);
        let Some(size) = Size::from_wh(fw.max(0.01), fh.max(0.01)) else { return };
        let fade = alpha < 0.999;
        if fade {
            s.push_opacity(norm(alpha));
        }
        s.push_clip_path(&clip, &FillRule::NonZero);
        s.push_transform(&Transform::from_translate(rect.x - cl * fw, rect.y - ct * fh));
        s.draw_image(img, size);
        s.pop();
        s.pop();
        if fade {
            s.pop();
        }
    }
}

/// Whether a page gradient paints at all: a linear gradient runs between two stops, so it needs
/// two with a finite position. Fewer paint nothing, which is also when the page's `page_color`
/// must be drawn instead of it (`Exporter::page`'s guard asks this same question).
pub(super) fn gradient_paints(g: &wordcraft_doc::fill::Gradient) -> bool {
    g.stops.iter().filter(|s| s.pos.is_finite()).count() >= 2
}

/// A centred page picture's size: its natural size (pixels at 96 dpi), scaled down by one factor
/// for both sides when it is more than four pages wide or tall, so it keeps its shape.
fn centred_size(pw: u32, ph: u32, w: f32, h: f32) -> (f32, f32) {
    let (nw, nh) = (pw as f32 * 0.75, ph as f32 * 0.75);
    if !(nw > 0.0 && nh > 0.0) {
        return (0.0, 0.0);
    }
    let k = ((w * 4.0) / nw).min((h * 4.0) / nh).min(1.0);
    (nw * k, nh * k)
}

#[cfg(test)]
mod centred_tests {
    #[test]
    fn a_centred_picture_too_big_keeps_its_shape() {
        // Fits: natural size.
        assert_eq!(super::centred_size(400, 200, 612.0, 792.0), (300.0, 150.0));
        // Very wide: scaled by one factor to four pages wide, height in proportion.
        let (w, h) = super::centred_size(40_000, 1_000, 100.0, 100.0);
        assert!((w - 400.0).abs() < 0.01 && (h - 10.0).abs() < 0.01, "{w} x {h}");
        assert_eq!(super::centred_size(0, 10, 100.0, 100.0), (0.0, 0.0));
    }
}
