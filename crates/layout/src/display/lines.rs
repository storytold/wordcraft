use super::glyphs::{Authors, check_box, text_color, upright_in_vertical};
use super::objects::{graphic_draws, inline_rect, object_draws, spun};
use super::options::DisplayOptions;
use super::page::{char_box, stroke_of};
use super::paint::Stroke;
use super::{
    Block, Border, ClKind, DeleteMark, Document, Draw, FaceRef, InlineObject, InsertMark, LineEnd, MItem, MarkFont, ParaLayout, Path, Rect, Rgb,
    SectionStart, Spin, StoryRef, TextColor, Underline,
};
use crate::display::Paint;
use std::collections::HashMap;
use wordcraft_doc::Paragraph;
use wordcraft_doc::graphic::PathSeg;
use wordcraft_doc::para::ShapeKind;

/// Append display items for the half-open line range `l0..l1` of a laid-out paragraph.
/// `(x, y)` positions the paragraph's left origin and the first selected line's top; later lines
/// retain their layout offsets. Includes glyphs, inline objects, decorations and requested markup.
/// `down` keeps vertical East Asian glyphs upright before the caller turns the resulting draws.
pub(super) struct LineRender<'a, 'authors, 'author_doc> {
    pub doc: &'a Document,
    pub story: StoryRef,
    pub path: &'a Path,
    pub pl: &'a ParaLayout,
    pub range: std::ops::Range<usize>,
    pub origin: (f32, f32),
    pub opts: &'a DisplayOptions,
    pub authors: &'authors Authors<'author_doc>,
    pub alpha: f32,
    pub down: bool,
}

struct LineContext<'a, 'authors, 'author_doc> {
    doc: &'a Document,
    story: StoryRef,
    path: &'a Path,
    pl: &'a ParaLayout,
    para: Option<&'a Paragraph>,
    line: &'a crate::para::Line,
    li: usize,
    x: f32,
    top: f32,
    base: f32,
    bottom: f32,
    opts: &'a DisplayOptions,
    authors: &'authors Authors<'author_doc>,
    alpha: f32,
    down: bool,
    auto: Option<Rgb>,
}

impl LineContext<'_, '_, '_> {
    fn ink(&self, color: &TextColor, background: Option<Rgb>) -> Rgb {
        match (color, self.auto) {
            (TextColor::Auto, Some(rgb)) => rgb,
            _ => text_color(color, background),
        }
    }
}

pub(super) fn lines(input: LineRender<'_, '_, '_>, out: &mut Vec<Draw>) {
    let LineRender { doc, story, path, pl, range, origin: (x, y), opts, authors, alpha, down } = input;
    let (l0, l1) = (range.start, range.end);
    let Some(first) = pl.lines.get(l0) else { return };
    let para = doc.para(story, path);
    // Inside a text box whose shape style gives its text a colour, that is what automatic means.
    let auto = match story {
        StoryRef::Part(id) => doc.parts.get(&id).and_then(|p| p.body.auto_color),
        StoryRef::Body => None,
    };
    for li in l0..l1 {
        let Some(line) = pl.lines.get(li) else { continue };
        let top = y + (line.top - first.top);
        let base = top + (line.baseline - line.top);
        let bottom = top + line.height;
        let ctx = LineContext { doc, story, path, pl, para, line, li, x, top, base, bottom, opts, authors, alpha, down, auto };
        comment_backgrounds(&ctx, out);
        character_backgrounds(&ctx, out);
        draw_label_and_hyphen(&ctx, out);
        draw_glyph_runs(&ctx, out);
        proofing_marks(&ctx, out);
        tab_leaders(&ctx, out);
        inline_objects(&ctx, out);
        enclosures(&ctx, out);
        draw_rubies(&ctx, out);
        formatting_marks(&ctx, out);
    }
}

/// The run of clusters starting at `start` that share the style `style` (index `style_index`), with
/// its glyphs, the text they draw and each glyph's byte range, as [`GlyphRun`].
fn collect_glyph_run(ctx: &LineContext<'_, '_, '_>, start: usize, style_index: u32, style: &crate::para::StyleRun) -> GlyphRun {
    let (pl, para, line, x, base) = (ctx.pl, ctx.para, ctx.line, ctx.x, ctx.base);
    let si = style_index;
    let st = style;
    let mut k = start;
    let run = pl.clusters.get(start..line.c1.min(pl.clusters.len())).unwrap_or_default();
    let (n_glyphs, n_bytes) = run
        .iter()
        .take_while(|cluster| cluster.style == si)
        .filter(|cluster| matches!(cluster.kind, ClKind::Text | ClKind::Space))
        .fold((0usize, 0usize), |(glyphs, bytes), cluster| {
            (glyphs + cluster.g1.saturating_sub(cluster.g0) as usize, bytes + cluster.end.saturating_sub(cluster.start))
        });
    let mut glyphs = Vec::with_capacity(n_glyphs);
    let mut text = String::with_capacity(n_bytes);
    let mut ranges: Vec<std::ops::Range<usize>> = Vec::with_capacity(n_glyphs);
    let symbol_font = wordcraft_doc::symbol_fonts::is_symbol_font(&st.rc.font);
    // On a bidirectional line a run also ends where the direction does, so each piece reads one way.
    let level = |k: usize| k.checked_sub(line.c0).and_then(|i| line.vis.get(i)).map(|v| v.level);
    while k < line.c1 {
        let Some(c) = pl.clusters.get(k) else { break };
        if c.style != si || level(k) != level(start) {
            break;
        }
        let cx = x + line.cl_left(k).unwrap_or(0.0);
        if matches!(c.kind, ClKind::Text | ClKind::Space) {
            let a = text.len();
            // An object's cluster (a field, a note number) stands for the text it shows.
            let mut shown = None;
            if let Ok(i) = pl.shown.binary_search_by_key(&k, |(i, _, _)| *i)
                && let Some((_, s, r)) = pl.shown.get(i)
            {
                // All Caps field results read as the capitals drawn (#1473). `r` holds
                // byte ranges into `s`, so a character whose capital has another UTF-8
                // length keeps its own form and every range still lands where it did.
                text.extend(s.chars().map(|ch| {
                    let up = crate::para::caps_char(&st.rc, ch);
                    if up.len_utf8() == ch.len_utf8() { up } else { ch }
                }));
                shown = Some(r);
            } else if let Some(p) = para {
                let t = p.text.get(c.start..c.end).unwrap_or("");
                // Symbol-font characters (Wingdings…) read as the Unicode symbols drawn.
                if symbol_font {
                    text.push_str(&wordcraft_doc::symbol_fonts::map_text(&st.rc.font, t));
                } else if st.rc.caps || st.rc.small_caps {
                    // All Caps and Small Caps read as the capitals drawn (#1473), mapped
                    // as drawn, so a glyph never stands for two cases and ß reads as SS (#1581).
                    for ch in t.chars() {
                        crate::para::push_caps(&st.rc, ch, &mut text);
                    }
                } else {
                    text.push_str(t);
                }
            }
            let b = text.len();
            let cg = pl.glyphs.get(c.g0 as usize..c.g1 as usize).unwrap_or(&[]);
            if let Some(shown) = shown
                && cg.len() > 1
            {
                // A whole field result is one cluster of many glyphs: each glyph gets the
                // text it was shaped from (a ligature its letters), not the whole text as
                // one ligature. Without that, a character each (the last takes any remainder).
                let bounds: Vec<usize> = text.get(a..b).unwrap_or("").char_indices().map(|(i, _)| a + i).collect();
                let known = shown.len() == cg.len();
                for (n, g) in cg.iter().enumerate() {
                    let r = match shown.get(n).filter(|_| known) {
                        Some(r) => (a + r.start).min(b)..(a + r.end).min(b),
                        None => {
                            let from = bounds.get(n).or(bounds.last()).copied().unwrap_or(a);
                            let to = if n + 1 == cg.len() { b } else { bounds.get(n + 1).copied().unwrap_or(b) };
                            from..to
                        }
                    };
                    glyphs.push((g.gid, cx + g.dx, base - st.shift - g.dy));
                    ranges.push(r.start..r.end.max(r.start));
                }
                k += 1;
                continue;
            }
            if cg.is_empty() {
                // No glyph of its own (the second letter of a ligature such as لا): its
                // text belongs to the glyphs before it.
                let from = ranges.last().map(|r| r.start);
                for r in ranges.iter_mut().rev().take_while(|r| Some(r.start) == from) {
                    r.end = b;
                }
            }
            for g in cg {
                glyphs.push((g.gid, cx + g.dx, base - st.shift - g.dy));
                ranges.push(a..b);
            }
        }
        k += 1;
    }
    GlyphRun { start, end: k, glyphs, text, ranges }
}

