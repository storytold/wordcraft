//! Session-scoped ids for the nodes a session addresses.
//!
//! RFC-0020's constraint 3: identity spaces are granted by the relay, never self-assigned. At
//! `join` the relay hands the peer a replica number ([`IdMap::replica`]), and every id the peer
//! mints for a node it creates is drawn from its own slice of the number space. A node the
//! document already had is numbered the same way on every replica — a join walks the body and
//! numbers the nodes in document order — so an edit can address it without a round trip, and the
//! relay re-derives the same map when it applies the edit to its own copy.
//!
//! The map addresses every node of every container of the body, not only the top-level blocks: a
//! table, its rows, its cells and the paragraphs inside a cell each get an id. Typing in a cell is
//! therefore an ordinary text edit on that paragraph, not a command that makes every replica
//! resync.
//!
//! Ids are not paths. A path is an index path into the body and changes when somebody inserts or
//! removes a node above it; an id stays with the node, and [`IdMap`] rebases the path side after
//! every structural edit. A node that is gone is gone: an edit that still carries its id is
//! refused ([`crate::edit::EditError::Gone`]) rather than landing in the node that took its place.

use std::collections::HashMap;

use wordcraft_doc::table::MAX_TABLE_DEPTH;
use wordcraft_doc::{Block, Blocks, Cell, Document, Row, StoryRef};

use crate::seam::{Refusal, RefusalCode};

/// The first id of a peer's own space. Existing nodes are numbered below it, so the two ranges
/// cannot meet.
pub const GENERATED_BASE: u32 = 1 << 24;

/// How many ids one replica may mint. A session that creates more than a million nodes is not a
/// document anybody edits; the bound keeps every id inside its replica's slice.
pub const IDS_PER_REPLICA: u32 = 1 << 20;

/// One node of the addressed document, named for as long as it exists.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct BlockId(pub u32);

impl std::fmt::Display for BlockId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "#{}", self.0)
    }
}

/// The story a node lives in and its path there (`[block]`, `[block, row, cell, block]`, …).
///
/// The body is the default story. A footnote, endnote, text box or comment is a part with its own
/// block list; addressing it the same way the body is addressed lets an ordinary text edit reach
/// the paragraph inside it. The story is part of the key, so a body node and a part node with the
/// same path never collide.
pub type NodePath = (StoryRef, Vec<u32>);

/// The id of every node of the document's stories, and the path each one is at now.
#[derive(Clone, Debug)]
pub struct IdMap {
    /// Story and path inside it → id.
    by_path: HashMap<NodePath, BlockId>,
    /// Id → the story and path that node is at now.
    by_id: HashMap<BlockId, NodePath>,
    replica: u8,
    next: u32,
}

impl IdMap {
    /// Number the body's nodes for a peer of replica `replica`.
    ///
    /// The body's existing nodes are numbered from `1` in document order, identically on every
    /// replica; the peer's own space starts at [`GENERATED_BASE`]. Ids the session gave this
    /// replica before a rejoin come back through [`IdMap::put`] as the journal replays, and each
    /// one moves the counter past itself.
    pub fn bind(doc: &Document, replica: u8) -> IdMap {
        let mut map = IdMap { by_path: HashMap::new(), by_id: HashMap::new(), replica, next: 0 };
        let mut counter = 1u32;
        let mut path = Vec::new();
        index_blocks(&mut map, StoryRef::Body, &mut path, &doc.body, 0, &mut counter);
        // Parts are a secondary story each: a footnote, an endnote, a text box or a comment. They
        // are numbered after the body, in part-id order (`BTreeMap`), so every replica walks them
        // alike.
        for (&part, part_data) in &doc.parts {
            let mut path = Vec::new();
            index_blocks(&mut map, StoryRef::Part(part), &mut path, &part_data.blocks, 0, &mut counter);
        }
        map
    }

    /// The replica number the relay granted this peer.
    pub fn replica(&self) -> u8 {
        self.replica
    }

