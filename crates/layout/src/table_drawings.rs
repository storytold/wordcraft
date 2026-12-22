//! Which part of a split table row its drawings go to ([`crate::table::split_row`]).
use std::collections::BTreeMap;

use wordcraft_doc::StoryRef;
use wordcraft_doc::para::Wrap;
use wordcraft_geom::{Rect, Spin};

use crate::Placed;
use crate::para::ClKind;

/// How deep text boxes inside text boxes are followed out to the one in the cell's own text.
const MAX_BOX_DEPTH: usize = 16;

/// Where a drawing of a split row goes.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Fate {
    /// It stays above the cut.
    pub(crate) stays: bool,
    /// Its top as drawn.
    pub(crate) top: f32,
    /// Its bottom as drawn.
    pub(crate) bottom: f32,
}

/// The room of a split row's part left on the page, from the row's top.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Room {
    /// Where text ends.
    pub(crate) limit: f32,
    /// How far down a turned drawing may be drawn (see [`crate::table::split_row`]).
    pub(crate) paper: f32,
}

impl Room {
    /// A drawing in `rect`, turned by `spin`, stays when its frame or its turned bounds end above
    /// the cut. Word keeps a drawing on the page of its anchor whatever its size and turn (measured
    /// in modes 14 and 15), so the smaller of the two counts. It moves on where it would be drawn
    /// past `paper`, unless it is too tall for any page.
    fn fate(self, rect: Rect, spin: Spin) -> Fate {
        let drawn = if spin.is_identity() { rect } else { spin.bounds(rect) };
        let fits = rect.bottom().min(drawn.bottom()) <= self.limit + 0.01;
        let on_paper = drawn.bottom() <= self.paper + 0.01 || drawn.h > self.paper;
        Fate { stays: fits && on_paper, top: drawn.y, bottom: drawn.bottom() }
    }
}

/// Where each of a cell's `items` goes that a drawing decides, `None` for the others: pictures,
/// shapes and their areas, and everything in a turned text box or group, which goes with it (the
/// text is drawn turned with its box, so it can't be on another page). A turned drawing in line
/// with the text goes with its line; `splits` has the first line of each paragraph that moves on.
pub(crate) fn drawing_fates(items: &[Placed], splits: &[usize], room: Room) -> Vec<Option<Fate>> {
    let turned = Turned::new(items);
    let owners = turned.as_ref().map(Turned::owners);
    let own = |it: &Placed| match it {
        Placed::Image { rect, spin, .. }
        | Placed::Shape { rect, spin, .. }
        | Placed::Graphic { rect, spin, .. }
        | Placed::Clip { rect, spin, .. }
        | Placed::Object { rect, spin, .. } => Some(room.fate(*rect, *spin)),
        _ => None,
    };
    let lines = turned.as_ref().map(|t| t.inline_lines(splits, room.limit)).unwrap_or_default();
    items
        .iter()
        .enumerate()
        .map(|(k, it)| {
            let owner = owners.as_ref().and_then(|o| o.get(k)).copied().flatten();
            let decides = owner.and_then(|o| items.get(o)).unwrap_or(it);
            object_key(decides).and_then(|key| lines.get(&key)).copied().or_else(|| own(decides))
        })
        .collect()
}

/// An object: its story, paragraph and offset.
type ObjectKey<'a> = (StoryRef, &'a [u32], usize);

fn object_key(it: &Placed) -> Option<ObjectKey<'_>> {
    match it {
        Placed::Object { story, path, off, .. } | Placed::Image { story, path, off, .. } | Placed::Graphic { story, path, off, .. } => {
            Some((*story, path.0.as_slice(), *off))
        }
        Placed::Shape { object: Some(at), .. } => Some((at.story, at.path.0.as_slice(), at.off)),
        _ => None,
    }
}

/// The story an item is in and its top left corner.
fn place_of(it: &Placed) -> Option<(StoryRef, f32, f32)> {
    match it {
        Placed::Lines { story, x, y, .. } => Some((*story, *x, *y)),
        Placed::Cell { story, rect, .. }
        | Placed::Image { story, rect, .. }
        | Placed::Graphic { story, rect, .. }
        | Placed::Object { story, rect, .. } => Some((*story, rect.x, rect.y)),
        Placed::Shape { object: Some(at), rect, .. } => Some((at.story, rect.x, rect.y)),
        _ => None,
    }
}

/// A cell's turned objects.
struct Turned<'a> {
    items: &'a [Placed],
    /// The turned objects' items.
    objects: BTreeMap<ObjectKey<'a>, usize>,
    /// The text boxes by the story they show: the object's item and the box's frame.
    boxes: BTreeMap<u32, Vec<(usize, Rect)>>,
}