/// A run of clusters that share one style, with the glyphs it draws: their places on the line,
/// the text they stand for, and that text's byte range per glyph.
struct GlyphRun {
    /// Cluster index of the run's first cluster.
    start: usize,
    /// Cluster index one past the run's last cluster.
    end: usize,
    /// Glyphs with their offsets from the line's left edge and their raise above its baseline.
    glyphs: Vec<(u32, f32, f32)>,
    /// The text the run draws, in visual order.
    text: String,
    /// For each glyph, the byte range of `text` it stands for.
    ranges: Vec<std::ops::Range<usize>>,
}

/// How a run is painted: the face and size it draws in, its colour and highlight, and the link and
/// synthesised faces it carries.
struct RunPaint {
    face: FaceRef,
    size: f32,
    color: Rgb,
    alpha: f32,
    synth_bold: bool,
    synth_italic: bool,
    text_bg: Option<Rgb>,
    x_scale: f32,
    link: Option<String>,
}

impl RunPaint {
    /// The run's glyphs as the one [`Draw::Glyphs`] item that draws them.
    fn glyphs(&self, glyphs: Vec<(u32, f32, f32)>, text: String, ranges: Vec<std::ops::Range<usize>>) -> Draw {
        Draw::Glyphs {
            face: self.face,
            size: self.size,
            glyphs,
            color: self.color,
            alpha: self.alpha,
            synth_bold: self.synth_bold,
            synth_italic: self.synth_italic,
            text,
            link: self.link.clone(),
            ranges,
            text_bg: self.text_bg,
            x_scale: self.x_scale,
        }
    }
}

/// Where a run sits on its line: its extent along the line, in page coordinates of the unturned
/// frame, and the baseline it stands on.
#[derive(Clone, Copy)]
struct Placement {
    start: f32,
    end: f32,
    base: f32,
    rtl: bool,
}

/// What revisions a run shows: the colour and highlight it draws in, the insertion and deletion it
/// stands for once markup shows them, and the marks those draw as.
struct RunMarks {
    color: Rgb,
    text_bg: Option<Rgb>,
    ins: Option<u32>,
    del: Option<u32>,
    ins_mark: Option<InsertMark>,
    del_mark: Option<DeleteMark>,
}

/// The revisions a run of `style` shows under the current markup, as [`RunMarks`].
fn run_marks(ctx: &LineContext<'_, '_, '_>, st: &crate::para::StyleRun) -> RunMarks {
    let (doc, opts, authors) = (ctx.doc, ctx.opts, ctx.authors);
    let (rc, m) = (&st.rc, &opts.revisions);
    let shown = opts.markup && m.insertions_deletions;
    let del = rc.del.filter(|_| shown);
    let ins = rc.ins.filter(|_| shown && del.is_none());
    let author = |r: u32| authors.color(r);
    // Moved text: the Moves marks and colours (by default green, double strikethrough
    // where it was, double underline where it went).
    let moved_to = doc.move_name(ins).is_some();
    let moved_from = del.is_some() && doc.move_name(del).is_some();
    // Moved text marked (none) is plain text, its colour setting aside (Word for Mac).
    let plain_move = (moved_from && m.move_from_mark == DeleteMark::None) || (moved_to && m.move_to_mark == InsertMark::None);
    let color = match (ins, del) {
        _ if plain_move => text_color(&rc.color, rc.shading.or(rc.highlight)),
        (_, Some(r)) if moved_from => m.move_from_color.unwrap_or_else(|| author(r)),
        (Some(r), _) if moved_to => m.move_to_color.unwrap_or_else(|| author(r)),
        (Some(r), _) => m.insert_color.unwrap_or_else(|| author(r)),
        (None, Some(r)) => m.delete_color.unwrap_or_else(|| author(r)),
        _ => ctx.ink(&rc.color, rc.shading.or(rc.highlight)),
    };
    RunMarks {
        color,
        // The highlight or shading drawn under this run (as filled in the backgrounds pass).
        text_bg: rc.highlight.or(rc.shading),
        ins,
        del,
        ins_mark: ins.map(|_| if moved_to { m.move_to_mark } else { m.insert_mark }),
        del_mark: del.map(|_| if moved_from { m.move_from_mark } else { m.delete_mark }),
    }
}

/// Draw every styled run of glyphs in the line, one after another.
fn draw_glyph_runs(ctx: &LineContext<'_, '_, '_>, out: &mut Vec<Draw>) {
    let mut k = ctx.line.c0;
    while k < ctx.line.c1 {
        let Some(style_index) = ctx.pl.clusters.get(k).map(|c| c.style) else { break };
        let Some(st) = ctx.pl.styles.get(style_index as usize) else {
            k += 1;
            continue;
        };
        let run = collect_glyph_run(ctx, k, style_index, st);
        k = run.end;
        draw_glyph_run(ctx, run, st, out);
    }
}

/// Draw one run: the caret or `#` that stands in for its deleted text, its text effects, its
/// glyphs (upright across the line when they are 縦中横), the underline and strikethrough across
/// it, and its emphasis marks.
fn draw_glyph_run(ctx: &LineContext<'_, '_, '_>, mut run: GlyphRun, st: &crate::para::StyleRun, out: &mut Vec<Draw>) {
    let (start, end) = (run.start, run.end);
    let rc = &st.rc;
    // Without markup a deletion is never drawn as ordinary text, even in a layout that
    // kept it; nor when its mark is Hidden.
    if rc.del.is_some() && (!ctx.opts.markup || ctx.opts.revisions.hides_deletion(ctx.doc.move_name(rc.del).is_some())) {
        return;
    }
    let marks = run_marks(ctx, st);
    if marks.del_mark == Some(DeleteMark::Caret) {
        // A caret where the text was, instead of the text.
        deletion_caret(ctx, start, st, &marks, out);
        return;
    }
    if marks.del_mark == Some(DeleteMark::Hash) {
        // Each deleted character shows as #.
        let gid = st.face.glyph_for('#');
        for g in &mut run.glyphs {
            g.0 = gid;
        }
    }
    let synth_bold = st.synth_bold || marks.ins_mark == Some(InsertMark::Bold) || marks.del_mark == Some(DeleteMark::Bold);
    let synth_italic = st.synth_italic || marks.ins_mark == Some(InsertMark::Italic) || marks.del_mark == Some(DeleteMark::Italic);
    // Text effects draw the letters from their outlines; the glyphs stay, invisible, for
    // the PDF's text. Not for colour glyphs (no outlines), top-to-bottom text with upright
    // characters (their outlines would lie on their side), `#` deletion marks, or WordArt
    // in revision colours.
    let upright = ctx.down && (rc.vert || run.text.chars().any(upright_in_vertical));
    let art = (!upright && !run.glyphs.is_empty() && marks.del_mark != Some(DeleteMark::Hash))
        .then(|| crate::wordart::run_effects(rc, marks.color, marks.ins.is_none() && marks.del.is_none()))
        .flatten()
        .filter(|_| !st.face.has_color_glyphs());
    let has_art = art.is_some();
    if let Some(mut fx) = art {
        if synth_bold {
            crate::wordart::embolden(&mut fx, marks.color, st.size);
        }
        let path = crate::wordart::glyph_path(&st.face, st.size, &run.glyphs, synth_italic);
        out.push(Draw::Art { path, fx: Box::new(fx), color: marks.color, alpha: ctx.alpha, text_bg: marks.text_bg });
    }
    let paint = RunPaint {
        face: st.face,
        size: st.size,
        color: marks.color,
        alpha: if has_art { 0.0 } else { ctx.alpha },
        synth_bold,
        synth_italic,
        text_bg: marks.text_bg,
        x_scale: rc.scale / 100.0,
        link: rc.link.clone(),
    };
    if !run.glyphs.is_empty() {
        if ctx.down && rc.vert {
            // 縦中横: the run across the line, upright (see [`tate_chu_yoko`]).
            let at = placement(ctx, start, end);
            let boxes = run_cluster_boxes(ctx, start, end);
            out.extend(tate_chu_yoko(&paint, run, at, &boxes));
        } else {
            out.push(paint.glyphs(run.glyphs, run.text, run.ranges));
        }
    }
    // 縦中横 glyphs are placed across the line one by one, so a decoration along the run's
    // line span is not Word's per-upright-glyph one; draw it along the span until that is
    // done, or the run loses its underline, strikethrough and tracked-change marks.
    // Decorations across the run (underline skips trailing spaces of the line). Right-to-left
    // text inside a run can split it into several visual spans.
    let end_k = decorated_end(ctx.pl, ctx.line, start, end);
    draw_run_decorations(ctx, (start, end_k), st, &marks, out);
    draw_emphasis_marks(ctx, (start, end_k), st, &marks, out);
}

