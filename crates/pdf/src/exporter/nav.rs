use wordcraft_doc::numbering::NumberingIndex;
use wordcraft_doc::section::NumFormat;

use super::{
    Annotation, ClKind, DocPath, Draw, Exporter, Fit, HashMap, LineEnd, LinkAnnotation, LinkRect, LinkTag, Outline, OutlineNode, Placed, Point,
    StoryRef, Target, XyzDestination, krilla, write,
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
            let (mut exact, mut folded) = (HashMap::new(), HashMap::new());
            for (n, pos) in self.doc.bookmarks() {
                folded.entry(n.to_ascii_lowercase()).or_insert_with(|| pos.clone());
                exact.entry(n).or_insert(pos);
            }
            (exact, folded)
        });
        let pos = exact.get(name).or_else(|| folded.get(&name.to_ascii_lowercase()))?.clone();
        if let Some(c) = self.lay.caret(&pos)
            && let Some((out, fit)) = self.out_index.get(&c.page)
        {
            // The left edge of the paragraph's piece on that page, at the top of the line.
            let x = self
                .lay
                .index
                .get(&(pos.story, pos.path.clone()))
                .into_iter()
                .flatten()
                .filter(|(pi, _)| *pi == c.page)
                .find_map(|(pi, ii)| match self.lay.pages.get(*pi).and_then(|p| p.items.get(*ii)) {
                    Some(Placed::Lines { x, .. }) => Some(*x),
                    _ => None,
                })
                .unwrap_or(c.x);
            let (x, y) = fit.point(x, c.top);
            return Some((*out, x, y));
        }
        self.locate(pos.story, &pos.path)
    }

    /// The first output page showing a paragraph, with the top of its first line.
    fn locate(&self, story: StoryRef, path: &DocPath) -> Option<(usize, f32, f32)> {
        let places = self.lay.index.get(&(story, path.clone()))?;
        for (pi, ii) in places {
            let Some((out, fit)) = self.out_index.get(pi) else { continue };
            let Some(page) = self.lay.pages.get(*pi) else { continue };
            let (x, y) = match page.items.get(*ii) {
                Some(Placed::Lines { x, y, .. }) => fit.point(*x, *y),
                _ => (0.0, 0.0),
            };
            return Some((*out, x, y));
        }
        None
    }

    pub(super) fn link_target(&self, target: &str) -> Option<Target> {
        if let Some(name) = target.strip_prefix('#') {
            self.bookmark(name).map(|(page, x, y)| Target::Destination(XyzDestination::new(page, Point::from_xy(x, y)).into()))
        } else {
            // Unsafe targets (javascript:, file:, shares, other schemes) get no link; the text stays.
            write::uri_target(target)
        }
    }

    /// Collect inline object links from the same drawing and clips the PDF surface uses.
    pub(super) fn object_links(&mut self, draws: &[Draw], page_bounds: kurbo::Rect, source: Option<(StoryRef, DocPath)>) {
        self.picture_link_at.clear();
        if self.opts.links {
            self.object_links_in(draws, kurbo::Affine::IDENTITY, page_bounds, &source);
        }
    }

    fn object_links_in(&mut self, draws: &[Draw], transform: kurbo::Affine, clip: kurbo::Rect, source: &Option<(StoryRef, DocPath)>) {
        let affine = |row: [f32; 6]| kurbo::Affine::new(row.map(f64::from));
        let bounds = |r: &wordcraft_geom::Rect| {
            let [x0, y0, x1, y1] = [r.x, r.y, r.right(), r.bottom()].map(f64::from);
            transform.transform_rect_bbox(kurbo::Rect::new(x0, y0, x1, y1))
        };
        for (i, draw) in draws.iter().enumerate() {
            match draw {
                Draw::Link { rect, target } => {
                    let r = bounds(rect).intersect(clip);
                    let [x0, y0, x1, y1] = [r.x0, r.y0, r.x1, r.y1].map(|v| v as f32);
                    if self.links.len() < 10_000
                        && [x0, y0, x1, y1].into_iter().all(super::ok)
                        && x0 < x1
                        && y0 < y1
                        && self.link_target(target).is_some()
                    {
                        // A picture's own link follows its `Image`: its Figure goes inside the Link.
                        if let Some(prev) = i.checked_sub(1).and_then(|p| draws.get(p))
                            && matches!(prev, Draw::Image { rect: r, .. } if r == rect)
                        {
                            self.picture_link_at.insert(std::ptr::from_ref(prev).addr(), self.links.len());
                        }
                        self.links.push(LinkRect {
                            x0,
                            y0,
                            x1,
                            y1,
                            quad: None,
                            target: target.clone(),
                            object: true,
                            merge_horizontal: false,
                            merge_turned: false,
                            tag: None,
                            at: self.at,
                            source: source.clone(),
                        });
                    }
                }
                Draw::Figure { draws, .. } => {
                    self.object_links_in(draws, transform, clip, source);
                }
                Draw::Clip { rect, items } if super::rect_path(rect).is_some() => {
                    let clipped = clip.intersect(bounds(rect));
                    self.object_links_in(items, transform, clipped, source);
                }
                Draw::Rotated { cx, cy, spin, items } if super::ok(*cx) && super::ok(*cy) => {
                    self.object_links_in(items, transform * affine(spin.matrix(*cx, *cy)), clip, source);
                }
                Draw::Turned { x, y, turn, items } if super::ok(*x) && super::ok(*y) => {
                    self.object_links_in(items, transform * affine(Draw::turn_matrix(*turn, *x, *y)), clip, source);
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
                None => LinkTag::Standalone { at: link.at, source: link.source.clone() },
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::PdfOptions;
    use std::collections::{HashMap, HashSet};
    use wordcraft_doc::{Document, props::TextDirection};
    use wordcraft_geom::{Rect, Spin};
    use wordcraft_layout::{LayoutCache, LayoutOptions, layout};

    #[test]
    fn object_links_ignore_invalid_clip_rotated_and_turned_transforms() {
        let doc = Document::new();
        let lay = layout(&doc, &mut LayoutCache::default(), &LayoutOptions::default());
        let opts = PdfOptions::default();
        let outlined = HashSet::new();
        let mut exp = Exporter {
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
            picture_link_at: HashMap::new(),
            figure_links: Vec::new(),
            bookmarks: std::cell::OnceCell::new(),
        };
        let link = |url: &str| Draw::Link { rect: Rect::new(10.0, 10.0, 40.0, 20.0), target: url.into() };
        let draws = vec![
            Draw::Clip { rect: Rect::new(0.0, 0.0, 0.0, 20.0), items: vec![link("https://example.com/bad-clip-zero")] },
            Draw::Clip { rect: Rect { x: f32::NAN, y: 0.0, w: 50.0, h: 20.0 }, items: vec![link("https://example.com/bad-clip-nan")] },
            Draw::Rotated { cx: f32::NAN, cy: 20.0, spin: Spin::new(45.0, false, false), items: vec![link("https://example.com/bad-rot-nan")] },
            Draw::Rotated { cx: 2e6, cy: 20.0, spin: Spin::new(45.0, false, false), items: vec![link("https://example.com/bad-rot-huge")] },
            Draw::Turned { x: f32::INFINITY, y: 20.0, turn: TextDirection::Down, items: vec![link("https://example.com/bad-turn-inf")] },
            Draw::Turned { x: 20.0, y: 2e6, turn: TextDirection::Down, items: vec![link("https://example.com/bad-turn-huge")] },
            Draw::Clip { rect: Rect::new(0.0, 0.0, 100.0, 100.0), items: vec![link("https://example.com/good-clip")] },
            Draw::Rotated { cx: 30.0, cy: 20.0, spin: Spin::new(0.0, false, false), items: vec![link("https://example.com/good-rot")] },
            Draw::Turned { x: 20.0, y: 20.0, turn: TextDirection::Down, items: vec![link("https://example.com/good-turn")] },
        ];
        exp.object_links(&draws, kurbo::Rect::new(0.0, 0.0, 400.0, 400.0), None);
        let targets: Vec<&str> = exp.links.iter().map(|l| l.target.as_str()).collect();
        assert_eq!(targets, ["https://example.com/good-clip", "https://example.com/good-rot", "https://example.com/good-turn"]);
    }
}
