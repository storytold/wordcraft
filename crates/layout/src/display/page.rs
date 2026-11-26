use super::glyphs::{Authors, text_color, upright_east_asian};
use super::lines::{LineRender, lines};
use super::objects::{ShapeLook, effects_in, graphic_draws, object_draws, shape_draws, spun};
use super::options::{DisplayOptions, Hidden, MarkupOptions};
use super::paint::{Paint, Stroke, paint_for};
use super::{
    BezPath, Border, BorderStyle, ChangeBar, Document, Draw, HashMap, InlineObject, LineEnd, Page, Path, Placed, Rect, Rgb, Spin, StoryRef,
    TextColor, TextDirection, Underline,
};
use wordcraft_geom::Point;

/// Colour of moved text (both ends of a tracked move).
pub const MOVE_COLOR: Rgb = Rgb(0x1A, 0x7F, 0x37);

/// Colour for revisions by author index.
pub fn revision_color(i: u32) -> Rgb {
    const C: [Rgb; 6] =
        [Rgb(0xB0, 0x1E, 0x8F), Rgb(0x1E, 0x6E, 0xB0), Rgb(0x2E, 0x8B, 0x3E), Rgb(0xC0, 0x5A, 0x10), Rgb(0x70, 0x3C, 0xB0), Rgb(0x0E, 0x7C, 0x86)];
    C.get(i as usize % C.len()).copied().unwrap_or(C[0])
}

pub(super) fn stroke_of(u: Underline) -> Stroke {
    match u {
        Underline::Dotted => Stroke::Dotted,
        Underline::Dash | Underline::DotDash | Underline::DotDotDash => Stroke::Dashed,
        Underline::Double => Stroke::Double,
        Underline::Wave | Underline::DoubleWave => Stroke::Wave,
        _ => Stroke::Solid,
    }
}

/// Draw items for a page.
pub fn page_display(doc: &Document, page: &Page, opts: &DisplayOptions) -> Vec<Draw> {
    let mut out = Vec::new();
    let (ha, ba) = dimming(opts);
    let authors = Authors::new(doc);
    stories_display(doc, &[&page.header[..], &page.footer[..]], None, opts, &authors, ha, &mut out);
    stories_display(doc, &[&page.items[..]], None, opts, &authors, ba, &mut out);
    body_change_bars(doc, page, &page.items, opts, ba, &mut out);
    out
}

/// A page's draw items one placed item at a time, for a caller that draws and tags each item on
/// its own (the PDF export). What every item shares, the revision authors' colours and the cells
/// cut off at their edge, is worked out once for the page, not once for every item as calling
/// [`page_display`] with each would (#3866).
pub struct ItemDisplay<'a> {
    doc: &'a Document,
    page: &'a Page,
    authors: Authors<'a>,
    surfaces: PageSurfaces,
    /// The page's text boxes (see [`text_frames`]): a turned one's lines are drawn turned.
    turned: Vec<(u32, Rect, Spin)>,
}

impl<'a> ItemDisplay<'a> {
    pub fn new(doc: &'a Document, page: &'a Page) -> Self {
        let surfaces = PageSurfaces::from_page(doc, page);
        let turned = [&page.items, &page.header, &page.footer].into_iter().flat_map(|items| text_frames(items)).collect();
        ItemDisplay { doc, page, authors: Authors::new(doc), surfaces, turned }
    }

    /// The draw items of `it` alone, as [`page_display`] gives them for a page holding just it
    /// (and, for a line in a clipped cell, the cell's clip).
    pub fn draws(&self, it: &Placed, opts: &DisplayOptions) -> Vec<Draw> {
        let mut out = Vec::new();
        let items = std::slice::from_ref(it);
        let (_, ba) = dimming(opts);
        stories_display(self.doc, &[items], Some(&self.surfaces), opts, &self.authors, ba, &mut out);
        // A line of a turned text box turns with it (as `stories_display` turns them on a page).
        if let Some((_, rect, spin)) = turned_frame(&self.turned, it).and_then(|k| self.turned.get(k)) {
            let mut turned = Vec::new();
            spun(*spin, *rect, std::mem::take(&mut out), &mut turned);
            out = turned;
        }
        body_change_bars(self.doc, self.page, items, opts, ba, &mut out);
        out
    }
}

/// A page's draw items as two layers, its headers and footers then its body, each at full
/// strength with the opacity to draw it at. A dimmed layer is faded as one picture, as Word dims
/// it: where its lines or fills overlap (a table's borders meeting) they don't darken each other.
pub fn page_layers(doc: &Document, page: &Page, opts: &DisplayOptions) -> [(f32, Vec<Draw>); 2] {
    let (ha, ba) = dimming(opts);
    let (mut hf, mut body) = (Vec::new(), Vec::new());
    let authors = Authors::new(doc);
    stories_display(doc, &[&page.header[..], &page.footer[..]], None, opts, &authors, 1.0, &mut hf);
    stories_display(doc, &[&page.items[..]], None, opts, &authors, 1.0, &mut body);
    body_change_bars(doc, page, &page.items, opts, 1.0, &mut body);
    [(ha, hf), (ba, body)]
}

/// The opacity of the headers/footers and of the body.
fn dimming(opts: &DisplayOptions) -> (f32, f32) {
    let a = |dim: bool| if dim { 0.45 } else { 1.0 };
    (a(opts.dim_header), a(opts.dim_body))
}

fn body_change_bars(doc: &Document, page: &Page, items: &[Placed], opts: &DisplayOptions, alpha: f32, out: &mut Vec<Draw>) {
    if opts.markup && (opts.revisions.insertions_deletions || opts.revisions.formatting) && opts.revisions.changed_lines != ChangeBar::None {
        change_bars(doc, page, items, &opts.revisions, alpha, out);
    }
}