/// The run's extent along the line and its baseline, in page coordinates of the unturned frame.
fn placement(ctx: &LineContext<'_, '_, '_>, run_start: usize, run_end: usize) -> Placement {
    let (line, x, base) = (ctx.line, ctx.x, ctx.base);
    if !line.vis.is_empty() {
        // On a bidirectional line `vis` is indexed in logical cluster order while storing visual
        // boxes, so a neighbouring cluster's left edge can sit across opposite-direction text or
        // to the left of the run, and `last.trailing()` is the left edge for an RTL run.
        let (a, b) = (run_start.saturating_sub(line.c0), run_end.saturating_sub(line.c0));
        let slice = line.vis.get(a..b).unwrap_or(&[]);
        let (mut lo, mut hi) = (f32::INFINITY, f32::NEG_INFINITY);
        for v in slice {
            lo = lo.min(v.x);
            hi = hi.max(v.x + v.w);
        }
        let rtl = slice.first().is_some_and(|v| v.is_rtl());
        let (start, end) = if lo.is_finite() && hi.is_finite() { (x + lo, x + hi) } else { (x, x) };
        return Placement { start, end, base, rtl };
    }
    let start = x + line.cl_left(run_start).unwrap_or(0.0);
    let end = x + line.cl_left(run_end).or_else(|| line.xs.last().copied()).unwrap_or(0.0);
    Placement { start, end, base, rtl: false }
}

/// The cluster one past the run's last that its decorations span: the trailing spaces, markers and
/// line break that end the line are left out (an underline skips them).
fn decorated_end(pl: &ParaLayout, line: &crate::para::Line, run_start: usize, run_end: usize) -> usize {
    let mut end_k = run_end;
    while end_k > run_start
        && pl.clusters.get(end_k - 1).is_some_and(|c| matches!(c.kind, ClKind::Space | ClKind::Marker | ClKind::LineBreak))
        && end_k == line.c1
    {
        end_k -= 1;
    }
    end_k
}

/// A caret where a run's deleted text was, instead of the text: two strokes meeting on the baseline
/// at the run's left edge.
fn deletion_caret(ctx: &LineContext<'_, '_, '_>, run_start: usize, st: &crate::para::StyleRun, marks: &RunMarks, out: &mut Vec<Draw>) {
    let Some(cx) = ctx.line.cl_left(run_start).map(|c| ctx.x + c) else { return };
    let (base, alpha, color) = (ctx.base, ctx.alpha, marks.color);
    let h = st.size * 0.3;
    let w = (st.size / 18.0).max(0.6);
    out.push(Draw::Line {
        x0: cx - h * 0.6,
        y0: base + 1.0,
        x1: cx,
        y1: base + 1.0 - h,
        width: w,
        color,
        stroke: Stroke::Solid,
        alpha,
        text_bg: marks.text_bg,
    });
    out.push(Draw::Line {
        x0: cx,
        y0: base + 1.0 - h,
        x1: cx + h * 0.6,
        y1: base + 1.0,
        width: w,
        color,
        stroke: Stroke::Solid,
        alpha,
        text_bg: marks.text_bg,
    });
}

/// The underline and strikethrough across the run's visual spans in clusters `k0..k1` (`k1` as
/// [`decorated_end`] gives it), from the marks its tracked changes draw as well as its own.
fn draw_run_decorations(
    ctx: &LineContext<'_, '_, '_>,
    (run_start, end_k): (usize, usize),
    st: &crate::para::StyleRun,
    marks: &RunMarks,
    out: &mut Vec<Draw>,
) {
    let (pl, line, x, base, alpha) = (ctx.pl, ctx.line, ctx.x, ctx.base, ctx.alpha);
    let (color, text_bg, ins_mark, del_mark) = (marks.color, marks.text_bg, marks.ins_mark, marks.del_mark);
    let rc = &st.rc;
    let thick = (st.size / 18.0).max(0.5);
    let underline = match (ins_mark, del_mark) {
        (Some(InsertMark::Underline), _) | (_, Some(DeleteMark::Underline)) => Underline::Single,
        (Some(InsertMark::DoubleUnderline), _) | (_, Some(DeleteMark::DoubleUnderline)) => Underline::Double,
        _ => rc.underline,
    };
    let double = rc.double_strike || del_mark == Some(DeleteMark::DoubleStrikethrough);
    let struck = rc.strike || double || ins_mark == Some(InsertMark::Strikethrough) || del_mark == Some(DeleteMark::Strikethrough);
    let parts = underline_parts(ctx, (run_start, end_k), st, underline != Underline::None);
    for (k0, k1, ushift) in parts {
        let spans = if underline != Underline::None || struck { line.spans(k0, k1) } else { Vec::new() };
        for (x0, x1) in spans.into_iter().map(|(a, b)| (x + a, x + b)).filter(|(a, b)| b > a) {
            if underline != Underline::None {
                let uy = base - ushift + st.size * 0.12;
                let ucolor = rc.underline_color.unwrap_or(color);
                if underline == Underline::Words {
                    let words = word_spans(pl, ctx.para, line, (k0, k1), x, (x0, x1));
                    for (a, b) in words {
                        out.push(Draw::Line { x0: a, y0: uy, x1: b, y1: uy, width: thick, color: ucolor, stroke: Stroke::Solid, alpha, text_bg });
                    }
                } else {
                    let w = if underline == Underline::Thick { thick * 2.0 } else { thick };
                    out.push(Draw::Line { x0, y0: uy, x1, y1: uy, width: w, color: ucolor, stroke: stroke_of(underline), alpha, text_bg });
                }
            }
            if struck {
                let sy = base - st.shift - st.size * 0.28;
                let stroke = if double { Stroke::Double } else { Stroke::Solid };
                out.push(Draw::Line { x0, y0: sy, x1, y1: sy, width: thick, color, stroke, alpha, text_bg });
            }
        }
    }
}

/// Emphasis marks (Font › Emphasis mark): one over (or under) each character of the run.
fn draw_emphasis_marks(
    ctx: &LineContext<'_, '_, '_>,
    (run_start, end_k): (usize, usize),
    st: &crate::para::StyleRun,
    marks: &RunMarks,
    out: &mut Vec<Draw>,
) {
    let rc = &st.rc;
    if rc.emphasis == wordcraft_doc::props::EmphasisMark::None {
        return;
    }
    let (pl, line, x, base) = (ctx.pl, ctx.line, ctx.x, ctx.base);
    for kk in run_start..end_k {
        if pl.clusters.get(kk).is_none_or(|c| c.kind != ClKind::Text) {
            continue;
        }
        let a = x + line.cl_left(kk).unwrap_or(0.0);
        let b = x + line.cl_right(kk).unwrap_or(a - x);
        out.push(emphasis_mark(rc.emphasis, (a + b) / 2.0, base - st.shift, st.size, marks.color));
    }
}

/// Whether `c` is an inline picture (or other drawing) with room on its line, not an equation, a
/// check box or a field.
fn is_inline_picture(c: &crate::para::Cluster, para: Option<&Paragraph>) -> bool {
    matches!(c.kind, ClKind::Object(o) if c.adv > 0.0 && para.and_then(|p| p.objects.get(o)).is_some_and(InlineObject::is_drawing))
}

/// The clusters of a run each underline spans, with how far above the baseline it is drawn from.
///
/// An inline picture stays on its run's baseline, raised or lowered only by its position, not by
/// superscript or subscript: its underline goes below the picture. So in such a run the pictures
/// are underlined apart from the text, whatever the kind of underline.
fn underline_parts(
    ctx: &LineContext<'_, '_, '_>,
    (k0, k1): (usize, usize),
    st: &crate::para::StyleRun,
    underlined: bool,
) -> Vec<(usize, usize, f32)> {
    let (pl, rc) = (ctx.pl, &st.rc);
    let is_picture = |k: usize| pl.clusters.get(k).is_some_and(|c| is_inline_picture(c, ctx.para));
    let mut parts: Vec<(usize, usize, f32)> = Vec::new();
    if underlined && rc.vert_align != wordcraft_doc::props::VertAlign::Baseline && (k0..k1).any(is_picture) {
        let picture_shift = if rc.position.is_finite() { rc.position.clamp(-1584.0, 1584.0) } else { 0.0 };
        for k in (k0..k1).filter(|k| pl.clusters.get(*k).is_some_and(|c| c.kind != ClKind::Marker)) {
            let shift = if is_picture(k) { picture_shift } else { st.shift };
            match parts.last_mut() {
                Some(part) if part.2 == shift => part.1 = k + 1,
                _ => parts.push((k, k + 1, shift)),
            }
        }
    }
    if parts.is_empty() {
        parts.push((k0, k1, st.shift));
    }
    parts
}