impl<'a> Turned<'a> {
    /// `None` when nothing is turned.
    fn new(items: &'a [Placed]) -> Option<Self> {
        let mut turned = Turned { items, objects: BTreeMap::new(), boxes: BTreeMap::new() };
        for (k, it) in items.iter().enumerate() {
            let Placed::Object { rect, spin, text_box, group_boxes, .. } = it else { continue };
            if !spin.is_identity()
                && let Some(key) = object_key(it)
            {
                turned.objects.insert(key, k);
            }
            let frames = group_boxes.iter().map(|(r, id)| (*id, Rect::new(rect.x + r.x, rect.y + r.y, r.w, r.h)));
            for (id, frame) in text_box.map(|id| (id, *rect)).into_iter().chain(frames) {
                turned.boxes.entry(id).or_default().push((k, frame));
            }
        }
        (!turned.objects.is_empty()).then_some(turned)
    }

    /// The turned object each item goes with (its item).
    fn owners(&self) -> Vec<Option<usize>> {
        let mut owners: Vec<Option<usize>> = (0..self.items.len()).map(|k| self.owner(k)).collect();
        // Shading and borders of a box's text stand beside it and name no story.
        let mut last = None;
        for k in 0..self.items.len() {
            last = self.beside(k, last, &mut owners);
        }
        for k in (0..self.items.len()).rev() {
            last = self.beside(k, last, &mut owners);
        }
        owners
    }

    /// Give item `k` to `next`, the owner of the item beside it, when it is shading or a border
    /// in that object's frame. Returns the owner for the item after it.
    fn beside(&self, k: usize, next: Option<usize>, owners: &mut [Option<usize>]) -> Option<usize> {
        let owner = owners.get_mut(k)?;
        let (x0, y0, x1, y1) = match self.items.get(k)? {
            Placed::Fill { rect, .. } => (rect.x, rect.y, rect.right(), rect.bottom()),
            Placed::Rule { x0, y0, x1, y1, .. } => (x0.min(*x1), y0.min(*y1), x0.max(*x1), y0.max(*y1)),
            _ => return *owner,
        };
        if owner.is_none()
            && let Some(Placed::Object { rect, .. }) = next.and_then(|o| self.items.get(o))
        {
            let frame = rect.expand(1.0);
            if x0 >= frame.x && x1 <= frame.right() && y0 >= frame.y && y1 <= frame.bottom() {
                *owner = next;
            }
        }
        *owner
    }

    /// The outermost turned object item `k` is part of.
    fn owner(&self, k: usize) -> Option<usize> {
        let mut found = None;
        let mut at = k;
        for _ in 0..MAX_BOX_DEPTH {
            let it = self.items.get(at)?;
            if let Some(&own) = object_key(it).and_then(|key| self.objects.get(&key)) {
                found = Some(own);
            }
            let Some((StoryRef::Part(id), x, y)) = place_of(it) else { break };
            // Linked boxes show one story: the box it is in, or the nearest one.
            let away = |r: &Rect| {
                let dx = (r.x - x).max(x - r.right()).max(0.0);
                let dy = (r.y - y).max(y - r.bottom()).max(0.0);
                dx * dx + dy * dy
            };
            let Some((outer, _)) = self.boxes.get(&id).and_then(|b| b.iter().min_by(|a, b| away(&a.1).total_cmp(&away(&b.1)))) else { break };
            if *outer == at {
                break;
            }
            at = *outer;
        }
        found
    }

    /// The turned objects in line with the text, each with where its line goes.
    fn inline_lines(&self, splits: &[usize], limit: f32) -> BTreeMap<ObjectKey<'a>, Fate> {
        let mut fates = BTreeMap::new();
        let inline = |k: &usize| matches!(self.items.get(*k), Some(Placed::Object { wrap: Wrap::Inline, .. }));
        if !self.objects.values().any(inline) {
            return fates;
        }
        for (it, &split) in self.items.iter().zip(splits) {
            let Placed::Lines { story, path, para, l0, l1, y, .. } = it else { continue };
            let base = para.lines.get(*l0).map_or(0.0, |l| l.top);
            for (li, line) in para.lines.iter().enumerate().take(*l1).skip(*l0) {
                for c in para.clusters.get(line.c0..line.c1).unwrap_or(&[]).iter().filter(|c| matches!(c.kind, ClKind::Object(_))) {
                    let key = (*story, path.0.as_slice(), c.start);
                    if !self.objects.get(&key).is_some_and(inline) {
                        continue;
                    }
                    let fate = match it.turned_bounds() {
                        // Turned text moves as a whole.
                        Some(r) => Fate { stays: r.bottom() <= limit + 0.01, top: r.y, bottom: r.bottom() },
                        None => Fate { stays: li < split, top: y + line.top - base, bottom: y + line.top - base + line.height },
                    };
                    fates.insert(key, fate);
                }
            }
        }
        fates
    }
}