/// Draw items for the placed items of `stories`, faded by `a`.
/// `shared` gives the page's clipped cells when the caller worked them out already.
fn stories_display(
    doc: &Document,
    stories: &[&[Placed]],
    shared: Option<&PageSurfaces>,
    opts: &DisplayOptions,
    authors: &Authors,
    a: f32,
    out: &mut Vec<Draw>,
) {
    let hidden = opts.hide_object.as_ref().map(|p| Hidden::new(doc, p));
    for items in stories {
        let warps = warped_boxes(doc, items);
        let frames = text_frames(items);
        let mut spun_frames: Vec<usize> = Vec::new();
        let own;
        let surfaces = match shared {
            Some(s) => s,
            None => {
                own = PageSurfaces::from_items(doc, items);
                &own
            }
        };
        let clips = &surfaces.clips;
        let mut done: Vec<u32> = Vec::new();
        for it in items.iter() {
            // The object being dragged is drawn by its preview instead: leave it out here.
            if hidden.as_ref().is_some_and(|h| h.hides(it)) {
                continue;
            }
            // A line in a clipped cell is drawn in its clip; in a turned text box, with the box's
            // other lines (clipped there), so it is drawn once.
            if let Placed::Lines { story, path, .. } = it
                && let Some(rect) = cell_clip(clips, *story, &path.0)
                && turned_frame(&frames, it).is_none()
            {
                let mut inner = Vec::new();
                item(doc, it, surfaces, opts, authors, a, &mut inner);
                out.push(Draw::Clip { rect, items: inner });
                continue;
            }
            match it {
                Placed::Lines { story: StoryRef::Part(id), .. } if warps.iter().any(|(w, ..)| w == id) => {
                    // A warped text box's lines are drawn together, bent, where its first one is.
                    if done.contains(id) {
                        continue;
                    }
                    done.push(*id);
                    if let Some((_, rect, warp)) = warps.iter().find(|(w, ..)| w == id) {
                        let lines: Vec<&Placed> =
                            items.iter().filter(|i| matches!(i, Placed::Lines { story: StoryRef::Part(s), .. } if s == id)).collect();
                        warped_text(WarpedText { doc, lines: &lines, rect: *rect, warp, surfaces, opts, authors, alpha: a }, out);
                    }
                }
                _ => match turned_frame(&frames, it) {
                    // A turned text box's lines are drawn together, turned with it about its
                    // centre, where its first one is. Linked boxes show one story: each line goes
                    // with the box it was laid out in.
                    Some(k) => {
                        if spun_frames.contains(&k) {
                            continue;
                        }
                        spun_frames.push(k);
                        if let Some((_, rect, spin)) = frames.get(k) {
                            let mut inner = Vec::new();
                            for line in items.iter().filter(|i| turned_frame(&frames, i) == Some(k)) {
                                if let Placed::Lines { story, path, .. } = line
                                    && let Some(rect) = cell_clip(clips, *story, &path.0)
                                {
                                    let mut clipped = Vec::new();
                                    item(doc, line, surfaces, opts, authors, a, &mut clipped);
                                    inner.push(Draw::Clip { rect, items: clipped });
                                } else {
                                    item(doc, line, surfaces, opts, authors, a, &mut inner);
                                }
                            }
                            super::objects::spun(*spin, *rect, inner, out);
                        }
                    }
                    None => item(doc, it, surfaces, opts, authors, a, out),
                },
            }
        }
    }
}

fn text_box_spin(shape: Spin) -> Spin {
    Spin::new(shape.deg + if shape.flip_v { 180.0 } else { 0.0 }, false, false)
}

/// The text boxes among `items`: the story each shows, its frame (unturned) and how its text
/// turns with it (not at all for most). As in Word, the text turns with the box but isn't
/// mirrored: a box flipped across turns its text upside down, one flipped side to side leaves it
/// readable. Linked boxes all show the first box's story, so a story can have several frames.
fn text_frames(items: &[Placed]) -> Vec<(u32, Rect, Spin)> {
    items
        .iter()
        .filter_map(|it| {
            let Placed::Object { rect, spin, text_box: Some(id), .. } = it else { return None };
            Some((*id, *rect, text_box_spin(*spin)))
        })
        .collect()
}

/// Which of `frames` the text box line `it` was laid out in, if that frame is turned: of the
/// frames showing its story, the one it is in (or nearest, for a line on an edge).
fn turned_frame(frames: &[(u32, Rect, Spin)], it: &Placed) -> Option<usize> {
    let Placed::Lines { story: StoryRef::Part(id), x, y, .. } = it else { return None };
    let away = |r: &Rect| {
        let dx = (r.x - x).max(x - r.right()).max(0.0);
        let dy = (r.y - y).max(y - r.bottom()).max(0.0);
        dx * dx + dy * dy
    };
    let (k, _) = frames.iter().enumerate().filter(|(_, (s, ..))| s == id).min_by(|(_, (_, a, _)), (_, (_, b, _))| away(a).total_cmp(&away(b)))?;
    frames.get(k).is_some_and(|(.., spin)| !spin.is_identity()).then_some(k)
}

/// One object drawn alone, as its page draws it: the picture, shape or group `o` in `rect` (its
/// unturned frame) and the text of the text box story `text_box` on `page`. A dragged object's
/// preview, which mustn't show what was behind it (#1010).
pub fn object_display(doc: &Document, page: &Page, o: &InlineObject, rect: Rect, text_box: Option<u32>, opts: &DisplayOptions) -> Vec<Draw> {
    let mut out = Vec::new();
    object_draws(o, rect, Spin::default(), 1.0, opts, None, &mut out);
    let Some(id) = text_box else { return out };
    let authors = Authors::new(doc);
    let mut surfaces = PageSurfaces::from_page(doc, page);
    if let InlineObject::Shape { fill, .. } = o {
        let shape = o.frame().map(|(_, _, f)| f.spin()).unwrap_or_default();
        let paint = fill.as_ref().and_then(|f| paint_for(f, rect));
        surfaces.box_frames.insert(id, vec![BoxFrame { rect, paint, shape, text: Spin::default(), anchor: None }]);
    }
    for items in [&page.items, &page.header, &page.footer] {
        let lines: Vec<&Placed> = items.iter().filter(|i| matches!(i, Placed::Lines { story: StoryRef::Part(s), .. } if *s == id)).collect();
        match warped_boxes(doc, items).into_iter().find(|(w, ..)| *w == id) {
            Some((_, rect, warp)) if !lines.is_empty() => {
                warped_text(WarpedText { doc, lines: &lines, rect, warp: &warp, surfaces: &surfaces, opts, authors: &authors, alpha: 1.0 }, &mut out)
            }
            _ => lines.into_iter().for_each(|it| item(doc, it, &surfaces, opts, &authors, 1.0, &mut out)),
        }
    }
    out
}

/// The cells among `items` whose content is cut off at their edge (see [`Placed::Cell`]'s
/// `clip`), by story and the path of their content (table, row, cell): their area, and the
/// order they come in (the first of two that hold a line clips it).
type Clips = HashMap<StoryRef, HashMap<Vec<u32>, (usize, Rect)>>;

fn clipped_cells<'a>(items: impl IntoIterator<Item = &'a Placed>) -> Clips {
    let mut clips = Clips::new();
    let cells = items.into_iter().filter_map(|it| match it {
        Placed::Cell { rect, table, row, cell, story, clip: true, .. } => {
            let mut prefix = table.0.clone();
            prefix.extend([u32::try_from(*row).ok()?, u32::try_from(*cell).ok()?]);
            Some((*story, prefix, *rect))
        }
        _ => None,
    });
    for (i, (story, prefix, rect)) in cells.enumerate() {
        crate::work::steps(1);
        clips.entry(story).or_default().entry(prefix).or_insert((i, rect));
    }
    clips
}

/// Resolved shading of visible cells, indexed by story and `[table..., row, cell]`.
type CellFills = HashMap<StoryRef, HashMap<Vec<u32>, CellPaints>>;

struct CellPaints {
    first: (Rect, Rgb),
    /// A header row can be repeated in multiple columns on the same page.
    repeats: Vec<(Rect, Rgb)>,
}

#[derive(Clone, Copy)]
pub(super) struct CellSurface<'a> {
    cells: Option<&'a HashMap<Vec<u32>, CellPaints>>,
    path: &'a [u32],
}

fn cell_prefixes(path: &[u32]) -> impl DoubleEndedIterator<Item = &[u32]> {
    (1..=path.len() / 3).map(|i| &path[..i * 3])
}