/// An emphasis mark `mark` for a character centred at `cx` on baseline `base`, in a font of
/// `size` points: a dot or a hollow circle above, a comma (sesame) above, or a dot below.
fn emphasis_mark(mark: wordcraft_doc::props::EmphasisMark, cx: f32, base: f32, size: f32, color: Rgb) -> Draw {
    use wordcraft_doc::props::EmphasisMark as E;
    let size = if size.is_finite() { size.clamp(1.0, 1638.0) } else { 12.0 };
    let r = size * 0.07;
    // Above the tallest letters, or below the descenders.
    // Clear of full-height (East Asian) characters, inside the room the line makes for them.
    let cy = if mark == E::UnderDot { base + size * 0.32 } else { base - size * 1.2 };
    let disc = |r: f32, fill: bool| Draw::Shape {
        rect: Rect::new(cx - r, cy - r, r * 2.0, r * 2.0),
        kind: ShapeKind::Ellipse,
        fill: fill.then_some(Paint::Solid(color, 1.0)),
        stroke: (!fill).then_some(color),
        stroke_width: size * 0.03,
        dash: Vec::new(),
        cap: Default::default(),
        effects: Default::default(),
        corner: None,
    };
    match mark {
        E::Circle => disc(r * 1.3, false),
        // A teardrop leaning right, as the sesame mark is drawn.
        E::Comma => Draw::Path {
            segs: vec![
                PathSeg::Move(cx - r * 0.4, cy - r * 1.4),
                PathSeg::Cubic(cx + r * 1.2, cy - r * 0.6, cx + r * 1.0, cy + r * 1.0, cx - r * 0.2, cy + r * 1.4),
                PathSeg::Cubic(cx + r * 0.2, cy + r * 0.4, cx - r * 0.6, cy - r * 0.4, cx - r * 0.4, cy - r * 1.4),
                PathSeg::Close,
            ],
            fill: Some(Paint::Solid(color, 1.0)),
            stroke: None,
            stroke_width: 0.0,
            dash: Vec::new(),
            cap: Default::default(),
        },
        _ => disc(r, true),
    }
}

/// The words among clusters `k0..k1` that lie inside `(x0, x1)`, as their left and right edges:
/// a Words underline draws one line per word, since flat-ended lines per letter would show seams
/// where they meet.
fn word_spans(
    pl: &ParaLayout,
    para: Option<&Paragraph>,
    line: &crate::para::Line,
    (k0, k1): (usize, usize),
    x: f32,
    (x0, x1): (f32, f32),
) -> Vec<(f32, f32)> {
    let mut words: Vec<(f32, f32)> = Vec::new();
    // A space ends a word even when condensed spacing leaves it no width.
    let mut apart = true;
    for k in k0..k1 {
        let Some(c) = pl.clusters.get(k) else { continue };
        // A bookmark or comment anchor inside a word takes no room and doesn't part it.
        if c.kind == ClKind::Marker {
            continue;
        }
        // An inline picture is part of a word (Word underlines it under Words underline, too).
        if c.kind != ClKind::Text && !is_inline_picture(c, para) {
            apart = true;
            continue;
        }
        let a = x + line.cl_left(k).unwrap_or(0.0);
        let b = x + line.cl_right(k).unwrap_or(a - x);
        if a < x0 - 0.01 || b > x1 + 0.01 {
            apart = true;
            continue; // drawn with its own span
        }
        match words.last_mut() {
            Some(w) if !apart && a <= w.1 + 0.01 && b >= w.0 - 0.01 => *w = (w.0.min(a), w.1.max(b)),
            _ => words.push((a, b)),
        }
        apart = false;
    }
    words
}

/// The byte ranges of `para` that comments are on, in order and merged where they touch or overlap.
///
/// Each start marker is paired with the end marker of the same comment (#11673): ranges nest when a
/// phrase inside a commented sentence has a comment of its own, and a reply can carry a range over
/// its parent's words. A range that began in an earlier paragraph runs from this one's start, and
/// one that ends in a later paragraph runs to this one's end. An end marker ahead of its own start
/// marker is a broken pair, which shades nothing: every such end is dropped, and that start shades
/// only if an end marker of its own follows it in this paragraph.
fn comment_ranges(para: &Paragraph) -> Vec<(usize, usize)> {
    // Open starts by comment: where, and whether an end of the same comment came ahead of it.
    let mut open: HashMap<u32, (usize, bool)> = HashMap::new();
    // Ends with no start before them, by comment, as their places in `ranges`.
    let mut lone_ends: HashMap<u32, Vec<usize>> = HashMap::new();
    let mut ranges: Vec<Option<(usize, usize)>> = Vec::new();
    for off in para.object_offsets() {
        match para.object_at(off) {
            Some(InlineObject::CommentStart { id }) => {
                let broken = lone_ends.remove(id);
                for at in broken.iter().flatten() {
                    if let Some(range) = ranges.get_mut(*at) {
                        *range = None;
                    }
                }
                open.entry(*id).or_insert((off, broken.is_some()));
            }
            Some(InlineObject::CommentEnd { id }) => match open.remove(id) {
                Some((start, _)) => ranges.push(Some((start, off))),
                None => {
                    lone_ends.entry(*id).or_default().push(ranges.len());
                    ranges.push(Some((0, off)));
                }
            },
            _ => {}
        }
    }
    ranges.extend(open.into_values().filter(|(_, broken)| !broken).map(|(start, _)| Some((start, para.len()))));
    let mut ranges: Vec<(usize, usize)> = ranges.into_iter().flatten().collect();
    ranges.sort_unstable();
    let mut merged: Vec<(usize, usize)> = Vec::new();
    for (start, end) in ranges {
        match merged.last_mut() {
            Some(last) if start <= last.1 => last.1 = last.1.max(end),
            _ => merged.push((start, end)),
        }
    }
    merged
}

fn comment_backgrounds(ctx: &LineContext<'_, '_, '_>, out: &mut Vec<Draw>) {
    let Some(para) = ctx.para.filter(|_| ctx.opts.markup && ctx.opts.revisions.comments) else { return };
    let ranges = comment_ranges(para);
    for (start, end) in ranges {
        if end <= ctx.line.start || start >= ctx.line.stop {
            continue;
        }
        for (x0, x1) in ctx.pl.x_spans(ctx.li, start.max(ctx.line.start), end.min(ctx.line.stop)) {
            if x1 > x0 {
                out.push(Draw::Fill {
                    rect: Rect::new(ctx.x + x0, ctx.top, x1 - x0, ctx.line.height),
                    color: Rgb(0xEF, 0xE3, 0xF7),
                    alpha: ctx.alpha,
                    text_bg: false,
                });
            }
        }
    }
}

/// Paint highlights and shading before glyphs, grouping adjacent equal character borders.
fn character_backgrounds(ctx: &LineContext<'_, '_, '_>, out: &mut Vec<Draw>) {
    character_fills(ctx, out);
    let mut open: Option<(Border, f32, f32)> = None;
    for k in ctx.line.c0..ctx.line.c1 {
        let (Some(cluster), Some(left), Some(right)) = (ctx.pl.clusters.get(k), ctx.line.cl_left(k), ctx.line.cl_right(k)) else { continue };
        let Some(style) = ctx.pl.styles.get(cluster.style as usize) else { continue };
        if cluster.kind == ClKind::Marker {
            continue;
        }
        let border = style.rc.border;
        if let Some((open_border, x0, x1)) = open.as_mut()
            && Some(*open_border) == border
        {
            *x0 = x0.min(ctx.x + left);
            *x1 = x1.max(ctx.x + right);
            continue;
        }
        if let Some((previous, x0, x1)) = open.take() {
            char_box(&previous, x0, x1, ctx.top, ctx.bottom, ctx.alpha, out);
        }
        open = border.map(|border| (border, ctx.x + left, ctx.x + right));
    }
    if let Some((border, x0, x1)) = open {
        char_box(&border, x0, x1, ctx.top, ctx.bottom, ctx.alpha, out);
    }
}

/// Highlight and character shading, one fill per run of touching letters with the same colour.
/// One fill per letter left hairline seams where anti-aliased edges met at fractional pixels.
/// Letters join in screen order, not reading order: in mixed-direction text a run's letters are
/// not laid out in the order they are read. Unshaded text leaves a gap, so a fill never stretches
/// across it. Drawn before the borders, so a fill never covers a neighbouring run's border.
fn character_fills(ctx: &LineContext<'_, '_, '_>, out: &mut Vec<Draw>) {
    // Points; cluster edges that meet can differ by float rounding.
    const TOUCH: f32 = 0.01;
    let fill = |(color, x0, x1): (Rgb, f32, f32)| Draw::Fill {
        rect: Rect::new(x0, ctx.top, (x1 - x0).max(0.0), ctx.line.height),
        color,
        alpha: ctx.alpha,
        text_bg: true,
    };
    let mut spans: Vec<(Rgb, f32, f32)> = Vec::new();
    for k in ctx.line.c0..ctx.line.c1 {
        let (Some(cluster), Some(left), Some(right)) = (ctx.pl.clusters.get(k), ctx.line.cl_left(k), ctx.line.cl_right(k)) else { continue };
        let Some(style) = ctx.pl.styles.get(cluster.style as usize) else { continue };
        // A zero-width letter paints nothing, and must not split the fill around it.
        if cluster.kind == ClKind::Marker || right <= left {
            continue;
        }
        if let Some(color) = style.rc.highlight.or(style.rc.shading) {
            spans.push((color, ctx.x + left, ctx.x + right));
        }
    }
    spans.sort_by(|a, b| a.1.total_cmp(&b.1));
    let mut open: Option<(Rgb, f32, f32)> = None;
    for (color, left, right) in spans {
        if let Some((open_color, _, x1)) = open.as_mut()
            && *open_color == color
            && left <= *x1 + TOUCH
        {
            *x1 = x1.max(right);
            continue;
        }
        if let Some(run) = open.replace((color, left, right)) {
            out.push(fill(run));
        }
    }
    if let Some(run) = open {
        out.push(fill(run));
    }
}

