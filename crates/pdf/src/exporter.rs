use super::export::Fit;
use super::glyphs::{baseline, cluster_ends, glyph_id, glyph_outlines, left_to_right, split_clusters_with_actual, visual_order};
use super::options::{PdfError, PdfOptions};
use super::paint::{append_path, fill, grown, norm, ok, paint_fill, pdf_line_cap, rect_path, shape_effects, shape_path};
use super::picture::{Vector, build_vector, load_image, paint_of, vector_picture};
use super::tags::{Role, TagEntry, build_tag_tree, figure_alt, graphic_alt, holds_picture, holds_text};
use super::{
    Annotation, Arc, Artifact, ArtifactType, ClKind, ContentTag, DocLayout, DocPath, Document, Draw, FaceRef, Fill, FillRule, Font, HashMap, HashSet,
    Identifier, Image, InlineObject, ItemDisplay, KrillaGlyph, LineCap, LineEnd, LineJoin, LineStyle, LinkAnnotation, Node, NonZeroU16, Outline,
    OutlineNode, Page, PathBuilder, Placed, Point, Rect, Rgb, ShapeKind, Size, SpanTag, StoryRef, Stroke, StrokeDash, Surface, Tag, TagGroup,
    TagKind, TagTree, Target, Transform, WriteError, XyzDestination, krilla, rgb, write,
};
use wordcraft_doc::picfx::PicFx;

mod draw;
mod nav;
mod objects;
pub(crate) use objects::ObjectLookup;
mod text;

/// Where a link annotation's `OBJR` attaches in the structure tree.
#[derive(Clone, Copy)]
pub(crate) enum LinkTag {
    /// Inside an existing `Tag::Link` group at `(para, child)` in `Exporter::tags`, with
    /// reading-order position `at` as fallback.
    Group { para: usize, child: usize, at: (usize, usize) },
    /// Outside any paragraph (for example a header or footer artifact), as its own `Link`
    /// structure element placed at reading-order position `at`.
    Standalone((usize, usize)),
}

pub(crate) struct LinkRect {
    pub(crate) x0: f32,
    pub(crate) y0: f32,
    pub(crate) x1: f32,
    pub(crate) y1: f32,
    pub(crate) target: String,
    /// A picture has its own rectangle even if adjacent linked text uses the same address.
    pub(crate) picture: bool,
    /// `(para_idx, child_idx)` in `Exporter::tags` for this link's `Tag::Link` group.
    pub(crate) tag: Option<(usize, usize)>,
    /// Reading-order position ([`TagEntry::at`]) where this link was drawn.
    pub(crate) at: (usize, usize),
}

