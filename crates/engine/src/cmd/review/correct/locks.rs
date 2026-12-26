//! The places automatic correction must leave alone: what locked content controls hold.

use wordcraft_doc::control::{ControlEvent, ControlRange, ControlWrap, control_events, pair_events};
use wordcraft_doc::{Block, Blocks};

use super::{Document, Path, Pos, StoryRef};

/// The content controls of each story, read once for all its paragraphs.
#[derive(Default)]
pub(super) struct Controls(std::collections::HashMap<StoryRef, Vec<ControlRange>>);

impl Controls {
    /// Where the paragraph of `len` bytes at `path` can't be edited, in order.
    pub(super) fn locked(&mut self, doc: &Document, story: StoryRef, path: &Path, len: usize) -> Vec<(usize, usize)> {
        let controls = self.0.entry(story).or_insert_with(|| {
            // Outer ones first, which `locked_ranges` counts on for two that start together.
            let mut all = Vec::new();
            if let Some(blocks) = doc.story(story) {
                around_tables(story, blocks, &mut Vec::new(), &mut all);
            }
            all.extend(doc.control_ranges(story));
            all
        });
        locked_ranges(controls, path, len)
    }
}

/// Where a paragraph of `len` bytes can't be edited, in order: inside the content controls of its
/// story (`controls`) whose content is locked. The innermost control decides.
fn locked_ranges(controls: &[ControlRange], path: &Path, len: usize) -> Vec<(usize, usize)> {
    let mut cuts = vec![0, len];
    for r in controls {
        cuts.extend([r.content_start(), r.end.clone()].into_iter().filter(|p| p.path == *path).map(|p| p.off));
    }
    cuts.sort_unstable();
    cuts.dedup();
    cuts.windows(2)
        .filter_map(|w| if let [a, b] = w { Some((*a, *b)) } else { None })
        .filter(|(a, b)| {
            let around = |r: &&ControlRange| {
                let start = r.content_start();
                (&start.path, start.off) <= (path, *a) && (path, *b) <= (&r.end.path, r.end.off)
            };
            let inner = controls.iter().filter(around).max_by(|x, y| (&x.start.path, x.start.off).cmp(&(&y.start.path, y.start.off)));
            inner.is_some_and(|r| !r.control.lock.can_edit())
        })
        .collect()
}

/// The controls that [`Document::control_ranges`] leaves out because a table, a row or a cell is
/// where they start or end. A place before a table (row, cell) is its path, which comes before
/// everything in it; a place after it is that path with a last step no block has.
fn around_tables(story: StoryRef, blocks: &Blocks, prefix: &mut Vec<u32>, out: &mut Vec<ControlRange>) {
    let at = |prefix: &[u32], block: usize| {
        let mut path = prefix.to_vec();
        path.push(u32::try_from(block).unwrap_or(u32::MAX));
        path
    };
    let events = control_events(blocks);
    let mut pairs = pair_events(&events).0;
    pairs.sort_by_key(|(_, _, depth)| *depth);
    for (open, close, depth) in pairs {
        let (Some(ControlEvent::Open { block: first, off: from, control }), Some(ControlEvent::Close { block: last, off: to })) =
            (events.get(open), events.get(close))
        else {
            continue;
        };
        if from.is_some() && to.is_some() {
            continue;
        }
        let end = match to {
            Some(off) => Pos::new(story, Path(at(prefix, *last)), *off),
            None => after(story, at(prefix, *last)),
        };
        let start = Pos::new(story, Path(at(prefix, *first)), from.unwrap_or(0));
        out.push(ControlRange { control: (*control).clone(), start, end, depth });
    }
    for (i, block) in blocks.iter().enumerate() {
        let Block::Table(table) = &**block else { continue };
        prefix.push(u32::try_from(i).unwrap_or(u32::MAX));
        wrapped(story, table.rows.iter().map(|r| &r.controls), prefix, out);
        for (r, row) in table.rows.iter().enumerate() {
            prefix.push(u32::try_from(r).unwrap_or(u32::MAX));
            wrapped(story, row.cells.iter().map(|c| &c.controls), prefix, out);
            for (c, cell) in row.cells.iter().enumerate() {
                prefix.push(u32::try_from(c).unwrap_or(u32::MAX));
                around_tables(story, &cell.blocks, prefix, out);
                prefix.pop();
            }
            prefix.pop();
        }
        prefix.pop();
    }
}

/// The controls around the rows of a table, or the cells of a row (at `prefix`).
fn wrapped<'a>(story: StoryRef, wraps: impl Iterator<Item = &'a ControlWrap>, prefix: &[u32], out: &mut Vec<ControlRange>) {
    let mut open = Vec::new();
    let mut found = Vec::new();
    for (i, wrap) in wraps.enumerate() {
        let mut path = prefix.to_vec();
        path.push(u32::try_from(i).unwrap_or(u32::MAX));
        open.extend(wrap.open.iter().map(|control| (control, Pos::new(story, Path(path.clone()), 0))));
        for _ in 0..wrap.close {
            let Some((control, start)) = open.pop() else { break };
            found.push(ControlRange { control: control.clone(), start, end: after(story, path.clone()), depth: open.len() });
        }
    }
    found.sort_by_key(|r| r.depth);
    out.append(&mut found);
}

/// The place after everything in the table, row or cell at `path`.
fn after(story: StoryRef, mut path: Vec<u32>) -> Pos {
    path.push(u32::MAX);
    Pos::new(story, Path(path), usize::MAX)
}