    /// Mint an id for a node this peer creates.
    ///
    /// The counter never runs backwards, so a removed node's id is never handed out again: a
    /// retry that arrives late is refused rather than applied to a different node.
    ///
    /// A replica that has minted all [`IDS_PER_REPLICA`] ids of its slice has nothing left to
    /// give: the allocation is refused rather than clamped to the last id, which a replayed
    /// journal could already have named. Allocations below the limit are unchanged.
    pub fn allocate(&mut self) -> Result<BlockId, Refusal> {
        if self.next >= IDS_PER_REPLICA {
            return Err(Refusal::new(RefusalCode::BadRequest, format!("replica {} has minted all {IDS_PER_REPLICA} ids of its slice", self.replica)));
        }
        let id = BlockId(self.slice_base().saturating_add(self.next));
        self.next = self.next.saturating_add(1);
        Ok(id)
    }

    /// Mint `count` ids, in the order the caller walks the nodes it creates.
    ///
    /// The whole batch is checked against the slice before the first id is spent: a request that
    /// does not fit is refused with the counter where it was, so a smaller retry still gets the id
    /// that was free when the larger one failed, and a caller that gets `Ok` never receives a
    /// partly allocated list.
    pub fn allocate_many(&mut self, count: usize) -> Result<Vec<BlockId>, Refusal> {
        let left = usize::try_from(IDS_PER_REPLICA.saturating_sub(self.next)).unwrap_or(usize::MAX);
        if count > left {
            return Err(Refusal::new(
                RefusalCode::BadRequest,
                format!("replica {} has {left} ids of its slice left and the batch asks for {count}", self.replica),
            ));
        }
        let mut ids = Vec::with_capacity(count);
        for _ in 0..count {
            ids.push(self.allocate()?);
        }
        Ok(ids)
    }

    /// The first id of this replica's own slice.
    fn slice_base(&self) -> u32 {
        GENERATED_BASE.saturating_add(u32::from(self.replica).saturating_mul(IDS_PER_REPLICA))
    }

    /// Where an id sits inside this replica's slice, when it is one of its own.
    fn within_slice(&self, id: BlockId) -> Option<u32> {
        id.0.checked_sub(self.slice_base()).filter(|within| *within < IDS_PER_REPLICA)
    }

    /// The story and path the id is at now, or `None` when the node is gone.
    pub fn address(&self, id: BlockId) -> Option<(StoryRef, &[u32])> {
        self.by_id.get(&id).map(|(story, path)| (*story, path.as_slice()))
    }

    /// The story the id lives in, or `None` when the node is gone.
    pub fn story(&self, id: BlockId) -> Option<StoryRef> {
        self.by_id.get(&id).map(|(story, _)| *story)
    }

    /// The path the id is at now, or `None` when the node is gone.
    pub fn path(&self, id: BlockId) -> Option<&[u32]> {
        self.by_id.get(&id).map(|(_, path)| path.as_slice())
    }

    /// The id of the node at `path` in `story`, when the path is addressed.
    pub fn id_for_story(&self, story: StoryRef, path: &[u32]) -> Option<BlockId> {
        self.by_path.get(&(story, path.to_vec())).copied()
    }

    /// The id of the node at [`StoryRef::Body`] `path`, when the path is addressed.
    pub fn id_for(&self, path: &[u32]) -> Option<BlockId> {
        self.id_for_story(StoryRef::Body, path)
    }

    /// The top-level index the id is at, or `None` when the node is gone or nested.
    pub fn index(&self, id: BlockId) -> Option<usize> {
        let (_, path) = self.by_id.get(&id)?;
        match path.as_slice() {
            [index] => usize::try_from(*index).ok(),
            _ => None,
        }
    }

    /// The id at a top-level index, when the index holds an addressed block.
    pub fn id_at(&self, index: usize) -> Option<BlockId> {
        self.id_for(&[u32::try_from(index).ok()?])
    }

    /// How many nodes are addressed.
    pub fn len(&self) -> usize {
        self.by_path.len()
    }

    /// Whether no node is addressed.
    pub fn is_empty(&self) -> bool {
        self.by_path.is_empty()
    }

