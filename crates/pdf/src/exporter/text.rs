use std::borrow::Cow;

use super::draw::TextFrame;
use super::{
    ContentTag, Exporter, FaceRef, Fill, FillRule, KrillaGlyph, Node, Point, Rect, Rgb, Role, SpanTag, Stroke, Surface, Transform, baseline,
    cluster_ends, fill, glyph_id, glyph_outlines, left_to_right, norm, ok, paint_of, rect_path, rgb, split_clusters_with_actual, visual_order,
};

/// How a run of glyphs is painted: its colour, opacity and synthetic bold and italic.
#[derive(Clone, Copy)]
pub(super) struct GlyphPaint {
    pub color: Rgb,
    pub alpha: f32,
    pub bold: bool,
    pub italic: bool,
}

impl Exporter<'_> {
    /// Unicode text for each glyph: (text, per-glyph byte range). Glyphs and the run's text are
    /// aligned through the font's reverse character map (ligatures take several characters,
    /// extra glyphs share their cluster's text).
    fn map_text(&mut self, face: &FaceRef, glyphs: &[(u32, f32, f32)], text: &str) -> (String, Vec<std::ops::Range<usize>>) {
        let cmap = self.cmap(face);
        let rev = |g: u32| cmap.get(&g).copied();
        if text.is_empty() {
            let mut t = String::new();
            let ranges = glyphs
                .iter()
                .map(|(g, _, _)| {
                    let a = t.len();
                    t.push(rev(*g).unwrap_or(' '));
                    a..t.len()
                })
                .collect();
            return (t, ranges);
        }
        let chars: Vec<(usize, char)> = text.char_indices().collect();
        let n = chars.len();
        let byte = |i: usize| chars.get(i).map(|c| c.0).unwrap_or(text.len());
        let mut ranges = Vec::with_capacity(glyphs.len());
        let mut i = 0usize;
        for (k, (g, _, _)) in glyphs.iter().enumerate() {
            let left_g = glyphs.len() - k;
            let left_c = n.saturating_sub(i);
            if left_c == 0 {
                let r = ranges.last().cloned().unwrap_or(0..text.len());
                ranges.push(r);
                continue;
            }
            if k + 1 == glyphs.len() {
                ranges.push(byte(i)..text.len());
                i = n;
                continue;
            }
            let this = chars.get(i).map(|c| c.1);
            let take = if left_c <= left_g || rev(*g) == this {
                if left_g > left_c && rev(*g) != this && k > 0 {
                    // More glyphs than characters: this one shares the previous cluster.
                    let r = ranges.last().cloned().unwrap_or(byte(i)..byte(i + 1));
                    ranges.push(r);
                    continue;
                }
                1
            } else {
                // A ligature (or substituted glyph): consume until the next glyph's character.
                let next = glyphs.get(k + 1).and_then(|(ng, _, _)| rev(*ng));
                let max = left_c - (left_g - 1);
                let mut t = 1;
                while t < max && chars.get(i + t).map(|c| c.1) != next {
                    t += 1;
                }
                if t == max && next.is_some() && chars.get(i + t).map(|c| c.1) != next {
                    // The next glyph doesn't match anything: assume one character each.
                    t = 1;
                }
                t
            };
            ranges.push(byte(i)..byte(i + take));
            i += take;
        }
        (text.to_string(), ranges)
    }

    /// Draws a positioned run of glyphs to the PDF surface.
    ///
    /// Resolves character ranges across multi-glyph clusters so that ToUnicode mappings
    /// and cluster-level `/ActualText` spans preserve original text for extractors, orders RTL
    /// glyphs visually when needed, and renders either font glyphs or vector outlines.
    pub(super) fn glyphs(
        &mut self,
        s: &mut Surface,
        (face, size): (&FaceRef, f32),
        glyphs: &[(u32, f32, f32)],
        style: GlyphPaint,
        (text, known): (&str, &[std::ops::Range<usize>]),
        para_tag: Option<usize>,
    ) {
        let GlyphPaint { color, alpha, bold, italic } = style;
        if !size.is_finite() || size <= 0.0 || size > 5000.0 {
            return;
        }
        if glyphs.is_empty() {
            return;
        }
        if !glyphs.iter().all(|(_, x, y)| ok(*x) && ok(*y)) {
            return;
        }
        let font = self.font(face);
        if font.is_none() && !self.outlined.contains(&face.id()) {
            log::warn!("PDF: font {} {} could not be embedded", face.family, face.style);
            return;
        }
        // Layout's glyph → text mapping when it has one (right-to-left text, contextual forms and
        // ligatures can't be guessed back from the font's cmap), else a guess.
        let valid = known.len() == glyphs.len() && known.iter().all(|r| r.start < r.end && text.get(r.clone()).is_some());
        let (txt, ranges) = if valid {
            (Cow::Borrowed(text), Cow::Borrowed(known))
        } else {
            let (mapped_txt, mapped_ranges) = self.map_text(face, glyphs, text);
            (Cow::Owned(mapped_txt), Cow::Owned(mapped_ranges))
        };
        let mut is_thai_or_lao = false;
        let mut is_rtl = false;
        for c in txt.chars() {
            if c >= '\u{0590}' {
                if matches!(c, '\u{0E00}'..='\u{0E7F}' | '\u{0E80}'..='\u{0EFF}') {
                    is_thai_or_lao = true;
                }
                if wordcraft_fonts::is_rtl(c) {
                    is_rtl = true;
                }
            }
        }
        let upem = face.upem.max(1.0) as f32;
        // Spaces and punctuation alone between right-to-left words come in reading order too.
        let needs_reorder = (is_rtl || !txt.chars().any(char::is_alphanumeric)) && !left_to_right(glyphs);
        let has_thai_or_lao_clusters = is_thai_or_lao && ranges.windows(2).any(|w| w[0] == w[1]);
        // Shared ranges also come from precomposed letters shaped as base + combining marks
        // (#7473): those need the split too, or the mark glyphs get no ToUnicode entry.
        let has_shared_clusters = ranges.windows(2).any(|w| w[0] == w[1]);
        // A linked run of a tagged export has no paragraph tag of its own: it collects its
        // segments' ids in `link_ids` for the link group instead.
        let tagged_para = para_tag.filter(|_| self.opts.tagged);
        let linked = tagged_para.is_none() && self.opts.tagged && self.link_ids.is_some();
        let can_write_actual = tagged_para.is_some() || linked;
        let (order, ranges, txt, actual_spans) = if !needs_reorder && !has_thai_or_lao_clusters && !has_shared_clusters {
            ((0..glyphs.len()).collect(), ranges, txt, Vec::new())
        } else {
            let (new_txt, parts, actual_spans) = split_clusters_with_actual(&txt, glyphs, &ranges, &self.cmap(face), can_write_actual);
            let order = if needs_reorder {
                visual_order(&txt, glyphs, &ranges, &parts)
            } else if has_thai_or_lao_clusters && !is_rtl {
                // Marks come out of shaping in visual order; write them in text order so a
                // viewer without `/ActualText` reads the cluster as it is spelled. Right-to-left
                // runs keep their visual order for the extractor to reverse.
                let mut order: Vec<usize> = (0..glyphs.len()).collect();
                order.sort_by_key(|&g| parts.get(g).map_or(usize::MAX, |r| r.start));
                order
            } else {
                (0..glyphs.len()).collect()
            };
            (order, Cow::Owned(parts), Cow::Owned(new_txt.into_owned()), actual_spans)
        };
        let placed: Vec<(u32, f32, f32, std::ops::Range<usize>)> =
            order.iter().filter_map(|&i| Some((glyphs.get(i).copied()?, ranges.get(i).cloned()?))).map(|((g, x, y), r)| (g, x, y, r)).collect();
        let Some(&(_, _, y0, _)) = placed.first() else { return };
        let pushed = italic;
        if italic {
            // The run's baseline: the y most of its glyphs share (marks sit higher or lower).
            let base = baseline(glyphs).unwrap_or(y0);
            s.push_transform(&Transform::from_row(1.0, 0.0, -0.21, 1.0, 0.21 * base, 0.0));
        }
        s.set_fill(Some(fill(color, alpha)));
        s.set_stroke(if bold {
            Some(Stroke { paint: rgb::Color::new(color.0, color.1, color.2).into(), width: size * 0.03, opacity: norm(alpha), ..Default::default() })
        } else {
            None
        });
        let draw_segment = |s: &mut Surface, font: &super::Font, seg: &[(u32, f32, f32, std::ops::Range<usize>)]| {
            let Some(&(_, sx0, sy0, _)) = seg.first() else { return };
            let kg: Vec<KrillaGlyph> = seg
                .iter()
                .enumerate()
                .map(|(k, (g, x, y, r))| {
                    let adv = match seg.get(k + 1) {
                        Some((_, nx, _, _)) => (nx - x) / size,
                        None => face.advance(*g) as f32 / upem,
                    };
                    KrillaGlyph::new(glyph_id(*g), adv, 0.0, (sy0 - y) / size, 0.0, r.clone(), None)
                })
                .collect();
            s.draw_glyphs(Point::from_xy(sx0, sy0), &kg, font.clone(), &txt, size, false);
        };
        match font {
            Some(font) if can_write_actual => {
                for (seg_range, actual) in glyph_segments(&placed, &actual_spans) {
                    if let Some(seg) = placed.get(seg_range) {
                        let id = s.start_tagged(ContentTag::Span(SpanTag::empty().with_actual_text(actual)));
                        draw_segment(s, &font, seg);
                        s.end_tagged();
                        match tagged_para {
                            Some(idx) => {
                                if let Some(e) = self.tags.get_mut(idx) {
                                    e.children.push(Node::Leaf(id));
                                }
                            }
                            None => {
                                if let Some(ids) = self.link_ids.as_mut() {
                                    ids.push(id);
                                }
                            }
                        }
                    }
                }
            }
            Some(font) => draw_segment(s, &font, &placed),
            None => {
                let draw_outlines = |s: &mut Surface| {
                    if let Some(path) = glyph_outlines(face, size, glyphs) {
                        s.draw_path(&path);
                    }
                };
                match tagged_para {
                    Some(idx) => self.tagged(s, Role::Para(idx), None, |_, s| draw_outlines(s)),
                    None if linked => {
                        let id = s.start_tagged(ContentTag::Span(SpanTag::empty()));
                        draw_outlines(s);
                        s.end_tagged();
                        if let Some(ids) = self.link_ids.as_mut() {
                            ids.push(id);
                        }
                    }
                    None => draw_outlines(s),
                }
            }
        }
        s.set_fill(None);
        s.set_stroke(None);
        if pushed {
            s.pop();
        }
    }

    /// Whether a link's `Link` group is still the last content of its paragraph, so more linked text
    /// can join it without being read ahead of unlinked text drawn since. Untagged links always continue.
    fn link_run_continues(&self, tag: Option<(usize, usize)>) -> bool {
        match tag {
            None => true,
            Some((p, c)) => self.tags.get(p).is_some_and(|e| e.children.len() == c + 1),
        }
    }

    pub(super) fn link_rect(&mut self, face: &FaceRef, size: f32, glyphs: &[(u32, f32, f32)], link: &str, turn: Option<TextFrame<'_>>, scale: f32) {
        let Some(first) = glyphs.first() else { return };
        let metrics = face.unscaled_metrics();
        let advance = |gid| metrics.advance(gid) as f32 * size / face.upem.max(1.0) as f32;
        let (mut x0, mut x1) = (f32::INFINITY, f32::NEG_INFINITY);
        // Positions already include character scaling. A visual edge can be anywhere in the run.
        for &(gid, x, _) in glyphs {
            let edge = x + advance(gid) * scale;
            if !ok(x) || !ok(edge) {
                return;
            }
            x0 = x0.min(x);
            x1 = x1.max(edge);
        }
        let (y0, y1) = (first.2 - size * 0.85, first.2 + size * 0.25);
        if ![x0, x1, y0, y1].iter().all(|v| ok(*v)) || x0 >= x1 || y0 >= y1 {
            return;
        }
        let (x0, y0, x1, y1, quad) = if let Some(frame) = turn {
            let Some((rect, quad)) = frame.project_link(kurbo::Rect::new(f64::from(x0), f64::from(y0), f64::from(x1), f64::from(y1))) else { return };
            let [x0, y0, x1, y1] = [rect.x0, rect.y0, rect.x1, rect.y1].map(|v| v as f32);
            if ![x0, y0, x1, y1].into_iter().all(ok) || x0 >= x1 || y0 >= y1 {
                return;
            }
            (x0, y0, x1, y1, quad)
        } else {
            (x0, y0, x1, y1, None)
        };
        if self.link_target(link).is_none() {
            return;
        }
        let continues = self.links.last().is_some_and(|prev| prev.at == self.at && self.link_run_continues(prev.tag));
        if let Some(prev) = self.links.last_mut()
            && prev.target == link
            && continues
            && if turn.is_none() {
                prev.merge_horizontal && (prev.y0 - y0).abs() < 0.5 && x0 - prev.x1 < size
            } else {
                // Upright characters of one turned run are drawn one by one, each with its own
                // rectangle: a neighbour with the same cross-axis extent and no gap along the
                // line continues the link.
                prev.merge_turned
                    && quad.is_none()
                    && prev.quad.is_none()
                    && turned_neighbours((prev.x0, prev.y0, prev.x1, prev.y1), (x0, y0, x1, y1), size)
            }
        {
            prev.x0 = prev.x0.min(x0);
            prev.x1 = prev.x1.max(x1);
            if turn.is_some() {
                prev.y0 = prev.y0.min(y0);
                prev.y1 = prev.y1.max(y1);
            }
            self.last_link = Some(self.links.len() - 1);
            return;
        }
        if self.links.len() < 10_000 {
            self.links.push(super::LinkRect {
                x0,
                y0,
                x1,
                y1,
                quad,
                target: link.to_string(),
                merge_horizontal: turn.is_none(),
                merge_turned: turn.is_some(),
                tag: None,
                at: self.at,
            });
            self.last_link = Some(self.links.len() - 1);
        }
    }

    /// Draws a metafile text run as PDF text (outlines when the font cannot be embedded). `tf` maps
    /// its text space (`craft_metafile::Text::transform`) to the page.
    pub(crate) fn vector_text(&mut self, s: &mut Surface, t: &craft_metafile::Text, tf: kurbo::Affine) {
        let run = wordcraft_layout::metafile_text_run(t);
        let Some(lay) = run.layout(t) else { return };
        let fonts: Vec<_> = run.spans.iter().map(|span| self.font(&span.face)).collect();
        if run.spans.iter().zip(&fonts).all(|(span, font)| font.is_none() && !self.outlined.contains(&span.face.id())) {
            return;
        }
        let em = lay.em as f32;
        let c = tf.as_coeffs().map(|v| v as f32);
        if !c.iter().all(|v| v.is_finite()) || !em.is_finite() {
            return;
        }
        let (paint, opacity) = paint_of(t.color);
        s.push_transform(&Transform::from_row(c[0], c[1], c[2], c[3], c[4], c[5]));
        s.set_stroke(None);
        // An opaque background mode fills the character cells once for the whole record.
        if let Some(bg) = t.background {
            let [x0, y0, x1, y1] = lay.cell.map(|v| v as f32);
            if let Some(cell) = rect_path(&Rect { x: x0, y: y0, w: x1 - x0, h: y1 - y0 }) {
                let (paint, opacity) = paint_of(bg);
                s.set_fill(Some(Fill { paint: paint.into(), opacity, rule: FillRule::NonZero }));
                s.draw_path(&cell);
            }
        }
        s.set_fill(Some(Fill { paint: paint.into(), opacity, rule: FillRule::NonZero }));
        // Cluster ends and positions remain record-wide across font changes.
        let ends = cluster_ends(&run.glyphs().map(|(_, g)| g.cluster).collect::<Vec<_>>(), t.text.len());
        let mut offset = 0usize;
        for (span, font) in run.spans.iter().zip(fonts) {
            let end = offset.saturating_add(span.glyphs.len());
            let start = offset;
            offset = end;
            let Some(positions) = lay.glyphs.get(start..end) else { continue };
            let face = span.face;
            match font {
                Some(font) => {
                    let upem = face.upem.max(1.0) as f32;
                    let kg: Vec<KrillaGlyph> = span
                        .glyphs
                        .iter()
                        .enumerate()
                        .map(|(i, g)| {
                            let i = start + i;
                            let end = ends.get(i).copied().unwrap_or(t.text.len());
                            let from = g.cluster.min(end);
                            let x = lay.glyphs.get(i).map_or(0.0, |p| p.0);
                            let adv = match lay.glyphs.get(i + 1) {
                                Some(n) => ((n.0 - x) / lay.em) as f32,
                                None => g.x_advance as f32 / upem,
                            };
                            let dy = lay.glyphs.get(i).map_or(0.0, |p| ((lay.baseline - p.1) / lay.em) as f32);
                            KrillaGlyph::new(glyph_id(g.gid), adv, 0.0, dy, 0.0, from..end, None)
                        })
                        .collect();
                    let x0 = positions.first().map_or(0.0, |p| p.0) as f32;
                    s.draw_glyphs(Point::from_xy(x0, lay.baseline as f32), &kg, font, &t.text, em, false);
                }
                None if self.outlined.contains(&face.id()) => {
                    let pen: Vec<_> = span.glyphs.iter().zip(positions).map(|(g, (x, y))| (g.gid, *x as f32, *y as f32)).collect();
                    if let Some(path) = glyph_outlines(&face, em, &pen) {
                        s.draw_path(&path);
                    }
                }
                None => {}
            }
        }
        s.set_fill(None);
        s.pop();
    }
}