fn draw_label_and_hyphen(ctx: &LineContext<'_, '_, '_>, out: &mut Vec<Draw>) {
    // A list number goes with its paragraph mark: when the mark is a tracked deletion the number
    // is drawn as deleted text is, in the deletion's colour and with its mark (struck through by
    // default, a caret, #s, bold…), and not at all where deletions aren't shown (#4828). Only
    // when the item is deleted whole, its text too: a deleted mark alone joins the item to the
    // next one, and its text and number stay as they are.
    let m = &ctx.opts.revisions;
    let whole = ctx.para.is_some_and(|p| p.runs.iter().all(|r| r.len == 0 || r.props.del.is_some()));
    let mark_del = ctx.para.filter(|_| whole).and_then(|p| p.mark.del);
    let moved = mark_del.is_some() && ctx.doc.move_name(mark_del).is_some();
    let hidden = mark_del.is_some() && (!ctx.opts.markup || m.hides_deletion(moved));
    let deleted = mark_del.filter(|_| ctx.opts.markup && m.insertions_deletions);
    let del_mark = deleted.map(|_| if moved { m.move_from_mark } else { m.delete_mark });
    // Moved-away text marked (none) is plain text, and so is its number.
    let plain_move = moved && del_mark == Some(DeleteMark::None);
    let del_color =
        deleted.filter(|_| !plain_move).map(|r| if moved { m.move_from_color } else { m.delete_color }.unwrap_or_else(|| ctx.authors.color(r)));
    if ctx.li == ctx.pl.label_line()
        && !hidden
        && let Some(label) = &ctx.pl.label
    {
        let gx = ctx.x + label.x;
        let first = label.runs.first().and_then(|r| ctx.pl.styles.get(r.style as usize));
        if let (Some(DeleteMark::Caret), Some(color), Some(style)) = (del_mark, del_color, first) {
            // A caret where the number was, instead of the number.
            let (h, w, y) = (style.size * 0.3, (style.size / 18.0).max(0.6), ctx.base + 1.0);
            for (x0, y0, x1, y1) in [(gx - h * 0.6, y, gx, y - h), (gx, y - h, gx + h * 0.6, y)] {
                out.push(Draw::Line { x0, y0, x1, y1, width: w, color, stroke: Stroke::Solid, alpha: ctx.alpha, text_bg: None });
            }
            return draw_hyphen(ctx, out);
        }
        for run in &label.runs {
            let Some(style) = ctx.pl.styles.get(run.style as usize) else { continue };
            let color = del_color.unwrap_or_else(|| ctx.ink(&style.rc.color, None));
            // Each deleted character shows as #.
            let hash = (del_mark == Some(DeleteMark::Hash)).then(|| style.face.glyph_for('#'));
            out.push(Draw::Glyphs {
                face: style.face,
                size: style.size,
                glyphs: label
                    .glyphs
                    .get(run.glyphs.clone())
                    .into_iter()
                    .flatten()
                    .map(|g| (hash.unwrap_or(g.gid), gx + g.dx, ctx.base - style.shift - g.dy))
                    .collect(),
                color,
                alpha: ctx.alpha,
                synth_bold: style.synth_bold || del_mark == Some(DeleteMark::Bold),
                synth_italic: style.synth_italic || del_mark == Some(DeleteMark::Italic),
                text: run.text.clone(),
                link: None,
                ranges: Vec::new(),
                text_bg: None,
                x_scale: 1.0,
            });
        }
        // Struck through or underlined once, across the whole number, in its first run's size.
        if let (Some(color), Some(mark), Some(style)) = (del_color, del_mark, first) {
            let strike_y = ctx.base - style.shift - style.size * 0.28;
            let under_y = ctx.base - style.shift + style.size * 0.12;
            let line = match mark {
                DeleteMark::Strikethrough => Some((strike_y, Stroke::Solid)),
                DeleteMark::DoubleStrikethrough => Some((strike_y, Stroke::Double)),
                DeleteMark::Underline => Some((under_y, Stroke::Solid)),
                DeleteMark::DoubleUnderline => Some((under_y, stroke_of(Underline::Double))),
                _ => None,
            };
            if let Some((y, stroke)) = line {
                let width = (style.size / 18.0).max(0.5);
                out.push(Draw::Line { x0: gx, y0: y, x1: gx + label.width, y1: y, width, color, stroke, alpha: ctx.alpha, text_bg: None });
            }
        }
    }
    draw_hyphen(ctx, out);
}

fn draw_hyphen(ctx: &LineContext<'_, '_, '_>, out: &mut Vec<Draw>) {
    if let Some((style_index, glyph, advance)) = ctx.line.hyphen
        && let Some(style) = ctx.pl.styles.get(style_index as usize)
    {
        let hx = ctx.x + ctx.line.hyphen_x(advance);
        out.push(Draw::Glyphs {
            face: style.face,
            size: style.size,
            glyphs: vec![(glyph, hx, ctx.base - style.shift)],
            color: ctx.ink(&style.rc.color, None),
            alpha: ctx.alpha,
            synth_bold: style.synth_bold,
            synth_italic: style.synth_italic,
            text: "-".into(),
            link: None,
            ranges: Vec::new(),
            text_bg: None,
            x_scale: style.rc.scale / 100.0,
        });
    }
}

fn formatting_marks(ctx: &LineContext<'_, '_, '_>, out: &mut Vec<Draw>) {
    let (doc, story, path, para, pl, line, x, base, opts, authors, alpha) =
        (ctx.doc, ctx.story, ctx.path, ctx.para, ctx.pl, ctx.line, ctx.x, ctx.base, ctx.opts, ctx.authors, ctx.alpha);
    let marks = opts.always.shown(opts.marks);
    if marks.any() {
        let msize = pl.styles.first().map(|s| s.size).unwrap_or(11.0);
        for k in line.c0..line.c1 {
            let Some(c) = pl.clusters.get(k) else { continue };
            let cx = x + line.cl_left(k).unwrap_or(0.0);
            let nx = x + line.cl_right(k).unwrap_or(cx - x);
            let size = pl.styles.get(c.style as usize).map(|s| s.size).unwrap_or(msize);
            let arrow = if line.rtl { '←' } else { '→' };
            match c.kind {
                ClKind::Space if marks.spaces => {
                    out.push(Draw::Mark { x: (cx + nx) / 2.0 - size * 0.12, baseline: base - size * 0.08, size, ch: '·', color: None, font: None })
                }
                ClKind::Tab if marks.tabs => {
                    out.push(Draw::Mark { x: cx + ((nx - cx) / 2.0 - size * 0.3).max(0.0), baseline: base, size, ch: arrow, color: None, font: None })
                }
                ClKind::LineBreak if marks.paragraphs => {
                    out.push(Draw::Mark { x: cx + 1.0, baseline: base, size, ch: '↵', color: None, font: None })
                }
                ClKind::PageBreak | ClKind::ColumnBreak if marks.paragraphs => {
                    let label = if c.kind == ClKind::PageBreak { '⤓' } else { '⇥' };
                    out.push(Draw::Line {
                        x0: cx + 2.0,
                        y0: base - size * 0.3,
                        x1: x + line.right,
                        y1: base - size * 0.3,
                        width: 0.5,
                        color: Rgb(0x60, 0x60, 0x60),
                        stroke: Stroke::Dotted,
                        alpha,
                        text_bg: None,
                    });
                    out.push(Draw::Mark { x: cx + 1.0, baseline: base, size, ch: label, color: None, font: None });
                }
                _ => {}
            }
        }
        // A deleted paragraph mark that isn't shown (no markup, or its mark is Hidden) draws no ¶.
        let mark_gone =
            para.is_some_and(|p| p.mark.del.is_some() && (!opts.markup || opts.revisions.hides_deletion(doc.move_name(p.mark.del).is_some())));
        if line.end == LineEnd::Para && marks.paragraphs && !mark_gone {
            // The mark follows the line's visual end, past every glyph, even where the
            // logically last text runs against the paragraph's direction.
            let ex = x + line.visual_end_x();
            let size = pl.lines.first().map(|_| msize).unwrap_or(msize);
            // A right-to-left paragraph's mark sits at its end, on the left.
            let mx = if line.rtl { ex - 1.0 - size * 0.6 } else { ex + 1.0 };
            // A tracked (inserted or deleted) paragraph mark is drawn in its author's colour.
            let m = &opts.revisions;
            let by_author = |r: u32| authors.color(r);
            let color = para.filter(|_| opts.markup && m.insertions_deletions).and_then(|p| match (p.mark.ins, p.mark.del) {
                (_, Some(r)) if doc.move_name(Some(r)).is_some() => Some(m.move_from_color.unwrap_or_else(|| by_author(r))),
                (Some(r), None) if doc.move_name(Some(r)).is_some() => Some(m.move_to_color.unwrap_or_else(|| by_author(r))),
                (_, Some(r)) => Some(m.delete_color.unwrap_or_else(|| by_author(r))),
                (Some(r), None) => Some(m.insert_color.unwrap_or_else(|| by_author(r))),
                _ => None,
            });
            // The last paragraph of a section ends in a section break instead of a plain ¶.
            if let Some(start) = section_break_after(doc, story, path) {
                let (x0, x1) = if line.rtl { (x + line.left, ex - 2.0) } else { (ex + 2.0, x + line.right) };
                section_break_mark(start, x0, x1, base, size, alpha, out);
            } else {
                // Drawn in the paragraph mark's own font, weight and slant, as Word does (the
                // mark's style is the paragraph's first); a face without a ¶ keeps the fixed one.
                let font = pl.styles.first().filter(|s| s.face.glyph_for('¶') != 0).map(|s| MarkFont {
                    face: s.face,
                    synth_bold: s.synth_bold,
                    synth_italic: s.synth_italic,
                });
                out.push(Draw::Mark { x: mx, baseline: base, size, ch: '¶', color, font });
            }
        }
    }
}

