use super::options::DisplayOptions;
use super::paint::{Paint, paint_for};
use super::{BezPath, Document, Draw, FaceRef, Graphic, GraphicItem, GraphicKind, InlineObject, PathSeg, Rect, Rgb, ShapeKind, Spin, TextAlign};
use unicode_segmentation::UnicodeSegmentation;
use wordcraft_doc::connector::{ArrowStyle, LineCap};

/// The draws of a chart or diagram's items inside `rect` (page coordinates). The items were built
/// for the size `g.w` × `g.h` (0: `rect`'s own size), so they are scaled to `rect`; strokes and text
/// by the mean of the two scales.
pub fn graphic_draws(doc: &Document, g: &Graphic, rect: Rect, alpha: f32) -> Vec<Draw> {
    let (sx, sy) = (scale_of(rect.w, g.w), scale_of(rect.h, g.h));
    let k = (sx + sy) / 2.0;
    let inside = |r: &[f32; 4]| Rect::new(rect.x + r[0] * sx, rect.y + r[1] * sy, r[2] * sx, r[3] * sy);
    let joins = |c: char| c.is_whitespace() || wordcraft_doc::math_linear::is_combining(c);
    let db = wordcraft_fonts::FontDb::global();

    // A graphic (SmartArt diagram or chart) should maintain a consistent fallback font family
    // across all its text nodes (#5672). Collect all characters across the graphic that each
    // item's primary font lacks, and find one fallback face that covers them all (or, when
    // unrelated symbols need another face, one fallback face that covers all missing East Asian
    // characters). The serif/sans preference comes from the first text item with a missing
    // character (or the first with a missing East Asian character on the East Asian-only retry),
    // so mixed-style graphics follow that leading label's style across nodes.
    let mut text_resolved: Vec<Option<wordcraft_fonts::word::Resolved>> = Vec::with_capacity(g.items.len());
    let mut diagram_chars: Vec<char> = Vec::new();
    let mut cjk_chars: Vec<char> = Vec::new();
    let mut primary_face: Option<FaceRef> = None;
    let mut cjk_primary_face: Option<FaceRef> = None;
    for it in &g.items {
        if let GraphicItem::Text { text, font, bold, .. } = it {
            let family = font.as_deref().filter(|f| !f.is_empty()).unwrap_or(&doc.settings.minor_font);
            let resolved = wordcraft_fonts::word::resolve(family, *bold, false);
            let primary = resolved.face;
            for c in text.chars() {
                if !joins(c) && !primary.covers(c) {
                    if primary_face.is_none() {
                        primary_face = Some(primary);
                    }
                    diagram_chars.push(c);
                    if crate::para::is_east_asian(c) {
                        if cjk_primary_face.is_none() {
                            cjk_primary_face = Some(primary);
                        }
                        cjk_chars.push(c);
                    }
                }
            }
            text_resolved.push(Some(resolved));
        } else {
            text_resolved.push(None);
        }
    }
    let diagram_fallback = if !diagram_chars.is_empty() {
        let prefer_serif = primary_face.is_some_and(|p| p.get().is_serif());
        let exclude = primary_face.map_or(0, |p| p.id());
        db.fallback_for_diagram(&diagram_chars, exclude, prefer_serif).or_else(|| {
            if !cjk_chars.is_empty() {
                let cjk_prefer_serif = cjk_primary_face.is_some_and(|p| p.get().is_serif());
                let cjk_exclude = cjk_primary_face.map_or(0, |p| p.id());
                db.fallback_for_diagram(&cjk_chars, cjk_exclude, cjk_prefer_serif)
            } else {
                None
            }
        })
    } else {
        None
    };

    let mut out = Vec::with_capacity(g.items.len());
    for (i, it) in g.items.iter().enumerate() {
        match it {
            GraphicItem::Shape { rect: r, kind, fill, stroke, stroke_width } => out.push(Draw::Shape {
                rect: inside(r),
                kind: *kind,
                fill: fill.map(Paint::solid),
                stroke: *stroke,
                stroke_width: stroke_width * k,
                effects: Default::default(),
                corner: None,
                dash: Vec::new(),
                cap: Default::default(),
            }),
            GraphicItem::Path { segs, fill, stroke, stroke_width } => {
                let segs = page_segs(segs, |x, y| (rect.x + x * sx, rect.y + y * sy));
                out.push(Draw::Path {
                    segs,
                    fill: fill.map(Paint::solid),
                    stroke: *stroke,
                    stroke_width: stroke_width * k,
                    dash: Vec::new(),
                    cap: Default::default(),
                })
            }
            GraphicItem::Text { rect: r, angle, .. } if angle.is_finite() && angle.rem_euclid(360.0) != 0.0 => {
                // Turned text is laid out level in its box turned the same way, then turned about
                // the box's center.
                let at = inside(r);
                let (cx, cy) = (at.x + at.w / 2.0, at.y + at.h / 2.0);
                let quarter = ((angle / 90.0).round() as i64).rem_euclid(2) == 1;
                let level = if quarter { Rect::new(cx - at.h / 2.0, cy - at.w / 2.0, at.h, at.w) } else { at };
                let resolved = text_resolved.get(i).copied().flatten();
                let items = text_glyphs(doc, level, it, alpha, k, resolved, diagram_fallback.as_ref());
                if !items.is_empty() {
                    out.push(Draw::Rotated { cx, cy, spin: Spin::new(*angle, false, false), items });
                }
            }
            GraphicItem::Text { rect: r, .. } => {
                let resolved = text_resolved.get(i).copied().flatten();
                out.extend(text_glyphs(doc, inside(r), it, alpha, k, resolved, diagram_fallback.as_ref()));
            }
            GraphicItem::Image { rect: r, media } => out.push(Draw::Image {
                rect: inside(r),
                media: media.clone(),
                crop: [0.0; 4],
                link: None,
                alpha,
                alt: String::new(),
                fx: Default::default(),
                decorative: false,
            }),
        }
    }
    out
}