pub(crate) struct Exporter<'a> {
    pub(crate) doc: &'a Document,
    pub(crate) lay: &'a DocLayout,
    pub(crate) opts: &'a PdfOptions,
    /// Layout page index to the first output sheet side and its placement transform.
    pub(crate) out_index: HashMap<usize, (usize, Fit)>,
    /// Embedded fonts by face id (`None`: krilla can't read it).
    pub(crate) fonts: HashMap<u32, (FaceRef, Option<Font>)>,
    pub(crate) font_error: Option<PdfError>,
    /// Faces whose glyphs are drawn as outlines because krilla can't subset them.
    pub(crate) outlined: &'a HashSet<u32>,
    pub(crate) cmaps: HashMap<u32, Arc<HashMap<u32, char>>>,
    /// Embedded pictures by media key and the brightness and contrast baked into them, so one
    /// picture with the same corrections is embedded once however often it's drawn.
    pub(crate) images: HashMap<(String, i32, i32), Option<Image>>,
    /// Parsed metafiles by media key (`None`: not readable).
    pub(crate) vectors: HashMap<String, Option<Arc<Vector>>>,
    pub(crate) tags: Vec<TagEntry>,
    pub(crate) tag_index: HashMap<(StoryRef, DocPath), usize>,
    /// Object offsets of paragraphs whose floating figures are tagged, shared across pages for
    /// this export only. Repeated `object_at` calls would recount each paragraph prefix.
    pub(crate) objects: ObjectLookup<'a>,
    /// Where the item being drawn is read ([`TagEntry::at`]).
    pub(crate) at: (usize, usize),
    /// Link rectangles on the current page.
    pub(crate) links: Vec<LinkRect>,
    /// Index in `links` touched by the most recent `Draw::Glyphs` item, if any.
    pub(crate) last_link: Option<usize>,
    /// The linked pictures of the item being drawn: each `Draw::Image`'s address to its index
    /// in `links`.
    pub(crate) picture_link_at: HashMap<usize, usize>,
    /// Indices in `links` of the linked pictures drawn inside the figure being tagged.
    pub(crate) figure_links: Vec<usize>,
    /// Bookmark positions by name (the first of a name wins), gathered once: looking each internal
    /// link up by walking the whole document made a long document with a linked table of contents
    /// take seconds to export.
    /// Bookmarks by exact name, and by ASCII-lowercased name for the case-blind fallback; the
    /// first in document order wins either way.
    pub(crate) bookmarks: std::cell::OnceCell<(HashMap<String, wordcraft_doc::Pos>, HashMap<String, wordcraft_doc::Pos>)>,
}

/// Descend through the transform of a vertical cell or a turned text box when it
/// contains note marks, so the marks can be tagged separately from the surrounding text.
fn note_transform(draw: &Draw) -> Option<(Transform, &[Draw])> {
    fn contains_mark(draw: &Draw) -> bool {
        match draw {
            Draw::Glyphs { note, .. } => note.is_some(),
            Draw::Turned { items, .. } | Draw::Rotated { items, .. } | Draw::Clip { items, .. } => items.iter().any(contains_mark),
            _ => false,
        }
    }
    let (matrix, items) = match draw {
        Draw::Turned { x, y, turn, items } if ok(*x) && ok(*y) => (Draw::turn_matrix(*turn, *x, *y), items),
        Draw::Rotated { cx, cy, spin, items } if ok(*cx) && ok(*cy) => (spin.matrix(*cx, *cy), items),
        _ => return None,
    };
    let [a, b, c, d, e, f] = matrix;
    items.iter().any(contains_mark).then(|| (Transform::from_row(a, b, c, d, e, f), items.as_slice()))
}