/// Whether two axis-aligned rectangles `(x0, y0, x1, y1)` of turned text sit one after the other
/// along the page's x or y axis: equal extent on the other axis, and a gap under one `size`.
fn turned_neighbours(a: (f32, f32, f32, f32), b: (f32, f32, f32, f32), size: f32) -> bool {
    let same = |p: f32, q: f32| (p - q).abs() < 0.5;
    let stacked = same(a.0, b.0) && same(a.2, b.2) && (b.1 - a.3).max(a.1 - b.3) < size;
    let beside = same(a.1, b.1) && same(a.3, b.3) && (b.0 - a.2).max(a.0 - b.2) < size;
    stacked || beside
}

/// Partitions `placed` into contiguous glyph slices paired with an optional `/ActualText` override
/// for any span in `actual_spans`. Each `actual_spans` entry applies only if all of its glyphs
/// appear contiguously so a split span never duplicates its `/ActualText`.
fn glyph_segments<'a>(
    placed: &[(u32, f32, f32, std::ops::Range<usize>)],
    actual_spans: &[(std::ops::Range<usize>, &'a str)],
) -> Vec<(std::ops::Range<usize>, Option<&'a str>)> {
    if actual_spans.is_empty() {
        return vec![(0..placed.len(), None)];
    }
    debug_assert!(actual_spans.windows(2).all(|w| w[0].0.end <= w[1].0.start), "actual spans are built in document order");
    let mut emitted = vec![false; actual_spans.len()];
    let mut segs = Vec::new();
    let mut start = 0usize;
    let mut cur: Option<usize> = None;
    for (pos, (_, _, _, r)) in placed.iter().enumerate() {
        // Spans are in document order and disjoint, but `placed` is in visual order (right-to-left
        // runs go backwards through the text), so find the first span ending past the glyph's
        // start by binary search rather than a forward pointer.
        let span_ix = actual_spans.partition_point(|s| s.0.end <= r.start);
        let next =
            (span_ix < actual_spans.len() && !emitted[span_ix] && actual_spans[span_ix].0.start <= r.start && r.end <= actual_spans[span_ix].0.end)
                .then_some(span_ix);
        if pos == 0 {
            cur = next;
            continue;
        }
        if next != cur {
            if let Some(prev) = cur
                && let Some(flag) = emitted.get_mut(prev)
            {
                *flag = true;
            }
            segs.push((start..pos, cur.and_then(|i| actual_spans.get(i).map(|s| s.1))));
            start = pos;
            cur = next;
        }
    }
    segs.push((start..placed.len(), cur.and_then(|i| actual_spans.get(i).map(|s| s.1))));
    segs
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;

    /// Draws á as Inter's base + combining acute glyphs sharing one range, as a tagged export draws
    /// a linked run (`linked`: the caller collects the segment ids) or a plain one. Returns the
    /// text of every decoded stream and the ids collected for the link.
    fn draw_precomposed_cluster(linked: bool) -> (String, Vec<crate::Identifier>) {
        use crate::{Document, LayoutCache, PdfOptions, Writer, layout};
        use wordcraft_layout::LayoutOptions;

        let db = wordcraft_fonts::FontDb::global();
        let face = FaceRef::of(&db.face("Inter", "Regular"));
        let a = face.glyph_for('a');
        let acute = face.glyph_for('\u{0301}');
        assert!(a != 0 && acute != 0, "Inter must carry a and combining acute");
        let doc = Document::new();
        let lay = layout(&doc, &mut LayoutCache::new(), &LayoutOptions::default());
        let opts = PdfOptions::default();
        let outlined = std::collections::HashSet::new();
        let mut ex = Exporter {
            doc: &doc,
            lay: &lay,
            opts: &opts,
            out_index: HashMap::new(),
            fonts: HashMap::new(),
            font_error: None,
            outlined: &outlined,
            cmaps: HashMap::new(),
            images: HashMap::new(),
            vectors: HashMap::new(),
            tags: Vec::new(),
            tag_index: HashMap::new(),
            objects: crate::exporter::ObjectLookup::new(&doc),
            at: (0, 0),
            links: Vec::new(),
            last_link: None,
            link_ids: None,
            picture_link_at: HashMap::new(),
            figure_links: Vec::new(),
            bookmarks: std::cell::OnceCell::new(),
        };
        let settings = crate::krilla::SerializeSettings { compress_content_streams: false, enable_tagging: linked, ..Default::default() };
        let mut writer = Writer::new_with_language(settings, crate::metadata::metadata(&doc, &opts), None);
        let pdf = writer.document_mut();
        let mut page = pdf.start_page_with(crate::PageSettings::new(crate::Size::from_wh(200.0, 200.0).unwrap()));
        let mut surface = page.surface();
        ex.link_ids = linked.then(Vec::new);
        ex.glyphs(
            &mut surface,
            (&face, 18.0),
            &[(a, 72.0, 89.0), (acute, 82.0, 89.0)],
            GlyphPaint { color: Rgb(0, 0, 0), alpha: 1.0, bold: false, italic: false },
            ("á", &[0..2, 0..2]),
            None,
        );
        surface.finish();
        page.finish();
        let ids = ex.link_ids.take().unwrap_or_default();
        let bytes = writer.finish().expect("serialize");
        let pdf = hayro_syntax::Pdf::new(bytes).expect("parse");
        let mut streams = String::new();
        for o in pdf.objects() {
            if let hayro_syntax::object::Object::Stream(st) = o
                && let Ok(data) = st.decoded()
            {
                streams.push_str(&String::from_utf8_lossy(&data));
            }
        }
        (streams, ids)
    }

    /// #7473: the exporter gate reaches the decomposed split for a precomposed cluster:
    /// both glyphs of á (base + combining acute sharing one range) carry ToUnicode entries.
    #[test]
    fn precomposed_cluster_glyphs_each_carry_a_codepoint() {
        let (cmap_text, ids) = draw_precomposed_cluster(false);
        // The subset's ToUnicode maps both glyphs: base 'a' and combining acute U+0301.
        assert!(cmap_text.contains("<0061>"), "base glyph mapped: {cmap_text}");
        assert!(cmap_text.contains("<0301>"), "combining mark glyph mapped: {cmap_text}");
        assert!(ids.is_empty(), "a plain run collects no link ids");
    }

    /// A linked run of a tagged export keeps the original spelling: its segment is wrapped in
    /// `/ActualText` (so the decomposed ToUnicode text doesn't leak into copy and search) and its
    /// marked-content id is handed to the link.
    #[test]
    fn linked_precomposed_cluster_keeps_its_actual_text_and_returns_its_id() {
        let (streams, ids) = draw_precomposed_cluster(true);
        assert!(streams.contains("<0061>") && streams.contains("<0301>"), "both glyphs mapped: {streams}");
        assert!(streams.contains("/ActualText"), "the linked cluster carries /ActualText: {streams}");
        assert_eq!(ids.len(), 1, "one segment, one id for the link group");
    }
}