/// Scale from the size `built` points a graphic's items were made for to `len` points; 1 when
/// the built size is unknown (0).
fn scale_of(len: f32, built: f32) -> f32 {
    if built.is_finite() && built > 0.0 && len.is_finite() { (len / built).max(0.0) } else { 1.0 }
}

/// Path segments mapped to page coordinates by `map`, cleaned for the rasterizer and PDF: a segment
/// with a non-finite number is dropped, and so is anything before a move (or after a broken one).
fn page_segs(segs: &[PathSeg], map: impl Fn(f32, f32) -> (f32, f32)) -> Vec<PathSeg> {
    let fin = |p: (f32, f32)| p.0.is_finite() && p.1.is_finite();
    let mut out = Vec::with_capacity(segs.len());
    let mut open = false;
    for s in segs {
        match *s {
            PathSeg::Move(x, y) => {
                let p = map(x, y);
                open = fin(p);
                if open {
                    out.push(PathSeg::Move(p.0, p.1));
                }
            }
            PathSeg::Line(x, y) => {
                let p = map(x, y);
                if open && fin(p) {
                    out.push(PathSeg::Line(p.0, p.1));
                }
            }
            PathSeg::Cubic(a, b, c, d, e, f) => {
                let (p1, p2, p3) = (map(a, b), map(c, d), map(e, f));
                if open && fin(p1) && fin(p2) && fin(p3) {
                    out.push(PathSeg::Cubic(p1.0, p1.1, p2.0, p2.1, p3.0, p3.1));
                }
            }
            PathSeg::Close => {
                if open {
                    out.push(PathSeg::Close);
                }
                open = false;
            }
        }
    }
    out
}

/// A path of clean segments (see [`page_segs`]) as a kurbo path, for the rasteriser and PDF.
/// How a shape looks: its preset `kind`, fill, outline, effects, freeform paths and connector extras.
#[derive(Clone, Copy)]
pub(super) struct ShapeLook<'a> {
    pub kind: ShapeKind,
    pub fill: Option<&'a wordcraft_doc::fill::Fill>,
    pub stroke: Option<Rgb>,
    pub stroke_width: f32,
    pub effects: wordcraft_doc::effects::ShapeEffects,
    pub freeform: Option<&'a wordcraft_doc::freeform::Freeform>,
    pub extra: &'a wordcraft_doc::connector::ShapeExtra,
}

/// The draws of a shape at `rect`: a preset outline, or a freeform's paths (an ink stroke left out
/// under Review › Hide Ink).
pub(super) fn shape_draws(rect: Rect, look: &ShapeLook, opts: &DisplayOptions, out: &mut Vec<Draw>) {
    let ShapeLook { kind, fill, stroke, stroke_width, effects, freeform, extra } = *look;
    // Freeforms are painted across the shape's frame, not each path's bounds.
    let fill = fill.and_then(|f| paint_for(f, rect));
    if kind.is_open() {
        line_draws(rect, kind, stroke, stroke_width, effects, extra, out);
        return;
    }
    let Some(f) = freeform.filter(|_| kind == ShapeKind::Freeform) else {
        out.push(Draw::Shape {
            rect,
            kind,
            fill,
            stroke,
            stroke_width,
            effects,
            corner: extra.corner,
            dash: extra.dash.pattern_with_cap(stroke_width, extra.cap),
            cap: extra.cap,
        });
        return;
    };
    if f.is_ink() && opts.hide_ink {
        return;
    }
    let width = if stroke_width.is_finite() { stroke_width.clamp(0.0, 200.0) } else { 0.75 };
    for (pts, closed) in f.placed(rect.x, rect.y, rect.w, rect.h) {
        if f.is_ink() || (!closed && fill.is_none()) {
            if let Some(color) = stroke {
                let mut pts: Vec<(f32, f32)> = pts.iter().map(|[x, y]| (*x, *y)).collect();
                if closed && let Some(first) = pts.first().copied() {
                    pts.push(first);
                }
                if !closed
                    && extra.arrow_end
                    && let Some(arrow) = path_arrowhead(&pts, color, width, extra.end_style)
                {
                    out.push(arrow);
                }
                out.push(Draw::Ink { pts, color, width: width.max(0.25), alpha: f.alpha });
            }
            continue;
        }
        let mut segs: Vec<PathSeg> = Vec::with_capacity(pts.len() + 1);
        for (i, [x, y]) in pts.iter().enumerate() {
            segs.push(if i == 0 { PathSeg::Move(*x, *y) } else { PathSeg::Line(*x, *y) });
        }
        if closed {
            segs.push(PathSeg::Close);
        }
        let width = path_stroke_width(width);
        out.push(Draw::Path {
            segs,
            fill: if closed { fill.clone() } else { None },
            stroke,
            stroke_width: width,
            dash: extra.dash.pattern_with_cap(width, extra.cap),
            cap: extra.cap,
        });
        if !closed
            && extra.arrow_end
            && let Some(color) = stroke
        {
            let points: Vec<(f32, f32)> = pts.iter().map(|[x, y]| (*x, *y)).collect();
            if let Some(arrow) = path_arrowhead(&points, color, width, extra.end_style) {
                out.push(arrow);
            }
        }
    }
}