impl CellSurface<'_> {
    pub(super) fn has_fill(self) -> bool {
        self.cells.is_some()
    }

    /// The closest ancestor whose shading actually covers this point, not just its path.
    pub(super) fn at(self, (x, y): (f32, f32)) -> Option<Rgb> {
        let cells = self.cells?;
        let point = Point::new(x, y);
        cell_prefixes(self.path).rev().find_map(|prefix| {
            let cell = cells.get(prefix)?;
            std::iter::once(&cell.first).chain(&cell.repeats).find_map(|(rect, color)| rect.contains(point).then_some(*color))
        })
    }
}

/// Shape fills of text-box frames on the page, keyed by the shown story id, in deterministic item
/// order. Keeping each frame's own fill (`None` when transparent) lets linked boxes with different
/// fills resolve independently without calling `Document::text_box_chain`.
type BoxFrames = HashMap<u32, Vec<BoxFrame>>;

struct BoxFrame {
    rect: Rect,
    paint: Option<Paint>,
    shape: Spin,
    text: Spin,
    /// The story and layout position of the anchor distinguish enclosing linked frames.
    anchor: Option<(u32, Point)>,
}

impl BoxFrame {
    fn page_point(&self, pos: (f32, f32)) -> (f32, f32) {
        if self.text.is_identity() { pos } else { self.text.apply(self.rect.x + self.rect.w / 2.0, self.rect.y + self.rect.h / 2.0, pos.0, pos.1) }
    }

    fn shape_point(&self, pos: (f32, f32)) -> (f32, f32) {
        if self.shape.is_identity() {
            pos
        } else {
            self.shape.unapply(self.rect.x + self.rect.w / 2.0, self.rect.y + self.rect.h / 2.0, pos.0, pos.1)
        }
    }

    fn paint_point(&self, pos: (f32, f32)) -> (f32, f32) {
        if self.shape == self.text { pos } else { self.shape_point(self.page_point(pos)) }
    }
}

fn nearest_frame(frames: &[BoxFrame], (x, y): (f32, f32)) -> Option<&BoxFrame> {
    let away = |r: Rect| {
        let dx = (r.x - x).max(x - r.right()).max(0.0);
        let dy = (r.y - y).max(y - r.bottom()).max(0.0);
        dx * dx + dy * dy
    };
    frames.iter().min_by(|a, b| away(a.rect).total_cmp(&away(b.rect)))
}

#[derive(Clone, Copy)]
pub(super) struct FrameSurface<'a> {
    frame: &'a BoxFrame,
    ancestors: [Option<&'a BoxFrame>; wordcraft_doc::MAX_TEXT_BOX_DEPTH - 1],
    page_bg: Option<Rgb>,
}

impl FrameSurface<'_> {
    fn backdrop(&self, pos: (f32, f32), skip: usize) -> Option<Rgb> {
        self.ancestors[skip..].iter().flatten().rev().fold(self.page_bg, |under, frame| {
            let Some(paint) = &frame.paint else { return under };
            let (x, y) = frame.shape_point(pos);
            if !frame.rect.contains(Point::new(x, y)) {
                return under;
            }
            let (color, alpha) = paint.at(x, y);
            composite(color, alpha, under)
        })
    }

    pub(super) fn at(&self, pos: (f32, f32)) -> Option<Rgb> {
        let sample = self.frame.paint.as_ref().map(|paint| {
            let (x, y) = self.frame.paint_point(pos);
            paint.at(x, y)
        });
        if let Some((color, alpha)) = sample
            && alpha >= 1.0
        {
            return Some(color);
        }
        let under = if self.ancestors[0].is_none() { self.page_bg } else { self.backdrop(self.frame.page_point(pos), 0) };
        sample.map_or(under, |(color, alpha)| composite(color, alpha, under))
    }

    fn contrast_breaks(&self, from: (f32, f32), to: (f32, f32)) -> Vec<f32> {
        let (a, b) = (self.frame.paint_point(from), self.frame.paint_point(to));
        if self.ancestors[0].is_none() {
            return self.frame.paint.as_ref().map_or_else(|| vec![0.0, 1.0], |paint| paint.contrast_breaks(a, b, self.page_bg));
        }
        let (p, q) = (self.frame.page_point(from), self.frame.page_point(to));
        let probe = ((p.0 + q.0) * 0.5, (p.1 + q.1) * 0.5);
        let mut cuts = self.frame.paint.as_ref().map_or_else(|| vec![0.0, 1.0], |paint| paint.contrast_breaks(a, b, self.backdrop(probe, 0)));
        for (i, frame) in self.ancestors.iter().flatten().enumerate() {
            let Some(paint) = &frame.paint else { continue };
            let (a, b) = (frame.shape_point(p), frame.shape_point(q));
            // The inherited surface can start or end abruptly at the frame's edge.
            for (start, end, edges) in [(a.0, b.0, [frame.rect.x, frame.rect.right()]), (a.1, b.1, [frame.rect.y, frame.rect.bottom()])] {
                if start != end {
                    cuts.extend(edges.into_iter().map(|edge| (edge - start) / (end - start)).filter(|&t| t > 0.0 && t < 1.0));
                }
            }
            if !matches!(paint, Paint::Solid(..)) {
                cuts.extend(paint.contrast_breaks(a, b, self.backdrop(probe, i + 1)));
            }
        }
        cuts.sort_unstable_by(f32::total_cmp);
        cuts.dedup();
        cuts
    }
}

/// A surface behind a paragraph, either constant or sampled in the frame's paint coordinates.
#[derive(Clone, Copy)]
pub(super) enum Surface<'a> {
    Flat(Option<Rgb>),
    Frame(FrameSurface<'a>),
}

/// Page-level clip and surface-fill indexes built once per page/story slice for O(1) lookups.
struct PageSurfaces {
    clips: Clips,
    cell_fills: CellFills,
    box_frames: BoxFrames,
}

impl PageSurfaces {
    fn from_items(doc: &Document, items: &[Placed]) -> Self {
        Self { clips: clipped_cells(items), cell_fills: cell_fills(items), box_frames: box_frames(doc, &[items]) }
    }

    fn from_page(doc: &Document, page: &Page) -> Self {
        let all = || page.header.iter().chain(&page.footer).chain(&page.items);
        Self { clips: clipped_cells(all()), cell_fills: cell_fills(all()), box_frames: box_frames(doc, &[&page.header, &page.footer, &page.items]) }
    }

    fn cell_surface<'a>(&'a self, story: StoryRef, path: &'a [u32]) -> CellSurface<'a> {
        let cells = self.cell_fills.get(&story).filter(|cells| cell_prefixes(path).any(|prefix| cells.contains_key(prefix)));
        CellSurface { cells, path }
    }

