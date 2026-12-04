use super::{
    Annotation, ClKind, DocPath, Exporter, Fit, HashMap, LineEnd, LinkAnnotation, Outline, OutlineNode, Placed, Point, StoryRef, Target,
    XyzDestination, krilla, write,
};
use wordcraft_doc::PartKind;

impl Exporter<'_> {
    /// Where a bookmark is: (output page, x, y) — the page and line its start lands on, which
    /// in a paragraph split across pages need not be the paragraph's first page. Bookmarks in
    /// footnotes, endnotes and text boxes count too (#7287, #7286); with two of one name, in any
    /// case, the body's wins. Headers, footers and comments are left out: they have no single place.
    /// Each name is resolved once, however many links point at it.
    pub(crate) fn bookmark(&self, name: &str) -> Option<(usize, f32, f32)> {
        if let Some(found) = self.bookmark_dests.borrow().get(name) {
            return *found;
        }
        let found = self.find_bookmark(name);
        self.bookmark_dests.borrow_mut().insert(name.to_owned(), found);
        found
    }

    fn find_bookmark(&self, name: &str) -> Option<(usize, f32, f32)> {
        let stories = self.bookmarks.get_or_init(|| {
            let index = |list: Vec<(String, wordcraft_doc::Pos)>| {
                let (mut exact, mut folded) = (HashMap::new(), HashMap::new());
                for (n, pos) in list {
                    folded.entry(n.to_ascii_lowercase()).or_insert_with(|| pos.clone());
                    exact.entry(n).or_insert(pos);
                }
                (exact, folded)
            };
            let parts = self
                .doc
                .parts
                .iter()
                .filter(|(_, part)| matches!(part.kind, PartKind::Footnote | PartKind::Endnote | PartKind::TextBox))
                .flat_map(|(id, _)| self.doc.story_bookmarks(StoryRef::Part(*id)))
                .collect();
            [index(self.doc.bookmarks()), index(parts)]
        });
        // The body first, by exact then any-case name, then the notes and text boxes.
        let lower = name.to_ascii_lowercase();
        let pos = stories.iter().find_map(|(exact, folded)| exact.get(name).or_else(|| folded.get(&lower)))?.clone();
        // Search for the caret from each page the layout index has a piece of the paragraph on,
        // not from page 1: a paragraph split between linked text boxes can be on pages that
        // aren't next to each other. Without an index entry (a text box in a header), from page 1.
        let places = self.lay.index.get(&(pos.story, pos.path.clone()));
        // The body's lookup goes through the index whatever the hint: one search is enough.
        let mut hints: Vec<usize> = places.into_iter().flatten().map(|(pi, _)| *pi).collect();
        hints.dedup();
        if hints.is_empty() || pos.story == StoryRef::Body {
            hints = vec![0];
        }
        // A part shown in full on several pages (a text box in a repeated header row) jumps to
        // the first copy on an exported page.
        if let Some(c) = hints.iter().filter_map(|pi| self.lay.caret_on(&pos, *pi)).find(|c| self.out_index.contains_key(&c.page))
            && let Some((out, fit)) = self.out_index.get(&c.page)
        {
            // The left edge of the paragraph's piece on that page, at the top of the line.
            let x = places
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
        // A note's or text box's bookmark whose own line isn't exported (cut off by a
        // fixed-height box, or on a page left out) gets no link, not one to its paragraph's start.
        if pos.story != StoryRef::Body {
            return None;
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

    pub(crate) fn annotations(&self, fit: Fit) -> Vec<Annotation> {
        let mut v = Vec::new();
        for (x0, y0, x1, y1, target) in &self.links {
            let ((x0, y0), (x1, y1)) = (fit.point(*x0, *y0), fit.point(*x1, *y1));
            let Some(rect) = krilla::geom::Rect::from_ltrb(x0, y0, x1, y1) else { continue };
            let t = if let Some(name) = target.strip_prefix('#') {
                match self.bookmark(name) {
                    Some((page, x, y)) => Target::Destination(XyzDestination::new(page, Point::from_xy(x, y)).into()),
                    None => continue,
                }
            } else {
                // Unsafe targets (javascript:, file:, shares, other schemes) get no link; the text stays.
                match write::uri_target(target) {
                    Some(t) => t,
                    None => continue,
                }
            };
            v.push(Annotation::new_link(LinkAnnotation::new(rect, t), Some(target.clone())));
        }
        v
    }

    /// The outline from body headings (outline levels 1–9) on the exported pages.
    pub(crate) fn outline(&self, pages: &[usize]) -> Option<Outline> {
        let mut flat: Vec<(u8, String, usize, f32, f32)> = Vec::new();
        for pi in pages {
            let Some((out, fit)) = self.out_index.get(pi) else { continue };
            let Some(page) = self.lay.pages.get(*pi) else { continue };
            for it in &page.items {
                let Placed::Lines { story: StoryRef::Body, path, para, l0, l1, x, y, .. } = it else { continue };
                let Some(p) = self.doc.para(StoryRef::Body, path) else { continue };
                let Some(level) = self.doc.styles.resolve_para(&p.props).outline_level else { continue };
                // A leading page break can be placed on the previous page without the heading.
                let first = para
                    .lines
                    .iter()
                    .take_while(|line| {
                        line.end == LineEnd::PageBreak
                            && para
                                .clusters
                                .get(line.c0..line.c1)
                                .is_some_and(|cs| cs.iter().all(|c| matches!(c.kind, ClKind::PageBreak | ClKind::Marker)))
                    })
                    .count();
                if !(*l0..*l1).contains(&first) {
                    continue;
                }
                let Some(line) = para.lines.get(first) else { continue };
                let Some(piece) = para.lines.get(*l0) else { continue };
                let title: String = self.title_text(p, para).split_whitespace().collect::<Vec<_>>().join(" ").chars().take(200).collect();
                if title.is_empty() {
                    continue;
                }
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