    /// Put a node at `path` and record its id.
    ///
    /// An id from this replica's own slice moves the counter past it, wherever the block came
    /// from: the peer's own insertion, a journal replayed after a resync, or the relay's copy of
    /// the document. A session numbers its nodes from the same space after a rejoin, so the
    /// counter has to remember what it gave out before the replica went away — otherwise the next
    /// insertion would mint an id a delayed edit still names.
    pub fn put(&mut self, path: Vec<u32>, id: BlockId) {
        self.put_in(StoryRef::Body, path, id);
    }

    /// Put a node at `path` in `story` and record its id.
    pub fn put_in(&mut self, story: StoryRef, path: Vec<u32>, id: BlockId) {
        let key = (story, path);
        if let Some(previous) = self.by_path.insert(key.clone(), id)
            && previous != id
        {
            self.by_id.remove(&previous);
        }
        if let Some(old_path) = self.by_id.insert(id, key.clone())
            && old_path != key
        {
            self.by_path.remove(&old_path);
        }
        if let Some(within) = self.within_slice(id) {
            self.next = self.next.max(within.saturating_add(1));
        }
    }

    /// Put a block at a top-level `index`, the shape the body-only edits use.
    pub fn put_index(&mut self, index: usize, id: BlockId) {
        if let Ok(index) = u32::try_from(index) {
            self.put(vec![index], id);
        }
    }

    /// Note that a block was inserted at top-level `index`: every block at or after it moved down
    /// one, and so did the nodes inside them.
    pub fn shifted(&mut self, index: usize) {
        if let Ok(at) = u32::try_from(index) {
            self.shift(&[], at, 1);
        }
    }

    /// Forget the block at top-level `index` with everything inside it, and move every block after
    /// it up one.
    pub fn removed(&mut self, index: usize) {
        if let Ok(at) = u32::try_from(index) {
            self.remove(&[], at);
        }
    }

    /// Shift the children of `container` at or after `at` by `by` places.
    ///
    /// A node's whole subtree moves with it because every key is a full path. The keys are moved
    /// through a scratch list, so a shift by one cannot overwrite a key it has not moved yet.
    pub fn shift(&mut self, container: &[u32], at: u32, by: i64) {
        self.shift_in(StoryRef::Body, container, at, by);
    }

    /// Shift the children of `container` in `story` at or after `at` by `by` places.
    pub fn shift_in(&mut self, story: StoryRef, container: &[u32], at: u32, by: i64) {
        self.shift_many_in(story, &[(container.to_vec(), at, by)]);
    }

    /// Shift the children of many containers of the body in one pass over the map.
    pub fn shift_many(&mut self, shifts: &[(Vec<u32>, u32, i64)]) {
        self.shift_many_in(StoryRef::Body, shifts);
    }

    /// Shift the children of many containers of one story in one pass over the map.
    ///
    /// A column edit moves one entry of every row: a thousand rows would otherwise scan the whole
    /// map a thousand times, with the room lock held. A node moves once, but every applicable
    /// removal is applied to it: removing a column can drop a cell of a row *and* drop an earlier
    /// row, and the surviving node has to reach the destination both removals leave. Each shift is
    /// matched against the node's path as it was before the batch, so an ancestor's shift does not
    /// hide a sibling's.
    pub fn shift_many_in(&mut self, story: StoryRef, shifts: &[(Vec<u32>, u32, i64)]) {
        if shifts.is_empty() {
            return;
        }
        let mut moved = Vec::new();
        for ((node_story, path), id) in &self.by_path {
            if *node_story != story {
                continue;
            }
            let mut destination: Option<Vec<u32>> = None;
            for (container, at, by) in shifts {
                if path.len() <= container.len() || !path.starts_with(container) {
                    continue;
                }
                let child = path[container.len()];
                if child < *at {
                    continue;
                }
                let shifted = i64::from(child).saturating_add(*by);
                let Ok(shifted) = u32::try_from(shifted) else { continue };
                if let Some(key) = destination.as_mut() {
                    key[container.len()] = shifted;
                } else {
                    let mut key = path.clone();
                    key[container.len()] = shifted;
                    destination = Some(key);
                }
            }
            if let Some(key) = destination {
                moved.push(((story, key), *id));
            }
        }
        self.apply_moves(moved);
    }

    /// Remove the child of `container` at `index` with its whole subtree, and shift the children
    /// after it up one.
    pub fn remove(&mut self, container: &[u32], index: u32) {
        self.remove_in(StoryRef::Body, container, index);
    }