fn draw_rubies(ctx: &LineContext<'_, '_, '_>, out: &mut Vec<Draw>) {
    let (pl, line, opts, x, base, alpha) = (ctx.pl, ctx.line, ctx.opts, ctx.x, ctx.base, ctx.alpha);
    for r in pl.rubies.iter().filter(|r| (line.c0..line.c1).contains(&r.cluster)) {
        let Some(bst) = pl.clusters.get(r.cluster).and_then(|c| pl.styles.get(c.style as usize)) else { continue };
        if bst.rc.del.is_some() && !opts.markup {
            continue;
        }
        let cx = x + line.cl_left(r.cluster).unwrap_or(0.0);
        let y = base - bst.shift - r.raise;
        let mut i = 0;
        while let Some(&(style, _)) = r.glyphs.get(i) {
            let n = r.glyphs.get(i..).map_or(0, |g| g.iter().take_while(|(s, _)| *s == style).count()).max(1);
            let run = r.glyphs.get(i..i + n).unwrap_or(&[]);
            let ranges = r.ranges.get(i..i + n).map(<[_]>::to_vec).unwrap_or_default();
            i += n;
            let Some(st) = pl.styles.get(style as usize) else { continue };
            out.push(Draw::Glyphs {
                face: st.face,
                size: st.size,
                glyphs: run.iter().map(|(_, g)| (g.gid, cx + g.dx, y - g.dy)).collect(),
                color: ctx.ink(&st.rc.color, st.rc.shading.or(st.rc.highlight)),
                alpha,
                synth_bold: st.synth_bold,
                synth_italic: st.synth_italic,
                text: r.text.clone(),
                link: None,
                ranges,
                text_bg: st.rc.highlight.or(st.rc.shading),
                x_scale: 1.0,
            });
        }
    }
}

fn inline_objects(ctx: &LineContext<'_, '_, '_>, out: &mut Vec<Draw>) {
    let (doc, story, path, pl, para, line, x, base, opts, alpha) =
        (ctx.doc, ctx.story, ctx.path, ctx.pl, ctx.para, ctx.line, ctx.x, ctx.base, ctx.opts, ctx.alpha);
    for k in line.c0..line.c1 {
        let Some(c) = pl.clusters.get(k) else { continue };
        let ClKind::Object(oi) = c.kind else { continue };
        if c.obj_h + c.obj_d <= 0.0 {
            continue;
        }
        // A dragged inline object is left out too: its preview stands in for it.
        if opts.hide_object.as_ref().is_some_and(|p| p.story == story && p.path == *path && p.off == c.start) {
            continue;
        }
        let cx = x + line.cl_left(k).unwrap_or(0.0);
        let obj = para.and_then(|p| p.objects.get(oi));
        let link = pl.styles.get(c.style as usize).and_then(|style| style.rc.link.as_deref());
        let modern = doc.settings.effective_compat_mode() >= wordcraft_doc::COMPAT_MODE_CURRENT;
        let rect = inline_rect(obj, cx, base, c.adv, (c.obj_h, c.obj_d), pl.rule_room(line, k), modern);
        let spin = obj.and_then(InlineObject::frame).map(|(_, _, f)| f.spin()).unwrap_or_default();
        match obj {
            // A turn its line keeps no room for overhangs the line; Word cuts it at the line's top
            // and bottom, not at its sides.
            Some(o @ (InlineObject::Image { .. } | InlineObject::Shape { .. } | InlineObject::Group { .. }))
                if o.frame().is_some_and(|(w, h, f)| f.is_bare_turn() && f.spin_pad(w, h).1 > f.line_pad(w, h, modern).1 + 0.01) =>
            {
                let mut items = Vec::new();
                object_draws(o, rect, Spin::default(), alpha, opts, link, &mut items);
                let band = Rect::new(rect.x - 4000.0, ctx.top, rect.w + 8000.0, (ctx.bottom - ctx.top).max(0.0));
                out.push(Draw::Clip { rect: band, items });
            }
            Some(o @ (InlineObject::Image { .. } | InlineObject::Shape { .. } | InlineObject::Group { .. })) => {
                object_draws(o, rect, Spin::default(), alpha, opts, link, out)
            }
            Some(InlineObject::Graphic { graphic, alt, .. }) => {
                let mut draws = Vec::new();
                spun(spin, rect, graphic_draws(doc, graphic, rect, alpha), &mut draws);
                out.push(Draw::Figure { alt: alt.clone(), kind: Some(graphic.kind), draws })
            }
            Some(InlineObject::Equation { .. }) => {
                if let Some((_, ml)) = pl.maths.iter().find(|(k, _)| *k == oi) {
                    equation(&ml.items, cx, base, alpha, opts.placeholders, out);
                }
            }
            Some(o @ InlineObject::Field { .. }) => {
                if let Some(wordcraft_doc::legacy_form::LegacyForm::CheckBox { checked, .. }) = o.legacy_form() {
                    let color = pl.styles.get(c.style as usize).map_or(Rgb::BLACK, |st| text_color(&st.rc.color, None));
                    let frame = Rect::new(cx, base - c.obj_h.max(0.0), c.adv, c.obj_h + c.obj_d);
                    check_box(frame, checked, color, alpha, out);
                }
            }
            _ => {}
        }
    }
}

fn proofing_marks(ctx: &LineContext<'_, '_, '_>, out: &mut Vec<Draw>) {
    // Spaces hanging past the right margin are marked only up to where the caret stops (#6434).
    let limit = ctx.pl.caret_limit(ctx.li);
    for (start, end, grammar) in &ctx.pl.issues {
        if *end <= ctx.line.start || *start >= ctx.line.stop {
            continue;
        }
        for (x0, x1) in ctx.pl.x_spans(ctx.li, (*start).max(ctx.line.start), (*end).min(ctx.line.stop)) {
            let (x0, x1) = limit.map_or((x0, x1), |m| (x0.min(m), x1.min(m)));
            if x1 - x0 < 1.0 {
                continue;
            }
            let y = ctx.base + 2.5;
            let color = if *grammar { Rgb(0x2B, 0x57, 0xC0) } else { Rgb(0xE0, 0x24, 0x24) };
            out.push(Draw::Line {
                x0: ctx.x + x0,
                y0: y,
                x1: ctx.x + x1,
                y1: y,
                width: 0.8,
                color,
                stroke: if *grammar { Stroke::Double } else { Stroke::Wave },
                alpha: ctx.alpha,
                text_bg: None,
            });
        }
    }
}

fn tab_leaders(ctx: &LineContext<'_, '_, '_>, out: &mut Vec<Draw>) {
    for (k, leader) in &ctx.line.leaders {
        let (Some(cluster), Some(left), Some(right)) = (ctx.pl.clusters.get(*k), ctx.line.cl_left(*k), ctx.line.cl_right(*k)) else { continue };
        let Some(style) = ctx.pl.styles.get(cluster.style as usize) else { continue };
        let Some(ch) = leader.char() else { continue };
        let gid = style.face.glyph_for(ch);
        let advance = leader_pitch(style.face.advance(gid) as f32, style.face.upem as f32, style.size);
        let glyphs = leader_xs(ctx.x + left, ctx.x + right, advance).into_iter().map(|gx| (gid, gx, ctx.base)).collect();
        out.push(Draw::Glyphs {
            face: style.face,
            size: style.size,
            glyphs,
            color: ctx.ink(&style.rc.color, None),
            alpha: ctx.alpha,
            synth_bold: false,
            synth_italic: false,
            text: String::new(),
            link: None,
            ranges: Vec::new(),
            text_bg: None,
            x_scale: 1.0,
        });
    }
}

