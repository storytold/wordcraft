use wordcraft_doc::numbering::NumberingIndex;
use wordcraft_doc::section::NumFormat;

use super::{
    Annotation, ClKind, Draw, Exporter, Fit, HashMap, LineEnd, LinkAnnotation, LinkRect, LinkTag, Outline, OutlineNode, Placed, Point, StoryRef,
    Target, XyzDestination, krilla, write,
};

/// A leading page or column break can be placed separately from the heading.
pub(super) fn first_heading_line(para: &wordcraft_layout::para::ParaLayout) -> usize {
    para.lines
        .iter()
        .take_while(|line| {
            matches!(line.end, LineEnd::PageBreak | LineEnd::ColumnBreak)
                && para
                    .clusters
                    .get(line.c0..line.c1)
                    .is_some_and(|cs| cs.iter().all(|c| matches!(c.kind, ClKind::PageBreak | ClKind::ColumnBreak | ClKind::Marker)))
        })
        .count()
}

impl Exporter<'_> {
    /// Where a bookmark is: (output page, x, y) — the page and line its start lands on, which
    /// in a paragraph split across pages need not be the paragraph's first page.
    pub(crate) fn bookmark(&self, name: &str) -> Option<(usize, f32, f32)> {
        let (exact, folded) = self.bookmarks.get_or_init(|| {
            let mut exact = HashMap::<_, super::BookmarkCandidates>::new();
            let mut folded = HashMap::<_, super::BookmarkCandidates>::new();
            for (n, pos) in self.doc.bookmarks() {
                folded.entry(n.to_ascii_lowercase()).or_default().positions.push(pos.clone());
                exact.entry(n).or_default().positions.push(pos);
            }
            (exact, folded)
        });
        // Only fall back to a folded name if there was no exact match, not if an exact
        // match exists but has no destination.
        let candidates = exact.get(name).or_else(|| folded.get(&name.to_ascii_lowercase()))?;
        *candidates.destination.get_or_init(|| self.first_bookmark(&candidates.positions))
    }

    /// Prefer the first bookmark whose own line is exported. Keep the first continuation
    /// only in case none of the bookmarks has its own line in the output.
    fn first_bookmark(&self, positions: &[wordcraft_doc::Pos]) -> Option<(usize, f32, f32)> {
        let mut fallback = None;
        for pos in positions {
            let Some(pieces) = self.lay.index.get(&(pos.story, pos.path.clone())) else { continue };
            let caret = self.lay.caret(pos);
            let mut original = None;
            for &(pi, ii) in pieces {
                let Some(Placed::Lines { para, l0, l1, x, y, turn, .. }) = self.lay.pages.get(pi).and_then(|p| p.items.get(ii)) else { continue };
                let line_top = |line: usize| {
                    if !(*l0..*l1).contains(&line) {
                        return None;
                    }
                    let dy = para.lines.get(line)?.top - para.lines.get(*l0)?.top;
                    Some(wordcraft_layout::turn_point(*turn, *x, *y, 0.0, dy).1)
                };
                let Some((out, fit)) = self.out_index.get(&pi) else {
                    // A table header can repeat in another column or on another page. The
                    // caret belongs to the first copy; keep its offset from that line.
                    if let Some(c) = &caret
                        && c.page == pi
                        && original.is_none()
                    {
                        let line = para.line_of(pos.off);
                        original = line_top(line).map(|top| (line, c.top - top));
                    }
                    continue;
                };
                let place = |top| {
                    let (x, y) = fit.point(*x, top);
                    (*out, x, y)
                };
                // Without a caret no line of this paragraph is known to hold the bookmark, so
                // the piece is only a continuation: a later duplicate may have its own line.
                let Some(c) = &caret else {
                    fallback.get_or_insert_with(|| place(*y));
                    continue;
                };
                // A paragraph can span columns on one page. Use the left edge of the piece with the caret.
                if c.page == pi && (*l0..*l1).contains(&para.line_of(pos.off)) {
                    return Some(place(c.top));
                }
                if let Some((line, offset)) = original
                    && let Some(top) = line_top(line)
                    && para.line_of(pos.off) == line
                {
                    return Some(place(top + offset));
                }
                fallback.get_or_insert_with(|| place(*y));
            }
        }
        fallback
    }

    pub(super) fn link_target(&self, target: &str) -> Option<Target> {
        if let Some(name) = target.strip_prefix('#') {
            self.bookmark(name).map(|(page, x, y)| Target::Destination(XyzDestination::new(page, Point::from_xy(x, y)).into()))
        } else {
            // Unsafe targets (javascript:, file:, shares, other schemes) get no link; the text stays.
            write::uri_target(target)
        }
    }

    /// Collect picture links from the same drawing and clips the PDF surface uses.
    pub(super) fn picture_links(&mut self, draws: &[Draw], page_bounds: kurbo::Rect) {
        self.picture_link_at.clear();
        if self.opts.links {
            self.picture_links_in(draws, kurbo::Affine::IDENTITY, page_bounds);
        }
    }

    fn picture_links_in(&mut self, draws: &[Draw], transform: kurbo::Affine, clip: kurbo::Rect) {
        let affine = |row: [f32; 6]| kurbo::Affine::new(row.map(f64::from));
        let bounds = |r: &wordcraft_geom::Rect| {
            let [x0, y0, x1, y1] = [r.x, r.y, r.right(), r.bottom()].map(f64::from);
            transform.transform_rect_bbox(kurbo::Rect::new(x0, y0, x1, y1))
        };
        for draw in draws {
            match draw {
                Draw::Image { rect, link: Some(target), .. } => {
                    let r = bounds(rect).intersect(clip);
                    let [x0, y0, x1, y1] = [r.x0, r.y0, r.x1, r.y1].map(|v| v as f32);
                    if self.links.len() < 10_000
                        && [x0, y0, x1, y1].into_iter().all(super::ok)
                        && x0 < x1
                        && y0 < y1
                        && self.link_target(target).is_some()
                    {
                        self.picture_link_at.insert(std::ptr::from_ref(draw).addr(), self.links.len());
                        self.links.push(LinkRect {
                            x0,
                            y0,
                            x1,
                            y1,
                            quad: None,
                            target: target.clone(),
                            merge_horizontal: false,
                            merge_turned: false,
                            tag: None,
                            at: self.at,
                        });
                    }
                }
                Draw::Clip { rect, items } => {
                    let clipped = clip.intersect(bounds(rect));
                    self.picture_links_in(items, transform, clipped);
                }
                Draw::Rotated { cx, cy, spin, items } => {
                    self.picture_links_in(items, transform * affine(spin.matrix(*cx, *cy)), clip);
                }
                Draw::Turned { x, y, turn, items } => {
                    self.picture_links_in(items, transform * affine(Draw::turn_matrix(*turn, *x, *y)), clip);
                }
                _ => {}
            }
        }
    }

    pub(crate) fn annotations(&self, fit: Fit) -> Vec<(Annotation, LinkTag)> {
        let mut v = Vec::new();
        for link in &self.links {
            let ((x0, y0), (x1, y1)) = (fit.point(link.x0, link.y0), fit.point(link.x1, link.y1));
            let Some(rect) = krilla::geom::Rect::from_ltrb(x0, y0, x1, y1) else { continue };
            let Some(t) = self.link_target(&link.target) else { continue };
            let tag = match link.tag {
                Some((para, child)) => LinkTag::Group { para, child, at: link.at },
                None => LinkTag::Standalone(link.at),
            };
            let annotation = if let Some(quad) = link.quad {
                let quad = krilla::geom::Quadrilateral(quad.0.map(|point| {
                    let (x, y) = fit.point(point.x, point.y);
                    krilla::geom::Point::from_xy(x, y)
                }));
                LinkAnnotation::new_with_quad_points(vec![quad], t)
            } else {
                LinkAnnotation::new(rect, t)
            };
            v.push((Annotation::new_link(annotation, Some(link.target.clone())), tag));
        }
        v
    }

    /// The outline from body headings (outline levels 1–9) on the exported pages.
    pub(crate) fn outline(&self, pages: &[usize]) -> Option<Outline> {
        let mut flat: Vec<(u8, String, usize, f32, f32)> = Vec::new();
        let numbering = NumberingIndex::new(&self.doc.numbering);
        for pi in pages {
            let Some((out, fit)) = self.out_index.get(pi) else { continue };
            let Some(page) = self.lay.pages.get(*pi) else { continue };
            for it in &page.items {
                let Placed::Lines { story: StoryRef::Body, path, para, l0, l1, x, y, .. } = it else { continue };
                let Some(p) = self.doc.para(StoryRef::Body, path) else { continue };
                let Some(level) = self.doc.styles.resolve_para(&p.props).outline_level else { continue };
                let first = first_heading_line(para);
                if !(*l0..*l1).contains(&first) {
                    continue;
                }
                let Some(line) = para.lines.get(first) else { continue };
                let Some(piece) = para.lines.get(*l0) else { continue };
                let text = self.title_text(p, para);
                if text.trim().is_empty() {
                    continue;
                }
                // Layout already counted the label in document order, including headings on omitted pages.
                let number = para.label.as_ref().filter(|_| {
                    p.props
                        .numbering
                        .or(para.rp.numbering)
                        .and_then(|n| numbering.level(n.num, n.level.min(8)))
                        .is_some_and(|level| !matches!(level.format, NumFormat::Bullet | NumFormat::None))
                });
                let title: String = number
                    .map_or("", |label| label.text.as_str())
                    .split_whitespace()
                    .chain(text.split_whitespace())
                    .collect::<Vec<_>>()
                    .join(" ")
                    .chars()
                    .take(200)
                    .collect();
                let (x, y) = fit.point(*x, *y + line.top - piece.top);
                flat.push((level.min(8), title, *out, x, y));
            }
        }
        if flat.is_empty() {
            return None;
        }
        fn build(flat: &[(u8, String, usize, f32, f32)], i: &mut usize, level: u8) -> Vec<OutlineNode> {
            let mut out = Vec::new();
            while let Some((l, title, page, x, y)) = flat.get(*i) {
                if *l < level {
                    break;
                }
                *i += 1;
                let mut node = OutlineNode::new(title.clone(), XyzDestination::new(*page, Point::from_xy(*x, *y)));
                // Children: following entries with a deeper level.
                if flat.get(*i).is_some_and(|n| n.0 > *l) {
                    for c in build(flat, i, l + 1) {
                        node.push_child(c);
                    }
                }
                out.push(node);
            }
            out
        }
        let mut o = Outline::new();
        let mut i = 0;
        while i < flat.len() {
            let before = i;
            for n in build(&flat, &mut i, 0) {
                o.push_child(n);
            }
            if i == before {
                i += 1;
            }
        }
        Some(o)
    }
}