    /// Remove the child of `container` in `story` at `index` with its whole subtree.
    pub fn remove_in(&mut self, story: StoryRef, container: &[u32], index: u32) {
        self.remove_many_in(story, &[(container.to_vec(), index)]);
    }

    /// Forget everything inside `container` without shifting or replacing the container itself.
    ///
    /// A table replaced whole ([`crate::edit::Edit::ReplaceTable`]) keeps its own id and gets a
    /// fresh mapping for the nodes inside it; the old mapping is dropped first, so a carried id
    /// that is not part of the new content leaves no stale path behind. The container's own entry
    /// is kept; the caller puts the replaced root back (usually the same id at the same path).
    pub fn forget_subtree(&mut self, container: &[u32]) {
        self.forget_subtree_in(StoryRef::Body, container);
    }

    /// Forget everything inside `container` of `story`, keeping the container's own entry.
    pub fn forget_subtree_in(&mut self, story: StoryRef, container: &[u32]) {
        let gone: Vec<BlockId> = self
            .by_path
            .iter()
            .filter(|((node_story, path), _)| *node_story == story && path.len() > container.len() && path.starts_with(container))
            .map(|(_, id)| *id)
            .collect();
        for id in gone {
            if let Some(key) = self.by_id.remove(&id) {
                self.by_path.remove(&key);
            }
        }
    }

    /// Remove a child of each container, with its subtree, and shift the children after it up one:
    /// two map passes for the whole set instead of two per removal.
    pub fn remove_many(&mut self, removals: &[(Vec<u32>, u32)]) {
        self.remove_many_in(StoryRef::Body, removals);
    }

    /// Remove a child of each container of `story`, with its subtree, and shift the children after
    /// it up one: two map passes for the whole set instead of two per removal.
    pub fn remove_many_in(&mut self, story: StoryRef, removals: &[(Vec<u32>, u32)]) {
        if removals.is_empty() {
            return;
        }
        // The removed subtrees are looked up by prefix length: a path is inside one when its first
        // `len` entries are a removed prefix. A set probe per distinct length is O(1) each, so a
        // batch of two thousand cell removals does not compare every map key against every prefix.
        let mut prefix_set: std::collections::HashSet<Vec<u32>> = std::collections::HashSet::with_capacity(removals.len());
        let mut prefix_lens: Vec<usize> = Vec::with_capacity(removals.len());
        for (container, index) in removals {
            let mut prefix = container.clone();
            prefix.push(*index);
            if !prefix_lens.contains(&prefix.len()) {
                prefix_lens.push(prefix.len());
            }
            prefix_set.insert(prefix);
        }
        let gone: Vec<BlockId> = self
            .by_path
            .iter()
            .filter(|((node_story, path), _)| {
                *node_story == story
                    && prefix_lens.iter().any(|len| path.len() >= *len && path.get(..*len).is_some_and(|head| prefix_set.contains(head)))
            })
            .map(|(_, id)| *id)
            .collect();
        for id in gone {
            if let Some(key) = self.by_id.remove(&id) {
                self.by_path.remove(&key);
            }
        }
        let shifts: Vec<(Vec<u32>, u32, i64)> = removals.iter().map(|(container, index)| (container.clone(), index.saturating_add(1), -1)).collect();
        self.shift_many_in(story, &shifts);
    }

    fn apply_moves(&mut self, moved: Vec<(NodePath, BlockId)>) {
        if moved.is_empty() {
            return;
        }
        let ids: Vec<BlockId> = moved.iter().map(|(_, id)| *id).collect();
        for id in ids {
            if let Some(key) = self.by_id.remove(&id) {
                self.by_path.remove(&key);
            }
        }
        for ((story, path), id) in moved {
            self.put_in(story, path, id);
        }
    }
}

