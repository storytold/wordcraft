//! Which part of a split table row its drawings go to ([`crate::table::split_row`]).
use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;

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

/// Where the drawings of a cell go, and all they hold.
#[derive(Default)]
pub(crate) struct Fates {
    /// By item, `None` for those no drawing decides (the text, shading and borders of the cell).
    pub(crate) items: Vec<Option<Fate>>,
    /// The areas of the groups with members on both sides of the cut, by item: they are on both
    /// pages, each with the text boxes there. Whether each text box of the group stays.
    pub(crate) parted: BTreeMap<usize, Vec<bool>>,
}

/// Where each of a cell's `items` goes that a drawing decides: pictures, shapes and their areas, and
/// everything in a text box, which goes with its box. A turned group and a Drawing Canvas go as a
/// whole, the members of another group each by itself. What is in line with the text goes with
/// its line; `splits` has the first line of each paragraph that moves on. `content` is the range
/// of the cell's content in `items`: after it come the cell's own borders.
pub(crate) fn drawing_fates(items: &[Placed], content: Range<usize>, splits: &[usize], room: Room) -> Fates {
    let Some(objects) = Objects::new(items) else {
        return Fates { items: items.iter().map(|it| own_fate(it, room)).collect(), parted: BTreeMap::new() };
    };
    let held = objects.held(content);
    let lines = objects.inline_lines(splits, room.limit);
    let mut fates: Vec<Option<Fate>> = items
        .iter()
        .zip(&held)
        .map(|(it, held)| {
            let Some(held) = held else { return own_fate(it, room) };
            let object = items.get(held.object)?;
            if let Some(line) = object_key(object).and_then(|key| lines.get(&key)) {
                return Some(*line);
            }
            if objects.whole(held.object) {
                return own_fate(object, room);
            }
            match held.frame {
                Some(frame) => Some(room.fate(frame, objects.member_spin(held.object, &frame))),
                None => own_fate(it, room),
            }
        })
        .collect();
    let parted = objects.areas(&held, &mut fates, room);
    Fates { items: fates, parted }
}

/// Which of a cell's `items` are in a text box: they say nothing about the cell's own text. Empty
/// when none are.
pub(crate) fn in_text_boxes(items: &[Placed]) -> Vec<bool> {
    match Objects::new(items) {
        Some(objects) if !objects.boxes.is_empty() => (0..items.len()).map(|k| objects.holder(k).is_some_and(|held| held.frame.is_some())).collect(),
        _ => Vec::new(),
    }
}

/// Where a drawing or its area goes by its own frame.
fn own_fate(it: &Placed, room: Room) -> Option<Fate> {
    match it {
        Placed::Image { rect, spin, .. }
        | Placed::Shape { rect, spin, .. }
        | Placed::Graphic { rect, spin, .. }
        | Placed::Clip { rect, spin, .. }
        | Placed::Object { rect, spin, .. } => Some(room.fate(*rect, *spin)),
        _ => None,
    }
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

/// What an item of a cell is part of.
#[derive(Clone, Copy)]
struct Held {
    /// The item of the object's area: the outermost one, in the cell's own text.
    object: usize,
    /// The frame of that object's text box the item is in, `None` for what the object draws itself.
    frame: Option<Rect>,
}

/// A cell's objects.
struct Objects<'a> {
    items: &'a [Placed],
    /// The items of the objects' areas.
    areas: BTreeMap<ObjectKey<'a>, usize>,
    /// The text boxes by the story they show: the item of the object's area and the box's frame.
    boxes: BTreeMap<u32, Vec<(usize, Rect)>>,
    /// The Drawing Canvases.
    canvases: BTreeSet<ObjectKey<'a>>,
    /// The turned members of groups that aren't turned themselves.
    turned_members: BTreeMap<ObjectKey<'a>, Vec<(Rect, Spin)>>,
}

impl<'a> Objects<'a> {
    /// `None` when there are none.
    fn new(items: &'a [Placed]) -> Option<Self> {
        let mut objects =
            Objects { items, areas: BTreeMap::new(), boxes: BTreeMap::new(), canvases: BTreeSet::new(), turned_members: BTreeMap::new() };
        for (k, it) in items.iter().enumerate() {
            let key = object_key(it);
            match it {
                Placed::Object { rect, text_box, group_boxes, .. } => {
                    objects.areas.extend(key.map(|key| (key, k)));
                    let frames = group_boxes.iter().map(|(r, id)| (*id, Rect::new(rect.x + r.x, rect.y + r.y, r.w, r.h)));
                    for (id, frame) in text_box.map(|id| (id, *rect)).into_iter().chain(frames) {
                        objects.boxes.entry(id).or_default().push((k, frame));
                    }
                }
                // Its members come clipped to its frame, after its background.
                Placed::Clip { .. } if objects.is_canvas(k) => {
                    objects.canvases.extend(k.checked_sub(1).and_then(|b| object_key(items.get(b)?)));
                }
                Placed::Shape { rect, spin, .. } if !spin.is_identity() => {
                    if let Some(key) = key {
                        objects.turned_members.entry(key).or_default().push((*rect, *spin));
                    }
                }
                _ => {}
            }
        }
        (!objects.areas.is_empty()).then_some(objects)
    }

    /// Whether item `k` clips a Drawing Canvas's members, not a cell's background picture: it comes
    /// after the canvas's background, as big and turned as that.
    fn is_canvas(&self, k: usize) -> bool {
        let (Some(Placed::Shape { rect: back, spin: turn, .. }), Some(Placed::Clip { rect, spin, .. })) =
            (k.checked_sub(1).and_then(|b| self.items.get(b)), self.items.get(k))
        else {
            return false;
        };
        back == rect && turn == spin
    }