    /// Comment stories are laid out on white cards; text-box fills may layer over one another.
    fn story_surface(&self, doc: &Document, story: StoryRef, pos: (f32, f32), page_bg: Option<Rgb>) -> Surface<'_> {
        let StoryRef::Part(id) = story else { return Surface::Flat(page_bg) };
        if doc.parts.get(&id).is_some_and(|p| p.kind == wordcraft_doc::PartKind::Comment) {
            return Surface::Flat(Some(Rgb::WHITE));
        }
        let Some(frame) = self.box_frames.get(&id).and_then(|frames| nearest_frame(frames, pos)) else {
            return Surface::Flat(page_bg);
        };
        if let Some(Paint::Solid(color, alpha)) = frame.paint
            && alpha >= 1.0
        {
            return Surface::Flat(Some(color));
        }
        let mut ancestors = [None::<&BoxFrame>; wordcraft_doc::MAX_TEXT_BOX_DEPTH - 1];
        let mut current = frame;
        for i in 0..ancestors.len() {
            let Some(parent) = current.anchor.and_then(|(id, at)| nearest_frame(self.box_frames.get(&id)?, (at.x, at.y))) else { break };
            if std::ptr::eq(frame, parent) || ancestors[..i].iter().flatten().any(|&ancestor| std::ptr::eq(ancestor, parent)) {
                break;
            }
            ancestors[i] = Some(parent);
            current = parent;
        }
        if ancestors[0].is_none() {
            match frame.paint {
                None => return Surface::Flat(page_bg),
                Some(Paint::Solid(color, alpha)) => return Surface::Flat(composite(color, alpha, page_bg)),
                _ => {}
            }
        }
        Surface::Frame(FrameSurface { frame, ancestors, page_bg })
    }
}

fn cell_fills<'a>(items: impl IntoIterator<Item = &'a Placed>) -> CellFills {
    let mut fills = CellFills::new();
    for it in items {
        if let Placed::Cell { rect, covered: false, fill: Some(color), table, row, cell, story, .. } = it {
            let (Ok(r), Ok(c)) = (u32::try_from(*row), u32::try_from(*cell)) else { continue };
            let mut prefix = table.0.clone();
            prefix.extend([r, c]);
            let paint = (*rect, *color);
            fills
                .entry(*story)
                .or_default()
                .entry(prefix)
                .and_modify(|cell| cell.repeats.push(paint))
                .or_insert_with(|| CellPaints { first: paint, repeats: Vec::new() });
        }
    }
    fills
}

/// Clip children already use placement coordinates; the clip's turn is applied to both the
/// frame and its text when drawing them.
fn visit_box_objects<'a>(items: &'a [Placed], depth: usize, visit: &mut impl FnMut(&'a Placed)) {
    const MAX_CLIP_DEPTH: usize = 64;
    for it in items {
        match it {
            Placed::Object { text_box, group_boxes, .. } if text_box.is_some() || !group_boxes.is_empty() => visit(it),
            Placed::Clip { items, .. } if depth < MAX_CLIP_DEPTH => visit_box_objects(items, depth + 1, visit),
            _ => {}
        }
    }
}

fn box_frames(doc: &Document, slices: &[&[Placed]]) -> BoxFrames {
    let mut needed: HashMap<(StoryRef, &Path), HashMap<usize, Option<&InlineObject>>> = HashMap::new();
    for items in slices {
        visit_box_objects(items, 0, &mut |it| {
            if let Placed::Object { story, path, off, .. } = it {
                needed.entry((*story, path)).or_default().insert(*off, None);
            }
        });
    }
    if needed.is_empty() {
        return BoxFrames::new();
    }
    for ((story, path), offsets) in &mut needed {
        let Some(p) = doc.para(*story, path) else { continue };
        offsets.retain(|off, _| p.text.get(*off..).is_some_and(|tail| tail.starts_with(wordcraft_doc::para::OBJ)));
        let Some(last) = offsets.keys().max().copied() else { continue };
        let markers = p.text.char_indices().take_while(|(off, _)| *off <= last).filter(|(_, c)| *c == wordcraft_doc::para::OBJ);
        for ((off, _), obj) in markers.zip(&p.objects) {
            if let Some(slot) = offsets.get_mut(&off) {
                *slot = Some(obj);
            }
        }
    }
    let mut frames = BoxFrames::new();
    for items in slices {
        visit_box_objects(items, 0, &mut |it| {
            let Placed::Object { rect, spin, story, path, off, text_box, group_boxes, origin, .. } = it else { return };
            let obj = needed.get(&(*story, path)).and_then(|m| m.get(off)).copied().flatten();
            let anchor = match *story {
                StoryRef::Part(id) => Some((id, *origin)),
                StoryRef::Body => None,
            };
            if let Some(shown) = text_box {
                let paint = match obj {
                    Some(InlineObject::Shape { fill: Some(fill), .. }) => paint_for(fill, *rect),
                    _ => None,
                };
                frames.entry(*shown).or_default().push(BoxFrame { rect: *rect, paint, shape: *spin, text: text_box_spin(*spin), anchor });
            }
            if !group_boxes.is_empty()
                && let Some(obj @ InlineObject::Group { .. }) = obj
            {
                let fills = obj
                    .group_rects(rect.x, rect.y, rect.w, rect.h)
                    .into_iter()
                    .filter(|(_, c)| !c.frame().is_some_and(|(_, _, f)| f.hidden))
                    .filter_map(|(_, c)| {
                        let InlineObject::Shape { fill, float, story: Some(id), .. } = c else { return None };
                        doc.parts.get(id).is_some_and(|p| p.kind == wordcraft_doc::PartKind::TextBox).then_some((fill.as_ref(), float.spin()))
                    });
                for ((rel, shown), (fill, own)) in group_boxes.iter().zip(fills) {
                    let rect = Rect::new(rect.x + rel.x, rect.y + rel.y, rel.w, rel.h);
                    let paint = fill.and_then(|f| paint_for(f, rect));
                    let shape = own.within(*spin);
                    frames.entry(*shown).or_default().push(BoxFrame { rect, paint, shape, text: Spin::default(), anchor });
                }
            }
        });
    }
    frames
}

/// Composite a paint sample over the surface behind it, retaining it when the sample is transparent.
fn composite(color: Rgb, alpha: f32, under: Option<Rgb>) -> Option<Rgb> {
    if alpha <= 0.01 {
        return under;
    }
    if alpha >= 1.0 {
        return Some(color);
    }
    let under = under.unwrap_or(Rgb::WHITE);
    let blend = |fg: u8, bg: u8| (bg as f32 + (fg as f32 - bg as f32) * alpha).round().clamp(0.0, 255.0) as u8;
    Some(Rgb(blend(color.0, under.0), blend(color.1, under.1), blend(color.2, under.2)))
}

/// The area to clip a line at `path` of `story` to: its cell's, when that cell is clipped. Only
/// the cells holding the line are looked up, not every clipped cell on the page.
fn cell_clip(clips: &Clips, story: StoryRef, path: &[u32]) -> Option<Rect> {
    let cells = clips.get(&story)?;
    (0..=path.len())
        .filter_map(|n| {
            crate::work::steps(1);
            cells.get(path.get(..n)?)
        })
        .min_by_key(|(i, _)| *i)
        .map(|(_, r)| *r)
}