/// Where a tab leader's glyphs go between page x `left` (the end of the text before the tab) and
/// `right` (the start of the text after it), `pitch` apart: on the page's grid of that pitch, from
/// the first place at or after `left` to the last glyph that ends by `right`, as Word draws them.
/// Each place is worked out from its grid index, so a long leader doesn't drift and lose its last
/// glyph to rounding.
pub(crate) fn leader_xs(left: f32, right: f32, pitch: f32) -> Vec<f32> {
    if !(left.is_finite() && right.is_finite() && pitch.is_finite() && pitch > 0.0) {
        return Vec::new();
    }
    let first = (left / pitch - LEADER_GRID_SLACK).ceil() as i64;
    (first..first.saturating_add(MAX_LEADER_GLYPHS)).map(|k| k as f32 * pitch).take_while(|x| x + pitch <= right + LEADER_FIT_SLACK).collect()
}

/// How far, in grid places, `left` may be past a place and still start the leader there: so text
/// ending on a grid place, give or take float rounding, doesn't lose the first glyph.
const LEADER_GRID_SLACK: f32 = 0.001;

/// How far, in points, a leader's last glyph may end past `right` and still be drawn: the same
/// allowance for rounding at the other end.
const LEADER_FIT_SLACK: f32 = 0.001;

/// The most glyphs one leader draws, so a hostile tab position can't make it loop for long.
const MAX_LEADER_GLYPHS: i64 = 2000;

/// How far apart a tab leader's glyphs are drawn, as measured in Word: the glyph's advance (`units`
/// of the font's `upem`) at the font size rounded to whole 600-dpi pixels, rounded to a whole
/// pixel. So a TH SarabunPSK dot at 16 pt (133 px, 162/1000 em: 21.5 px) is drawn every 22 px,
/// 2.64 pt rather than 2.59, a Tahoma one at 22 pt (183 px, 620/2048 em: 55.4 px) every 55 px,
/// 6.6 pt, and an Arial one at 14 pt (116.7 px, so 117; 569/2048 em: 32.5 px) every 33 px,
/// 3.96 pt. At least 1 pt.
pub(crate) fn leader_pitch(units: f32, upem: f32, size: f32) -> f32 {
    const DPI: f32 = 600.0;
    let ppem = (size * DPI / 72.0).round();
    let px = (units * ppem / upem.max(1.0)).round();
    (px * 72.0 / DPI).max(1.0)
}

fn enclosures(ctx: &LineContext<'_, '_, '_>, out: &mut Vec<Draw>) {
    for (k, enclosure) in &ctx.pl.enclosures {
        if *k < ctx.line.c0 || *k >= ctx.line.c1 {
            continue;
        }
        let (Some(cluster), Some(left)) = (ctx.pl.clusters.get(*k), ctx.line.cl_left(*k)) else { continue };
        let Some(style) = ctx.pl.styles.get(cluster.style as usize) else { continue };
        let rect = Rect::new(ctx.x + left + enclosure.x, ctx.base - style.shift - enclosure.top, enclosure.w, enclosure.h);
        out.push(Draw::Shape {
            rect,
            kind: enclosure.kind,
            fill: None,
            stroke: Some(ctx.ink(&style.rc.color, None)),
            stroke_width: enclosure.stroke,
            effects: Default::default(),
            corner: None,
            dash: Vec::new(),
            cap: Default::default(),
        });
    }
}

/// Per-glyph cluster box `(cluster_index, left, width)` for `run` in unturned page coordinates,
/// matching the glyph order emitted by [`collect_glyph_run`].
fn run_cluster_boxes(ctx: &LineContext<'_, '_, '_>, start: usize, end: usize) -> Vec<(usize, f32, f32)> {
    let mut boxes = Vec::new();
    for c_idx in start..end {
        let Some(c) = ctx.pl.clusters.get(c_idx) else { continue };
        if !matches!(c.kind, ClKind::Text | ClKind::Space) {
            continue;
        }
        let (box_left, box_w) = match (ctx.line.cl_left(c_idx), ctx.line.cl_right(c_idx)) {
            (Some(l), Some(r)) => (ctx.x + l, (r - l).max(0.0)),
            _ => (f32::NAN, f32::NAN),
        };
        boxes.extend(std::iter::repeat_n((c_idx, box_left, box_w), c.g1.saturating_sub(c.g0) as usize));
    }
    boxes
}

/// Draws a horizontal-in-vertical run (`w:eastAsianLayout/@w:vert`, 縦中横) in top-to-bottom text:
/// Word turns the run 90 degrees left from the way vertical text lies, so its characters stand
/// upright side by side across the line, reading left to right (right to left for an RTL run),
/// inside the length the run takes
/// along the line (a pair of half-width digits fits one character's height). Every cluster is
/// drawn on its own in a frame turned -90° about the em square the page's +90° turn cancels. `at`
/// is the run's extent along the line (page coordinates of the unturned frame) and its baseline;
/// `run` holds the glyphs, text and ranges [`lines`] built for it, its cluster indices unread;
/// `boxes` holds each glyph's cluster index and box `(left, width)` from [`run_cluster_boxes`];
/// `paint` the face, colours and character scale (`w:w`) applied to each glyph as elsewhere.
fn tate_chu_yoko(paint: &RunPaint, run: GlyphRun, at: Placement, boxes: &[(usize, f32, f32)]) -> Vec<Draw> {
    let GlyphRun { glyphs, text, ranges, .. } = run;
    let (face, size, x_scale) = (paint.face, paint.size, paint.x_scale);
    let Placement { start, end, base, rtl } = at;
    // One slot per cluster: a cluster shaped to several glyphs (a base letter and its combining
    // mark, a field result's letters) stands in one slot, its glyphs keeping their places in it,
    // and its text is drawn once.
    let mut slots: Vec<std::ops::Range<usize>> = Vec::with_capacity(glyphs.len());
    for i in 0..glyphs.len() {
        match slots.last_mut() {
            Some(last) if ranges.get(i).is_some() && ranges.get(i) == ranges.get(last.start) => last.end = i + 1,
            _ => slots.push(i..i + 1),
        }
    }
    let n = slots.len();
    let len = (end - start).max(0.0);
    // One slot per cluster across the run's length; a pair of half-width digits makes one character.
    let step = if n > 0 && len > 0.0 { len / n as f32 } else { size };
    // The em square's centre across the line, where upright East Asian characters put it.
    let across = base - size * 0.38;
    // The run's centre along the line: every cluster is drawn there, across the line.
    let cx = start + len / 2.0;
    let mut out = Vec::with_capacity(n);
    for (k, slot) in slots.iter().enumerate() {
        let Some(&first) = glyphs.get(slot.start) else { continue };
        let cl_box = boxes.get(slot.start).copied().filter(|&(_, l, w)| l.is_finite() && w.is_finite());
        let split_cluster = cl_box.is_some_and(|(c_idx, _, _)| {
            k.checked_sub(1).and_then(|p| boxes.get(slots[p].start)).is_some_and(|b| b.0 == c_idx)
                || slots.get(k + 1).and_then(|s| boxes.get(s.start)).is_some_and(|b| b.0 == c_idx)
        });
        let box_info = cl_box.filter(|_| !split_cluster);
        let origin = box_info.map_or(first.1, |(_, l, _)| l);
        let rightmost = if rtl { k == 0 } else { k + 1 == n };
        let face_width = || {
            slot.clone()
                .filter_map(|i| {
                    glyphs.get(i).map(|&(gid, gx, _)| gx + face.advance(gid) as f32 * size / face.upem.max(1.0) as f32 * x_scale - origin)
                })
                .fold(0.0, f32::max)
                .abs()
        };
        // The cluster's advance along the line, which centres its ink in its em square: for a
        // non-rightmost cluster, its box width (`cl_right - cl_left`), preserving letter-spacing
        // and unaffected by any shaping `x_offset` on its first glyph; for the rightmost cluster
        // (and fallback cases), the cluster's own width from the face relative to `origin`.
        let advance = match (box_info, rightmost) {
            (Some((_, _, w)), false) => w,
            (Some(_), true) => face_width(),
            (None, _) => {
                let neighbour = if rtl { k.checked_sub(1).and_then(|p| glyphs.get(slots[p].start)) } else { glyphs.get(slot.end) };
                neighbour.map_or_else(face_width, |next| (first.1 - next.1).abs())
            }
        };
        // Reading order runs left to right on the turned page (right to left for RTL runs), so
        // the first cluster is leftmost for LTR and rightmost for RTL: x of a cluster is
        // `turn origin - cy`, and frame y grows toward the line's start.
        let pos = if rtl { n - 1 - k } else { k };
        let cy = across + (n as f32 - 1.0) * 0.5 * step - pos as f32 * step;
        let (t, range) = match ranges.get(slot.start).and_then(|r| text.get(r.clone())) {
            Some(t) => (t.to_string(), 0..t.len()),
            None => (String::new(), 0..0),
        };
        let items = slot
            .clone()
            .filter_map(|i| glyphs.get(i).map(|&(gid, gx, gy)| (gid, cx - advance / 2.0 + (gx - origin), cy + size * 0.38 + (gy - first.2))))
            .collect();
        out.push(Draw::Rotated {
            cx,
            cy,
            spin: Spin::new(-90.0, false, false),
            items: vec![paint.glyphs(items, t, vec![range.clone(); slot.end - slot.start])],
        });
    }
    out
}