    /// Whether the object at item `k` goes to one page as a whole: a turned one, a canvas.
    fn whole(&self, k: usize) -> bool {
        let Some(it @ Placed::Object { spin, .. }) = self.items.get(k) else { return false };
        !spin.is_identity() || object_key(it).is_some_and(|key| self.canvases.contains(&key))
    }

    /// How the text box in `frame` of the object at item `k` is turned in it.
    fn member_spin(&self, k: usize, frame: &Rect) -> Spin {
        let near = |a: f32, b: f32| (a - b).abs() < 0.05;
        self.items
            .get(k)
            .and_then(object_key)
            .and_then(|key| self.turned_members.get(&key))
            .and_then(|m| m.iter().find(|(r, _)| near(r.x, frame.x) && near(r.y, frame.y) && near(r.w, frame.w) && near(r.h, frame.h)))
            .map(|(_, spin)| *spin)
            .unwrap_or_default()
    }

    /// What each item is part of. `content`: as for [`drawing_fates`].
    fn held(&self, content: Range<usize>) -> Vec<Option<Held>> {
        let mut held: Vec<Option<Held>> = (0..self.items.len()).map(|k| self.holder(k)).collect();
        // A canvas's members, and the borders and shading of a box's text, name no story. The
        // members come after the canvas's background, the borders of a paragraph after its lines
        // and its shading before them.
        let mut last: Option<Held> = None;
        for k in content.clone() {
            let (Some(it), Some(own)) = (self.items.get(k), held.get_mut(k)) else { break };
            let follows = match it {
                Placed::Clip { .. } => self.is_canvas(k),
                Placed::Rule { .. } => last.is_some_and(|h| h.frame.is_some()),
                _ => false,
            };
            if own.is_none() && follows {
                *own = last;
            }
            last = *own;
        }
        last = None;
        for k in content.rev() {
            let (Some(it), Some(own)) = (self.items.get(k), held.get_mut(k)) else { continue };
            if own.is_none() && matches!(it, Placed::Fill { .. } | Placed::Rule { .. }) {
                *own = last.filter(|h| h.frame.is_some());
            }
            last = *own;
        }
        held
    }

    /// What item `k` is part of, by the story and paragraph it names.
    fn holder(&self, k: usize) -> Option<Held> {
        let (mut at, mut frame) = (k, None);
        for _ in 0..MAX_BOX_DEPTH {
            let Some((StoryRef::Part(id), x, y)) = self.items.get(at).and_then(place_of) else { break };
            // Linked boxes show one story: the box it is in, or the nearest one.
            let away = |r: &Rect| {
                let dx = (r.x - x).max(x - r.right()).max(0.0);
                let dy = (r.y - y).max(y - r.bottom()).max(0.0);
                dx * dx + dy * dy
            };
            match self.boxes.get(&id).and_then(|b| b.iter().min_by(|a, b| away(&a.1).total_cmp(&away(&b.1)))) {
                Some((outer, around)) if *outer != at => (at, frame) = (*outer, Some(*around)),
                _ => break,
            }
        }
        let object = if frame.is_some() { at } else { *self.areas.get(&object_key(self.items.get(k)?)?)? };
        Some(Held { object, frame })
    }

    /// Put each object's area where what it draws goes. Returns the groups that are parted (see
    /// [`Fates::parted`]).
    fn areas(&self, held: &[Option<Held>], fates: &mut [Option<Fate>], room: Room) -> BTreeMap<usize, Vec<bool>> {
        let mut drawn: BTreeMap<usize, (Option<Fate>, Option<Fate>)> = BTreeMap::new();
        for ((it, held), fate) in self.items.iter().zip(held).zip(fates.iter()) {
            if let (Some(Held { object, frame: None }), Some(fate)) = (held, fate)
                && !matches!(it, Placed::Object { .. })
            {
                let (stay, go) = drawn.entry(*object).or_default();
                *(if fate.stays { stay } else { go }) = Some(*fate);
            }
        }
        let mut parted = BTreeMap::new();
        for (k, sides) in drawn {
            let (Some(Placed::Object { rect, group_boxes, .. }), Some(fate)) = (self.items.get(k), fates.get_mut(k)) else { continue };
            *fate = sides.0.or(sides.1);
            if sides.0.is_some() && sides.1.is_some() {
                let stays = |(r, _): &(Rect, u32)| {
                    let frame = Rect::new(rect.x + r.x, rect.y + r.y, r.w, r.h);
                    room.fate(frame, self.member_spin(k, &frame)).stays
                };
                parted.insert(k, group_boxes.iter().map(stays).collect());
            }
        }
        parted
    }

    /// The objects in line with the text, each with where its line goes.
    fn inline_lines(&self, splits: &[usize], limit: f32) -> BTreeMap<ObjectKey<'a>, Fate> {
        let mut fates = BTreeMap::new();
        let inline = |k: &usize| matches!(self.items.get(*k), Some(Placed::Object { wrap: Wrap::Inline, .. }));
        if !self.areas.values().any(inline) {
            return fates;
        }
        for (it, &split) in self.items.iter().zip(splits) {
            let Placed::Lines { story, path, para, l0, l1, y, .. } = it else { continue };
            let base = para.lines.get(*l0).map_or(0.0, |l| l.top);
            for (li, line) in para.lines.iter().enumerate().take(*l1).skip(*l0) {
                for c in para.clusters.get(line.c0..line.c1).unwrap_or(&[]).iter().filter(|c| matches!(c.kind, ClKind::Object(_))) {
                    let key = (*story, path.0.as_slice(), c.start);
                    if !self.areas.get(&key).is_some_and(inline) {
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