/// The text boxes among `items` whose text is warped (Text Effects › Transform, drawn bent): their
/// story, frame and warp. Empty, without a walk of the document, when none is.
fn warped_boxes(doc: &Document, items: &[Placed]) -> Vec<(u32, Rect, wordcraft_doc::wordart::TextWarp)> {
    // Keep only requested offsets. A page may show a few boxes from a much longer paragraph,
    // and several placements may share an offset or a text-box story.
    let mut needed: HashMap<_, HashMap<_, Option<&wordcraft_doc::wordart::TextWarp>>> = HashMap::new();
    for it in items {
        if let Placed::Object { story, path, off, text_box: Some(_), .. } = it {
            needed.entry((*story, path)).or_default().insert(*off, None);
        }
    }
    for ((story, path), offsets) in &mut needed {
        let Some(p) = doc.para(*story, path) else { continue };
        offsets.retain(|off, _| p.text.get(*off..).is_some_and(|tail| tail.starts_with(wordcraft_doc::para::OBJ)));
        let Some(last) = offsets.keys().max().copied() else { continue };
        // Stop at the last requested byte offset, including when it precedes a long run of
        // ordinary text. Pair markers and objects exactly as Paragraph::objects_with_offsets.
        let markers = p.text.char_indices().take_while(|(off, _)| *off <= last).filter(|(_, c)| *c == wordcraft_doc::para::OBJ);
        for ((off, _), object) in markers.zip(&p.objects) {
            if let Some(warp) = offsets.get_mut(&off)
                && let InlineObject::Shape { extra, .. } = object
            {
                *warp = extra.warp.as_ref().filter(|w| !w.is_plain());
            }
        }
    }
    items
        .iter()
        .filter_map(|it| {
            let Placed::Object { rect, story, path, off, text_box: Some(id), .. } = it else { return None };
            let warp = needed.get(&(*story, path))?.get(off)?.as_ref()?;
            Some((*id, *rect, (*warp).clone()))
        })
        .collect()
}

/// The text of a warped text box at `rect`: its lines' letters as outlines bent by `warp`, the
/// box's text stretched over the frame inside its margins (as WordArt is). Underlines, marks and
/// other decorations are left out; a warp that is drawn flat leaves the text as it is.
struct WarpedText<'doc, 'opts, 'lines, 'placed, 'authors, 'author_doc, 'surf> {
    doc: &'doc Document,
    lines: &'lines [&'placed Placed],
    rect: Rect,
    warp: &'lines wordcraft_doc::wordart::TextWarp,
    surfaces: &'surf PageSurfaces,
    opts: &'opts DisplayOptions,
    authors: &'authors Authors<'author_doc>,
    alpha: f32,
}

fn warped_text(input: WarpedText<'_, '_, '_, '_, '_, '_, '_>, out: &mut Vec<Draw>) {
    let WarpedText { doc, lines, rect, warp, surfaces, opts, authors, alpha } = input;
    let mut raw = Vec::new();
    for it in lines {
        item(doc, it, surfaces, opts, authors, alpha, &mut raw);
    }
    // The letters: runs with effects as they are, plain runs from their glyphs.
    let mut arts: Vec<(BezPath, Box<wordcraft_doc::wordart::TextEffects>, Rgb, f32)> = Vec::new();
    let mut hidden = Vec::new();
    for d in &raw {
        match d {
            Draw::Art { path, fx, color, alpha, .. } => arts.push((path.clone(), fx.clone(), *color, *alpha)),
            Draw::Glyphs { face, size, glyphs, color, alpha, synth_italic, .. } => {
                if *alpha > 0.0 {
                    arts.push((crate::wordart::glyph_path(face, *size, glyphs, *synth_italic), Box::default(), *color, *alpha));
                }
                let mut g = d.clone();
                if let Draw::Glyphs { alpha, .. } = &mut g {
                    *alpha = 0.0;
                }
                hidden.push(g);
            }
            _ => {}
        }
    }
    let src = arts.iter().filter_map(|(p, ..)| crate::wordart::path_box(p)).reduce(|a, b| a.union(b));
    let inset = Rect::new(rect.x + 7.2, rect.y + 3.6, (rect.w - 14.4).max(1.0), (rect.h - 7.2).max(1.0));
    let fitted = src.and_then(|b| crate::wordart::Warp::new(warp, inset, (b.height() / b.width().max(1e-3)) as f32).map(|w| (b, w)));
    let Some((src, w)) = fitted else {
        out.extend(raw);
        return;
    };
    for (path, fx, color, alpha) in arts {
        // No text background: the bent letters leave their highlight behind.
        out.push(Draw::Art { path: crate::wordart::warp_path(&path, src, &w), fx, color, alpha, text_bg: None });
    }
    out.extend(hidden);
}

/// The automatic colour of the bars beside changed lines.
pub const CHANGE_BAR: Rgb = Rgb(0x50, 0x50, 0x50);

/// Bars in the margin beside body lines with tracked insertions or deletions, or (when shown)
/// tracked formatting changes of their text, paragraph or paragraph mark.
fn change_bars(doc: &Document, page: &Page, items: &[Placed], m: &MarkupOptions, alpha: f32, out: &mut Vec<Draw>) {
    // Outside: the left margin, or the outer one of a right-hand page with mirrored margins.
    let right = match m.changed_lines {
        ChangeBar::Right => true,
        ChangeBar::Outside => doc.settings.mirror_margins && page.number % 2 == 1,
        _ => false,
    };
    let bx = if right { page.body.right() + 9.0 } else { page.body.x - 9.0 };
    let color = m.changed_lines_color.unwrap_or(CHANGE_BAR);
    for it in items {
        let Placed::Lines { story, path, para: pl, l0, l1, y, turn, .. } = it else { continue };
        if turn.is_turned() {
            continue;
        }
        let Some(first) = pl.lines.get(*l0) else { continue };
        let (text, fmt) = (m.insertions_deletions, m.formatting);
        let para = doc.para(*story, path);
        let mark_rev = para.is_some_and(|p| (text && (p.mark.ins.is_some() || p.mark.del.is_some())) || (fmt && p.mark.fmt_change.is_some()));
        // A paragraph whose own formatting changed is marked on every line.
        let para_fmt = fmt && para.is_some_and(|p| p.props.fmt_change.is_some());
        for li in *l0..*l1 {
            let Some(line) = pl.lines.get(li) else { continue };
            let changed = para_fmt
                || (line.c0..line.c1)
                    .filter_map(|k| pl.clusters.get(k).and_then(|c| pl.styles.get(c.style as usize)))
                    .any(|st| (text && (st.rc.ins.is_some() || st.rc.del.is_some())) || (fmt && st.rc.fmt.is_some()))
                || (mark_rev && line.end == LineEnd::Para);
            if changed {
                let top = y + (line.top - first.top);
                out.push(Draw::Line {
                    x0: bx,
                    y0: top,
                    x1: bx,
                    y1: top + line.height,
                    width: 0.75,
                    color,
                    stroke: Stroke::Solid,
                    alpha,
                    text_bg: None,
                });
            }
        }
    }
}

fn border_stroke(s: BorderStyle) -> Stroke {
    match s {
        BorderStyle::Dotted => Stroke::BorderDotted,
        BorderStyle::Dashed => Stroke::BorderDashed,
        BorderStyle::DotDash => Stroke::BorderDotDash,
        BorderStyle::Double => Stroke::Double,
        BorderStyle::Triple => Stroke::Triple,
        BorderStyle::Wave => Stroke::Wave,
        _ => Stroke::Solid,
    }
}

/// The width a border line is drawn at.
pub(crate) fn rule_width(b: &Border) -> f32 {
    if b.style == BorderStyle::Thick { b.width.max(1.5) } else { b.width.max(0.25) }
}