// Dash lengths use the effective width used by both path painters.
fn path_stroke_width(width: f32) -> f32 {
    if width.is_finite() && width > 0.0 { width.clamp(0.25, 200.0) } else { 0.75 }
}

/// Make a filled triangular arrowhead at the last point, in the points' coordinate space.
/// The last distinct segment supplies its direction; `style` and the stroke width set its size.
/// Returns `None` if there is no usable final segment. The triangle has no outline, so the path's
/// cap setting does not affect its appearance.
fn path_arrowhead(points: &[(f32, f32)], color: Rgb, stroke_width: f32, style: ArrowStyle) -> Option<Draw> {
    let tip = *points.last()?;
    let (prev_x, prev_y) = points.iter().rev().skip(1).copied().find(|p| *p != tip)?;
    let dx = tip.0 - prev_x;
    let dy = tip.1 - prev_y;
    let length = dx.hypot(dy);
    if !length.is_finite() || length <= f32::EPSILON {
        return None;
    }
    Some(arrowhead(tip, (dx / length, dy / length), stroke_width, style, color))
}

/// A filled triangular arrowhead with its tip at `tip`, pointing along unit vector `dir`: as long
/// and as wide as `style` makes it for a `stroke_width` line ([`ArrowStyle::dims`]).
fn arrowhead(tip: (f32, f32), (dx, dy): (f32, f32), stroke_width: f32, style: ArrowStyle, color: Rgb) -> Draw {
    let (len, wide) = style.dims(stroke_width);
    let (bx, by) = (tip.0 - dx * len, tip.1 - dy * len);
    let (nx, ny) = (-dy * wide / 2.0, dx * wide / 2.0);
    let segs = vec![PathSeg::Move(tip.0, tip.1), PathSeg::Line(bx + nx, by + ny), PathSeg::Line(bx - nx, by - ny), PathSeg::Close];
    Draw::Path { segs, fill: Some(Paint::solid(color)), stroke: None, stroke_width: 0.0, dash: Vec::new(), cap: Default::default() }
}

/// A line or connector at `rect` (its unflipped frame: flips are the frame's turn), with its
/// arrowheads.
fn line_draws(
    rect: Rect,
    kind: ShapeKind,
    stroke: Option<Rgb>,
    stroke_width: f32,
    effects: wordcraft_doc::effects::ShapeEffects,
    extra: &wordcraft_doc::connector::ShapeExtra,
    out: &mut Vec<Draw>,
) {
    use wordcraft_doc::connector::{connector_segs, end_direction};
    let start_dir = end_direction(kind, rect.w, rect.h, false);
    let end_dir = end_direction(kind, rect.w, rect.h, true);
    // An arrowed end stops inside its head, which the stroke would otherwise stick out of.
    let inset = |on: bool, style| if on && stroke.is_some() { arrow_inset(stroke_width, style, extra.cap) } else { 0.0 };
    let ends = [(inset(extra.arrow_start, extra.start_style), start_dir), (inset(extra.arrow_end, extra.end_style), end_dir)];
    match connector_segs(kind, rect.w, rect.h) {
        Some(segs) => {
            let mut segs: Vec<PathSeg> = segs
                .into_iter()
                .map(|s| match s {
                    PathSeg::Move(x, y) => PathSeg::Move(rect.x + x, rect.y + y),
                    PathSeg::Line(x, y) => PathSeg::Line(rect.x + x, rect.y + y),
                    PathSeg::Cubic(a, b, c, d, e, f) => PathSeg::Cubic(rect.x + a, rect.y + b, rect.x + c, rect.y + d, rect.x + e, rect.y + f),
                    PathSeg::Close => PathSeg::Close,
                })
                .collect();
            shorten_ends(&mut segs, ends);
            let width = path_stroke_width(stroke_width);
            out.push(Draw::Path {
                segs,
                fill: None,
                stroke,
                stroke_width: width,
                dash: extra.dash.pattern_with_cap(width, extra.cap),
                cap: extra.cap,
            });
        }
        None => {
            // A line's frame is its diagonal, top left to bottom right: shortened, it stays one.
            let mut segs = [PathSeg::Move(rect.x, rect.y), PathSeg::Line(rect.right(), rect.bottom())];
            shorten_ends(&mut segs, ends);
            let line = match segs {
                [PathSeg::Move(x0, y0), PathSeg::Line(x1, y1)] => Rect::new(x0.min(x1), y0.min(y1), (x1 - x0).abs(), (y1 - y0).abs()),
                _ => rect,
            };
            out.push(Draw::Shape {
                rect: line,
                kind,
                fill: None,
                stroke,
                stroke_width,
                effects,
                corner: None,
                dash: extra.dash.pattern_with_cap(stroke_width, extra.cap),
                cap: extra.cap,
            });
        }
    }
    let Some(color) = stroke else { return };
    // A line runs from the top-left corner to the bottom-right, as it is drawn (DrawingML's
    // `line`), and so do connectors; flips are the frame's turn.
    let (start, end) = ((rect.x, rect.y), (rect.right(), rect.bottom()));
    for (on, tip, dir, style) in [(extra.arrow_start, start, start_dir, extra.start_style), (extra.arrow_end, end, end_dir, extra.end_style)] {
        if on {
            out.push(arrowhead(tip, dir, stroke_width, style, color));
        }
    }
}

