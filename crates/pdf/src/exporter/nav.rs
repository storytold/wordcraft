use wordcraft_doc::numbering::NumberingIndex;
use wordcraft_doc::section::NumFormat;

use super::{
    Annotation, ClKind, DocPath, Draw, Exporter, Fit, HashMap, LineEnd, LinkAnnotation, LinkRect, LinkTag, Outline, OutlineNode, Placed, Point,
    StoryRef, Target, XyzDestination, krilla, write,
};

/// The start of a link target naming a footnote or endnote story by its id (#7288): no bookmark or
/// address can start with it.
pub(crate) const NOTE_TARGET: &str = "\u{1}note:";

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
        if let Some(id) = target.strip_prefix(NOTE_TARGET) {
            let id: u32 = id.parse().ok()?;
            // The note's first paragraph placed, which is in a cell when the note starts with a table.
            let story = StoryRef::Part(id);
            return self
                .doc
                .para_paths(story)
                .iter()
                .find_map(|path| self.locate(story, path))
                .map(|(page, x, y)| Target::Destination(XyzDestination::new(page, Point::from_xy(x, y)).into()));
        }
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
            // A note's link says where it goes, not the target's internal name.
            let alt = match link.target.strip_prefix(NOTE_TARGET).and_then(|id| id.parse::<u32>().ok()) {
                Some(id) if self.doc.parts.get(&id).is_some_and(|p| p.kind == wordcraft_doc::PartKind::Endnote) => "Go to endnote".to_string(),
                Some(_) => "Go to footnote".to_string(),
                None => link.target.clone(),
            };
            v.push((Annotation::new_link(annotation, Some(alt)), tag));
        }
        v
    }

    /// Links from the footnote and endnote reference marks on layout page `pi` to their notes, as
    /// Word's PDF export makes them (#7288): over each mark, to the top of its note's first line.
    pub(crate) fn note_links(&mut self, pi: usize) {
        let Some(page) = self.lay.pages.get(pi) else { return };
        // A mark cut off by its cell (a row of exact height) isn't drawn, so isn't linked.
        let clips = wordcraft_layout::display::LineClips::new(&page.items);
        let mut found = Vec::new();
        for (i, it) in page.items.iter().enumerate() {
            let Placed::Lines { story, para, l0, l1, .. } = it else { continue };
            // Read where its line is, as the page's items are ([`Exporter::page`]).
            let read = (self.at.0, page.reading.get(i).copied().unwrap_or(i).saturating_add(1).min(usize::MAX - 1));
            let (Some(first), Some(last)) = (para.lines.get(*l0), l1.checked_sub(1).and_then(|l| para.lines.get(l))) else { continue };
            for &(ci, id) in &para.notes {
                // Marks on this piece's lines, in another story than the note's own.
                if !(first.c0..last.c1).contains(&ci) || *story == StoryRef::Part(id) {
                    continue;
                }
                let Some(c) = para.clusters.get(ci) else { continue };
                // In this piece (a repeated table header row shows the mark again on later pages):
                // over the mark itself, wherever right-to-left text around it puts it.
                for r in wordcraft_layout::DocLayout::text_boxes_in(it, c.start, c.end) {
                    let r = match clips.of(it) {
                        Some(clip) => {
                            let (x0, y0) = (r.x.max(clip.x), r.y.max(clip.y));
                            let (x1, y1) = (r.right().min(clip.right()), r.bottom().min(clip.bottom()));
                            if x1 <= x0 || y1 <= y0 {
                                continue;
                            }
                            (x0, y0, x1, y1)
                        }
                        None => (r.x, r.y, r.right(), r.bottom()),
                    };
                    // In a turned text box, turned with its lines about the box's centre: the
                    // box around the turned mark (a link is upright).
                    let r = match clips.spin_of(it) {
                        Some((frame, spin)) => {
                            let (cx, cy) = (frame.x + frame.w / 2.0, frame.y + frame.h / 2.0);
                            let corners = [(r.0, r.1), (r.2, r.1), (r.0, r.3), (r.2, r.3)].map(|(x, y)| spin.apply(cx, cy, x, y));
                            corners
                                .iter()
                                .fold((f32::MAX, f32::MAX, f32::MIN, f32::MIN), |b, &(x, y)| (b.0.min(x), b.1.min(y), b.2.max(x), b.3.max(y)))
                        }
                        None => r,
                    };
                    found.push((r.0, r.1, r.2, r.3, id, read));
                }
            }
        }
        for (x0, y0, x1, y1, id, at) in found {
            if x1 > x0 && y1 > y0 && self.links.len() < 10_000 {
                self.links.push(LinkRect {
                    x0,
                    y0,
                    x1,
                    y1,
                    quad: None,
                    target: format!("{NOTE_TARGET}{id}"),
                    merge_horizontal: false,
                    merge_turned: false,
                    tag: None,
                    at,
                });
            }
        }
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