/// A border line from `(x0, y0)` to `(x1, y1)` (paragraph rules and character borders).
fn rule(x0: f32, y0: f32, x1: f32, y1: f32, b: &Border, auto_color: Rgb, alpha: f32) -> Draw {
    Draw::Line { x0, y0, x1, y1, width: rule_width(b), color: b.color.unwrap_or(auto_color), stroke: border_stroke(b.style), alpha, text_bg: None }
}

/// Split only where the automatic ink changes, keeping equal adjacent pieces as one stroke.
fn surface_rule(start: (f32, f32), end: (f32, f32), b: &Border, surface: FrameSurface<'_>, alpha: f32, out: &mut Vec<Draw>) {
    let point = |t: f32| match t {
        0.0 => start,
        1.0 => end,
        _ => ((end.0 - start.0).mul_add(t, start.0), (end.1 - start.1).mul_add(t, start.1)),
    };
    let ink = |t| text_color(&TextColor::Auto, surface.at(point(t)));
    let mut emit = |from, to, color| {
        let ((x0, y0), (x1, y1)) = (point(from), point(to));
        out.push(rule(x0, y0, x1, y1, b, color, alpha));
    };
    let (mut beginning, mut active) = (0.0, None);
    let mut start_segment = |t, color| {
        if let Some(previous) = active.replace(color)
            && previous != color
        {
            emit(beginning, t, previous);
            beginning = t;
        }
    };
    for pair in surface.contrast_breaks(start, end).windows(2) {
        let (a, z) = (pair[0], pair[1]);
        // Sample on either side of a stop, not on it: coincident stops can jump in colour.
        let inset = (z - a) * (8.0 * f32::EPSILON);
        let (mut left, mut right) = (a + inset, z - inset);
        let (lc, rc) = (ink(left), ink(right));
        start_segment(a, lc);
        if lc != rc {
            for _ in 0..14 {
                let mid = (left + right) * 0.5;
                if ink(mid) == lc {
                    left = mid;
                } else {
                    right = mid;
                }
            }
            start_segment((left + right) * 0.5, rc);
        }
    }
    if let Some(color) = active {
        emit(beginning, 1.0, color);
    }
}

/// One closed character-border group. Only the horizontal strokes change colour within it.
pub(super) fn char_box(b: &Border, spans: &[(Rgb, f32, f32)], last: (Rgb, f32, f32), (top, bottom): (f32, f32), alpha: f32, out: &mut Vec<Draw>) {
    let spans = || spans.iter().copied().chain(std::iter::once(last));
    let (left, lc) = spans().map(|(c, l, _)| (l, c)).min_by(|a, b| a.0.total_cmp(&b.0)).unwrap_or((last.1, last.0));
    let (right, rc) = spans().map(|(c, _, r)| (r, c)).max_by(|a, b| a.0.total_cmp(&b.0)).unwrap_or((last.2, last.0));
    let (l, r) = (left - b.space, right + b.space);
    // Extend the horizontal edges over half their outer side strokes to close the corners.
    let half = rule_width(b) * 0.5;
    for (color, x0, x1) in spans() {
        let x0 = if x0 == left { l - half } else { x0 };
        let x1 = if x1 == right { r + half } else { x1 };
        out.push(rule(x0, top, x1, top, b, color, alpha));
        out.push(rule(x0, bottom, x1, bottom, b, color, alpha));
    }
    out.push(rule(l, top, l, bottom, b, lc, alpha));
    out.push(rule(r, top, r, bottom, b, rc, alpha));
}

struct DisplayCtx<'a, 'author_doc> {
    doc: &'a Document,
    surfaces: &'a PageSurfaces,
    opts: &'a DisplayOptions,
    authors: &'a Authors<'author_doc>,
    alpha: f32,
}

fn item(doc: &Document, it: &Placed, surfaces: &PageSurfaces, opts: &DisplayOptions, authors: &Authors, alpha: f32, out: &mut Vec<Draw>) {
    item_in(&DisplayCtx { doc, surfaces, opts, authors, alpha }, it, Spin::default(), out)
}

/// [`item`] drawn inside the turn `outer` (a turned Drawing Canvas's members): a shape's
/// effects follow all the turns it is drawn inside.
fn item_in(ctx: &DisplayCtx<'_, '_>, it: &Placed, outer: Spin, out: &mut Vec<Draw>) {
    let DisplayCtx { doc, surfaces, opts, authors, alpha } = *ctx;
    match it {
        Placed::Fill { rect, color } => out.push(Draw::Fill { rect: *rect, color: *color, alpha, text_bg: false }),
        Placed::Rule { x0, y0, x1, y1, border, surface } => {
            let (start, end) = ((*x0, *y0), (*x1, *y1));
            let pos = ((x0 + x1) * 0.5, (y0 + y1) * 0.5);
            let background = if let Some(color) = border.color.or(surface.fill) {
                Surface::Flat(Some(color))
            } else {
                let page_bg = opts.page_background(doc);
                surface.story.map_or(Surface::Flat(page_bg), |story| surfaces.story_surface(doc, story, pos, page_bg))
            };
            match background {
                Surface::Flat(bg) => out.push(rule(*x0, *y0, *x1, *y1, border, text_color(&TextColor::Auto, bg), alpha)),
                Surface::Frame(frame) => surface_rule(start, end, border, frame, alpha, out),
            }
        }
        Placed::Image { rect, media, crop, spin, fx, .. } => {
            let alpha = alpha * fx.opacity();
            spun(
                *spin,
                *rect,
                vec![Draw::Image {
                    rect: *rect,
                    media: media.clone(),
                    crop: *crop,
                    link: None,
                    alpha,
                    alt: String::new(),
                    fx: *fx,
                    decorative: false,
                }],
                out,
            )
        }
        Placed::Shape { rect, kind, fill, stroke, stroke_width, effects, freeform, spin, extra, .. } => {
            let mut items = Vec::new();
            let fx = effects_in(*effects, spin.within(outer));
            shape_draws(
                *rect,
                &ShapeLook {
                    kind: *kind,
                    fill: fill.as_ref(),
                    stroke: *stroke,
                    stroke_width: *stroke_width,
                    effects: fx,
                    freeform: freeform.as_deref(),
                    extra,
                },
                opts,
                &mut items,
            );
            spun(*spin, *rect, items, out)
        }
        Placed::Graphic { rect, graphic, spin, .. } => spun(*spin, *rect, graphic_draws(doc, graphic, *rect, alpha), out),
        Placed::Clip { rect, spin, items } => {
            let mut inner = Vec::new();
            for it in items {
                item_in(ctx, it, spin.within(outer), &mut inner);
            }
            spun(*spin, *rect, vec![Draw::Clip { rect: *rect, items: inner }], out)
        }
        Placed::Cell { .. } | Placed::Object { .. } => {}
        Placed::Lines { story, path, para, l0, l1, x, y, turn, shade } if turn.is_turned() => {
            let page_bg = opts.page_background(doc);
            let cell_bg = surfaces.cell_surface(*story, &path.0);
            let outer_bg = surfaces.story_surface(doc, *story, (*x, *y), page_bg);
            let mut items = Vec::new();
            lines(
                LineRender {
                    doc,
                    story: *story,
                    path,
                    pl: para,
                    range: *l0..*l1,
                    origin: (0.0, 0.0),
                    placement: (*x, *y, *turn),
                    opts,
                    authors,
                    alpha,
                    down: *turn == TextDirection::Down,
                    shade: *shade,
                    cell_bg,
                    outer_bg,
                },
                &mut items,
            );
            // Link areas are axis-aligned page rectangles: turned text gets none.
            for d in &mut items {
                if let Draw::Glyphs { link, .. } = d {
                    *link = None;
                }
            }
            if *turn == TextDirection::Down {
                items = upright_east_asian(items);
            }
            out.push(Draw::Turned { x: *x, y: *y, turn: *turn, items });
        }
        Placed::Lines { story, path, para, l0, l1, x, y, shade, .. } => {
            let page_bg = opts.page_background(doc);
            let cell_bg = surfaces.cell_surface(*story, &path.0);
            let outer_bg = surfaces.story_surface(doc, *story, (*x, *y), page_bg);
            lines(
                LineRender {
                    doc,
                    story: *story,
                    path,
                    pl: para,
                    range: *l0..*l1,
                    origin: (*x, *y),
                    placement: (0.0, 0.0, TextDirection::Horizontal),
                    opts,
                    authors,
                    alpha,
                    down: false,
                    shade: *shade,
                    cell_bg,
                    outer_bg,
                },
                out,
            )
        }
    }
}