/// How far short of an arrowhead's tip a line `stroke_width` wide with `cap` ends stops, so that
/// none of its stroke shows outside the head (#6767): where the head is as wide as the stroke,
/// plus what the cap reaches past the end. A head is at least twice as wide as its line, so this
/// is inside the head; never past its base.
fn arrow_inset(stroke_width: f32, style: ArrowStyle, cap: LineCap) -> f32 {
    let width = path_stroke_width(stroke_width);
    let (len, wide) = style.dims(stroke_width);
    let reach = if cap == LineCap::Flat { 0.0 } else { width / 2.0 };
    (len * width / wide.max(f32::EPSILON) + reach).clamp(0.0, len)
}

/// Draw the path `segs` (a line's or connector's, from its start to its end) short of its ends:
/// each end by its distance, back against its unit direction (where its arrowhead points). An end
/// moves at most half way to its neighbouring point, so the path keeps its shape, and a curve its
/// direction at the end. The two ends of a single straight segment share its length in proportion
/// to their distances instead, so an end without an arrowhead leaves its share to the other.
fn shorten_ends(segs: &mut [PathSeg], [(start, start_dir), (end, end_dir)]: [(f32, (f32, f32)); 2]) {
    let distance = |by: f32| if by.is_finite() { by.max(0.0) } else { 0.0 };
    let (start, end) = (distance(start), distance(end));
    let share = |by: f32| match segs {
        [PathSeg::Move(..), PathSeg::Line(..)] => by / (start + end).max(f32::EPSILON),
        _ => 0.5,
    };
    let (start_share, end_share) = (share(start), share(end));
    let pull = |(x, y): (f32, f32), toward: Option<(f32, f32)>, by: f32, share: f32, (dx, dy): (f32, f32)| {
        let room = toward.map_or(0.0, |(tx, ty)| (tx - x).hypot(ty - y) * share);
        let by = if room.is_finite() { by.min(room) } else { 0.0 };
        (x - dx * by, y - dy * by)
    };
    // The points next to each end, before either moves.
    let after_first = match segs.get(1) {
        Some(PathSeg::Line(x, y) | PathSeg::Cubic(x, y, ..)) => Some((*x, *y)),
        _ => None,
    };
    let before_last = match segs.len().checked_sub(1).map(|i| segs.split_at(i)) {
        Some((_, [PathSeg::Cubic(_, _, x, y, ..)])) => Some((*x, *y)),
        Some((head, [PathSeg::Line(..)])) => match head.last() {
            Some(PathSeg::Move(x, y) | PathSeg::Line(x, y) | PathSeg::Cubic(.., x, y)) => Some((*x, *y)),
            _ => None,
        },
        _ => None,
    };
    if let Some(PathSeg::Move(x, y)) = segs.first_mut() {
        (*x, *y) = pull((*x, *y), after_first, start, start_share, start_dir);
    }
    if let Some(PathSeg::Line(x, y) | PathSeg::Cubic(.., x, y)) = segs.last_mut() {
        (*x, *y) = pull((*x, *y), before_last, end, end_share, end_dir);
    }
}

pub fn seg_path(segs: &[PathSeg]) -> BezPath {
    let mut p = BezPath::new();
    for s in segs {
        match *s {
            PathSeg::Move(x, y) => p.move_to((x as f64, y as f64)),
            PathSeg::Line(x, y) => p.line_to((x as f64, y as f64)),
            PathSeg::Cubic(a, b, c, d, e, f) => p.curve_to((a as f64, b as f64), (c as f64, d as f64), (e as f64, f as f64)),
            PathSeg::Close => p.close_path(),
        }
    }
    p
}

/// A shaped text run of a graphic label: the face that draws it, the slice of text it covers, its
/// resolved bidi embedding level (0 when the label has no right-to-left characters) and its glyphs
/// in logical order (as [`wordcraft_fonts::shape`] returns them).
type LabelRun<'t> = (FaceRef, &'t str, u8, Vec<wordcraft_fonts::ShapedGlyph>);