impl Exporter<'_> {
    fn font(&mut self, face: &FaceRef) -> Option<Font> {
        if self.outlined.contains(&face.id()) {
            return None;
        }
        let font_error = &mut self.font_error;
        self.fonts
            .entry(face.id())
            .or_insert_with(|| {
                let variations = face.is_variable().then_some(face.coords.as_slice());
                let font = match write::font(face.data(), face.index(), variations) {
                    Ok(font) => Some(font),
                    // Keep WordCraft's existing policy: unreadable faces are skipped.
                    Err(WriteError::InvalidFont) => None,
                    Err(error) => {
                        // Allocation, validation or backend failures must fail the export,
                        // rather than return a PDF with missing text.
                        font_error.get_or_insert_with(|| error.into());
                        None
                    }
                };
                (*face, font)
            })
            .1
            .clone()
    }

    fn cmap(&mut self, face: &FaceRef) -> Arc<HashMap<u32, char>> {
        self.cmaps
            .entry(face.id())
            .or_insert_with(|| {
                let mut m = HashMap::new();
                for (c, g) in face.chars() {
                    m.entry(g).or_insert(c);
                }
                Arc::new(m)
            })
            .clone()
    }

    /// The metafile picture for a media key, parsed once. None when the bytes are not a metafile
    /// (the raster path takes them) or do not parse (the raster path then draws the grey box).
    fn vector(&mut self, key: &str) -> Option<Arc<Vector>> {
        let doc = self.doc;
        let bytes = doc.media.get(key)?;
        if !craft_metafile::is_metafile(bytes) {
            return None;
        }
        if let Some(v) = self.vectors.get(key) {
            return v.clone();
        }
        let v = build_vector(bytes).map(Arc::new);
        if v.is_none() {
            log::warn!("PDF: metafile `{key}` could not be read");
        }
        self.vectors.insert(key.to_string(), v.clone());
        v
    }

    fn image(&mut self, key: &str, fx: PicFx) -> Option<Image> {
        // Corrected pixels are embedded apart from the picture's own (#1711, #1766).
        let fx = fx.clamped();
        let cache_key = (key.to_string(), fx.bright, fx.contrast);
        if let Some(i) = self.images.get(&cache_key) {
            return i.clone();
        }
        let img = self.doc.media.get(key).and_then(|d| load_image(d, fx));
        if img.is_none() {
            log::warn!("PDF: picture `{key}` could not be decoded");
        }
        self.images.insert(cache_key, img.clone());
        img
    }

    /// Run `f` inside a marked-content section for `role`.
    fn tagged(&mut self, s: &mut Surface, role: Role, alt: Option<&str>, f: impl FnOnce(&mut Self, &mut Surface)) {
        if !self.opts.tagged {
            f(self, s);
            return;
        }
        match role {
            Role::Artifact(kind) => {
                s.start_tagged(ContentTag::Artifact(Artifact::new(kind, None)));
                f(self, s);
                s.end_tagged();
            }
            Role::Para(i) => {
                let id = s.start_tagged(ContentTag::Span(SpanTag::empty()));
                f(self, s);
                s.end_tagged();
                if let Some(e) = self.tags.get_mut(i) {
                    e.children.push(Node::Leaf(id));
                }
            }
            Role::Figure(source) => {
                self.figure_links.clear();
                let id: Identifier = s.start_tagged(ContentTag::Other);
                f(self, s);
                s.end_tagged();
                let alt = alt.map(str::to_string).filter(|a| !a.is_empty()).or_else(|| Some("picture".to_string()));
                let mut g = TagGroup::with_children(Tag::Figure(alt), vec![Node::Leaf(id)]);
                // A linked picture's Figure goes inside its Link, which `attach_link_annotation`
                // then gives the annotation's OBJR, as linked text's spans are.
                if let [li] = self.figure_links[..]
                    && let Some(link) = self.links.get_mut(li)
                {
                    link.tag = Some((self.tags.len(), 0));
                    g = TagGroup::with_children(Tag::Link, vec![Node::Group(g)]);
                }
                self.figure_links.clear();
                let source = source.map(|(st, p)| (st, p.clone()));
                self.tags.push(TagEntry { kind: Tag::Div.into(), children: vec![Node::Group(g)], note_refs: Vec::new(), source, at: self.at });
            }
        }
    }

    /// A rotated inline picture or group: turned as a whole, with each picture in it tagged on its
    /// own, so a decorative picture is an artifact while the others stay figures with their alt
    /// text. A described shape's figure keeps its description; anything else is an artifact.
    fn rotated_pictures(&mut self, s: &mut Surface, d: &Draw, source: Option<(StoryRef, &DocPath)>) {
        match d {
            Draw::Rotated { cx, cy, spin, items } => {
                if !ok(*cx) || !ok(*cy) {
                    return;
                }
                let [a, b, c, d, e, f] = spin.matrix(*cx, *cy);
                s.push_transform(&Transform::from_row(a, b, c, d, e, f));
                for it in items {
                    self.rotated_pictures(s, it, source);
                }
                s.pop();
            }
            // A turned picture cut at its line's top and bottom.
            Draw::Clip { rect, items } => {
                let Some(clip) = rect_path(rect) else { return };
                s.push_clip_path(&clip, &FillRule::NonZero);
                for it in items {
                    self.rotated_pictures(s, it, source);
                }
                s.pop();
            }
            Draw::Image { decorative: true, .. } => self.tagged(s, Role::Artifact(ArtifactType::Other), None, |me, s| me.draw(s, d)),
            Draw::Image { alt, .. } => self.tagged(s, Role::Figure(source), Some(alt), |me, s| me.draw(s, d)),
            Draw::Figure { alt, draws, .. } => self.tagged(s, Role::Figure(source), Some(alt), |me, s| {
                for d in draws {
                    me.draw(s, d);
                }
            }),
            _ => self.tagged(s, Role::Artifact(ArtifactType::Other), None, |me, s| me.draw(s, d)),
        }
    }

    /// Attach marked content to its link or paragraph and return that paragraph child.
    fn attach_para_link(&mut self, idx: usize, content: Node) -> Option<(usize, usize)> {
        if let Some(li) = self.last_link.take()
            && let Some(link) = self.links.get_mut(li)
        {
            if let Some((p_idx, c_idx)) = link.tag
                && let Some(Node::Group(g)) = self.tags.get_mut(p_idx).and_then(|e| e.children.get_mut(c_idx))
            {
                g.push(content);
                return Some((p_idx, c_idx));
            }
            if let Some(e) = self.tags.get_mut(idx) {
                let c_idx = e.children.len();
                e.children.push(Node::Group(TagGroup::with_children(Tag::Link, vec![content])));
                link.tag = Some((idx, c_idx));
                return link.tag;
            }
        }
        let e = self.tags.get_mut(idx)?;
        let child = e.children.len();
        e.children.push(content);
        Some((idx, child))
    }

    /// Attach a link annotation's `OBJR` identifier to its `Tag::Link` group, or add a standalone
    /// `Div -> Link` entry holding just the `OBJR` when the link has no paragraph group (such as
    /// a link drawn inside a header or footer artifact).
    pub(crate) fn attach_link_annotation(&mut self, tag: LinkTag, annot_id: Identifier) {
        if let LinkTag::Group { para, child, .. } = tag
            && let Some(Node::Group(g)) = self.tags.get_mut(para).and_then(|e| e.children.get_mut(child))
        {
            g.children.insert(0, Node::Leaf(annot_id));
            return;
        }
        let at = match tag {
            LinkTag::Group { at, .. } | LinkTag::Standalone(at) => at,
        };
        let g = TagGroup::with_children(Tag::Link, vec![Node::Leaf(annot_id)]);
        self.tags.push(TagEntry { kind: Tag::Div.into(), children: vec![Node::Group(g)], note_refs: Vec::new(), source: None, at });
    }

    /// Keep a note mark's marked content (including any ActualText), with its own label.
    fn note_mark(&mut self, s: &mut Surface, d: &Draw, idx: usize, story: StoryRef, mark: wordcraft_layout::display::NoteMark) {
        let Some(start) = self.tags.get(idx).map(|e| e.children.len()) else { return };
        self.last_link = None;
        self.draw_glyphs_item(s, d, Some(idx));
        let Some(entry) = self.tags.get_mut(idx) else { return };
        if entry.children.len() == start {
            return;
        }
        let contents = entry.children.split_off(start);
        let reference = story != StoryRef::Part(mark.part);
        // A literal label can span font runs. Upright vertical glyphs are drawn separately,
        // too: reunite the pieces of the same source mark, even beside an identical mark.
        if self.last_link.is_none()
            && let Some(Node::Group(previous)) = entry.children.last_mut()
        {
            let label = match previous.tag {
                TagKind::Lbl(_) if !reference => Some(previous),
                TagKind::Reference(_) if entry.note_refs.last() == Some(&(start.saturating_sub(1), mark)) => {
                    previous.children.last_mut().and_then(|n| match n {
                        Node::Group(g) if matches!(g.tag, TagKind::Lbl(_)) => Some(g),
                        _ => None,
                    })
                }
                _ => None,
            };
            if let Some(label) = label {
                label.children.extend(contents);
                return;
            }
        }
        let label = Node::Group(TagGroup::with_children(Tag::Lbl, contents));
        let node = if reference { Node::Group(TagGroup::with_children(Tag::Reference, vec![label])) } else { label };
        if let Some((parent, child)) = self.attach_para_link(idx, node)
            && reference
            && let Some(entry) = self.tags.get_mut(parent)
        {
            entry.note_refs.push((child, mark));
        }
    }

    /// One draw of a paragraph's line, tagged for what it is: text as the paragraph's content
    /// (structure entry `idx`), pictures and figures on their own, anything else an artifact.
    fn line_item(&mut self, s: &mut Surface, d: &Draw, idx: usize, story: StoryRef, path: &DocPath) {
        if let Some((matrix, items)) = note_transform(d) {
            s.push_transform(&matrix);
            for item in items {
                self.line_item(s, item, idx, story, path);
            }
            s.pop();
            return;
        }
        match d {
            Draw::Glyphs { note: Some(part), .. } => self.note_mark(s, d, idx, story, *part),
            Draw::Glyphs { link: Some(_), .. } if self.opts.tagged && self.opts.links => {
                self.last_link = None;
                let id = s.start_tagged(ContentTag::Span(SpanTag::empty()));
                self.draw(s, d);
                s.end_tagged();
                self.attach_para_link(idx, Node::Leaf(id));
            }
            Draw::Glyphs { .. } => self.draw_glyphs_item(s, d, Some(idx)),
            Draw::Turned { .. } => self.tagged(s, Role::Para(idx), None, |me, s| me.draw(s, d)),
            // A picture marked decorative: an artifact screen readers skip.
            Draw::Image { decorative: true, .. } => self.tagged(s, Role::Artifact(ArtifactType::Other), None, |me, s| me.draw(s, d)),
            Draw::Image { alt, .. } => self.tagged(s, Role::Figure(Some((story, path))), Some(alt), |me, s| me.draw(s, d)),
            // A rotated inline picture, or a rotated group holding pictures: turned as a
            // whole, each picture tagged on its own (see `rotated_pictures`).
            Draw::Rotated { items, .. } if items.iter().any(holds_picture) => self.rotated_pictures(s, d, Some((story, path))),
            // A clip (a turned picture cut at its line, an exact-height cell's lines, a canvas's
            // members): each draw in it tagged as it would be outside it.
            Draw::Clip { rect, items } => {
                let Some(clip) = rect_path(rect) else { return };
                s.push_clip_path(&clip, &FillRule::NonZero);
                for it in items {
                    self.line_item(s, it, idx, story, path);
                }
                s.pop();
            }
            // A turned text box's line: still the paragraph's text. A rotated shape
            // without text falls to the artifacts below.
            Draw::Rotated { items, .. } if items.iter().any(holds_text) => self.tagged(s, Role::Para(idx), None, |me, s| me.draw(s, d)),
            // An inline chart, diagram or described shape: its text is part of the figure, not the paragraph.
            Draw::Figure { alt, kind, draws: inner } => self.tagged(s, Role::Figure(Some((story, path))), Some(figure_alt(alt, *kind)), |me, s| {
                for d in inner {
                    me.draw(s, d);
                }
            }),
            _ => self.tagged(s, Role::Artifact(ArtifactType::Other), None, |me, s| me.draw(s, d)),
        }
    }

    /// Draws the content of a single page (background, watermark, headers, footers, body items, and comments) onto the surface.
    pub(crate) fn page(&mut self, s: &mut Surface, page: &Page, w: f32, h: f32, dopts: &wordcraft_layout::display::DisplayOptions) {
        self.at = (self.at.0.saturating_add(1), 0);
        // A paragraph's continuation gets its own entry so this page's header links and the
        // previous page's footer links are read before the continued text.
        self.tag_index.clear();
        if let Some(c) = self.doc.settings.page_color
            && let Some(p) = rect_path(&Rect::new(0.0, 0.0, w, h))
        {
            self.tagged(s, Role::Artifact(ArtifactType::Other), None, |_, s| {
                s.set_stroke(None);
                s.set_fill(Some(fill(c, 1.0)));
                s.draw_path(&p);
                s.set_fill(None);
            });
        }
        if let Some(pic) = self.doc.settings.page_picture.clone() {
            self.tagged(s, Role::Artifact(ArtifactType::Other), None, |me, s| me.page_picture(s, &pic, w, h));
        }
        if let Some(wm) = self.doc.settings.watermark.clone()
            && !wm.text.trim().is_empty()
        {
            let area = page.body;
            self.tagged(s, Role::Artifact(ArtifactType::Watermark), None, |me, s| me.watermark(s, &wm, w, h, area));
        }
        // What the items share (the authors' colours, the clipped cells) is worked out once per page.
        let shown = ItemDisplay::new(self.doc, page);
        let page_bounds = kurbo::Rect::new(0.0, 0.0, f64::from(page.w), f64::from(page.h));
        self.at.1 = 0;
        for it in &page.header {
            let draws = shown.draws(it, dopts);
            self.picture_links(&draws, page_bounds);
            self.tagged(s, Role::Artifact(ArtifactType::Other), None, |me, s| {
                for d in &draws {
                    me.draw(s, d);
                }
            });
        }
        self.at.1 = usize::MAX;
        for it in &page.footer {
            let draws = shown.draws(it, dopts);
            self.picture_links(&draws, page_bounds);
            self.tagged(s, Role::Artifact(ArtifactType::Other), None, |me, s| {
                for d in &draws {
                    me.draw(s, d);
                }
            });
        }
        for (i, it) in page.items.iter().enumerate() {
            self.at.1 = page.reading.get(i).copied().unwrap_or(i).saturating_add(1).min(usize::MAX - 1);
            let draws = shown.draws(it, dopts);
            self.picture_links(&draws, page_bounds);
            match it {
                Placed::Lines { story, path, para, l0, l1, .. } => {
                    let idx = self.entry(*story, path, para, *l0..*l1);
                    for i in visual_text_order(&draws) {
                        if let Some(d) = draws.get(i) {
                            self.line_item(s, d, idx, *story, path);
                        }
                    }
                }
                Placed::Image { story, path, off, .. } => {
                    let obj = self.objects.get(*story, path, *off);
                    // A cell's background picture (no object of its own) is decoration too.
                    let role = if obj.is_some_and(InlineObject::is_decorative) || *off == usize::MAX {
                        Role::Artifact(ArtifactType::Other)
                    } else {
                        Role::Figure(Some((*story, path)))
                    };
                    let alt = match obj {
                        Some(InlineObject::Image { alt, .. }) => alt.clone(),
                        _ => String::new(),
                    };
                    self.tagged(s, role, Some(&alt), |me, s| {
                        for d in &draws {
                            me.draw(s, d);
                        }
                    });
                }
                // A floating shape with a description: a figure (see `shape_figure_alt`).
                Placed::Shape { alt, object, .. } if !alt.is_empty() => {
                    self.tagged(s, Role::Figure(object.as_ref().map(|pos| (pos.story, &pos.path))), Some(alt), |me, s| {
                        for d in &draws {
                            me.draw(s, d);
                        }
                    })
                }
                Placed::Graphic { story, path, off, graphic, .. } => {
                    let alt = match self.objects.get(*story, path, *off) {
                        Some(InlineObject::Graphic { alt, .. }) => graphic_alt(alt, graphic.kind).to_string(),
                        _ => graphic.kind.noun().to_string(),
                    };
                    self.tagged(s, Role::Figure(Some((*story, path))), Some(&alt), |me, s| {
                        for d in &draws {
                            me.draw(s, d);
                        }
                    });
                }
                _ => self.tagged(s, Role::Artifact(ArtifactType::Other), None, |me, s| {
                    for d in &draws {
                        me.draw(s, d);
                    }
                }),
            }
        }
    }

    /// A heading's text for bookmarks and tags: what the pages show. That leaves out what its
    /// layout `pl` left out (hidden text, resolved as laid out, so table formatting counts too) and,
    /// without markup, tracked deletions.
    fn title_text(&self, p: &wordcraft_doc::Paragraph, pl: &wordcraft_layout::para::ParaLayout) -> String {
        let mut dropped = pl.left_out.clone();
        if !self.opts.include_markup {
            dropped.extend(p.deleted_ranges());
        }
        p.text_without(&dropped)
    }

    /// The structure entry for a paragraph on this page. A heading starts at its first visible line.
    fn entry(&mut self, story: StoryRef, path: &DocPath, pl: &wordcraft_layout::para::ParaLayout, lines: std::ops::Range<usize>) -> usize {
        let key = (story, path.clone());
        let existing = self.tag_index.get(&key).copied();
        let heading: Option<TagKind> = match self.doc.para(story, path).map(|p| self.doc.styles.resolve_para(&p.props).outline_level) {
            Some(Some(l)) if l < 6 && lines.contains(&nav::first_heading_line(pl)) => {
                let title = self.doc.para(story, path).map(|p| self.title_text(p, pl).trim().chars().take(200).collect::<String>());
                Some(Tag::Hn(NonZeroU16::new(u16::from(l) + 1).unwrap_or(NonZeroU16::MIN), title).into())
            }
            _ => None,
        };
        if let Some(i) = existing {
            // A break-only piece in an earlier column can already have opened an entry: empty, or
            // holding only the list number the layout still draws before a column break.
            if let Some(kind) = heading
                && !matches!(self.tags[i].kind, TagKind::Hn(..))
            {
                self.tags[i].kind = kind;
                if self.tags[i].children.is_empty() {
                    self.tags[i].at = self.at;
                }
            }
            return i;
        }
        self.tags.push(TagEntry {
            kind: heading.unwrap_or_else(|| Tag::P.into()),
            children: Vec::new(),
            note_refs: Vec::new(),
            source: Some(key.clone()),
            at: self.at,
        });
        let i = self.tags.len() - 1;
        self.tag_index.insert(key, i);
        i
    }

    pub(crate) fn tag_tree(&mut self) -> TagTree {
        // In reading order: a floating object drawn over the text after it is read after its
        // anchor (#5534). The sort is stable, so what is read at one place keeps its order.
        let mut tags = std::mem::take(&mut self.tags);
        tags.sort_by_key(|e| e.at);
        self.tag_index.clear();
        build_tag_tree(self.doc, tags)
    }

    /// The watermark text stretched over its box (Word's `v:textpath fitshape`): its advance across
    /// the box's width, its em down the box's height with the em's foot (the font's descent below
    /// the baseline) on the box's bottom; the box centred on the margins (`area`, else the page)
    /// and, when diagonal, turned 45° counterclockwise.
    fn watermark(&mut self, s: &mut Surface, wm: &wordcraft_doc::Watermark, w: f32, h: f32, area: Rect) {
        let Some((face, text, shaped)) = wordcraft_layout::watermark_run(wm, super::WATERMARK_MAX_CHARS) else { return };
        let upem = face.upem.max(1.0) as f32;
        let raw_w: f32 = shaped.iter().map(|g| g.x_advance as f32).sum::<f32>() / upem;
        if raw_w <= 0.0 || !raw_w.is_finite() {
            return;
        }
        let [bw, bh] = wm.frame(w, h);
        let size = bh.min(2000.0);
        let stretch = bw / (raw_w * size);
        let descent = (wordcraft_fonts::word::line_metrics(&face).1 / face.upem.max(1.0)) as f32;
        let angle = if wm.diagonal { -std::f32::consts::FRAC_PI_4 } else { 0.0 };
        let (c, sn) = (angle.cos(), angle.sin());
        let (dx, dy) = (-bw / 2.0, bh / 2.0 - descent.clamp(0.0, 1.0) * bh);
        let (cx, cy) = if area.w > 0.0 && area.h > 0.0 { (area.x + area.w / 2.0, area.y + area.h / 2.0) } else { (w / 2.0, h.min(2000.0) / 2.0) };
        let font = self.font(&face);
        if font.is_none() && !self.outlined.contains(&face.id()) {
            return;
        }
        let ends = cluster_ends(&shaped.iter().map(|g| g.cluster).collect::<Vec<_>>(), text.len());
        let glyphs: Vec<KrillaGlyph> = shaped
            .iter()
            .enumerate()
            .map(|(i, g)| {
                let end = ends.get(i).copied().unwrap_or(text.len());
                let start = g.cluster.min(end);
                KrillaGlyph::new(
                    glyph_id(g.gid),
                    g.x_advance as f32 / upem,
                    g.x_offset as f32 / upem,
                    g.y_offset as f32 / upem,
                    0.0,
                    start..end,
                    None,
                )
            })
            .collect();
        s.push_transform(&Transform::from_row(c * stretch, sn * stretch, -sn, c, c * dx - sn * dy + cx, sn * dx + c * dy + cy));
        s.set_stroke(None);
        s.set_fill(Some(fill(wm.color, if wm.semitransparent { 0.5 } else { 1.0 })));
        match font {
            Some(font) => {
                s.draw_glyphs(Point::from_xy(0.0, 0.0), &glyphs, font, &text, size, false);
            }
            None => {
                let k = size / upem;
                let mut x = 0.0;
                let mut pen = Vec::with_capacity(shaped.len());
                for g in &shaped {
                    pen.push((g.gid, x + g.x_offset as f32 * k, -(g.y_offset as f32) * k));
                    x += g.x_advance as f32 * k;
                }
                if let Some(path) = glyph_outlines(&face, size, &pen) {
                    s.draw_path(&path);
                }
            }
        }
        s.set_fill(None);
        s.pop();
    }
}