#[cfg(test)]
mod tests_clips {
    use super::*;
    use wordcraft_doc::Path as DocPath;

    /// A cell whose area is told apart by `x`.
    fn cell(story: StoryRef, table: Vec<u32>, row: usize, cell: usize, clip: bool, x: f32) -> Placed {
        Placed::Cell { rect: Rect::new(x, 0.0, 1.0, 1.0), covered: false, table: DocPath(table), row, cell, story, clip, fill: None }
    }

    /// Which cell (by its `x`) clips a line at `path` of `story`.
    fn found(clips: &Clips, story: StoryRef, path: &[u32]) -> Option<f32> {
        cell_clip(clips, story, path).map(|r| r.x)
    }

    /// A line in a cell cut off at its edge is drawn with that cell's clip, found by path in an
    /// index built once per page: every line used to look through every clipped cell on the page,
    /// so a page of exact-height rows cost lines x cells.
    #[test]
    fn a_line_finds_its_clipped_cell_by_path() {
        let mut page = Page {
            items: vec![cell(StoryRef::Body, vec![0], 0, 1, false, 1.0), cell(StoryRef::Body, vec![2], 1, 0, true, 2.0)],
            ..Default::default()
        };
        // A nested clipped cell inside the second one; the outer one comes first in the page.
        page.items.push(cell(StoryRef::Body, vec![2, 1, 0, 3], 0, 0, true, 3.0));
        page.footer.push(cell(StoryRef::Part(7), vec![0], 0, 0, true, 4.0));
        // The page's cells in header, footer, items order, as the PDF export and layout see them.
        let all: Vec<Placed> = page.header.iter().chain(&page.footer).chain(&page.items).cloned().collect();
        let clips = clipped_cells(&all);
        assert_eq!(found(&clips, StoryRef::Body, &[2, 1, 0, 0]), Some(2.0));
        assert_eq!(found(&clips, StoryRef::Body, &[2, 1, 0, 3, 0, 0, 1]), Some(2.0), "the first cell in page order wins, as in layout");
        assert_eq!(found(&clips, StoryRef::Body, &[0, 0, 1, 0]), None, "that cell isn't clipped");
        assert_eq!(found(&clips, StoryRef::Body, &[2, 0, 0, 0]), None, "another row");
        assert_eq!(found(&clips, StoryRef::Part(7), &[0, 0, 0, 2]), Some(4.0));
        assert_eq!(found(&clips, StoryRef::Body, &[0, 0, 0, 2]), None, "another story");
    }

    /// Thousands of clipped cells and as many lines: a lookup each, not a pass over the cells each.
    #[test]
    fn looking_up_many_clipped_cells_takes_linear_time() {
        let make = |n: usize| (0..n).map(|r| cell(StoryRef::Body, vec![0], r, 0, true, r as f32)).collect::<Vec<_>>();
        crate::tests::linear::assert_linear_steps("clip lookups", 1000, make, |cells| {
            let clips = clipped_cells(cells);
            let hits = (0..cells.len() as u32).filter(|r| cell_clip(&clips, StoryRef::Body, &[0, *r, 0, 0]).is_some()).count();
            assert_eq!(hits, cells.len());
        });
    }
}

#[cfg(test)]
mod tests_warp_lookups {
    use super::*;
    use wordcraft_doc::para::{OBJ, ShapeKind};
    use wordcraft_doc::wordart::TextWarp;
    use wordcraft_doc::{Block, CharProps, Paragraph, Path};

    fn shape(warp: Option<TextWarp>) -> InlineObject {
        InlineObject::Shape {
            kind: ShapeKind::Rectangle,
            w: 100.0,
            h: 30.0,
            fill: None,
            stroke: None,
            stroke_width: 0.0,
            float: Default::default(),
            story: Some(7),
            freeform: None,
            effects: Default::default(),
            extra: wordcraft_doc::connector::ShapeExtra { warp, ..Default::default() },
        }
    }

    fn placed(story: StoryRef, path: Path, off: usize, id: Option<u32>) -> Placed {
        Placed::Object {
            rect: Rect::new(off as f32, 2.0, 100.0, 30.0),
            spin: Default::default(),
            story,
            path,
            off,
            text_box: id,
            wrap: Default::default(),
            origin: Default::default(),
            group_boxes: Vec::new(),
        }
    }

    #[test]
    fn text_box_warp_lookups_preserve_item_order_and_missing_objects() {
        let arch = TextWarp::new("textArchUp").unwrap();
        let wave = TextWarp::new("textWave1").unwrap();
        let objects = vec![
            InlineObject::BookmarkStart { name: "original".into() },
            shape(None),
            shape(TextWarp::new("textPlain")),
            shape(Some(arch.clone())),
            InlineObject::FieldEnd,
            shape(Some(wave.clone())),
        ];
        let mut p = Paragraph::new();
        p.text = format!("é{}λ", OBJ.to_string().repeat(objects.len() + 1));
        p.runs = vec![wordcraft_doc::para::Run { len: p.text.len(), props: CharProps::default() }];
        p.objects = objects;
        let mut d = Document::from_text("");
        d.body = vec![Block::Para(p).into()];
        let item = |index, id| placed(StoryRef::Body, Path::top(0), 2 + index * OBJ.len_utf8(), id);
        let items = vec![
            item(5, Some(11)),
            item(0, Some(8)),
            item(1, Some(9)),
            item(2, Some(10)),
            item(3, Some(11)),
            item(3, Some(12)),
            item(5, None),
            item(6, Some(13)),
            placed(StoryRef::Body, Path::top(0), 3, Some(14)),
            placed(StoryRef::Body, Path::top(0), 0, Some(14)),
            placed(StoryRef::Body, Path::top(1), 2, Some(14)),
            placed(StoryRef::Part(7), Path::top(0), 2, Some(14)),
        ];
        let got = warped_boxes(&d, &items);
        assert_eq!(
            got,
            vec![
                (11, Rect::new(17.0, 2.0, 100.0, 30.0), wave),
                (11, Rect::new(11.0, 2.0, 100.0, 30.0), arch.clone()),
                (12, Rect::new(11.0, 2.0, 100.0, 30.0), arch)
            ]
        );
        // Extra stored objects without a matching marker are not addressable.
        let p = d.para_mut(StoryRef::Body, &Path::top(0)).unwrap();
        p.text.truncate(2 + 4 * OBJ.len_utf8());
        assert_eq!(warped_boxes(&d, &items), got[1..]);
        assert!(warped_boxes(&d, &[]).is_empty());
    }