/// One line of a `GraphicItem::Text` in `r`, shaped in its font (the document's body font when
/// unset) and aligned horizontally, centred vertically, at its size times `k`. Characters the font
/// lacks (Chinese in a chart drawn in Calibri's substitute, #4720) are drawn in a fallback face, as
/// in body text: one draw per run of a face. Right-to-left text (an Arabic or Hebrew title, legend,
/// axis or data label) is shaped in its resolved direction and its clusters are placed left to
/// right in visual order ([`label_pens`], #4199, #11919). Empty when there is nothing to draw, or
/// the item's rectangle or size isn't a finite number (a degenerate scale: `r` itself is always
/// finite, as [`Rect::new`] makes it).
fn text_glyphs(
    doc: &Document,
    r: Rect,
    it: &GraphicItem,
    alpha: f32,
    k: f32,
    resolved: Option<wordcraft_fonts::word::Resolved>,
    diagram_fallback: Option<&std::sync::Arc<wordcraft_fonts::FontFace>>,
) -> Vec<Draw> {
    let GraphicItem::Text { rect, text, size, color, bold, align, font, .. } = it else { return Vec::new() };
    let size = *size * k;
    if !rect.iter().chain([&size]).all(|v| v.is_finite()) {
        return Vec::new();
    }
    let size = size.clamp(1.0, 400.0);
    let resolved = resolved.unwrap_or_else(|| {
        let family = font.as_deref().filter(|f| !f.is_empty()).unwrap_or(&doc.settings.minor_font);
        wordcraft_fonts::word::resolve(family, *bold, false)
    });
    let primary = resolved.face;
    let scale = |f: FaceRef| size / f.upem.max(1.0) as f32;
    // Left-to-right text is one piece per face run, shaped as before. Text with right-to-left
    // characters is also split where the bidi level changes and shaped in that direction, so
    // Arabic joins and brackets mirror (UAX #9 rule L4) even across face boundaries (#4199, #11919).
    let levels = label_levels(text);
    let mut runs: Vec<LabelRun<'_>> = Vec::new();
    for (face, s) in face_runs(text, primary, *bold, diagram_fallback) {
        if levels.is_empty() {
            let shaped = wordcraft_fonts::shape(face.get(), s, &[], |c| c);
            if !shaped.is_empty() {
                runs.push((face, s, 0, shaped));
            }
            continue;
        }
        // `face_runs` returns slices of `text`, so `s` starts at its byte offset within `text`.
        let base = (s.as_ptr() as usize).saturating_sub(text.as_ptr() as usize);
        for (piece, lv) in level_pieces(s, &levels, base) {
            let at = (piece.as_ptr() as usize).saturating_sub(text.as_ptr() as usize);
            let around = wordcraft_fonts::ShapeContext {
                before: text.get(..at).unwrap_or(""),
                after: text.get(at.saturating_add(piece.len())..).unwrap_or(""),
            };
            let shaped = wordcraft_fonts::shape_run_in(face.get(), piece, &[], |c| c, lv % 2 == 1, around);
            if !shaped.is_empty() {
                runs.push((face, piece, lv, shaped));
            }
        }
    }
    let width: f32 = runs.iter().map(|(f, _, _, shaped)| shaped.iter().map(|g| g.x_advance as f32).sum::<f32>() * scale(*f)).sum();
    // The font's own line metrics centre the line, whichever faces draw it.
    let (ascent, descent) = wordcraft_fonts::word::line_metrics(primary.get());
    let baseline = r.y + r.h / 2.0 + (ascent - descent) as f32 * scale(primary) / 2.0;
    let start = match align {
        TextAlign::Left => r.x,
        TextAlign::Center => r.x + (r.w - width) / 2.0,
        TextAlign::Right => r.x + r.w - width,
    };
    let pens = label_pens(&runs, start, size, !levels.is_empty());
    let mut out = Vec::with_capacity(runs.len());
    for ((face, s, _, shaped), xs) in runs.into_iter().zip(pens) {
        let k = scale(face);
        let ranges = crate::missing::cluster_ranges(s, &shaped);
        // Glyphs stay in shaped (logical) order, each at the x its cluster took, so they still
        // line up with `text` and `ranges` for the PDF text layer and missing-glyph check.
        let glyphs = shaped.iter().zip(xs).map(|(g, x)| (g.gid, x + g.x_offset as f32 * k, baseline - g.y_offset as f32 * k)).collect();
        // A fallback face is emboldened when it has no bold of its own, as in body text.
        let synth_bold = if face.id() == primary.id() { resolved.synth_bold } else { *bold && face.weight < 600.0 };
        out.push(Draw::Glyphs {
            face,
            size,
            glyphs,
            color: *color,
            alpha,
            synth_bold,
            synth_italic: false,
            text: s.to_string(),
            link: None,
            ranges,
            text_bg: None,
            x_scale: 1.0,
        });
    }
    out
}

/// The bidi embedding level of each byte of a chart or diagram label, or empty when it has no
/// right-to-left characters. A label has no paragraph direction of its own, so its base direction
/// comes from its first strong letter (UAX #9 rules P2 and P3); trailing spaces take that
/// direction (rule L1).
fn label_levels(text: &str) -> Vec<u8> {
    let base_rtl = crate::para::first_strong_rtl(text);
    let mut levels = crate::para::bidi_levels(text, base_rtl);
    let end = text.trim_end().len();
    if let Some(trailing) = levels.get_mut(end..) {
        trailing.fill(u8::from(base_rtl));
    }
    levels
}

