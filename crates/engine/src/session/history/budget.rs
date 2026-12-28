//! Estimate the storage kept alive by undo and redo, not the size of the whole document
//! times the number of steps. A step shares unchanged blocks with its newer neighbour.

use super::{Arc, Document, Undo};
use crate::doc_state::MAX_UNDO;
use wordcraft_doc::{Block, Blocks, PARA_WALK_DEPTH};

/// Up to 1 GiB across the two stacks of a document. Always keep the most recent step of
/// each, even if a single edit exceeds its share.
pub(super) const MAX_BYTES: usize = 512 << 20;

/// When pushing, cache the cost of the old top on the new entry. That pair cannot change
/// while both are on the stack, even if another document is edited or a command rolls back.
pub(super) fn previous_bytes(stack: &[Arc<Undo>], next: &Document) -> usize {
    stack.last().map_or(0, |step| retained(&step.doc, next))
}

/// Only the top needs comparing with the live document. Walk at most MAX_UNDO cached
/// charges, then drop the oldest entries in one drain. Return how far the undo origin moved.
pub(super) fn trim(stack: &mut Vec<Arc<Undo>>, live: &Document, limit: usize) -> usize {
    if stack.len() < 2 {
        return 0;
    }
    let mut remaining = limit.saturating_sub(previous_bytes(stack, live));
    let mut keep = 1;
    for step in stack.iter().skip(1).rev().take(MAX_UNDO - 1) {
        let Some(left) = remaining.checked_sub(step.previous_bytes) else { break };
        remaining = left;
        keep += 1;
    }
    let dropped = stack.len() - keep;
    stack.drain(..dropped);
    dropped
}

fn storage<T>(v: &Vec<T>) -> usize {
    v.capacity().saturating_mul(size_of::<T>())
}

/// Estimate the large allocations a formatting edit or a replacement can leave behind.
/// This isn't an allocator census: e.g. individual formatting strings are not measured.
fn retained(doc: &Document, next: &Document) -> usize {
    let mut bytes = size_of::<Undo>().saturating_add(storage(&doc.revisions)).saturating_add(blocks(&doc.body, &next.body, 0));
    for (id, part) in &doc.parts {
        let other = next.parts.get(id).map_or(&[][..], |p| p.blocks.as_slice());
        bytes = bytes.saturating_add(size_of_val(part)).saturating_add(blocks(&part.blocks, other, 0));
    }
    for (files, newer) in [(&doc.media, &next.media), (&doc.passthrough, &next.passthrough)] {
        for (name, data) in files {
            if !newer.get(name).is_some_and(|v| Arc::ptr_eq(v, data)) {
                bytes = bytes.saturating_add(data.capacity());
            }
        }
    }
    bytes
}

fn blocks(saved: &Blocks, next: &[Arc<Block>], depth: usize) -> usize {
    let mut bytes = storage(saved);
    for (i, block) in saved.iter().enumerate() {
        // An insertion or deletion shifts a shared suffix. Compare from both ends.
        let same = |other: &Arc<Block>| Arc::ptr_eq(block, other);
        if next.get(i).is_some_and(same) || next.len().checked_sub(saved.len() - i).and_then(|j| next.get(j)).is_some_and(same) {
            continue;
        }
        bytes = bytes.saturating_add(size_of::<Block>());
        match block.as_ref() {
            Block::Para(p) => {
                bytes = bytes.saturating_add(p.text.capacity()).saturating_add(storage(&p.runs)).saturating_add(storage(&p.objects));
            }
            Block::Table(t) => {
                if depth >= PARA_WALK_DEPTH {
                    return usize::MAX;
                }
                let other = next.get(i).and_then(|b| b.as_table());
                bytes = bytes.saturating_add(storage(&t.rows)).saturating_add(storage(&t.grid));
                for (r, row) in t.rows.iter().enumerate() {
                    bytes = bytes.saturating_add(storage(&row.cells));
                    let newer = other.and_then(|table| table.rows.get(r));
                    for (c, cell) in row.cells.iter().enumerate() {
                        let adjacent = newer.and_then(|row| row.cells.get(c)).map_or(&[][..], |cell| cell.blocks.as_slice());
                        bytes = bytes.saturating_add(blocks(&cell.blocks, adjacent, depth + 1));
                    }
                }
            }
        }
    }
    bytes
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Session;
    use serde_json::json;

    #[test]
    fn undo_budget_trims_private_formatting_and_restores_evicted_steps() {
        let text = "abc ".repeat(16_384);
        let mut s = Session::new(Document::from_text(&text));
        s.run("select.all", &json!({})).unwrap();
        for _ in 0..12 {
            s.run("format.bold", &json!({})).unwrap();
        }
        let before = s.edit_snapshot();
        let mark = s.undo_mark();
        let depth = s.undo_depth();
        let latest = s.doc.clone();
        // Use a small budget so several steps have to leave in a single pass.
        let limit = text.len() * 4;
        s.limit_undo_to(limit);
        let kept = s.undo_depth();
        assert!(kept > 1 && kept <= limit / text.len(), "{kept} steps");
        assert_eq!(s.undo_mark(), mark, "eviction preserves absolute undo marks");
        for _ in 0..kept {
            assert!(s.undo());
        }
        assert!(!s.undo());
        for _ in 0..kept {
            assert!(s.redo());
        }
        assert_eq!(s.doc, latest);
        s.limit_undo_to(0);
        assert!(s.undo(), "even an oversized edit can be undone");
        assert_ne!(s.doc, latest);
        assert!(!s.undo());
        s.restore(before);
        assert_eq!(s.undo_depth(), depth);
        assert_eq!(s.undo_mark(), mark);
        assert_eq!(s.doc, latest);
        assert!(!s.can_redo());
    }

    #[test]
    fn undo_budget_does_not_charge_shared_text_for_an_inserted_paragraph() {
        let doc = Document::from_text(&"x".repeat(64 << 10));
        let mut s = Session::new(doc.clone());
        s.doc.body.insert(0, wordcraft_doc::para_block(wordcraft_doc::Paragraph::new()));
        s.push_undo("Insert", doc, s.sel.clone());
        s.checkpoint("Next");
        s.limit_undo_to(64 << 10);
        assert!(s.undo() && s.undo(), "the long paragraph is still shared");
        assert_eq!(s.doc.body.len(), 1);
    }
}