/// The order to write a paragraph's draws in: as given, except that the glyph runs of a line holding
/// right-to-left text go left to right as they appear. Layout gives a line's runs in reading order,
/// but PDF viewers read the runs as written and take them to be in visual order, as each run's own
/// glyphs are (`visual_order`): a right-to-left word in another face than the Latin around it came
/// out in the wrong place. A line's runs are the glyph draws one after another whose baselines are
/// within half a size of each other (a raised or lowered run stays on its line).
fn visual_text_order(draws: &[Draw]) -> Vec<usize> {
    let mut order: Vec<usize> = (0..draws.len()).collect();
    let runs: Vec<(usize, f32, f32, f32, bool)> = draws
        .iter()
        .enumerate()
        .filter_map(|(i, d)| match d {
            Draw::Glyphs { glyphs, size, text, .. } => {
                let y = baseline(glyphs)?;
                let left = glyphs.iter().map(|g| g.1).fold(f32::INFINITY, f32::min);
                Some((i, y, *size, left, text.chars().any(wordcraft_fonts::is_rtl)))
            }
            _ => None,
        })
        .collect();
    let mut start = 0;
    while start < runs.len() {
        let mut end = start + 1;
        while let (Some(a), Some(b)) = (runs.get(end - 1), runs.get(end))
            && (a.1 - b.1).abs() < a.2.max(b.2) / 2.0
        {
            end += 1;
        }
        if let Some(line) = runs.get(start..end)
            && line.iter().any(|r| r.4)
        {
            let mut sorted = line.to_vec();
            sorted.sort_by(|a, b| a.3.total_cmp(&b.3));
            for (slot, run) in line.iter().zip(&sorted) {
                if let Some(o) = order.get_mut(slot.0) {
                    *o = run.0;
                }
            }
        }
        start = end;
    }
    order
}