/// `s` (starting at byte offset `base` in the label) split where the resolved bidi level changes,
/// each piece paired with its level.
fn level_pieces<'t>(s: &'t str, levels: &[u8], base: usize) -> Vec<(&'t str, u8)> {
    let mut out: Vec<(&'t str, u8)> = Vec::new();
    let mut start = 0usize;
    let mut cur_lv: Option<u8> = None;
    for (i, _) in s.char_indices() {
        let lv = levels.get(base.saturating_add(i)).copied().unwrap_or(0);
        if let Some(prev) = cur_lv {
            if lv != prev {
                if let Some(piece) = s.get(start..i) {
                    out.push((piece, prev));
                }
                start = i;
                cur_lv = Some(lv);
            }
        } else {
            cur_lv = Some(lv);
        }
    }
    if let (Some(lv), Some(piece)) = (cur_lv, s.get(start..))
        && !piece.is_empty()
    {
        out.push((piece, lv));
    }
    out
}

/// The pen x of every glyph of every run of a graphic label, left to right, the first at `start`.
///
/// When `bidi` is false, the pen walks straight through the shaped glyphs in logical order,
/// unchanged from plain left-to-right layout. Otherwise the label's clusters are ordered visually
/// (UAX #9 rule L2, as a paragraph's line is), because [`wordcraft_fonts::shape_run`] returns
/// glyphs in logical order; each cluster's glyphs keep the shaper's order inside its own box.
fn label_pens(runs: &[LabelRun<'_>], start: f32, size: f32, bidi: bool) -> Vec<Vec<f32>> {
    let scale = |f: FaceRef| size / f.upem.max(1.0) as f32;
    let mut pens: Vec<Vec<f32>> = runs.iter().map(|(_, _, _, shaped)| vec![0.0; shaped.len()]).collect();
    if !bidi {
        let mut pen = start;
        for ((face, _, _, shaped), xs) in runs.iter().zip(&mut pens) {
            let k = scale(*face);
            for (g, x) in shaped.iter().zip(xs) {
                *x = pen;
                pen += g.x_advance as f32 * k;
            }
        }
        return pens;
    }
    // One box per cluster of the whole label, in logical order: run index, glyph range within that
    // run, and the run's uniform bidi level.
    let mut cls: Vec<(usize, std::ops::Range<usize>, u8)> = Vec::new();
    for (ri, (_, _, lv, shaped)) in runs.iter().enumerate() {
        let mut i = 0;
        while let Some(g) = shaped.get(i) {
            let mut j = i + 1;
            while shaped.get(j).is_some_and(|next| next.cluster == g.cluster) {
                j += 1;
            }
            cls.push((ri, i..j, *lv));
            i = j;
        }
    }
    let cluster_levels: Vec<u8> = cls.iter().map(|c| c.2).collect();
    let mut pen = start;
    for k in crate::para::visual_order(&cluster_levels) {
        let Some((ri, gs, _)) = cls.get(k) else { continue };
        let Some((face, _, _, shaped)) = runs.get(*ri) else { continue };
        let sc = scale(*face);
        for gi in gs.clone() {
            if let (Some(g), Some(slot)) = (shaped.get(gi), pens.get_mut(*ri).and_then(|v| v.get_mut(gi))) {
                *slot = pen;
                pen += g.x_advance as f32 * sc;
            }
        }
    }
    pens
}

/// `text` split into runs of the face that draws them: `primary` where it has the character, else a
/// fallback face. A run the primary lacks takes one face covering all of it when one does (so a
/// Chinese label doesn't mix serif and sans glyphs), else each character its own fallback. Spaces
/// and marks join the preceding run. If that face cannot shape a mark with its base, try a face
/// that draws the whole cluster.
fn face_runs<'a>(
    text: &'a str,
    primary: FaceRef,
    bold: bool,
    diagram_fallback: Option<&std::sync::Arc<wordcraft_fonts::FontFace>>,
) -> Vec<(FaceRef, &'a str)> {
    let joins = |c: char| c.is_whitespace() || wordcraft_doc::math_linear::is_combining(c);
    // (start, end, drawn by `primary`)
    let mut spans: Vec<(usize, usize, bool)> = Vec::new();
    let mut has_marks = false;
    for (i, c) in text.char_indices() {
        let end = i + c.len_utf8();
        let own = primary.covers(c);
        let mark = wordcraft_doc::math_linear::is_combining(c);
        has_marks |= mark;
        match spans.last_mut() {
            Some(last) if last.2 == own || c.is_whitespace() || mark => last.1 = end,
            _ => spans.push((i, end, own)),
        }
    }
    let db = wordcraft_fonts::FontDb::global();
    let df_face_for = |df: &std::sync::Arc<wordcraft_fonts::FontFace>, covered: &[char]| {
        if bold {
            let styled = db.face(&df.family, "Bold");
            if styled.can_style_fallback(df, covered) {
                return FaceRef::of(&styled);
            }
        }
        FaceRef::of(df)
    };
    let mut out: Vec<(FaceRef, &str)> = Vec::with_capacity(spans.len());
    for (start, end, own) in spans {
        let Some(s) = text.get(start..end) else { continue };
        if own {
            out.push((primary, s));
            continue;
        }
        let chars: Vec<char> = s.chars().filter(|c| !joins(*c)).collect();
        // A single SmartArt or chart diagram maintains a consistent fallback face across its labels (#5672).
        if let Some(df) = diagram_fallback
            && chars.iter().all(|c| df.covers(*c))
        {
            out.push((df_face_for(df, &chars), s));
            continue;
        }
        if diagram_fallback.is_none_or(|df| !chars.iter().any(|c| df.covers(*c)))
            && let Some(f) = db.fallback_for_run(&chars, primary.id(), bold, false)
        {
            out.push((FaceRef::of(&f), s));
            continue;
        }
        // No one face has them all: each character in its own fallback, neighbours sharing a face
        // in one run.
        let mut run: Option<(FaceRef, usize)> = None;
        for (i, c) in s.char_indices() {
            let face = if joins(c) {
                None
            } else if let Some(df) = diagram_fallback.filter(|df| df.covers(c)) {
                Some(df_face_for(df, &[c]))
            } else {
                Some(db.fallback_styled(c, primary.id(), bold, false).map(|f| FaceRef::of(&f)).unwrap_or(primary))
            };
            match (run, face) {
                (Some((cur, from)), Some(f)) if f.id() != cur.id() => {
                    out.extend(s.get(from..i).map(|t| (cur, t)));
                    run = Some((f, i));
                }
                (None, f) => run = Some((f.unwrap_or(primary), i)),
                _ => {}
            }
        }
        if let Some((cur, from)) = run {
            out.extend(s.get(from..).map(|t| (cur, t)));
        }
    }
    if !has_marks {
        return out;
    }
    combining_mark_runs(out, primary, bold, |cluster| {
        diagram_fallback.map(|df| {
            let chars: Vec<char> = cluster.chars().collect();
            df_face_for(df, &chars)
        })
    })
}

/// Repair only clusters whose chosen face cannot shape their marks. Keep adjacent clusters on the
/// same face together and leave the original run intact when no whole-cluster face is available.
fn combining_mark_runs(
    runs: Vec<(FaceRef, &str)>,
    primary: FaceRef,
    bold: bool,
    diagram_face: impl Fn(&str) -> Option<FaceRef>,
) -> Vec<(FaceRef, &str)> {
    let mut out = Vec::with_capacity(runs.len());
    for (face, text) in runs {
        let (mut from, mut active) = (0, face);
        for (at, cluster) in text.grapheme_indices(true) {
            let mut chars = cluster.chars();
            let has_base = chars.next().is_some_and(|c| !c.is_whitespace() && !wordcraft_doc::math_linear::is_combining(c));
            let missing_mark = has_base && chars.any(|c| wordcraft_doc::math_linear::is_combining(c) && !face.covers(c));
            let chosen = if missing_mark && !crate::para::draws_all(face, cluster) {
                crate::para::cluster_face(cluster, face, diagram_face(cluster), primary, bold, false).unwrap_or(face)
            } else {
                face
            };
            if chosen.id() != active.id() {
                if from < at {
                    out.push((active, &text[from..at]));
                }
                (from, active) = (at, chosen);
            }
        }
        out.push((active, &text[from..]));
    }
    out
}

/// `items` turned by `spin` about the centre of `rect` (as they are, unturned).
pub(super) fn spun(spin: Spin, rect: Rect, items: Vec<Draw>, out: &mut Vec<Draw>) {
    if spin.is_identity() {
        out.extend(items);
    } else {
        out.push(Draw::Rotated { cx: rect.x + rect.w / 2.0, cy: rect.y + rect.h / 2.0, spin, items });
    }
}

/// A picture, shape or group drawn in `rect` (its unturned frame), turned by its own spin about
/// the rect's centre; a group's members are turned inside it. `outer` is the spin it is already
/// drawn inside (its group's). Nothing for anything else.
pub(super) fn object_draws(o: &InlineObject, rect: Rect, outer: Spin, alpha: f32, opts: &DisplayOptions, link: Option<&str>, out: &mut Vec<Draw>) {
    let own = o.frame().map(|(_, _, f)| f.spin()).unwrap_or_default();
    match o {
        InlineObject::Image { media, crop, alt, fx, .. } => {
            let alpha = alpha * fx.opacity();
            let decorative = o.is_decorative();
            spun(
                own,
                rect,
                vec![Draw::Image {
                    rect,
                    media: media.clone(),
                    crop: *crop,
                    link: link.map(str::to_owned),
                    alpha,
                    alt: alt.clone(),
                    fx: *fx,
                    decorative,
                }],
                out,
            )
        }
        InlineObject::Shape { kind, fill, stroke, stroke_width, effects, freeform, extra, .. } => {
            let effects = effects_in(*effects, own.within(outer));
            let mut items = Vec::new();
            shape_draws(
                rect,
                &ShapeLook {
                    kind: *kind,
                    fill: fill.as_ref(),
                    stroke: *stroke,
                    stroke_width: *stroke_width,
                    effects,
                    freeform: freeform.as_deref(),
                    extra,
                },
                opts,
                &mut items,
            );
            match crate::shape_figure_alt(o) {
                // A described shape is one figure with its description (tagged PDF).
                Some(alt) => {
                    let mut draws = Vec::new();
                    spun(own, rect, items, &mut draws);
                    out.push(Draw::Figure { alt: alt.to_string(), kind: None, draws })
                }
                None => spun(own, rect, items, out),
            }
        }
        InlineObject::Group { .. } => {
            let mut members = Vec::new();
            for ([x, y, w, h], c) in o.group_rects(rect.x, rect.y, rect.w, rect.h) {
                if c.frame().is_some_and(|(_, _, f)| f.hidden) {
                    continue;
                }
                object_draws(c, Rect::new(x, y, w, h), own.within(outer), alpha, opts, None, &mut members);
            }
            match o.canvas_style() {
                // A Drawing Canvas: its background and outline, then its members clipped to its
                // frame, all inside its turn.
                Some(c) => spun(own, rect, vec![canvas_background(rect, c), Draw::Clip { rect, items: members }], out),
                None => spun(own, rect, members, out),
            }
        }
        // Native ink in a group (kept opaque): drawn as drawing-level ink is, from its pictures.
        InlineObject::Graphic { graphic, .. } if graphic.kind == GraphicKind::Ink => {
            let (sx, sy) = (scale_of(rect.w, graphic.w), scale_of(rect.h, graphic.h));
            let items = graphic
                .items
                .iter()
                .filter_map(|it| match it {
                    GraphicItem::Image { rect: r, media } => Some(Draw::Image {
                        rect: Rect::new(rect.x + r[0] * sx, rect.y + r[1] * sy, r[2] * sx, r[3] * sy),
                        media: media.clone(),
                        crop: [0.0; 4],
                        link: None,
                        alpha,
                        alt: String::new(),
                        fx: Default::default(),
                        decorative: false,
                    }),
                    _ => None,
                })
                .collect();
            spun(own, rect, items, out)
        }
        _ => {}
    }
}

/// A shape's `effects` as drawn turned by `spin` (all the turns it is drawn inside): glows and
/// soft edges turn with the shape, and so does a shadow's offset when it rotates with the shape
/// (`rotWithShape`); one that doesn't keeps its direction on the page, so its angle is turned back.
pub(crate) fn effects_in(effects: wordcraft_doc::effects::ShapeEffects, spin: Spin) -> wordcraft_doc::effects::ShapeEffects {
    let mut e = effects;
    if let Some(s) = e.shadow.as_mut().filter(|s| !s.rot_with_shape && !spin.is_identity()) {
        let a = s.angle.to_radians();
        let (dx, dy) = spin.unapply(0.0, 0.0, a.cos(), a.sin());
        s.angle = wordcraft_geom::normalize_degrees(dy.atan2(dx).to_degrees());
    }
    e
}

/// Where inline object `obj` is drawn, given its cluster's box (`adv` wide at `cx`, reaching
/// `obj_h` above the baseline and `obj_d` below it): inside the room kept for its effects.
/// A rotated one's unrotated frame, centred in that room.
///
/// `line` is the room a horizontal rule is placed in, from `cx`; `modern`: Word 2013+ layout
/// (see [`wordcraft_doc::para::Float::line_pad`]).
pub(crate) fn inline_rect(obj: Option<&InlineObject>, cx: f32, base: f32, adv: f32, (obj_h, obj_d): (f32, f32), line: f32, modern: bool) -> Rect {
    let frame = obj.and_then(InlineObject::frame);
    let [l, t, r, b] = frame.map_or([0.0; 4], |(_, _, float)| float.effect_extent());
    // Lowered further than its height, it is drawn with its top on the baseline (Word).
    let room = Rect::new(cx + l, base - obj_h.max(0.0) + t, (adv - l - r).max(0.0), (obj_h + obj_d - t - b).max(0.0));
    // A horizontal rule is as wide as its share of the paragraph's width, whatever narrows its
    // line, and is placed by its alignment in what the line has left: it runs past the margin
    // beside a float or a first-line indent, as in Word (see `ParaLayout::rule_room`).
    if let Some(InlineObject::Shape { w, extra, .. }) = obj
        && let Some(hr) = extra.hr
    {
        let rw = hr.width(room.w, *w);
        return Rect::new(hr.left(room.x, line, rw), room.y, rw, room.h);
    }
    let Some((w, h, float)) = frame.filter(|(_, _, f)| f.rot != 0.0) else { return room };
    // The room is what the line kept for the turned frame: undo that.
    let (w, h) = (wordcraft_geom::finite(w).clamp(1.0, 4000.0), wordcraft_geom::finite(h).clamp(1.0, 4000.0));
    let bw = w + 2.0 * float.line_pad(w, h, modern).0;
    let k = if bw > 0.0 { room.w / bw } else { 1.0 };
    let (fw, fh) = (w * k, h * k);
    Rect::new(room.x + (room.w - fw) / 2.0, room.y + (room.h - fh) / 2.0, fw, fh)
}

/// A Drawing Canvas's background and outline over its frame `rect`.
fn canvas_background(rect: Rect, c: &wordcraft_doc::para::CanvasStyle) -> Draw {
    Draw::Shape {
        rect,
        kind: ShapeKind::Rectangle,
        fill: c.fill.as_ref().and_then(|f| paint_for(f, rect)),
        stroke: c.stroke,
        stroke_width: c.stroke_width,
        effects: Default::default(),
        corner: None,
        dash: Vec::new(),
        cap: Default::default(),
    }
}

#[cfg(test)]
mod fill_alpha_tests;