/// The kind of section break that ends at body paragraph `path`: the start type of the section
/// that follows it. `None` for any other paragraph, and for the document's last section.
fn section_break_after(doc: &Document, story: StoryRef, path: &Path) -> Option<SectionStart> {
    if story != StoryRef::Body || path.0.len() != 1 {
        return None;
    }
    let i = *path.0.first()? as usize;
    match doc.body.get(i).map(|b| &**b) {
        Some(Block::Para(p)) if p.section.is_some() => {}
        _ => return None,
    }
    let secs = doc.sections();
    let k = secs.iter().position(|(end, _)| *end == i)?;
    secs.get(k + 1).map(|(_, s)| s.start)
}

/// On-screen name of a section break.
pub fn section_break_label(start: SectionStart) -> &'static str {
    match start {
        SectionStart::NextPage => "Section Break (Next Page)",
        SectionStart::Continuous => "Section Break (Continuous)",
        SectionStart::EvenPage => "Section Break (Even Page)",
        SectionStart::OddPage => "Section Break (Odd Page)",
        SectionStart::NextColumn => "Section Break (Next Column)",
    }
}

/// Width of a [`Draw::MarkText`] label.
pub fn mark_text_width(text: &str, size: f32) -> f32 {
    #[cfg(test)]
    crate::test_fonts();
    let face = wordcraft_fonts::word::resolve("Source Sans 3", false, false).face;
    let k = size / face.upem.max(1.0) as f32;
    text.chars().map(|c| face.advance(face.glyph_for(c)) as f32 * k).sum()
}

/// A section break mark between `x0` and `x1`: a dotted double rule with the break's name centred
/// in it (just the name when there is no room for the rule).
fn section_break_mark(start: SectionStart, x0: f32, x1: f32, base: f32, size: f32, alpha: f32, out: &mut Vec<Draw>) {
    let text = section_break_label(start);
    let lsize = (size * 0.8).clamp(6.0, 11.0);
    let w = mark_text_width(text, lsize);
    let gap = lsize * 0.4;
    let mid = base - size * 0.3;
    let color = Rgb(0x60, 0x60, 0x60);
    if x1 - x0 <= w + 4.0 * gap {
        out.push(Draw::MarkText { x: x0, baseline: base, size: lsize, text: text.into() });
        return;
    }
    let tx = (x0 + x1 - w) / 2.0;
    for (a, b) in [(x0, tx - gap), (tx + w + gap, x1)] {
        for y in [mid - 1.2, mid + 1.2] {
            out.push(Draw::Line { x0: a, y0: y, x1: b, y1: y, width: 0.5, color, stroke: Stroke::Dotted, alpha, text_bg: None });
        }
    }
    out.push(Draw::MarkText { x: tx, baseline: mid + lsize * 0.33, size: lsize, text: text.into() });
}

/// An equation's glyphs and rules with its origin at (`x`, `base`).
fn equation(items: &[MItem], x: f32, base: f32, alpha: f32, screen: bool, out: &mut Vec<Draw>) {
    for it in items {
        match it {
            MItem::Glyphs { face, size, color, synth_bold, synth_italic, glyphs, text, ranges } => out.push(Draw::Glyphs {
                face: *face,
                size: *size,
                glyphs: glyphs.iter().map(|(g, gx, gy)| (*g, x + gx, base - gy)).collect(),
                color: *color,
                alpha,
                synth_bold: *synth_bold,
                synth_italic: *synth_italic,
                text: text.clone(),
                link: None,
                ranges: ranges.clone(),
                text_bg: None,
                x_scale: 1.0,
            }),
            MItem::Rect { x: rx, y, w, h, color } => {
                out.push(Draw::Fill { rect: Rect::new(x + rx, base - y - h, *w, *h), color: *color, alpha, text_bg: false })
            }
            MItem::Line { x0, y0, x1, y1, width, color, dotted } => out.push(Draw::Line {
                x0: x + x0,
                y0: base - y0,
                x1: x + x1,
                y1: base - y1,
                width: *width,
                color: *color,
                stroke: if *dotted { Stroke::Dotted } else { Stroke::Solid },
                alpha,
                text_bg: None,
            }),
            MItem::ScreenOnly(inner) => {
                if screen {
                    equation(std::slice::from_ref(inner), x, base, alpha, screen, out);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests_tate_chu_yoko {
    use super::*;

    /// In an RTL `vert` run, a combining mark emitted before its base glyph with a nonzero
    /// `x_offset` must not push either its own base letter or the neighbouring slot off-centre:
    /// each slot is anchored on its cluster box (`cl_left`) and non-rightmost slots use their box
    /// width (`cl_right - cl_left`), preserving both letter-spacing and shaping-relative marks.
    #[test]
    fn tate_chu_yoko_rtl_leading_mark_offset_keeps_slots_centred() {
        crate::test_fonts();
        let face = wordcraft_fonts::word::resolve("Source Sans 3", false, false).face;
        let base_gid = face.glyph_for('A');
        let mark_gid = face.glyph_for('\u{301}');
        let second_gid = face.glyph_for('B');
        let size = 10.0;
        let k = size / face.upem.max(1.0) as f32;
        let base_adv = face.advance(base_gid) as f32 * k;
        let second_adv = face.advance(second_gid) as f32 * k;
        let spacing = 2.0;
        let mark_dx = 2.5;
        let left_b = 10.0;
        let box_w_b = second_adv + spacing;
        let left_a = left_b + box_w_b;
        let box_w_a = base_adv + spacing;
        let paint =
            RunPaint { face, size, color: Rgb(0, 0, 0), alpha: 1.0, synth_bold: false, synth_italic: false, text_bg: None, x_scale: 1.0, link: None };
        let text = "A\u{301}B".to_string();
        let a_end = "A\u{301}".len();
        // Mark precedes base in visual order inside the RTL cluster, with a nonzero `x_offset`.
        let run = GlyphRun {
            start: 0,
            end: 2,
            glyphs: vec![(mark_gid, left_a + mark_dx, 0.0), (base_gid, left_a, 0.0), (second_gid, left_b, 0.0)],
            ranges: vec![0..a_end, 0..a_end, a_end..text.len()],
            text,
        };
        let boxes = vec![(0, left_a, box_w_a), (0, left_a, box_w_a), (1, left_b, box_w_b)];
        let draws = tate_chu_yoko(&paint, run, Placement { start: left_b, end: left_a + box_w_a, base: 10.0, rtl: true }, &boxes);
        assert_eq!(draws.len(), 2);
        let cx = left_b + (box_w_b + box_w_a) / 2.0;
        let slot_glyphs = |idx: usize| -> Option<&[(u32, f32, f32)]> {
            match draws.get(idx)? {
                Draw::Rotated { items, .. } => match items.as_slice() {
                    [Draw::Glyphs { glyphs, .. }] => Some(glyphs.as_slice()),
                    _ => None,
                },
                _ => None,
            }
        };
        // Rightmost slot (cluster 0): base is centred by its face advance relative to `left_a`,
        // and the mark keeps its exact shaping offset `mark_dx` from the base.
        let g0 = slot_glyphs(0);
        assert!(g0.is_some_and(|g| g.len() == 2), "expected two glyphs in slot 0: {draws:?}");
        if let Some(g0) = g0 {
            let (mark_x, base_x) = (g0[0].1, g0[1].1);
            assert!((2.0 * (cx - base_x) - base_adv).abs() < 0.01, "base off-centre: base_x={base_x}, cx={cx}, base_adv={base_adv}");
            assert!(((mark_x - base_x) - mark_dx).abs() < 0.01, "mark offset changed: {} vs {mark_dx}", mark_x - base_x);
        }
        // Non-rightmost slot (cluster 1): centred by its own box width (`second_adv + spacing`),
        // unaffected by `mark_dx` on the adjacent cluster.
        let g1 = slot_glyphs(1);
        assert!(g1.is_some_and(|g| g.len() == 1), "expected one glyph in slot 1: {draws:?}");
        if let Some(g1) = g1 {
            assert!((2.0 * (cx - g1[0].1) - box_w_b).abs() < 0.01, "second slot off-centre: x={}, cx={cx}, box_w_b={box_w_b}", g1[0].1);
        }
    }
}