/// Number a block list: every block, and inside a table every row, cell and cell block.
///
/// `depth` counts the enclosing tables the way [`wordcraft_doc::Path::depth`] does — one unit per
/// table, not one per table plus one per cell level — so the walk reaches every node of a chain
/// that the document itself accepts ([`MAX_TABLE_DEPTH`] tables) instead of stopping at the
/// ninth.
fn index_blocks(ids: &mut IdMap, story: StoryRef, path: &mut Vec<u32>, blocks: &Blocks, depth: usize, counter: &mut u32) {
    if depth > MAX_TABLE_DEPTH {
        return;
    }
    for (index, block) in blocks.iter().enumerate() {
        path.push(u32::try_from(index).unwrap_or(u32::MAX));
        ids.put_in(story, path.clone(), BlockId(*counter));
        *counter = counter.saturating_add(1);
        if let Block::Table(table) = block.as_ref() {
            index_table(ids, story, path, table, depth.saturating_add(1), counter);
        }
        path.pop();
    }
}

fn index_table(ids: &mut IdMap, story: StoryRef, table_path: &mut Vec<u32>, table: &wordcraft_doc::Table, depth: usize, counter: &mut u32) {
    if depth > MAX_TABLE_DEPTH {
        return;
    }
    for (r, row) in table.rows.iter().enumerate() {
        index_row(ids, story, table_path, r, row, depth, counter);
    }
}

fn index_row(ids: &mut IdMap, story: StoryRef, table_path: &mut Vec<u32>, index: usize, row: &Row, depth: usize, counter: &mut u32) {
    table_path.push(u32::try_from(index).unwrap_or(u32::MAX));
    ids.put_in(story, table_path.clone(), BlockId(*counter));
    *counter = counter.saturating_add(1);
    for (c, cell) in row.cells.iter().enumerate() {
        table_path.push(u32::try_from(c).unwrap_or(u32::MAX));
        ids.put_in(story, table_path.clone(), BlockId(*counter));
        *counter = counter.saturating_add(1);
        index_blocks(ids, story, table_path, &cell.blocks, depth, counter);
        table_path.pop();
    }
    table_path.pop();
}

/// The paths, relative to the block's own path, of every node a [`Block`] holds.
///
/// The block itself is `[]`; a paragraph carries nothing else, and a table adds its rows (`[r]`),
/// the cells of each (`[r, c]`) and the blocks inside those (`[r, c, b, …]`, recursively for a
/// nested table). A block restored from an inverse hands back one id per path in this order;
/// [`block_ids`] in [`crate::edit`] captures them before the removal.
pub fn block_node_paths(block: &Block) -> Vec<Vec<u32>> {
    let mut out = vec![Vec::new()];
    if let Block::Table(table) = block {
        table_paths(&[], table, &mut out, 1);
    }
    out
}

/// The paths, relative to the row's own path, of every node a [`Row`] holds.
///
/// The order is the one a join numbers nodes in: the row itself (`[]`), then each cell (`[c]`)
/// followed by the blocks inside it (`[c, b, …]`, and recursively a nested table). An author that
/// creates a row mints one id per path in this order; every replica that applies the edit records
/// the same ids at the same places.
pub fn row_paths(row: &Row) -> Vec<Vec<u32>> {
    let mut paths = vec![Vec::new()];
    for (c, cell) in row.cells.iter().enumerate() {
        cell_paths(c, cell, &mut paths, 0);
    }
    paths
}

/// The paths of the nodes a cell introduces, relative to its row: the cell, then its blocks.
pub fn cell_paths(cell_index: usize, cell: &Cell, out: &mut Vec<Vec<u32>>, depth: usize) {
    let Ok(at) = u32::try_from(cell_index) else { return };
    out.push(vec![at]);
    block_paths(&[at], &cell.blocks, out, depth);
}

fn block_paths(prefix: &[u32], blocks: &Blocks, out: &mut Vec<Vec<u32>>, depth: usize) {
    if depth > MAX_TABLE_DEPTH {
        return;
    }
    for (index, block) in blocks.iter().enumerate() {
        let Ok(index) = u32::try_from(index) else { continue };
        let mut path = prefix.to_vec();
        path.push(index);
        out.push(path.clone());
        if let Block::Table(table) = block.as_ref() {
            table_paths(&path, table, out, depth.saturating_add(1));
        }
    }
}

