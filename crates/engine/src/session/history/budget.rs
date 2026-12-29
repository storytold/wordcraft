//! Estimate the storage kept alive by undo and redo, not the size of the whole document
//! times the number of steps. A step shares unchanged blocks with its newer neighbour.

use super::{Arc, Document, Undo};
use crate::doc_state::MAX_UNDO;
use wordcraft_doc::{Block, Blocks, Table};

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
    let mut bytes = size_of::<Undo>().saturating_add(storage(&doc.revisions)).saturating_add(blocks(&doc.body, &next.body));
    for (id, part) in &doc.parts {
        let other = next.parts.get(id).map_or(&[][..], |p| p.blocks.as_slice());
        bytes = bytes.saturating_add(size_of_val(part)).saturating_add(blocks(&part.blocks, other));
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

/// A row or column inserted before a cell shifts its index but leaves its blocks
/// shared. Compare from either end as for a paragraph inserted into the body.
fn adjacent_cell<'a>(table: &Table, next: Option<&'a Table>, r: usize, c: usize, saved: &Blocks) -> &'a [Arc<Block>] {
    let Some(next) = next else { return &[] };
    let following = next.rows.get(r).and_then(|row| row.cells.get(c));
    let shifted = next.rows.len().checked_sub(table.rows.len().saturating_sub(r)).and_then(|i| next.rows.get(i)).and_then(|row| {
        let cols = table.rows.get(r)?.cells.len();
        row.cells.get(row.cells.len().checked_sub(cols.saturating_sub(c))?)
    });
    if let Some(cell) = shifted
        && cell.blocks.iter().zip(saved).any(|(a, b)| Arc::ptr_eq(a, b))
    {
        return &cell.blocks;
    }
    following.map_or(&[], |cell| cell.blocks.as_slice())
}

fn blocks(saved: &Blocks, next: &[Arc<Block>]) -> usize {
    // One frame per nesting level, independent of the number of cells. Even a
    // document deeper than the paragraph walker can handle has a finite cost.
    enum Frame<'a> {
        List(&'a Blocks, &'a [Arc<Block>], usize),
        Cells(&'a Table, Option<&'a Table>, usize, usize),
    }
    let mut pending = vec![Frame::List(saved, next, 0)];
    let mut bytes = storage(saved);
    while let Some(frame) = pending.pop() {
        match frame {
            Frame::List(saved, next, i) => {
                let Some(block) = saved.get(i) else { continue };
                pending.push(Frame::List(saved, next, i + 1));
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
                        let other = next.get(i).and_then(|b| b.as_table());
                        bytes = bytes.saturating_add(storage(&t.rows)).saturating_add(storage(&t.grid));
                        pending.push(Frame::Cells(t, other, 0, 0));
                    }
                }
            }
            Frame::Cells(table, other, r, c) => {
                let Some(row) = table.rows.get(r) else { continue };
                if c == 0 {
                    bytes = bytes.saturating_add(storage(&row.cells));
                }
                let Some(cell) = row.cells.get(c) else {
                    pending.push(Frame::Cells(table, other, r + 1, 0));
                    continue;
                };
                bytes = bytes.saturating_add(storage(&cell.blocks));
                let adjacent = adjacent_cell(table, other, r, c, &cell.blocks);
                pending.push(Frame::Cells(table, other, r, c + 1));
                pending.push(Frame::List(&cell.blocks, adjacent, 0));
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
    fn undo_budget_counts_deep_tables_without_evicting_unrelated_steps() {
        let mut doc = Document::from_text("old");
        for _ in 0..20 {
            let mut table = Table::new(1, 1, 100.0);
            table.rows[0].cells[0].blocks = std::mem::take(&mut doc.body);
            doc.body = vec![Arc::new(Block::Table(table))];
        }
        let cost = retained(&doc, &Document::new());
        assert!(cost >= 20 * size_of::<Block>() && cost < MAX_BYTES);
    }

    #[test]
    fn undo_budget_recognises_shared_cells_after_inserting_a_row_or_column() {
        for row in [false, true] {
            let mut table = Table::new(1, 1, 100.0);
            table.rows[0].cells[0] = wordcraft_doc::Cell::with_text(&"x".repeat(256 << 10));
            let saved = vec![Arc::new(Block::Table(table.clone()))];
            if row {
                table.insert_row(0, 0);
            } else {
                assert!(table.insert_col(0));
            }
            assert!(blocks(&saved, &[Arc::new(Block::Table(table))]) < 256 << 10);
        }
    }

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
