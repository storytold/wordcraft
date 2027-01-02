//! DOCX allows one range start, end and reference per comment id. A comment anchored more
//! than once (Compare does this to a moved or split paragraph) is saved as several comments.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use craft_wordmodel::para::{InlineObject, OBJ};
use craft_wordmodel::walk::{each_para, each_para_mut};
use craft_wordmodel::{Blocks, Comment, Document, PartKind};

/// Most comments a save adds (hostile files); anchors past it keep their ids.
const MAX_COPIES: usize = 10_000;

/// Starts and ends.
type Counts = BTreeMap<u32, [usize; 2]>;
/// For one story: the first copy it holds, its starts and ends, and those seen so far.
type Slots = BTreeMap<u32, (usize, [usize; 2], [usize; 2])>;

/// The comment id of an anchor, and 0 for a start or 1 for an end.
fn anchor(object: &InlineObject) -> Option<(u32, usize)> {
    match object {
        InlineObject::CommentStart { id } => Some((*id, 0)),
        InlineObject::CommentEnd { id } => Some((*id, 1)),
        _ => None,
    }
}

fn count(blocks: &Blocks) -> Counts {
    let mut counts = Counts::new();
    for block in blocks {
        each_para(block, 0, &mut |p| {
            for (id, side) in p.objects.iter().filter_map(anchor) {
                if let Some(n) = counts.entry(id).or_default().get_mut(side) {
                    *n += 1;
                }
            }
        });
    }
    counts
}

/// Give every repeated comment anchor in `doc` an id and a comment of its own.
pub(crate) fn separate(doc: &mut Document) {
    if doc.comments.is_empty() {
        return;
    }
    let parts = doc.parts.iter().map(|(&id, p)| (Some(id), count(&p.blocks)));
    let stories: Vec<(Option<u32>, Counts)> = std::iter::once((None, count(&doc.body))).chain(parts).collect();
    let mut total = Counts::new();
    for (&id, &[s, e]) in stories.iter().flat_map(|(_, counts)| counts) {
        let t = total.entry(id).or_default();
        *t = [t[0] + s, t[1] + e];
    }
    // Every copy's id, the original first.
    let repeated = total.iter().filter(|(id, n)| (n[0] > 1 || n[1] > 1) && doc.comments.contains_key(id));
    let mut copies: BTreeMap<u32, Vec<u32>> = repeated.map(|(&id, _)| (id, Vec::new())).collect();
    if copies.is_empty() {
        return;
    }
    // Past every comment and anchor, so an anchor without a comment doesn't gain one. When the
    // highest id is `u32::MAX`, the unused ids below it are taken in order.
    let mut used: BTreeSet<u32> = doc.comments.keys().chain(total.keys()).copied().collect();
    let mut next = used.last().and_then(|id| id.checked_add(1));
    let mut low = 0u32;
    let mut left = MAX_COPIES;
    let mut fresh = || {
        left = left.checked_sub(1)?;
        let id = match next {
            Some(id) => {
                next = id.checked_add(1);
                id
            }
            None => {
                while used.contains(&low) {
                    low = low.checked_add(1)?;
                }
                low
            }
        };
        used.insert(id);
        Some(id)
    };
    for (story, counts) in stories {
        let mut slots = Slots::new();
        for (id, n) in counts {
            let Some(ids) = copies.get_mut(&id) else { continue };
            slots.insert(id, (ids.len(), n, [0, 0]));
            for _ in 0..n[0].max(n[1]) {
                ids.extend(if ids.is_empty() { Some(id) } else { fresh() });
            }
        }
        if let Some(blocks) = story.map_or(Some(&mut doc.body), |id| doc.parts.get_mut(&id).map(|p| &mut p.blocks)) {
            relabel(blocks, &mut slots, &copies);
        }
    }
    // A reply without anchors is copied with its parent.
    let mut replies: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
    for (id, parent) in doc.comments.iter().filter_map(|(&id, c)| Some((id, c.parent?))) {
        replies.entry(parent).or_default().push(id);
    }
    let mut queue: Vec<u32> = copies.keys().copied().collect();
    let mut seen: BTreeSet<u32> = total.keys().copied().collect();
    while let Some(parent) = queue.pop() {
        let more = copies.get(&parent).map_or(0, |ids| ids.len().saturating_sub(1));
        for &reply in replies.get(&parent).into_iter().flatten() {
            if seen.insert(reply) {
                copies.insert(reply, std::iter::once(reply).chain(std::iter::from_fn(&mut fresh).take(more)).collect());
                queue.push(reply);
            }
        }
    }
    for (&original, ids) in &copies {
        let Some(comment) = doc.comments.get(&original).cloned() else { continue };
        for (k, &id) in ids.iter().enumerate().skip(1) {
            // New allocations: the writer tells paragraphs apart by address.
            let blocks = doc.parts.get(&comment.part).map(|p| p.blocks.iter().map(|b| Arc::new((**b).clone())).collect());
            let Ok(part) = doc.try_add_part(PartKind::Comment, blocks.unwrap_or_default()) else { continue };
            let parent = comment.parent.map(|p| copies.get(&p).and_then(|v| v.get(k).or(v.last())).copied().unwrap_or(p));
            doc.comments.insert(id, Comment { parent, part, durable_id: None, ..comment.clone() });
        }
    }
}

/// Renumber one story's anchors in document order. Copies that have no start (or end) of their
/// own are served by the first start (or the last end), through extra anchors beside it.
fn relabel(blocks: &mut Blocks, slots: &mut Slots, copies: &BTreeMap<u32, Vec<u32>>) {
    for block in blocks {
        each_para_mut(Arc::make_mut(block), 0, &mut |p| {
            let hits: Vec<_> = p
                .objects_with_offsets()
                .enumerate()
                .filter_map(|(k, (off, object))| {
                    let (id, side) = anchor(object)?;
                    let (base, n, seen) = slots.get_mut(&id)?;
                    let (i, len, most) = (*seen.get(side)?, *n.get(side)?, n[0].max(n[1]));
                    *seen.get_mut(side)? += 1;
                    // The side with fewer anchors shares one with the others: the first start
                    // (it opens before the ends it serves) or the last end.
                    let missing = most - len;
                    let range = match side {
                        0 if i == 0 => 0..missing + 1,
                        0 => i + missing..i + missing + 1,
                        _ => i..if i + 1 == len { most } else { i + 1 },
                    };
                    Some((k, off, id, side, *base + range.start..*base + range.end))
                })
                .collect();
            // Last first, so inserting leaves the earlier offsets and indices alone.
            for (k, off, id, side, range) in hits.into_iter().rev() {
                let marker = |copy: usize| {
                    let id = copies.get(&id).and_then(|ids| ids.get(copy)).copied().unwrap_or(id);
                    if side == 0 { InlineObject::CommentStart { id } } else { InlineObject::CommentEnd { id } }
                };
                if let Some(object) = p.objects.get_mut(k) {
                    *object = marker(range.start);
                }
                for copy in range.skip(1).rev() {
                    let props = p.props_of_char(off).clone();
                    if let Err(e) = p.insert_object(off + OBJ.len_utf8(), marker(copy), &props) {
                        log::warn!("docx: comment anchor not repeated: {e}");
                    }
                }
            }
        });
    }
}