/// The paths inside a nested table; `depth` already counts this table, as [`Path::depth`] does.
fn table_paths(table_path: &[u32], table: &wordcraft_doc::Table, out: &mut Vec<Vec<u32>>, depth: usize) {
    if depth > MAX_TABLE_DEPTH {
        return;
    }
    for (r, row) in table.rows.iter().enumerate() {
        let Ok(r) = u32::try_from(r) else { continue };
        let mut row_path = table_path.to_vec();
        row_path.push(r);
        out.push(row_path.clone());
        for (c, cell) in row.cells.iter().enumerate() {
            let Ok(c) = u32::try_from(c) else { continue };
            let mut cell_path = row_path.clone();
            cell_path.push(c);
            out.push(cell_path.clone());
            block_paths(&cell_path, &cell.blocks, out, depth);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wordcraft_doc::props::CharProps;
    use wordcraft_doc::table::MAX_TABLE_DEPTH;
    use wordcraft_doc::{Paragraph, Table};

    fn three_paragraphs() -> Document {
        let mut doc = Document::new();
        doc.body.clear();
        for text in ["one", "two", "three"] {
            doc.body.push(std::sync::Arc::new(Block::Para(Paragraph::with_text(text, CharProps::default()))));
        }
        doc
    }

    fn table_document() -> Document {
        let mut doc = Document::new();
        doc.body.clear();
        doc.body.push(std::sync::Arc::new(Block::Para(Paragraph::with_text("above", CharProps::default()))));
        doc.body.push(std::sync::Arc::new(Block::Table(Table::new(2, 2, 200.0))));
        doc
    }

    #[test]
    fn every_replica_numbers_the_existing_blocks_alike() {
        let doc = three_paragraphs();
        let a = IdMap::bind(&doc, 1);
        let b = IdMap::bind(&doc, 7);
        assert_eq!(a.id_at(0), b.id_at(0));
        assert_eq!(a.id_at(2), Some(BlockId(3)));
        assert_eq!(a.replica(), 1);
    }

    #[test]
    fn a_table_row_cell_and_cell_block_each_get_an_id() {
        let doc = table_document();
        let ids = IdMap::bind(&doc, 1);
        // 1 = paragraph, 2 = table, 3 = row 0, 4/5 = its cells, 6/7 = their paragraphs,
        // 8 = row 1, 9/10 = its cells, 11/12 = their paragraphs.
        assert_eq!(ids.len(), 12);
        assert!(ids.id_for(&[1]).is_some(), "the table");
        assert!(ids.id_for(&[1, 0]).is_some(), "a row");
        assert!(ids.id_for(&[1, 0, 1]).is_some(), "a cell");
        assert!(ids.id_for(&[1, 0, 1, 0]).is_some(), "a paragraph in a cell");
        assert_eq!(ids.path(ids.id_for(&[1, 1, 0, 0]).expect("an id")), Some(&[1, 1, 0, 0][..]));
    }

    #[test]
    fn a_block_carries_the_paths_of_every_node_it_holds() {
        let table = Table::new(2, 1, 200.0);
        let paths = block_node_paths(&Block::Table(table));
        assert_eq!(paths.first(), Some(&Vec::new()), "the table itself is the first node");
        assert!(paths.contains(&vec![0]), "row 0");
        assert!(paths.contains(&vec![1, 0]), "the cell in row 1");
        assert!(paths.contains(&vec![1, 0, 0]), "the paragraph inside that cell");
        assert_eq!(paths.len(), 1 + 2 * (1 + 2), "a 2×1 table: itself, each row, cell and paragraph");

        let paragraph = Paragraph::with_text("one", CharProps::default());
        assert_eq!(block_node_paths(&Block::Para(paragraph)), vec![Vec::<u32>::new()], "a paragraph holds only itself");
    }

    #[test]
    fn two_replicas_mint_ids_from_their_own_space() {
        let doc = three_paragraphs();
        let mut a = IdMap::bind(&doc, 1);
        let mut b = IdMap::bind(&doc, 2);
        let first = a.allocate().expect("a replica with room mints an id");
        let second = b.allocate().expect("a replica with room mints an id");
        assert_ne!(first, second);
        assert!(first.0 >= GENERATED_BASE, "a minted id is above every id an existing block got");
        assert!(second.0 >= GENERATED_BASE);
        assert_ne!(a.allocate().expect("room for another id"), first);
    }

    #[test]
    fn a_replayed_block_moves_the_counter_past_its_id() {
        let doc = three_paragraphs();
        let mut ids = IdMap::bind(&doc, 1);
        let first = ids.allocate().expect("room for an id");
        ids.put_index(3, first);

        // The replica rejoins: the map is numbered again and the journal replays the insertion
        // with the id it was given before the peer went away.
        let mut again = IdMap::bind(&doc, 1);
        again.put_index(3, first);
        let next = again.allocate().expect("room for the first id after the replay");
        assert_ne!(next, first, "a rejoin does not hand out an id the session already gave");
        assert!(next.0 > first.0, "the counter resumes past the ids the replay brought back");
    }

    #[test]
    fn a_replayed_slice_end_leaves_no_id_to_hand_out_again() {
        let doc = three_paragraphs();
        let mut ids = IdMap::bind(&doc, 2);
        let base = ids.slice_base();
        let last = BlockId(base.saturating_add(IDS_PER_REPLICA.saturating_sub(1)));

        ids.put_index(0, last);
        let refused = ids.allocate().expect_err("the slice is spent");
        assert_eq!(refused.code, RefusalCode::BadRequest);
        assert!(refused.detail.contains("ids of its slice"));

        let mut fresh = IdMap::bind(&doc, 3);
        let first = fresh.allocate().expect("room at the start of the slice");
        assert_eq!(first, BlockId(fresh.slice_base()));
        assert_eq!(fresh.allocate().expect("room for the second id"), BlockId(fresh.slice_base().saturating_add(1)));
    }

    #[test]
    fn a_shifted_block_keeps_its_id_and_moves_its_path() {
        let doc = three_paragraphs();
        let mut ids = IdMap::bind(&doc, 1);
        let two = ids.id_at(1).expect("an id");
        let fresh = ids.allocate().expect("room for an id");
        ids.shifted(1);
        ids.put_index(1, fresh);
        assert_eq!(ids.index(two), Some(2));
        assert_eq!(ids.index(fresh), Some(1));
        ids.removed(0);
        assert_eq!(ids.index(fresh), Some(0));
        assert_eq!(ids.index(two), Some(1));
        assert_eq!(ids.index(BlockId(1)), None);
    }

    #[test]
    fn a_row_insert_moves_the_rows_below_and_keeps_their_ids() {
        let doc = table_document();
        let mut ids = IdMap::bind(&doc, 1);
        let second = ids.id_for(&[1, 1]).expect("row 1 has an id");
        let cell = ids.id_for(&[1, 1, 1, 0]).expect("a cell paragraph");
        let row = Row::default();
        let paths = row_paths(&row);
        let minted = ids.allocate_many(paths.len()).expect("room");
        // The adapter shifts the rows at or after the insertion point first, then records the new
        // row's ids: the two steps must not see each other's keys.
        ids.shift(&[1], 0, 1);
        let mut at = vec![1u32, 0];
        for (path, id) in paths.into_iter().zip(minted) {
            at.truncate(2);
            at.extend(path);
            ids.put(at.clone(), id);
        }
        assert_eq!(ids.path(second), Some(&[1, 2][..]), "the row below moved");
        assert_eq!(ids.path(cell), Some(&[1, 2, 1, 0][..]), "its cells moved with it");
        assert_eq!(row_paths(&row).len(), 1, "an empty row carries only itself");
    }

    /// A table nested `depth` times, one cell wide.
    fn nested_table(depth: usize) -> Table {
        let mut table = Table::new(1, 1, 200.0);
        for _ in 1..depth {
            let mut outer = Table::new(1, 1, 200.0);
            outer.rows[0].cells[0].blocks = vec![std::sync::Arc::new(Block::Table(table))];
            table = outer;
        }
        table
    }

    #[test]
    fn the_deepest_supported_cell_paragraph_gets_an_id() {
        let mut doc = Document::new();
        doc.body.clear();
        doc.body.push(std::sync::Arc::new(Block::Table(nested_table(MAX_TABLE_DEPTH))));
        let ids = IdMap::bind(&doc, 1);
        // `[0]` is the outer table; each further level adds `[row, cell, block]`.
        let mut path = vec![0u32];
        for _ in 0..MAX_TABLE_DEPTH {
            path.extend([0, 0, 0]);
        }
        let deepest = ids.id_for(&path).expect("the innermost paragraph is addressed");
        assert_eq!(ids.path(deepest), Some(path.as_slice()));
        assert!(ids.id_for(&[0, 0, 0, 0]).is_some(), "the second table is addressed too");
    }

    #[test]
    fn shifting_and_removing_many_rows_in_one_pass_matches_one_at_a_time() {
        let doc = table_document();
        let mut one = IdMap::bind(&doc, 1);
        let mut many = IdMap::bind(&doc, 1);
        let left = one.id_for(&[1, 0, 1, 0]).expect("a cell paragraph of row 0");
        let lower = one.id_for(&[1, 1, 1, 0]).expect("a cell paragraph of row 1");
        // Make room for a cell in each row at index 1: two containers, one pass.
        let shifts: Vec<(Vec<u32>, u32, i64)> = vec![(vec![1, 0], 1, 1), (vec![1, 1], 1, 1)];
        many.shift_many(&shifts);
        for (container, at, by) in &shifts {
            one.shift(container, *at, *by);
        }
        assert_eq!(many.id_for(&[1, 0, 2, 0]), Some(left), "row 0's cell moved");
        assert_eq!(many.id_for(&[1, 1, 2, 0]), Some(lower), "row 1's cell moved");
        assert_eq!(many.len(), one.len(), "both passes move the same nodes");

        let mut one = IdMap::bind(&doc, 1);
        let mut many = IdMap::bind(&doc, 1);
        let removals: Vec<(Vec<u32>, u32)> = vec![(vec![1, 0], 0), (vec![1, 1], 0)];
        many.remove_many(&removals);
        for (container, index) in &removals {
            one.remove(container, *index);
        }
        assert_eq!(many.len(), one.len(), "both passes forget the same nodes");
        assert_eq!(many.id_for(&[1, 0, 0, 0]), one.id_for(&[1, 0, 0, 0]), "and move the rest alike");
    }

    #[test]
    fn a_batch_that_does_not_fit_spends_nothing() {
        let doc = three_paragraphs();
        let mut ids = IdMap::bind(&doc, 2);
        let base = ids.slice_base();
        let penultimate = BlockId(base.saturating_add(IDS_PER_REPLICA.saturating_sub(2)));
        ids.put_index(0, penultimate);
        let refused = ids.allocate_many(2).expect_err("one id is left and the batch asks for two");
        assert_eq!(refused.code, RefusalCode::BadRequest);
        assert!(refused.detail.contains("1 ids of its slice left"), "the refusal says how much room is left: {}", refused.detail);
        let one = ids.allocate_many(1).expect("the id that was free before the refused batch is still free");
        assert_eq!(one, vec![BlockId(base.saturating_add(IDS_PER_REPLICA.saturating_sub(1)))]);
    }

    #[test]
    fn a_column_and_a_row_removal_in_one_batch_move_a_surviving_node_by_both() {
        // Two grid columns; row 0 holds A alone, row 1 holds B and C. Removing column 0 drops A
        // and B, drops row 0 and moves C to row 0's only cell: two removals, one destination.
        let mut doc = Document::new();
        doc.body.clear();
        let mut table = Table::new(2, 2, 200.0);
        table.rows[0].cells.remove(1);
        doc.body.push(std::sync::Arc::new(Block::Table(table)));
        let mut ids = IdMap::bind(&doc, 1);
        let a = ids.id_for(&[0, 0, 0, 0]).expect("cell A's paragraph");
        let b = ids.id_for(&[0, 1, 0, 0]).expect("cell B's paragraph");
        let c = ids.id_for(&[0, 1, 1, 0]).expect("cell C's paragraph");

        ids.remove_many(&[(vec![0, 1], 0), (vec![0], 0)]);

        assert_eq!(ids.path(a), None, "A went with its column");
        assert_eq!(ids.path(b), None, "B went with its column");
        assert_eq!(ids.path(c), Some(&[0, 0, 0, 0][..]), "C reaches the destination both removals leave");
    }
}