    #[test]
    fn text_box_warp_lookups_keep_paragraph_and_story_keys_separate() {
        let presets = ["textArchUp", "textWave1", "textArchDown", "textSlantUp"];
        let para = |preset| {
            let mut p = Paragraph::new();
            p.text = OBJ.to_string();
            p.runs = vec![wordcraft_doc::para::Run { len: p.text.len(), props: CharProps::default() }];
            p.objects = vec![shape(TextWarp::new(preset))];
            p
        };
        let mut d = Document::from_text("");
        d.body = vec![Block::Para(para(presets[0])).into(), Block::Para(para(presets[1])).into()];
        let mut table = wordcraft_doc::Table::new(1, 1, 100.0);
        table.rows[0].cells[0].blocks = vec![Block::Para(para(presets[2])).into()];
        d.body.push(Block::Table(table).into());
        let id = d.add_part(wordcraft_doc::PartKind::Header, vec![Block::Para(para(presets[3])).into()]);
        let items = vec![
            placed(StoryRef::Body, Path::top(0), 0, Some(1)),
            placed(StoryRef::Body, Path::top(1), 0, Some(1)),
            placed(StoryRef::Body, Path(vec![2, 0, 0, 0]), 0, Some(1)),
            placed(StoryRef::Part(id), Path::top(0), 0, Some(1)),
        ];
        assert_eq!(warped_boxes(&d, &items), presets.map(|p| (1, Rect::new(0.0, 2.0, 100.0, 30.0), TextWarp::new(p).unwrap())));
    }

    /// #3614: deciding whether text boxes have a warp is part of every page repaint,
    /// including pages whose boxes are all plain. Measure discovery without shaping text.
    #[test]
    #[ignore = "performance regression; run explicitly"]
    fn text_box_warp_lookups_do_not_rescan_the_paragraph_prefix() {
        let make = |n: usize| {
            let mut objects = Vec::new();
            let mut items = Vec::new();
            for i in 0..n {
                objects.extend((0..16).map(|_| InlineObject::BookmarkEnd { name: "padding".into() }));
                items.push(placed(StoryRef::Body, Path::top(0), objects.len() * OBJ.len_utf8(), Some(i as u32)));
                objects.push(shape(None));
            }
            let mut p = Paragraph::new();
            p.text = OBJ.to_string().repeat(objects.len());
            p.runs = vec![wordcraft_doc::para::Run { len: p.text.len(), props: CharProps::default() }];
            p.objects = objects;
            let mut d = Document::from_text("");
            d.body = vec![Block::Para(p).into()];
            (d, items)
        };
        let (small, big) = (make(500), make(4000));
        let scan = |(doc, items): &(Document, Vec<Placed>)| assert!(std::hint::black_box(warped_boxes(doc, items)).is_empty());
        let (a, b, ratio) = crate::tests::cost_ratio(8, || scan(&small), || scan(&big));
        eprintln!("text-box warp discovery: {a:.6}s -> {b:.6}s, {ratio:.2}x for 8x boxes");
        assert!(ratio < 24.0, "text-box warp discovery rescanned paragraph prefixes: {ratio:.2}x");
    }

    /// #3614: an invalid request must not extend the prefix walk into unrelated trailing text.
    #[test]
    #[ignore = "performance regression; run explicitly"]
    fn text_box_warp_lookups_stop_at_the_last_valid_requested_offset() {
        let make = |suffix: usize| {
            let mut p = Paragraph::new();
            p.text = format!("{OBJ}{}", "x".repeat(suffix));
            p.runs = vec![wordcraft_doc::para::Run { len: p.text.len(), props: CharProps::default() }];
            p.objects = vec![shape(TextWarp::new("textArchUp"))];
            let mut d = Document::from_text("");
            d.body = vec![Block::Para(p).into()];
            d
        };
        let (short, long) = (make(0), make(1_000_000));
        let items = vec![
            placed(StoryRef::Body, Path::top(0), 0, Some(7)),
            placed(StoryRef::Body, Path::top(0), usize::MAX, Some(8)),
            placed(StoryRef::Body, Path::top(0), 1, Some(9)),
            placed(StoryRef::Body, Path::top(0), OBJ.len_utf8(), Some(10)),
        ];
        let expected = vec![(7, Rect::new(0.0, 2.0, 100.0, 30.0), TextWarp::new("textArchUp").unwrap())];
        assert_eq!(warped_boxes(&short, &items), expected);
        assert_eq!(warped_boxes(&long, &items), expected);
        let scan = |doc: &Document| {
            for _ in 0..1000 {
                std::hint::black_box(warped_boxes(doc, &items));
            }
        };
        let (a, b, _) = crate::tests::cost_ratio(1, || scan(&short), || scan(&long));
        eprintln!("text-box warp suffix: {a:.6}s -> {b:.6}s for 1000 calls with one million trailing bytes");
        assert!(b <= a * 8.0 + 0.005, "text-box warp lookup scanned the suffix: {a:.6}s -> {b:.6}s");
    }
}

#[cfg(test)]
mod tests_frame_surfaces {
    use super::{Border, BoxFrame, Document, Draw, PageSurfaces, Paint, Point, Rect, Rgb, Spin, StoryRef, Surface, surface_rule};

    #[test]
    fn inherited_rule_stops_at_its_linked_anchor_frame() {
        let frame = |x, paint, anchor| BoxFrame { rect: Rect::new(x, 0.0, 50.0, 35.0), paint, shape: Spin::default(), text: Spin::default(), anchor };
        let mut surfaces = PageSurfaces::from_items(&Document::new(), &[]);
        surfaces.box_frames.insert(1, vec![frame(0.0, Some(Paint::solid(Rgb::WHITE)), None), frame(50.0, Some(Paint::solid(Rgb::WHITE)), None)]);
        surfaces.box_frames.insert(2, vec![frame(25.0, None, Some((1, Point::new(25.0, 10.0))))]);
        let from = (30.0, 10.0);
        let to = (70.0, 10.0);
        let navy = Rgb(0, 18, 54);
        let Surface::Frame(background) = surfaces.story_surface(&Document::new(), StoryRef::Part(2), from, Some(navy)) else {
            panic!("the rule crosses from the enclosing frame onto the page");
        };
        let mut draws = Vec::new();
        surface_rule(from, to, &Border::single(0.5), background, 1.0, &mut draws);
        let [Draw::Line { x0, x1, color: Rgb::BLACK, .. }, Draw::Line { x0: join, x1: right, color: Rgb::WHITE, .. }] = draws.as_slice() else {
            panic!("expected a dark rule on the anchor frame and a light rule beyond it: {draws:?}");
        };
        assert_eq!((*x0, *x1, *join, *right), (from.0, 50.0, 50.0, to.0));
    }
}
