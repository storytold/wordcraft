//! Range editing on a [`Document`]: insert text, split paragraphs, delete ranges across
//! paragraphs and tables, apply character/paragraph formatting, copy a range to a fragment and
//! paste a fragment.

use std::collections::BTreeMap;
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::para::{InlineObject, OBJ, Run};
use crate::props::{CellMergeChange, CellProps, CharProps, ParaProps};
use crate::{Block, Blocks, DocError, Document, Paragraph, Part, PartKind, Path, Pos, Result, para_block};
use crate::{Table, table::MAX_TABLE_DEPTH};

/// Test-only: candidate trials the style-reuse search has spent since the last reset, per test
/// thread so tests running in parallel cannot count each other's trials. Lets the ring test
/// assert the search budget is actually being exercised (#10123 review).
#[cfg(test)]
thread_local! {
    pub(crate) static SEARCH_TRIALS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// A copied piece of a document: blocks, where the first and last paragraphs may be partial.
#[derive(Clone, Debug, PartialEq, Default, Serialize, Deserialize)]
pub struct Fragment {
    pub blocks: Vec<Block>,
    /// Copies of the text box stories its shapes show, by the source document's part id. Pasting
    /// gives each box a new story made from these.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub parts: BTreeMap<u32, Part>,
    /// Media items referenced by objects in this fragment.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty", with = "crate::byte_store")]
    pub media: BTreeMap<String, Arc<Vec<u8>>>,
    #[serde(skip)]
    box_alloc: DeferredBoxAlloc,
    /// Whether the copy ended at a paragraph mark. A heading copied with its paragraph mark is a
    /// section; a partial heading-text selection without one must paste inline.
    #[serde(default)]
    pub includes_paragraph_boundary: bool,
    /// Whether the last empty block is only the endpoint of a range ending at the next paragraph's
    /// start. Structural paste drops that marker, but preserves a real empty heading copied by
    /// `nav.copy` (which also ends at offset 0 of its last paragraph).
    #[serde(default)]
    pub trailing_endpoint_is_placeholder: bool,
    /// The document it was copied from, as the program numbers its open documents (`None`
    /// when unknown). A paste into that same document may keep a moved text box's link (see
    /// [`Document::insert_fragment_linked`]).
    #[serde(skip)]
    pub source: Option<u64>,
    /// The change stamps of the paragraphs of each of [`Fragment::parts`]' boxes, and of each box
    /// they link to, when it was copied, by part id. Part ids are reused once a box is deleted,
    /// and another document has ids of its own, so a paste takes a box of this document for the
    /// one that was copied, or for the one it linked to, only when it still has these stamps
    /// (#10051).
    #[serde(skip)]
    link_marks: BTreeMap<u32, Vec<u64>>,
    /// The boxes outside the fragment that linked to one of [`Fragment::parts`]' boxes when it was
    /// copied: by the id of the box linked to, the linking box's id and its stamps then.
    #[serde(skip)]
    link_in: BTreeMap<u32, (u32, Vec<u64>)>,
}

impl Fragment {
    /// A fragment from its blocks and the stories and media they reference.
    pub fn new(blocks: Vec<Block>, parts: BTreeMap<u32, Part>, media: BTreeMap<String, Arc<Vec<u8>>>) -> Self {
        Self {
            blocks,
            parts,
            media,
            includes_paragraph_boundary: false,
            trailing_endpoint_is_placeholder: false,
            box_alloc: DeferredBoxAlloc::default(),
            source: None,
            link_marks: BTreeMap::new(),
            link_in: BTreeMap::new(),
        }
    }

    /// Mark a copy that ended at a paragraph mark so structural heading paste can keep its blocks.
    pub fn with_paragraph_boundary(mut self, includes: bool) -> Self {
        self.includes_paragraph_boundary = includes;
        self
    }

    /// Mark the last empty block as an endpoint marker rather than a selected empty paragraph.
    pub fn with_trailing_endpoint_placeholder(mut self, is_placeholder: bool) -> Self {
        self.trailing_endpoint_is_placeholder = is_placeholder;
        self
    }

    /// Text box story IDs referenced by the fragment's objects in document order, falling
    /// back to the parts map's keys if no inline objects reference them.
    fn text_box_ids(&self) -> Vec<u32> {
        let mut ids = Vec::new();
        for b in &self.blocks {
            each_para(b, 0, &mut |p| {
                for o in &p.objects {
                    for id in o.text_boxes() {
                        if self.parts.get(&id).is_some_and(|part| part.kind == crate::PartKind::TextBox) {
                            ids.push(id);
                        }
                    }
                }
            });
        }
        if ids.is_empty() {
            ids.extend(self.parts.iter().filter(|(_, p)| p.kind == crate::PartKind::TextBox).map(|(id, _)| *id));
        }
        ids
    }

    /// Keep only the text-box stories reachable from `roots` (a selected member's objects).
    /// A canvas copy collects every member's story before the selection narrows it to one member;
    /// dropping the unreachable stories stops history paste from importing styles/lists used only
    /// by an unselected box (#10123 full review, Eck9g).
    pub fn retain_stories_from(&mut self, roots: &[u32]) {
        let mut keep: std::collections::BTreeSet<u32> = std::collections::BTreeSet::new();
        let mut todo: Vec<u32> = roots.to_vec();
        while let Some(id) = todo.pop() {
            if !keep.insert(id) { continue; }
            if let Some(part) = self.parts.get(&id) {
                for b in &part.blocks {
                    each_para(b, 0, &mut |p| {
                        for o in &p.objects {
                            for child in o.text_boxes() {
                                if self.parts.contains_key(&child) { todo.push(child); }
                            }
                        }
                    });
                }
            }
        }
        self.parts.retain(|id, _| keep.contains(id));
    }

    /// The plain text representation of the fragment's body, falling back to text box part stories
    /// when the body text has no real text (empty or only whitespace/object markers).
    pub fn plain_text(&self) -> String {
        let d = self.to_document();
        let text = d.plain_text(crate::StoryRef::Body);
        let has_body_text = text.chars().any(|c| !c.is_whitespace() && c != OBJ);
        if !has_body_text && !self.parts.is_empty() {
            let parts: Vec<String> =
                self.text_box_ids().into_iter().map(|id| d.plain_text(crate::StoryRef::Part(id))).filter(|s| !s.is_empty()).collect();
            if !parts.is_empty() {
                return parts.join("\n");
            }
        }
        text
    }
    /// The fragment as the body of a new document (default styles).
    pub fn to_document(&self) -> Document {
        let mut d = Document::new();
        d.body = self.blocks.iter().cloned().map(Arc::new).collect();
        d.parts = self.parts.clone();
        d.media = self.media.clone();
        d
    }
    /// Whether the fragment holds an equation (in tables too), which a copy also puts on the
    /// system clipboard as MathML (#816).
    pub fn has_equation(&self) -> bool {
        let mut found = false;
        for b in &self.blocks {
            each_para(b, 0, &mut |p| found |= p.objects.iter().any(|o| matches!(o, InlineObject::Equation { .. })));
        }
        found
    }
    /// The equation (its linear format and whether it is a display equation) when the fragment
    /// is that one equation and nothing else but white space and empty paragraphs: a copy of it
    /// also goes on the system clipboard in the MathML formats that equation editors read (#1297).
    pub fn sole_equation(&self) -> Option<(&str, bool)> {
        let mut found = None;
        for b in &self.blocks {
            let Block::Para(p) = b else { return None };
            for c in p.text.chars().filter(|c| !c.is_whitespace()) {
                if c != crate::para::OBJ || found.is_some() {
                    return None;
                }
                // The paragraph's only visible character, so its first object.
                match p.objects.first() {
                    Some(InlineObject::Equation { linear, display, .. }) => found = Some((linear.as_str(), *display)),
                    _ => return None,
                }
            }
        }
        found
    }
    /// The text a copy puts on the clipboard: [`Self::plain_text`] with symbol-font characters
    /// (Wingdings…) as their Unicode equivalents. Falls back to text box part stories when body
    /// text has no real text (empty or only whitespace/object markers).
    pub fn clipboard_text(&self) -> String {
        let d = self.to_document();
        let text = d.shown_text(crate::StoryRef::Body);
        let has_body_text = text.chars().any(|c| !c.is_whitespace() && c != OBJ);
        if !has_body_text && !self.parts.is_empty() {
            let parts: Vec<String> =
                self.text_box_ids().into_iter().map(|id| d.shown_text(crate::StoryRef::Part(id))).filter(|s| !s.is_empty()).collect();
            if !parts.is_empty() {
                return parts.join("\n");
            }
        }
        text
    }
    /// Add `piece` at the end, followed by a paragraph mark unless it already ends with one: how
    /// Word's Spike collects what it cuts. The piece's text box stories get ids after this
    /// fragment's, so pieces copied from different documents (or after an id was freed and reused)
    /// never share one.
    pub fn append_piece(&mut self, mut piece: Fragment) {
        let Some(last) = piece.blocks.last() else { return };
        let ends_with_mark = piece.blocks.len() >= 2 && matches!(last, Block::Para(p) if p.is_empty());
        if !ends_with_mark {
            let mut mark = Paragraph::new();
            if let Block::Para(p) = last {
                mark.props = p.props.clone();
            }
            piece.blocks.push(Block::Para(mark));
        }
        let next = self.parts.keys().next_back().map_or(1, |k| k.saturating_add(1));
        let ids: BTreeMap<u32, u32> = piece.parts.keys().zip(next..=u32::MAX).map(|(old, new)| (*old, new)).collect();
        let renumber = |b: &mut Block| {
            each_para_mut(b, 0, &mut |p| {
                let mut changed = false;
                for o in p.objects.iter_mut() {
                    for slot in o.text_box_slots() {
                        if let Some(new) = slot.and_then(|old| ids.get(&old)) {
                            *slot = Some(*new);
                            changed = true;
                        }
                    }
                }
                if changed {
                    p.touch();
                }
            })
        };
        piece.blocks.iter_mut().for_each(renumber);
        for (old, mut part) in std::mem::take(&mut piece.parts) {
            part.blocks.iter_mut().map(Arc::make_mut).for_each(renumber);
            if let Some(new) = ids.get(&old) {
                self.parts.insert(*new, part);
            }
        }
        // The empty paragraph after the last mark is where the next piece starts.
        if self.blocks.len() >= 2 && matches!(self.blocks.last(), Some(Block::Para(p)) if p.is_empty()) {
            self.blocks.pop();
        }
        self.blocks.append(&mut piece.blocks);
    }
    pub fn from_text(s: &str) -> Fragment {
        let lines: Vec<&str> = s.split('\n').collect();
        Fragment {
            blocks: lines.iter().map(|l| Block::Para(Paragraph::with_text(l.trim_end_matches('\r'), CharProps::default()))).collect(),
            ..Default::default()
        }
    }
}

/// Whether block `b`, in a block list the paragraph walk reaches at `depth`, has cells the walk
/// skips ([`crate::PARA_WALK_DEPTH`]). Bounded by that depth.
fn deeper_than_walk(b: &Block, depth: usize) -> bool {
    match b {
        Block::Para(_) => false,
        Block::Table(t) => t
            .rows
            .iter()
            .flat_map(|r| &r.cells)
            .any(|c| depth + 1 > crate::PARA_WALK_DEPTH || c.blocks.iter().any(|x| deeper_than_walk(x, depth + 1))),
    }
}

fn order(a: &Pos, b: &Pos) -> (Pos, Pos) {
    if a <= b { (a.clone(), b.clone()) } else { (b.clone(), a.clone()) }
}

/// The blocks in `t`'s cells, row by row.
fn cell_blocks(t: &Table) -> impl DoubleEndedIterator<Item = &Block> {
    t.rows.iter().flat_map(|r| r.cells.iter()).flat_map(|c| c.blocks.iter()).map(|b| &**b)
}

/// How many tables deep `t` goes, itself included: 1 when its cells hold no table (without
/// recursion: a pasted fragment may be deep).
fn table_height(t: &Table) -> usize {
    let mut most = 1;
    let mut stack: Vec<(&Block, usize)> = cell_blocks(t).map(|b| (b, 1)).collect();
    while let Some((b, d)) = stack.pop() {
        if let Block::Table(inner) = b {
            let d = d.saturating_add(1);
            most = most.max(d);
            stack.extend(cell_blocks(inner).map(|cb| (cb, d)));
        }
    }
    most
}

/// `b` as blocks nesting at most `room` tables deep: a table that would go deeper is replaced by
/// its paragraphs (tables in its cells too, document order), as the DOCX reader does.
/// Whether a fragment will actually end in a table once it is fitted to the destination depth
/// and its endpoint placeholder (if any) is dropped. Tracked structural paste must derive its
/// break bounds from these effective blocks, not from the raw clipboard tail.
/// The blocks actually inserted at `pos`: tables fitted to the destination depth. The
/// structural-heading decision (and the tracked-break bounds derived from it) must use these
/// effective blocks, not the raw clipboard tail: a too-deep table still shows an inner heading
/// in the raw blocks, but fitting expands it to paragraphs first (#10122 review).
fn fitted_fragment_blocks(frag: &Fragment, pos: &Pos) -> Vec<Block> {
    let room = MAX_TABLE_DEPTH.saturating_sub(pos.path.depth());
    let mut blocks = Vec::with_capacity(frag.blocks.len());
    for b in frag.blocks.iter().cloned() {
        fit_tables(b, room, &mut blocks);
    }
    blocks
}

fn fragment_ends_with_table_at(frag: &Fragment, pos: &Pos) -> bool {
    let mut blocks = fitted_fragment_blocks(frag, pos);
    if frag.trailing_endpoint_is_placeholder && blocks.len() > 1 && matches!(blocks.last(), Some(Block::Para(p)) if p.is_empty()) {
        blocks.pop();
    }
    matches!(blocks.last(), Some(Block::Table(_)))
}

fn fit_tables(b: Block, room: usize, out: &mut Vec<Block>) {
    match b {
        Block::Table(t) if room == 0 => {
            let mut stack: Vec<&Block> = cell_blocks(&t).rev().collect();
            while let Some(cb) = stack.pop() {
                match cb {
                    Block::Para(p) => out.push(Block::Para(p.clone())),
                    Block::Table(inner) => stack.extend(cell_blocks(inner).rev()),
                }
            }
        }
        Block::Table(mut t) if table_height(&t) > room => {
            for cell in t.rows.iter_mut().flat_map(|r| r.cells.iter_mut()) {
                let mut kept = Vec::new();
                for cb in std::mem::take(&mut cell.blocks) {
                    fit_tables(Arc::unwrap_or_clone(cb), room.saturating_sub(1), &mut kept);
                }
                cell.blocks = kept.into_iter().map(Arc::new).collect();
            }
            out.push(Block::Table(t));
        }
        b => out.push(b),
    }
}

/// Give a copied body paragraph a new cache identity. `Paragraph::rev` is skipped by serde and is
/// process-unique, but a clipboard fragment cloned from this document carries the source
/// paragraph's rev into the inserted block; an untracked interior block was inserted without
/// touching it. That makes a copy indistinguishable from the original on a later identity check
/// (e.g. Repeat's Apply-product provenance). A paste is a new paragraph, while a path-shift move
/// inside the document keeps its rev. Only the top-level body paragraphs are refreshed: blocks
/// without text boxes are intentionally shared with the fragment's text-box stories, and cloning
/// them just to bump a cache rev would break that paste-time sharing (#10126 review, finding
/// 4901569350 follow-up).
fn fresh_rev_blocks(blocks: &mut [Block]) {
    for b in blocks {
        if let Block::Para(p) = b {
            p.touch();
        }
    }
}

/// Nesting limit when following text boxes inside text boxes.
const MAX_BOX_DEPTH: usize = 8;
/// Most text box stories one paste may create (hostile documents can fan out).
const MAX_PASTED_BOXES: usize = 4096;
/// Most text box content (estimated bytes, see [`block_cost`]) one paste may copy: thousands of
/// boxes can show the same story, and each needs a story of its own. Blocks without text boxes
/// are shared between those stories, not copied, so they are not charged per box.
const MAX_PASTED_BOX_BYTES: usize = 32 << 20;

/// The allocation failures to report for one paste. Copy limits are tracked separately.
#[derive(Debug, Default)]
struct BoxAllocFailures {
    failed: usize,
    error: Option<String>,
}

impl BoxAllocFailures {
    fn merge(&mut self, other: Self) {
        self.failed = self.failed.saturating_add(other.failed);
        if self.error.is_none() {
            self.error = other.error;
        }
    }

    fn warn(&self) {
        if self.failed > 0 {
            let reason = self.error.as_deref().unwrap_or("no free part id");
            let noun = if self.failed == 1 { "text box is" } else { "text boxes are" };
            log::warn!("adopt_text_box: {} {noun} left empty; cannot add a part: {reason}", self.failed);
        }
    }
}

/// An adoption may be inserted, bypass the normal insert path, or be abandoned. Its report is
/// shared by clones of the adopted fragment and belongs to this adoption until consumed.
#[derive(Clone, Debug, Default)]
struct DeferredBoxAlloc(Option<Arc<DeferredBoxAllocWarning>>);

#[derive(Debug)]
struct DeferredBoxAllocWarning(std::sync::Mutex<BoxAllocFailures>);

impl Drop for DeferredBoxAllocWarning {
    fn drop(&mut self) {
        self.0.get_mut().unwrap_or_else(std::sync::PoisonError::into_inner).warn();
    }
}

impl DeferredBoxAlloc {
    fn new(failures: BoxAllocFailures) -> Self {
        Self((failures.failed > 0).then(|| Arc::new(DeferredBoxAllocWarning(std::sync::Mutex::new(failures)))))
    }

    fn take(&self) -> BoxAllocFailures {
        match &self.0 {
            Some(warning) => std::mem::take(&mut *warning.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner)),
            None => BoxAllocFailures::default(),
        }
    }
}

// A diagnostic does not change fragment contents.
impl PartialEq for DeferredBoxAlloc {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

/// What a paste may still spend on text box stories.
struct BoxBudget {
    stories: usize,
    bytes: usize,
    /// The source stories being copied, innermost last: a box inside one of them showing it
    /// again is a cycle.
    active: Vec<u32>,
    /// Each source story's cost ([`block_cost`]), worked out once per paste: a story too big for
    /// what is left is not walked again for every box that shows it.
    costs: BTreeMap<u32, usize>,
    /// Boxes left without a story because the paste's budget couldn't hold theirs.
    skipped: usize,
    alloc: BoxAllocFailures,
    /// A box the fragment has no story for may show this document's story of that id (a
    /// fragment copied from this document without its parts). Off for another document's
    /// fragment, whose ids mean nothing here.
    local: bool,
    /// Which links (Create Link) the pasted boxes may keep ([`KeptLinks`]). `None`: every
    /// pasted box stands alone.
    links: Option<KeptLinks>,
}

/// A cut or moved text box comes back still linked, as Word keeps the chain when the anchor is
/// cut and pasted, or moved, in one document (#10051). Part ids mean nothing across documents,
/// so a box is only taken for the one that was copied when its paragraphs' change stamps are the
/// ones the fragment recorded ([`Fragment::link_marks`]): another document's box, or a later box
/// given a freed id, has others. A box whose story no box here shows any more (it was taken
/// away, not copied; tracked deletions count as taken away) keeps its link: to a box still shown,
/// still empty (as Create Link needs; text typed into it since would be hidden) and that no other
/// box links to, each claimed once, so a second paste of the same cut stands alone; to a box of
/// the same fragment that was taken away too, which is linked once every box is made; and a box
/// still shown that linked to a box of the fragment is linked to its new box. A paste that isn't
/// known to come from this document ([`Document::insert_fragment`]) does this only while the old
/// story is still in the document, as a one-step move leaves it before the end-of-command prune.
/// Never to the box the paste goes into, or to one whose chain flows on into it: the pasted
/// box's anchor would sit in text its own chain shows.
struct KeptLinks {
    /// The text boxes this document shows once every tracked change is accepted, before the paste.
    shown: std::collections::BTreeSet<u32>,
    /// Boxes something shown already links to, or an earlier box of this paste claimed.
    taken: std::collections::BTreeSet<u32>,
    /// The fragment's [`Fragment::link_marks`].
    marks: BTreeMap<u32, Vec<u64>>,
    /// The fragment's [`Fragment::link_in`].
    link_in: BTreeMap<u32, (u32, Vec<u64>)>,
    /// The text box story the paste goes into, if it goes into one.
    into: Option<u32>,
    /// The fragment is known to come from this document.
    same_doc: bool,
    /// The new story made for each box of the fragment (the first, for one shown twice), and
    /// whether the box was taken away rather than copied.
    made: BTreeMap<u32, (u32, bool)>,
    /// Links between boxes of the fragment, to make once all are: the new box and the fragment's
    /// id of the box it links to.
    within: Vec<(u32, u32)>,
    /// The fragment's boxes an earlier box of this paste links to.
    claimed: std::collections::BTreeSet<u32>,
}

/// What [`KeptLinks::keep`] decides for a pasted box.
#[derive(Default)]
struct Keep {
    /// The box it links to, a box already in the document.
    next: Option<u32>,
    /// The box of the fragment it links to, once that one is made.
    within: Option<u32>,
    /// Taken away, not copied.
    moved: bool,
}

impl KeptLinks {
    fn new(doc: &Document, frag: &Fragment, into: crate::StoryRef, same_doc: bool) -> KeptLinks {
        let shown = doc.accepted_text_boxes();
        let taken = shown.iter().filter_map(|id| doc.parts.get(id).and_then(|p| p.body.next)).collect();
        let into = match into {
            crate::StoryRef::Part(id) => Some(id),
            crate::StoryRef::Body => None,
        };
        KeptLinks {
            shown,
            taken,
            marks: frag.link_marks.clone(),
            link_in: frag.link_in.clone(),
            into,
            same_doc,
            made: BTreeMap::new(),
            within: Vec::new(),
            claimed: std::collections::BTreeSet::new(),
        }
    }

    /// Whether the fragment's copy of box `old` is still shown here, whose story the paste would
    /// copy. A shown box of that id with other change stamps is another box that was given the
    /// id after the copy was taken away. `copied`: the fragment has the box's story.
    fn original_shown(&self, doc: &Document, old: u32, copied: bool) -> bool {
        self.shown.contains(&old) && !(copied && self.marks.get(&old).is_some_and(|m| link_mark(doc, old).as_ref() != Some(m)))
    }

    /// Whether box `old` of the fragment was taken away (cut, or moved) and its link may come
    /// back; for a paste of unknown source, only while the old story is still here unchanged.
    fn moved(&self, doc: &Document, old: u32, copied: bool) -> bool {
        if self.original_shown(doc, old, copied) {
            return false;
        }
        self.same_doc || (copied && self.marks.get(&old).is_some_and(|m| link_mark(doc, old).as_ref() == Some(m)))
    }

    /// The link pasted box `old`, linking to `next`, keeps in `doc`. `parts`: the fragment's
    /// stories. A story in `parts` is the fragment's copy, whose link may name a box deleted since
    /// and its id given to another box; one that isn't is still in `doc`, whose link ended when
    /// its target went.
    fn keep(&mut self, doc: &Document, old: u32, next: Option<u32>, parts: &BTreeMap<u32, Part>) -> Keep {
        let copied = parts.contains_key(&old);
        let moved = self.moved(doc, old, copied);
        let mut kept = Keep { moved, ..Keep::default() };
        let Some(n) = next.filter(|n| moved && *n != old) else {
            return kept;
        };
        if !self.same_doc && doc.parts.get(&old).map(|p| p.body.next) != Some(Some(n)) {
            return kept;
        }
        if parts.contains_key(&n) && self.moved(doc, n, true) {
            // It travels with the box: linked once both are made.
            if self.claimed.insert(n) {
                kept.within = Some(n);
            }
            return kept;
        }
        if !self.shown.contains(&n) || self.taken.contains(&n) {
            return kept;
        }
        if copied && self.marks.get(&n) != link_mark(doc, n).as_ref() {
            return kept;
        }
        if let Some(into) = self.into {
            // `n` and the boxes it flows on into, each once (a broken file may loop).
            let mut seen = std::collections::BTreeSet::new();
            let mut at = Some(n);
            while let Some(id) = at.filter(|id| seen.insert(*id)) {
                if id == into {
                    return kept;
                }
                at = doc.parts.get(&id).and_then(|p| p.body.next);
            }
        }
        // Empty: nothing visible that linking would hide behind the pasted box's story.
        if !doc.story_is_empty(crate::StoryRef::Part(n)) {
            return kept;
        }
        self.taken.insert(n);
        kept.next = Some(n);
        kept
    }

    /// Box `old` of the fragment got the new story `id`.
    fn made(&mut self, old: u32, id: u32, kept: &Keep) {
        self.made.entry(old).or_insert((id, kept.moved));
        if let Some(n) = kept.within {
            self.within.push((id, n));
        }
    }

    /// Make the links that need every pasted box: between the fragment's boxes, and from a box
    /// still shown to the new story of the fragment's box it linked to.
    fn finish(self, doc: &mut Document) {
        for (id, n) in &self.within {
            let Some((to, _)) = self.made.get(n) else { continue };
            // Not into a circle.
            if !chain_from(doc, *to).contains(id)
                && let Some(p) = doc.parts.get_mut(id)
            {
                p.body.next = Some(*to);
            }
        }
        if self.link_in.is_empty() {
            return;
        }
        // A box of the fragment still in the text (a tracked deletion) is still linked to.
        let in_text = doc.shown_text_boxes();
        for (old, (from, mark)) in &self.link_in {
            let Some((to, true)) = self.made.get(old).copied() else { continue };
            let ends = doc.parts.get(from).map(|p| p.body.next);
            let free = match ends {
                Some(None) => true,
                // Not pruned yet: the box it linked to is only a story nobody shows.
                Some(Some(n)) => n == *old && !in_text.contains(old) && self.marks.get(old) == link_mark(doc, *old).as_ref(),
                None => false,
            };
            if !free || !self.shown.contains(from) || link_mark(doc, *from).as_ref() != Some(mark) {
                continue;
            }
            // The pasted box's anchor mustn't sit in text the chain shows.
            let chain = chain_around(doc, *from);
            if self.into.is_some_and(|i| chain.contains(&i)) || chain_from(doc, to).contains(from) {
                continue;
            }
            if let Some(p) = doc.parts.get_mut(from) {
                p.body.next = Some(to);
            }
        }
    }
}

/// `id` and the boxes it flows on into, each once (a broken file may loop).
fn chain_from(doc: &Document, id: u32) -> std::collections::BTreeSet<u32> {
    let mut seen = std::collections::BTreeSet::new();
    let mut at = Some(id);
    while let Some(id) = at.filter(|id| seen.insert(*id)) {
        at = doc.parts.get(&id).and_then(|p| p.body.next);
    }
    seen
}

/// The boxes of the chain `id` is in, before it and after it.
fn chain_around(doc: &Document, id: u32) -> std::collections::BTreeSet<u32> {
    let mut seen = chain_from(doc, id);
    let mut at = id;
    while let Some(before) = doc.parts.iter().find(|(b, p)| p.body.next == Some(at) && !seen.contains(b)).map(|(b, _)| *b) {
        seen.insert(before);
        at = before;
    }
    seen
}

/// What tells text box story `id` from a later box given the same id: its paragraphs' change
/// stamps, which no new paragraph shares. `None` when there is no such story.
fn link_mark(doc: &Document, id: u32) -> Option<Vec<u64>> {
    let blocks = doc.story(crate::StoryRef::Part(id))?;
    Some(blocks.iter().filter_map(|b| b.as_para().map(|p| p.rev)).collect())
}

impl BoxBudget {
    fn new() -> BoxBudget {
        BoxBudget {
            stories: MAX_PASTED_BOXES,
            bytes: MAX_PASTED_BOX_BYTES,
            active: Vec::new(),
            costs: BTreeMap::new(),
            skipped: 0,
            alloc: BoxAllocFailures::default(),
            local: true,
            links: None,
        }
    }
}

/// Rough size of a block's content, and whether it holds text boxes (and so must be copied).
fn block_cost(b: &Block) -> (usize, bool) {
    let (mut cost, mut boxes) = (std::mem::size_of::<Block>(), false);
    each_para(b, 0, &mut |p| {
        let items = p
            .runs
            .len()
            .saturating_mul(std::mem::size_of::<Run>())
            .saturating_add(p.objects.len().saturating_mul(std::mem::size_of::<InlineObject>()));
        let objects = p.objects.iter().fold(0usize, |n, o| n.saturating_add(object_cost(o)));
        cost = cost.saturating_add(p.text.len()).saturating_add(items).saturating_add(objects);
        // The formatting a clone copies too: style ids, font names and the like in the runs,
        // the mark and the paragraph's properties.
        let runs = p.runs.iter().filter(|r| !r.props.is_empty()).fold(0usize, |n, r| n.saturating_add(serialized_len(&r.props)));
        let props = serialized_len(&p.props).saturating_add(serialized_len(&p.mark)).saturating_add(p.section.as_ref().map_or(0, serialized_len));
        cost = cost.saturating_add(runs).saturating_add(props);
        boxes |= box_ids(p).next().is_some();
    });
    (cost, boxes)
}

/// Rough heap bytes a clone of `o` copies beyond its own storage: its strings and lists, and its
/// group members however deep. What it shares through `Arc` (pictures' embedded objects, charts,
/// freeforms, wrap polygons, gradients) is not copied, so not counted.
fn object_cost(o: &InlineObject) -> usize {
    let float = |f: &crate::para::Float| f.alt.text.len().saturating_add(f.alt.title.len());
    let mut cost = 0usize;
    let mut todo = vec![o];
    while let Some(o) = todo.pop() {
        let add = match o {
            InlineObject::Image { media, alt, float: f, .. } => media.len().saturating_add(alt.len()).saturating_add(float(f)),
            InlineObject::Graphic { alt, float: f, .. } => alt.len().saturating_add(float(f)),
            InlineObject::Shape { float: f, extra, .. } => {
                let warp = extra.warp.as_ref().map_or(0, |w| {
                    let adj = w.adj.iter().map(|(name, _)| std::mem::size_of::<(String, i64)>().saturating_add(name.len()));
                    adj.fold(w.preset.len(), usize::saturating_add)
                });
                float(f).saturating_add(warp)
            }
            InlineObject::Group { float: f, children, .. } => {
                todo.extend(children.iter().map(|c| &c.obj));
                children.len().saturating_mul(std::mem::size_of::<crate::para::GroupChild>()).saturating_add(float(f))
            }
            InlineObject::Field { instr, result, form, .. } => instr.len().saturating_add(result.len()).saturating_add(form.len()),
            InlineObject::FieldStart { instr, .. } => instr.len(),
            InlineObject::ControlStart { control } => std::mem::size_of::<crate::control::ContentControl>().saturating_add(serialized_len(control)),
            InlineObject::NoteRef { custom, .. } => custom.len(),
            InlineObject::BookmarkStart { name } | InlineObject::BookmarkEnd { name } => name.len(),
            InlineObject::PermStart { group, editor, .. } => group.len().saturating_add(editor.len()),
            InlineObject::Equation { linear, math, .. } => linear.len().saturating_add(math.heap_bytes()),
            InlineObject::Ruby { base, ruby, lang, props, .. } => {
                [base.len(), ruby.len(), lang.len(), std::mem::size_of::<CharProps>(), serialized_len(props)]
                    .into_iter()
                    .fold(0, usize::saturating_add)
            }
            InlineObject::Opaque { format, xml, text } => format.len().saturating_add(xml.len()).saturating_add(text.len()),
            InlineObject::FieldEnd
            | InlineObject::ControlEnd
            | InlineObject::CommentStart { .. }
            | InlineObject::CommentEnd { .. }
            | InlineObject::PermEnd { .. }
            | InlineObject::PositionalTab { .. } => 0,
        };
        cost = cost.saturating_add(add);
    }
    cost
}

/// Length of `v` written as JSON: at least the bytes of every string and list it owns. For the
/// nested formatting and control types, which share nothing through `Arc`.
fn serialized_len<T: Serialize>(v: &T) -> usize {
    struct Count(usize);
    impl std::io::Write for Count {
        fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
            self.0 = self.0.saturating_add(b.len());
            Ok(b.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut n = Count(0);
    let _ = serde_json::to_writer(&mut n, v);
    n.0
}

/// Call `f` on every paragraph of a block, in document order, however deep its tables nest. The
/// walk keeps its own stack instead of recursing, so it is complete: a text box it doesn't reach
/// is shown nowhere, which pruning relies on (#1339). `_depth` is unused (callers keep passing it).
pub(crate) fn each_para<'a>(b: &'a Block, _depth: usize, f: &mut dyn FnMut(&'a Paragraph)) {
    // Most blocks are paragraphs, which need no stack.
    if let Block::Para(p) = b {
        return f(p);
    }
    let mut todo = vec![b];
    while let Some(b) = todo.pop() {
        match b {
            Block::Para(p) => f(p),
            Block::Table(t) => {
                // Last first, so they come off the stack in document order.
                let cells = t.rows.iter().rev().flat_map(|r| r.cells.iter().rev());
                todo.extend(cells.flat_map(|c| c.blocks.iter().rev()).map(|cb| &**cb));
            }
        }
    }
}

/// [`each_para`], changing the paragraphs.
pub(crate) fn each_para_mut(b: &mut Block, _depth: usize, f: &mut dyn FnMut(&mut Paragraph)) {
    if let Block::Para(p) = b {
        return f(p);
    }
    let mut todo = vec![b];
    while let Some(b) = todo.pop() {
        match b {
            Block::Para(p) => f(p),
            Block::Table(t) => {
                let cells = t.rows.iter_mut().rev().flat_map(|r| r.cells.iter_mut().rev());
                todo.extend(cells.flat_map(|c| c.blocks.iter_mut().rev()).map(Arc::make_mut));
            }
        }
    }
}

/// Whether a paragraph anywhere in `b` (also inside tables) uses paragraph or character style
/// `id` (tables to 16 levels deep). Table styles are the engine's `table.deleteStyle`'s job.
fn uses_style(b: &Block, id: &str, depth: usize) -> bool {
    let is = |s: &Option<String>| s.as_deref() == Some(id);
    match b {
        Block::Para(p) => is(&p.props.style) || is(&p.mark.style) || p.runs.iter().any(|r| is(&r.props.style)),
        Block::Table(t) if depth < 16 => {
            t.rows.iter().flat_map(|r| r.cells.iter()).flat_map(|c| c.blocks.iter()).any(|cb| uses_style(cb, id, depth + 1))
        }
        Block::Table(_) => false,
    }
}

/// Point every paragraph and run in `b` that uses style `from` at `to`; returns how many
/// paragraphs changed.
fn restyle_block(b: &mut Block, from: &str, to: &Option<String>, depth: usize) -> usize {
    let fix = |s: &mut Option<String>| {
        if s.as_deref() == Some(from) {
            s.clone_from(to);
            true
        } else {
            false
        }
    };
    match b {
        Block::Para(p) => {
            let mut changed = fix(&mut p.props.style);
            changed |= fix(&mut p.mark.style);
            for r in &mut p.runs {
                changed |= fix(&mut r.props.style);
            }
            if changed {
                p.normalize();
                p.touch();
            }
            usize::from(changed)
        }
        Block::Table(t) => {
            let mut n = 0;
            if depth < 16 {
                for cell in t.rows.iter_mut().flat_map(|r| r.cells.iter_mut()) {
                    for cb in &mut cell.blocks {
                        if uses_style(cb, from, depth + 1) {
                            n += restyle_block(Arc::make_mut(cb), from, to, depth + 1);
                        }
                    }
                }
            }
            n
        }
    }
}

/// What [`Document::adopt_with`] renumbers in another document's content: media keys, lists,
/// note and comment stories, comment ids, text boxes (one it doesn't bring is dropped), revisions
/// (after ours, at `rev`; an id past the `revs` it brings is dropped) and styles (those kept under new ids; unstyled paragraphs take
/// `default_style` when it's given).
struct Relink<'a> {
    media: &'a BTreeMap<String, String>,
    nums: &'a BTreeMap<u32, u32>,
    notes: &'a BTreeMap<u32, u32>,
    comments: &'a BTreeMap<u32, u32>,
    boxes: &'a BTreeMap<u32, Part>,
    /// Added to permission range ids: ours come first.
    perms: u32,
    rev: u32,
    revs: u32,
    styles: &'a BTreeMap<String, String>,
    default_style: Option<&'a str>,
}

impl Relink<'_> {
    fn block(&self, b: &mut Block) {
        // Its own stack, like `each_para_mut`: tables however deeply nested are relinked (#1339).
        let mut todo = vec![b];
        while let Some(b) = todo.pop() {
            match b {
                Block::Para(p) => self.para(p),
                Block::Table(t) => {
                    self.style(&mut t.props.style);
                    self.shift_change(&mut t.props.fmt_change);
                    if let Some(c) = t.props.fmt_change.as_mut() {
                        self.style(&mut c.old.style);
                    }
                    for row in t.rows.iter_mut() {
                        self.shift_change(&mut row.props.fmt_change);
                        for cell in row.cells.iter_mut() {
                            self.shift_cell_changes(&mut cell.props);
                            todo.extend(cell.blocks.iter_mut().map(Arc::make_mut));
                        }
                    }
                }
            }
        }
    }

    fn style(&self, id: &mut Option<String>) {
        if let Some(new) = id.as_ref().and_then(|i| self.styles.get(i)) {
            *id = Some(new.clone());
        }
    }

    /// A paragraph's style: unstyled ones take `default_style` when it's given.
    fn para_style(&self, id: &mut Option<String>) {
        match (&*id, self.default_style) {
            (None, Some(d)) => *id = Some(d.to_string()),
            _ => self.style(id),
        }
    }

    fn num(&self, n: &mut Option<crate::props::NumRef>) {
        if let Some(n) = n.as_mut()
            && n.num != 0
        {
            n.num = self.nums.get(&n.num).copied().unwrap_or(0);
        }
    }

    /// Our id for the other document's revision `r`, if it has one.
    fn rev_id(&self, r: u32) -> Option<u32> {
        if r < self.revs { self.rev.checked_add(r) } else { None }
    }

    fn shift_change<T>(&self, c: &mut Option<Box<crate::props::PropChange<T>>>) {
        match (c.as_ref().and_then(|c| self.rev_id(c.rev)), c.as_mut()) {
            (Some(v), Some(x)) => x.rev = v,
            _ => *c = None,
        }
    }

    /// Earlier formatting can also carry a tracked cell merge from the source document.
    fn shift_cell_changes(&self, mut props: &mut CellProps) {
        loop {
            props.merge_change = props.merge_change.and_then(|merge| self.rev_id(merge.rev).map(|rev| CellMergeChange { rev, ..merge }));
            self.shift_change(&mut props.fmt_change);
            let Some(change) = props.fmt_change.as_deref_mut() else { break };
            props = &mut change.old;
        }
    }

    fn para(&self, p: &mut Paragraph) {
        self.num(&mut p.props.numbering);
        self.para_style(&mut p.props.style);
        for r in &mut p.runs {
            self.style(&mut r.props.style);
        }
        self.style(&mut p.mark.style);
        for c in p.runs.iter_mut().map(|r| &mut r.props).chain([&mut p.mark]) {
            c.ins = c.ins.and_then(|r| self.rev_id(r));
            c.del = c.del.and_then(|r| self.rev_id(r));
            self.shift_change(&mut c.fmt_change);
            // A tracked change's old formatting names styles and lists as the live one does.
            if let Some(f) = c.fmt_change.as_mut() {
                self.style(&mut f.old.style);
            }
        }
        self.shift_change(&mut p.props.fmt_change);
        if let Some(f) = p.props.fmt_change.as_mut() {
            self.para_style(&mut f.old.style);
            self.num(&mut f.old.numbering);
        }
        if let Some(s) = p.section.as_deref_mut() {
            self.shift_change(&mut s.fmt_change);
        }
        match (p.props.num_change.as_ref().and_then(|c| self.rev_id(c.rev)), p.props.num_change.as_mut()) {
            (Some(v), Some(c)) => c.rev = v,
            _ => p.props.num_change = None,
        }
        for o in &mut p.objects {
            self.object(o, 0);
        }
        p.touch();
    }

    fn object(&self, o: &mut InlineObject, depth: usize) {
        // An id that names nothing here becomes one that names nothing at all.
        let map = |m: &BTreeMap<u32, u32>, id: &mut u32| *id = m.get(id).copied().unwrap_or(u32::MAX);
        match o {
            InlineObject::Image { media, .. } => {
                if let Some(k) = self.media.get(media.as_str()) {
                    *media = k.clone();
                }
            }
            InlineObject::Graphic { graphic, .. } => {
                let mapped = |m: &str| self.media.get(m).filter(|k| k.as_str() != m);
                if graphic.items.iter().any(|i| matches!(i, crate::graphic::GraphicItem::Image { media, .. } if mapped(media).is_some())) {
                    for i in &mut Arc::make_mut(graphic).items {
                        if let crate::graphic::GraphicItem::Image { media, .. } = i
                            && let Some(k) = self.media.get(media.as_str())
                        {
                            *media = k.clone();
                        }
                    }
                }
            }
            InlineObject::Group { children, .. } if depth < MAX_BOX_DEPTH => children.iter_mut().for_each(|c| self.object(&mut c.obj, depth + 1)),
            InlineObject::NoteRef { id, .. } => map(self.notes, id),
            InlineObject::CommentStart { id } | InlineObject::CommentEnd { id } => map(self.comments, id),
            InlineObject::PermStart { id, .. } | InlineObject::PermEnd { id } => *id = id.saturating_add(self.perms),
            _ => {}
        }
        for story in o.text_box_slots() {
            if story.is_some_and(|id| !self.boxes.contains_key(&id)) {
                *story = None;
            }
        }
    }
}

/// One past the highest permission range id in `blocks`.
fn perm_end<'a>(blocks: impl Iterator<Item = &'a Arc<Block>>) -> u32 {
    let mut end = 0u32;
    for b in blocks {
        each_para(b, 0, &mut |p| {
            for o in &p.objects {
                if let InlineObject::PermStart { id, .. } | InlineObject::PermEnd { id } = o {
                    end = end.max(id.saturating_add(1));
                }
            }
        });
    }
    end
}

/// Text box story ids of a paragraph's shapes.
fn box_ids(p: &Paragraph) -> impl Iterator<Item = u32> + '_ {
    p.objects.iter().flat_map(InlineObject::text_boxes)
}

/// Remap media references in an inline object.
fn remap_media_object(o: &mut InlineObject, map: &BTreeMap<String, String>, depth: usize) {
    match o {
        InlineObject::Image { media, .. } => {
            if let Some(k) = map.get(media.as_str()) {
                *media = k.clone();
            }
        }
        InlineObject::Graphic { graphic, .. } => {
            let mapped = |m: &str| map.get(m).filter(|k| k.as_str() != m);
            if graphic.items.iter().any(|i| matches!(i, crate::graphic::GraphicItem::Image { media, .. } if mapped(media).is_some())) {
                for i in &mut Arc::make_mut(graphic).items {
                    if let crate::graphic::GraphicItem::Image { media, .. } = i
                        && let Some(k) = map.get(media.as_str())
                    {
                        *media = k.clone();
                    }
                }
            }
        }
        InlineObject::Group { children, .. } if depth < MAX_BOX_DEPTH => {
            for child in children {
                remap_media_object(&mut child.obj, map, depth + 1);
            }
        }
        _ => {}
    }
}

/// Remap media references in a block.
fn remap_media_block(b: &mut Block, map: &BTreeMap<String, String>) {
    each_para_mut(b, 0, &mut |p| {
        for o in &mut p.objects {
            remap_media_object(o, map, 0);
        }
    });
}

/// Remaps media references across `blocks` and any text box stories in `parts`.
fn remap_media_in(blocks: &mut [Block], parts: &mut BTreeMap<u32, Part>, map: &BTreeMap<String, String>) {
    if map.is_empty() {
        return;
    }
    for b in blocks {
        remap_media_block(b, map);
    }
    for part in parts.values_mut() {
        for b in &mut part.blocks {
            remap_media_block(Arc::make_mut(b), map);
        }
    }
}
/// Visit `(index, item)` in forward (`!last`) or reverse (`last`) order, returning the first `Some`.
fn find_in_slice<T>(slice: &[T], last: bool, mut f: impl FnMut(usize, &T) -> Option<Path>) -> Option<Path> {
    if last { slice.iter().enumerate().rev().find_map(|(i, x)| f(i, x)) } else { slice.iter().enumerate().find_map(|(i, x)| f(i, x)) }
}

/// First (`last == false`) or last (`last == true`) paragraph path inside `blk`,
/// matching [`crate::text_walk::walk`] order and bounded by [`crate::PARA_WALK_DEPTH`].
fn edge_para_in_block(blk: &Block, prefix: &mut Vec<u32>, depth: usize, last: bool) -> Option<Path> {
    if depth > crate::PARA_WALK_DEPTH {
        return None;
    }
    match blk {
        Block::Para(_) => Some(Path(prefix.clone())),
        Block::Table(t) => find_in_slice(&t.rows, last, |r, row| {
            find_in_slice(&row.cells, last, |c, cell| {
                prefix.push(r as u32);
                prefix.push(c as u32);
                let found = find_in_slice(&cell.blocks, last, |bi, b| {
                    prefix.push(bi as u32);
                    let res = edge_para_in_block(b, prefix, depth + 1, last);
                    prefix.pop();
                    res
                });
                prefix.pop();
                prefix.pop();
                found
            })
        }),
    }
}

/// Trim a paragraph to the offset range `from..to`, optionally clearing section breaks.
fn trim_para(para: &Paragraph, from: usize, to: usize, clear_section: bool) -> Paragraph {
    let mut p = para.clone();
    let _ = p.delete(to.min(p.len()), p.len());
    let _ = p.delete(0, from.min(p.len()));
    if clear_section {
        p.section = None;
    }
    p
}

/// Whether a style id looks like a heading (built-in `HeadingN` or localized `标题N`).
fn is_heading_style_id(id: Option<&str>) -> bool {
    id.is_some_and(|id| {
        let lower = id.to_ascii_lowercase();
        lower.starts_with("heading") || lower.starts_with("标题")
    })
}

impl Document {
    /// Convert notes between footnotes and endnotes: footnotes (`foot`) become endnotes and
    /// endnotes (`end`) footnotes, both at once to swap them. Each note's kind changes, as do its
    /// reference marks wherever they are (the body, text boxes, the note's own mark) and the
    /// note styles (Footnote Text and Footnote Reference to their endnote twins and back).
    /// Returns how many notes changed.
    pub fn convert_notes(&mut self, foot: bool, end: bool) -> usize {
        use crate::para::NoteKind;
        let flips: std::collections::HashSet<u32> = self
            .parts
            .iter()
            .filter(|(_, p)| (foot && p.kind == PartKind::Footnote) || (end && p.kind == PartKind::Endnote))
            .map(|(id, _)| *id)
            .collect();
        if flips.is_empty() {
            return 0;
        }
        let swap = |s: &mut Option<String>| {
            let to = match s.as_deref() {
                Some("FootnoteText") => "EndnoteText",
                Some("EndnoteText") => "FootnoteText",
                Some("FootnoteReference") => "EndnoteReference",
                Some("EndnoteReference") => "FootnoteReference",
                _ => return,
            };
            *s = Some(to.to_string());
        };
        let refers = |p: &Paragraph| p.objects.iter().any(|o| matches!(o, InlineObject::NoteRef { id, .. } if flips.contains(id)));
        // In a paragraph: flip the converted notes' marks and their runs' reference style; in a
        // converted note's own story also the paragraph style.
        let convert = |p: &mut Paragraph, in_note: bool| {
            if !in_note && !refers(p) {
                return;
            }
            let offs = p.object_offsets();
            let mut at = Vec::new();
            for (k, o) in p.objects.iter_mut().enumerate() {
                if let InlineObject::NoteRef { kind, id, .. } = o
                    && flips.contains(id)
                {
                    *kind = if *kind == NoteKind::Footnote { NoteKind::Endnote } else { NoteKind::Footnote };
                    at.extend(offs.get(k).copied());
                }
            }
            // Reference offsets and run boundaries are ordered; do not restart at the first
            // reference for every run, including runs after the last reference.
            let mut at = at.into_iter().peekable();
            let mut start = 0usize;
            for r in &mut p.runs {
                crate::work::steps(1);
                let end = start.saturating_add(r.len);
                while at.peek().is_some_and(|&o| o < start) {
                    crate::work::steps(1);
                    at.next();
                }
                if at.peek().is_some_and(|&o| o < end) {
                    swap(&mut r.props.style);
                }
                start = end;
            }
            if in_note {
                swap(&mut p.props.style);
                swap(&mut p.mark.style);
            }
            p.touch();
        };
        let touches = |b: &Block| {
            let mut any = false;
            each_para(b, 0, &mut |p| any |= refers(p));
            any
        };
        for b in self.body.iter_mut() {
            if touches(b) {
                each_para_mut(Arc::make_mut(b), 0, &mut |p| convert(p, false));
            }
        }
        for (id, part) in self.parts.iter_mut() {
            let own = flips.contains(id);
            if own {
                part.kind = if part.kind == PartKind::Footnote { PartKind::Endnote } else { PartKind::Footnote };
            }
            for b in part.blocks.iter_mut() {
                if own || touches(b) {
                    each_para_mut(Arc::make_mut(b), 0, &mut |p| convert(p, own));
                }
            }
        }
        flips.len()
    }

    /// Point every paragraph and run that uses paragraph or character style `from` at `to`
    /// (`None`: the default style), in every story, tables included. Returns how many paragraphs
    /// changed. (Tables' own table styles are retargeted by the engine's table style deletion.)
    pub fn restyle(&mut self, from: &str, to: Option<String>) -> usize {
        let stories: Vec<crate::StoryRef> =
            std::iter::once(crate::StoryRef::Body).chain(self.parts.keys().map(|k| crate::StoryRef::Part(*k))).collect();
        let mut n = 0;
        for s in stories {
            let Ok(bl) = self.story_mut(s) else { continue };
            for b in bl.iter_mut() {
                if uses_style(b, from, 0) {
                    n += restyle_block(Arc::make_mut(b), from, &to, 0);
                }
            }
        }
        n
    }

    /// Insert plain text at `pos` (`\n` inside `s` is a manual line break; use
    /// [`Document::split_paragraph`] for paragraph breaks). Returns the position after it.
    pub fn insert_text(&mut self, pos: &Pos, s: &str, props: &CharProps) -> Result<Pos> {
        let p = self.para_mut(pos.story, &pos.path)?;
        let n = p.insert_text(pos.off, s, props)?;
        Ok(Pos { off: pos.off + n, ..pos.clone() })
    }

    /// Insert an inline object at `pos`; returns the position after it.
    pub fn insert_object(&mut self, pos: &Pos, obj: InlineObject, props: &CharProps) -> Result<Pos> {
        let p = self.para_mut(pos.story, &pos.path)?;
        p.insert_object(pos.off, obj, props)?;
        Ok(Pos { off: pos.off + crate::para::OBJ.len_utf8(), ..pos.clone() })
    }

    /// Split the paragraph at `pos`; returns the start of the new (second) paragraph.
    ///
    /// A split after the first letters leaves the drop cap on the first paragraph only: the new
    /// one is plain (Word: Enter makes a normal paragraph). A split at offset 0 is unchanged.
    /// A drop cap that comes from a paragraph style, not the paragraph, is not cleared.
    pub fn split_paragraph(&mut self, pos: &Pos) -> Result<Pos> {
        let i = pos.path.last();
        let mut tail = self.para_mut(pos.story, &pos.path)?.split_off(pos.off)?;
        if pos.off > 0 {
            clear_drop_cap(&mut tail.props);
        }
        let bl = self.container_mut(pos.story, &pos.path)?;
        bl.insert((i + 1).min(bl.len()), para_block(tail));
        Ok(Pos { story: pos.story, path: pos.path.with_last(i + 1), off: 0 })
    }

    /// Insert a block before the block at `path` (same container). A table that would nest
    /// deeper than [`MAX_TABLE_DEPTH`] is refused.
    pub fn insert_block(&mut self, story: crate::StoryRef, path: &Path, block: Block) -> Result<()> {
        if let Block::Table(t) = &block
            && path.depth().saturating_add(table_height(t)) > MAX_TABLE_DEPTH
        {
            return Err(DocError::Invalid(format!("tables can't nest more than {MAX_TABLE_DEPTH} deep")));
        }
        let i = path.last();
        let bl = self.container_mut(story, path)?;
        if i > bl.len() {
            return Err(DocError::BadPath(path.to_string()));
        }
        bl.insert(i, Arc::new(block));
        Ok(())
    }

    /// Remove the block at `path` (keeps at least one paragraph in the container).
    pub fn remove_block(&mut self, story: crate::StoryRef, path: &Path) -> Result<Block> {
        let i = path.last();
        let bl = self.container_mut(story, path)?;
        if i >= bl.len() {
            return Err(DocError::BadPath(path.to_string()));
        }
        let b = bl.remove(i);
        if bl.is_empty() || matches!(bl.last().map(|b| &**b), Some(Block::Table(_))) {
            bl.push(para_block(Paragraph::new()));
        }
        Ok(Arc::try_unwrap(b).unwrap_or_else(|a| (*a).clone()))
    }

    /// Paragraph paths between `a` and `b` inclusive (same story), document order.
    pub fn paths_between(&self, a: &Pos, b: &Pos) -> Vec<Path> {
        let (a, b) = order(a, b);
        if a.story != b.story {
            return Vec::new();
        }
        // Only the blocks the range reaches are walked (not every paragraph of the story).
        let mut out = Vec::new();
        if let Some(bl) = self.story(a.story) {
            crate::walk_between(bl, &mut Vec::new(), &mut out, 0, (&a.path.0, &b.path.0));
        }
        out
    }

    /// Delete `a..b`. Returns the position where the deletion collapsed to. On error the document
    /// is unchanged: both ends are checked before anything is deleted.
    pub fn delete_range(&mut self, a: &Pos, b: &Pos) -> Result<Pos> {
        let (a, b) = order(a, b);
        if a == b {
            return Ok(a);
        }
        if a.story != b.story {
            return Err(DocError::Invalid("range spans stories".into()));
        }
        // Check both ends before the first edit, so an error never leaves the document half-deleted.
        for p in [&a, &b] {
            match self.para(p.story, &p.path) {
                Some(para) if para.clamp(p.off) == p.off => {}
                Some(_) => return Err(DocError::BadOffset(p.off)),
                None => return Err(DocError::BadPath(p.path.to_string())),
            }
        }
        // Content control markers whose partner is outside the range stay (the control is
        // emptied, not broken).
        let mut kept = self.kept_control_markers(&a, &b);
        // The walk below groups `kept` by paragraph (`chunk_by`) and looks offsets up
        // (`binary_search`), so it must be sorted; `kept_control_markers` returns it so, and this
        // keeps a change there from quietly losing markers.
        if !kept.is_sorted() {
            kept.sort();
        }
        let kept_in = |path: &Path| -> Vec<usize> { kept.iter().filter(|(p, _)| p == path).map(|(_, o)| *o).collect() };
        if a.path == b.path {
            self.para_mut(a.story, &a.path)?.delete_except(a.off, b.off, &kept_in(&a.path))?;
            return Ok(a);
        }
        if a.path.parent() == b.path.parent() {
            // Same container: trim the ends, drop the blocks between, join.
            let (ia, ib) = (a.path.last(), b.path.last());
            // Removing an already-empty paragraph must not impose its style or mark formatting
            // on the following content. Test before trimming: deleting actual heading text is
            // still an ordinary merge that keeps the first paragraph's properties.
            let empty_start = self.para(a.story, &a.path).is_some_and(Paragraph::is_empty);
            // Kept markers of the paragraphs in between move to the join.
            let mut moved: Vec<(InlineObject, CharProps)> = Vec::new();
            // `kept` is sorted: one walk of each paragraph's objects and runs (#3614).
            for group in kept.chunk_by(|x, y| x.0 == y.0) {
                let Some((path, _)) = group.first() else { continue };
                if *path == a.path || *path == b.path {
                    continue;
                }
                let Some(p) = self.para(a.story, path) else { continue };
                let mut runs = p.run_ranges().peekable();
                for (off, o) in p.objects_with_offsets() {
                    if group.binary_search_by_key(&off, |(_, k)| *k).is_err() {
                        continue;
                    }
                    while runs.next_if(|(r, _)| r.end <= off).is_some() {}
                    let props = runs.peek().filter(|(r, _)| r.contains(&off)).map_or(&p.mark, |(_, c)| *c);
                    moved.push((o.clone(), props.clone()));
                }
            }
            {
                let pa = self.para_mut(a.story, &a.path)?;
                let end = pa.len();
                pa.delete_except(a.off, end, &kept_in(&a.path))?;
                for (o, props) in moved {
                    let at = pa.len();
                    pa.insert_object(at, o, &props)?;
                }
            }
            let mut tail = {
                let pb = self.para_mut(b.story, &b.path)?;
                pb.delete_except(0, b.off, &kept_in(&b.path))?;
                pb.clone()
            };
            let bl = self.container_mut(a.story, &a.path)?;
            // Section breaks on the marks in between go with their paragraphs.
            let between: Vec<_> = bl
                .get(ia + 1..ib)
                .unwrap_or_default()
                .iter()
                .filter_map(|b| match &**b {
                    Block::Para(p) => p.section.clone(),
                    Block::Table(_) => None,
                })
                .collect();
            if ib < bl.len() && ia < ib {
                bl.drain(ia + 1..=ib);
            }
            // The deleted marks include `a`'s, so a section break there goes too: the joined
            // paragraph ends where `b`'s mark did, and its text takes the following section's
            // setup, as in Word (#2127).
            let sect = tail.section.take();
            let pa = self.para_mut(a.story, &a.path)?;
            let keep_props = if empty_start { tail.props.clone() } else { pa.props.clone() };
            let keep_mark = empty_start.then(|| tail.mark.clone());
            pa.append(tail);
            pa.props = keep_props;
            if let Some(mark) = keep_mark {
                pa.mark = mark;
            }
            let before = std::mem::replace(&mut pa.section, sect);
            if a.story == crate::StoryRef::Body && a.path.0.len() == 1 {
                // Nearest first, as "link to previous" resolved them before the delete.
                let following = self.section_mut(a.path.last());
                for s in between.iter().rev().chain(before.iter()) {
                    following.absorb(s);
                }
            }
            return Ok(a);
        }
        // Different containers (range enters or leaves a table): clear text in every paragraph
        // inside, then remove the tables it covers whole (below).
        // Whether `b` is at its paragraph's end, before that paragraph is trimmed.
        let b_at_end = self.para(b.story, &b.path).is_some_and(|p| p.len() == b.off);
        let paths = self.paths_between(&a, &b);
        for p in paths.iter().rev() {
            let (from, to) = {
                let Some(para) = self.para(a.story, p) else { continue };
                let from = if *p == a.path { a.off } else { 0 };
                let to = if *p == b.path { b.off } else { para.len() };
                (from, to)
            };
            self.para_mut(a.story, p)?.delete_except(from, to, &kept_in(p))?;
        }
        // Tables the range covers whole, in the innermost container holding both ends, go (#1198,
        // #1844): those strictly between the ends, the one `a` is in when it starts at that
        // table's very start, and the one `b` is in when it ends at that table's very end. A range
        // that is one table and nothing else only empties it (Word's Delete keeps the table).
        let common = a.path.0.iter().zip(&b.path.0).take_while(|(x, y)| x == y).count();
        let level = common - common % 3;
        let (Some(&ia), Some(&ib)) = (a.path.0.get(level), b.path.0.get(level)) else { return Ok(a) };
        let (ia, ib) = (ia as usize, ib as usize);
        if ia >= ib {
            return Ok(a);
        }
        let prefix = a.path.0.get(..level).unwrap_or_default().to_vec();
        let block_path = |i: usize| {
            let mut v = prefix.clone();
            v.push(i as u32);
            Path(v)
        };
        // Paragraphs inside the block at index `i` of the container, in document order.
        let paths = self.para_paths(a.story);
        let inside = |i: usize| -> Vec<&Path> {
            let pre = block_path(i);
            paths.iter().filter(|q| q.0.len() > pre.0.len() && q.0.starts_with(&pre.0)).collect()
        };
        // A table with cells deeper than the paragraph walk goes has paragraphs `inside` never
        // lists, so where it starts or ends isn't known: it is never taken as covered.
        let walked = |i: usize| self.container(a.story, &block_path(i)).and_then(|bl| bl.get(i)).is_some_and(|b| !deeper_than_walk(b, level / 3));
        let a_covers = a.path.0.len() > level + 1 && a.off == 0 && walked(ia) && inside(ia).first() == Some(&&a.path);
        let b_covers = b.path.0.len() > level + 1 && walked(ib) && inside(ib).last() == Some(&&b.path) && b_at_end;
        let first = if a_covers { ia } else { ia + 1 };
        let last = if b_covers { ib } else { ib - 1 };
        let mut removed = 0;
        {
            let bl = self.container_mut(a.story, &block_path(ia))?;
            for i in (first..=last.min(bl.len().saturating_sub(1))).rev() {
                if matches!(bl.get(i).map(|b| &**b), Some(Block::Table(_))) {
                    bl.remove(i);
                    removed += 1;
                }
            }
            if removed == 0 {
                return Ok(a);
            }
            // A story or cell always ends with a paragraph.
            if bl.is_empty() || matches!(bl.last().map(|b| &**b), Some(Block::Table(_))) {
                bl.push(para_block(Paragraph::new()));
            }
        }
        // The paragraphs left between the ends join, as in a range within one container.
        let at = if a_covers { Pos { story: a.story, path: block_path(ia), off: 0 } } else { a.clone() };
        let end = if b_covers {
            Pos { story: a.story, path: block_path((ib + 1).saturating_sub(removed)), off: 0 }
        } else {
            Pos { story: a.story, path: block_path(ib.saturating_sub(removed)), off: 0 }
        };
        let paras = |p: &Pos| p.path.0.len() == level + 1 && self.para(p.story, &p.path).is_some();
        if paras(&at) && paras(&end) && at.path <= end.path {
            return self.delete_range(&at, &end);
        }
        if self.para(at.story, &at.path).is_some() {
            return Ok(at);
        }
        Ok(self.clamp(&at))
    }

    /// Apply `f` to the character formatting of `a..b`. A collapsed range changes nothing (the
    /// engine keeps "pending" formatting for the caret instead).
    pub fn format_range(&mut self, a: &Pos, b: &Pos, f: &dyn Fn(&mut CharProps)) -> Result<()> {
        let (a, b) = order(a, b);
        for p in self.paths_between(&a, &b) {
            let para = self.para_mut(a.story, &p)?;
            let from = if p == a.path { a.off } else { 0 };
            let to = if p == b.path { b.off } else { para.len() };
            para.format(from, to, f)?;
            // A fully selected paragraph also gets the mark formatted (Word does), but a hyperlink
            // ends before the mark: a linked mark would carry the link into every paragraph Enter
            // makes from it (issue #413).
            if to == para.len() && (from == 0 || p != a.path) {
                let style = para.mark.style.clone();
                f(&mut para.mark);
                if para.mark.link.take().is_some() {
                    para.mark.style = style.filter(|s| s != "Hyperlink");
                }
                // The mark sets an empty paragraph's height and its ¶'s font, and `format` above
                // changes nothing (so touches nothing) in an empty paragraph: a cached layout of
                // it must not outlive the new mark.
                para.touch();
            }
        }
        Ok(())
    }

    /// Apply `f` to the character formatting of `a..b` but never to a paragraph mark. A text-only
    /// selection (e.g. a character-style column whose instance covers every character of its
    /// paragraph) selects characters, not marks, so shading it must leave the mark untouched:
    /// otherwise No Color clears a mark shading the user never selected (#10123 review).
    pub fn format_range_text_only(&mut self, a: &Pos, b: &Pos, f: &dyn Fn(&mut CharProps)) -> Result<()> {
        let (a, b) = order(a, b);
        for p in self.paths_between(&a, &b) {
            let para = self.para_mut(a.story, &p)?;
            let from = if p == a.path { a.off } else { 0 };
            let to = if p == b.path { b.off } else { para.len() };
            para.format(from, to, f)?;
        }
        Ok(())
    }

    /// The paragraphs paragraph formatting of `a..b` applies to: [`Self::paths_between`] without
    /// the last paragraph when a non-empty range ends at its start (Select Paragraph ends there
    /// to include the paragraph mark). A caret applies to its own paragraph (Word, #418).
    pub fn para_paths_in(&self, a: &Pos, b: &Pos) -> Vec<Path> {
        let (a, b) = order(a, b);
        let mut paths = self.paths_between(&a, &b);
        if b.off == 0 && a.path != b.path && paths.len() > 1 && paths.last() == Some(&b.path) {
            paths.pop();
        }
        paths
    }

    /// Apply `f` to the paragraph properties of every paragraph `a..b` covers ([`Self::para_paths_in`]).
    pub fn format_paragraphs(&mut self, a: &Pos, b: &Pos, f: &dyn Fn(&mut ParaProps)) -> Result<()> {
        for p in self.para_paths_in(a, b) {
            let para = self.para_mut(a.story, &p)?;
            f(&mut para.props);
            para.touch();
        }
        Ok(())
    }

    /// Copy `a..b` into a fragment (with copies of the text boxes in it).
    pub fn copy_range(&self, a: &Pos, b: &Pos) -> Fragment {
        self.copy_range_with_endpoint_policy(a, b, false)
    }

    /// Copy `a..b`, keeping a real empty last paragraph when the range ends at its offset 0.
    /// `nav.copy` needs this: an empty numbered heading is selected even though its only
    /// position is 0, while ordinary Select Paragraph ends at the *next* paragraph's start.
    pub fn copy_range_keeping_endpoint(&self, a: &Pos, b: &Pos) -> Fragment {
        self.copy_range_with_endpoint_policy(a, b, true)
    }

    fn copy_range_with_endpoint_policy(&self, a: &Pos, b: &Pos, keep_endpoint: bool) -> Fragment {
        // `copy_blocks` orders the ends itself; the flags below must use the same order or a
        // backwards selection (7..0) copies the same blocks but reports different boundaries.
        let (a, b) = order(a, b);
        let mut blocks = self.copy_blocks(&a, &b);
        // Select Paragraph ends at offset 0 of the next paragraph. That next paragraph isn't
        // part of the copy, but its start means the previous paragraph's mark was included.
        // Keep the empty endpoint block here: ordinary inline paste needs it to restore that
        // paragraph break. Structural heading paste drops it inside `insert_heading_fragment`.
        let ends_at_next_start = b.off == 0 && a.path != b.path;
        // Half a content control (one marker without the other) isn't copied.
        crate::control::balance_blocks(&mut blocks);
        let parts = self.text_box_parts(&blocks);
        let media = self.media_of_blocks(&blocks);
        // `off == len` is the end of the text. It only carries the paragraph mark when the copy
        // started at the paragraph's beginning; a mid-paragraph selection ("Beta" from
        // "Alpha Beta") ends there too but must stay inline when pasted. Ending at the start of
        // a later paragraph (Select Paragraph) also includes the earlier paragraph's mark.
        let ends_at_paragraph_mark =
            self.para(b.story, &b.path).is_some_and(|p| b.off >= p.len() || ends_at_next_start);
        let includes_paragraph_boundary =
            ends_at_paragraph_mark && (a.path != b.path || (a.off == 0 && a.path == b.path));
        // #10131 review finding 4902316877: a whole-table tail has no endpoint paragraph to
        // drop. `copy_blocks` keeps the table itself, so the last copied block is a Table, not
        // the cell paragraph the selection ended in. Fitting may later expand that table and
        // `insert_heading_fragment` would delete a real cell paragraph as a placeholder.
        let copied_endpoint_para = matches!(blocks.last(), Some(Block::Para(_)));
        // #10131 review: a whole-section copy (`keep_endpoint = true`) that ends in a table
        // must still report `includes_paragraph_boundary = true` so paste does structural
        // insertion instead of merging the heading text into the destination paragraph.
        let structural_section_tail = keep_endpoint
            && matches!(blocks.last(), Some(Block::Table(_)))
            && blocks.first().is_some_and(|b| matches!(b, Block::Para(p) if is_heading_style_id(p.props.style.as_deref())));
        let includes_paragraph_boundary = includes_paragraph_boundary || structural_section_tail;
        let frag = Fragment::new(blocks, parts, media)
            .with_paragraph_boundary(includes_paragraph_boundary)
            .with_trailing_endpoint_placeholder(ends_at_next_start && !keep_endpoint && copied_endpoint_para);
        self.with_link_marks(frag)
    }

    /// `f`, built from this document's stories, with its boxes and the boxes they link to marked,
    /// and the boxes that link to them noted, so a paste can tell them from later boxes given the
    /// same ids and keep a cut box's links (#10051); [`Document::copy_range`] marks its own.
    pub fn with_link_marks(&self, mut f: Fragment) -> Fragment {
        let targets: Vec<u32> = f.parts.values().filter_map(|p| p.body.next).collect();
        for id in f.parts.keys().copied().chain(targets) {
            if let Some(mark) = link_mark(self, id) {
                f.link_marks.insert(id, mark);
            }
        }
        for (from, p) in &self.parts {
            if let Some(n) = p.body.next.filter(|n| f.parts.contains_key(n))
                && p.kind == PartKind::TextBox
                && !f.parts.contains_key(from)
                && let Some(mark) = link_mark(self, *from)
            {
                f.link_in.entry(n).or_insert((*from, mark));
            }
        }
        f
    }

    /// A copy of the block at `path` (a whole table, say) as a fragment, with its text boxes.
    pub fn copy_block(&self, story: crate::StoryRef, path: &Path) -> Option<Fragment> {
        Some(self.fragment_of(vec![self.block(story, path)?.clone()]))
    }

    /// A copy of rows `rows` of the table at `tp`, with the cells of each that reach into grid
    /// columns `cols` (see [`crate::Table::slice`]), as a fragment holding that table.
    pub fn copy_table_cells(&self, story: crate::StoryRef, tp: &Path, rows: (usize, usize), cols: (usize, usize)) -> Option<Fragment> {
        let t = self.table(story, tp)?.slice(rows, cols);
        if t.rows.is_empty() {
            return None;
        }
        Some(self.fragment_of(vec![Block::Table(t)]))
    }

    /// `blocks` as a fragment: half content controls dropped, text boxes copied along.
    fn fragment_of(&self, mut blocks: Vec<Block>) -> Fragment {
        crate::control::balance_blocks(&mut blocks);
        let parts = self.text_box_parts(&blocks);
        let media = self.media_of_blocks(&blocks);
        self.with_link_marks(Fragment::new(blocks, parts, media))
    }

    /// The table whose whole text `a..b` covers when the range runs across its cells: from the
    /// start of its first paragraph to the end of its last. Of the tables holding both ends, the
    /// outermost one covered whole (a table nested in a cell when the range covers just it).
    /// `None` for a range inside one cell, or one that doesn't cover a whole table.
    pub fn whole_table(&self, a: &Pos, b: &Pos) -> Option<Path> {
        let (a, b) = order(a, b);
        if a.story != b.story || a.off != 0 || a.path.parent() == b.path.parent() {
            return None;
        }
        let mut paths: Option<Vec<Path>> = None;
        // Table block paths are the prefixes of a cell paragraph's path one block deep, then
        // every three steps (block, row, cell) deeper.
        let mut n = 1usize;
        while n.saturating_add(3) <= a.path.0.len() {
            let pre = a.path.0.get(..n)?;
            if !b.path.0.starts_with(pre) {
                return None;
            }
            let tp = Path(pre.to_vec());
            if self.table(a.story, &tp).is_some() {
                let paths = paths.get_or_insert_with(|| self.para_paths(a.story));
                let mut inside = paths.iter().filter(|p| p.0.starts_with(pre));
                if let Some(first) = inside.next() {
                    let last = inside.next_back().unwrap_or(first);
                    let end = self.para(a.story, last).map_or(0, Paragraph::len);
                    if *first == a.path && *last == b.path && b.off >= end {
                        return Some(tp);
                    }
                }
            }
            n = n.saturating_add(3);
        }
        None
    }

    /// The whole body as a fragment (with its text boxes), to insert into another document.
    pub fn body_fragment(&self) -> Fragment {
        let blocks: Vec<Block> = self.body.iter().map(|b| (**b).clone()).collect();
        let parts = self.text_box_parts(&blocks);
        let media = self.media_of_blocks(&blocks);
        Fragment::new(blocks, parts, media)
    }

    /// Another document's body as a fragment of this one, to insert: the media, lists, styles,
    /// notes, comments and tracked changes it refers to come along (lists, notes, comments and
    /// revisions renumbered so they can't collide with ours; a style we already have by id stays
    /// ours), and its text boxes ride in [`Fragment::parts`].
    pub fn adopt(&mut self, src: Document) -> Fragment {
        self.adopt_with(src, false)
    }

    /// [`Self::adopt`]; with `keep_styles` its content keeps its own formatting (Word's
    /// `w:matchSrc`): a style whose id we already have comes along under a new id, and its
    /// document defaults go into its base styles, which its unstyled paragraphs then use.
    pub fn adopt_with(&mut self, src: Document, keep_styles: bool) -> Fragment {
        self.adopt_with_allocator(src, keep_styles, &mut |doc, blocks| doc.try_add_part(PartKind::TextBox, blocks))
    }

    fn adopt_with_allocator<F>(&mut self, src: Document, keep_styles: bool, add_part: &mut F) -> Fragment
    where
        F: FnMut(&mut Self, Blocks) -> Result<u32>,
    {
        let mut budget = BoxBudget::new();
        let mut frag = self.adopt_in_with(src, keep_styles, &mut 0, &mut budget, add_part);
        // Only the report goes with the fragment. Its body still gets its own copy budget.
        frag.box_alloc = DeferredBoxAlloc::new(budget.alloc);
        frag
    }

    /// [`Self::adopt_with`], its permission range ids from at least `perms` on (and past ours);
    /// `perms` moves past them.
    fn adopt_in_with<F>(&mut self, mut src: Document, keep_styles: bool, perms: &mut u32, budget: &mut BoxBudget, add_part: &mut F) -> Fragment
    where
        F: FnMut(&mut Self, Blocks) -> Result<u32>,
    {
        let mut renamed = BTreeMap::new();
        let mut default_style = None;
        if keep_styles {
            if src.styles.get("Normal").is_none() {
                Arc::make_mut(&mut src.styles).upsert(crate::styles::Style { id: "Normal".into(), name: "Normal".into(), ..Default::default() });
            }
            // Ids given out here are taken too: two styles never get the same new one.
            let mut given = std::collections::HashSet::new();
            let room = src.styles.styles.len().saturating_mul(2).saturating_add(self.styles.styles.len()).saturating_add(1);
            for st in &src.styles.styles {
                if self.styles.get(&st.id).is_some() {
                    let fresh = (1..=room)
                        .map(|n| format!("{}{n}", st.id))
                        .find(|id| self.styles.get(id).is_none() && src.styles.get(id).is_none() && !given.contains(id));
                    if let Some(fresh) = fresh {
                        given.insert(fresh.clone());
                        renamed.insert(st.id.clone(), fresh);
                    }
                }
            }
            default_style = Some(renamed.get("Normal").cloned().unwrap_or_else(|| "Normal".into()));
        }
        let restyle = |id: &mut Option<String>| {
            if let Some(new) = id.as_ref().and_then(|i| renamed.get(i)) {
                *id = Some(new.clone());
            }
        };
        let mut media = BTreeMap::new();
        for (key, data) in &src.media {
            let ext = key.rsplit_once('.').map(|(_, e)| e).unwrap_or("png");
            media.insert(key.clone(), self.add_media(data.to_vec(), ext));
        }
        let next_abs = self.numbering.abstracts.iter().map(|a| a.id.saturating_add(1)).max().unwrap_or(0);
        let mut abs_map = BTreeMap::new();
        for (i, a) in src.numbering.abstracts.iter().enumerate() {
            let id = next_abs.saturating_add(i as u32);
            abs_map.insert(a.id, id);
            let mut a = crate::numbering::AbstractNum { id, ..a.clone() };
            a.levels.iter_mut().for_each(|l| restyle(&mut l.style));
            Arc::make_mut(&mut self.numbering).abstracts.push(a);
        }
        let next_num = self.numbering.nums.iter().map(|n| n.id.saturating_add(1)).max().unwrap_or(1).max(1);
        let mut nums = BTreeMap::new();
        for (i, n) in src.numbering.nums.iter().enumerate() {
            let id = next_num.saturating_add(i as u32);
            nums.insert(n.id, id);
            let abstract_id = abs_map.get(&n.abstract_id).copied().unwrap_or(n.abstract_id);
            let mut n = crate::numbering::Num { id, abstract_id, ..n.clone() };
            n.level_overrides.iter_mut().for_each(|(_, l)| restyle(&mut l.style));
            Arc::make_mut(&mut self.numbering).nums.push(n);
        }
        let renumber = |n: &mut Option<crate::props::NumRef>| {
            if let Some(n) = n.as_mut()
                && n.num != 0
            {
                n.num = nums.get(&n.num).copied().unwrap_or(0);
            }
        };
        // What a style in the other document doesn't set comes from its defaults there, and
        // Word's own (no space, single lines) where those don't say.
        let mut para_defaults = src.styles.default_para.clone();
        para_defaults.space_before.get_or_insert(0.0);
        para_defaults.space_after.get_or_insert(0.0);
        para_defaults.line_spacing.get_or_insert(crate::props::LineSpacing::Multiple(1.0));
        // #10123 review: preserve implicit source defaults for unset character properties
        // so the destination's defaults can't leak through the overlay. The source resolves
        // unset `bold`/`italic`/etc. to false/none (resolve.rs:89); fill them explicitly so
        // the imported style doesn't inherit the destination's default_chr values.
        let mut chr_defaults = src.styles.default_chr.clone();
        chr_defaults.bold.get_or_insert(false);
        chr_defaults.italic.get_or_insert(false);
        chr_defaults.underline.get_or_insert(crate::props::Underline::None);
        chr_defaults.strike.get_or_insert(false);
        chr_defaults.double_strike.get_or_insert(false);
        chr_defaults.caps.get_or_insert(false);
        chr_defaults.small_caps.get_or_insert(false);
        chr_defaults.hidden.get_or_insert(false);
        let rev = u32::try_from(self.revisions.len()).unwrap_or(u32::MAX);
        let revs = u32::try_from(src.revisions.len()).unwrap_or(u32::MAX);
        let rev_id = |r: u32| if r < revs { rev.checked_add(r) } else { None };
        for st in &src.styles.styles {
            let mut st = st.clone();
            // Our defaults stay ours.
            st.default = false;
            if keep_styles {
                if let Some(new) = renamed.get(&st.id) {
                    st.name = format!("{} ({new})", st.name);
                    st.id = new.clone();
                }
                restyle(&mut st.based_on);
                restyle(&mut st.next);
                restyle(&mut st.linked);
                // A character style's runs get the defaults through their paragraph's style.
                if st.based_on.is_none() && st.kind != crate::styles::StyleKind::Character {
                    overlay_adopted_style_defaults(&mut st, &chr_defaults, &para_defaults);
                }
            }
            if self.styles.get(&st.id).is_none() {
                renumber(&mut st.para.numbering);
                match (st.para_change.as_ref().and_then(|c| rev_id(c.rev)), st.para_change.as_mut()) {
                    (Some(v), Some(c)) => {
                        c.rev = v;
                        restyle(&mut c.old.style);
                        renumber(&mut c.old.numbering);
                    }
                    _ => st.para_change = None,
                }
                match (st.chr_change.as_ref().and_then(|c| rev_id(c.rev)), st.chr_change.as_mut()) {
                    (Some(v), Some(c)) => {
                        c.rev = v;
                        restyle(&mut c.old.style);
                    }
                    _ => st.chr_change = None,
                }
                match (st.para.fmt_change.as_ref().and_then(|c| rev_id(c.rev)), st.para.fmt_change.as_mut()) {
                    (Some(v), Some(c)) => {
                        c.rev = v;
                        restyle(&mut c.old.style);
                        renumber(&mut c.old.numbering);
                    }
                    _ => st.para.fmt_change = None,
                }
                match (st.para.num_change.as_ref().and_then(|c| rev_id(c.rev)), st.para.num_change.as_mut()) {
                    (Some(v), Some(c)) => c.rev = v,
                    _ => st.para.num_change = None,
                }
                match (st.chr.fmt_change.as_ref().and_then(|c| rev_id(c.rev)), st.chr.fmt_change.as_mut()) {
                    (Some(v), Some(c)) => {
                        c.rev = v;
                        restyle(&mut c.old.style);
                    }
                    _ => st.chr.fmt_change = None,
                }
                Arc::make_mut(&mut self.styles).upsert(st);
            }
        }
        self.revisions.extend(src.revisions.iter().cloned());
        // Notes and comments get stories (and comments ids) of their own here; their text is
        // relinked below, once every new id is known.
        let mut notes = BTreeMap::new();
        for (id, part) in src.parts.iter().filter(|(_, p)| matches!(p.kind, PartKind::Footnote | PartKind::Endnote)) {
            notes.insert(*id, self.add_part(part.kind, Vec::new()));
        }
        let mut comments = BTreeMap::new();
        let mut next_comment = self.comments.keys().next_back().map_or(0, |k| k.saturating_add(1));
        for (id, c) in &src.comments {
            if src.parts.get(&c.part).is_some_and(|p| p.kind == PartKind::Comment) {
                notes.insert(c.part, self.add_part(PartKind::Comment, Vec::new()));
                comments.insert(*id, next_comment);
                next_comment = next_comment.saturating_add(1);
            }
        }
        let boxes: BTreeMap<u32, Part> = src.parts.iter().filter(|(_, p)| p.kind == PartKind::TextBox).map(|(k, p)| (*k, p.clone())).collect();
        // Its permission ranges are numbered after ours, so no end of theirs closes one of ours.
        let first_perm = perm_end(self.body.iter().chain(self.parts.values().flat_map(|p| p.blocks.iter()))).max(*perms);
        *perms = first_perm.saturating_add(perm_end(src.body.iter().chain(src.parts.values().flat_map(|p| p.blocks.iter()))));
        let link = Relink {
            media: &media,
            nums: &nums,
            notes: &notes,
            comments: &comments,
            boxes: &boxes,
            perms: first_perm,
            rev,
            revs,
            styles: &renamed,
            default_style: default_style.as_deref(),
        };
        let mut parts = boxes.clone();
        for part in parts.values_mut() {
            part.blocks.iter_mut().for_each(|b| link.block(Arc::make_mut(b)));
        }
        // A note's or comment's text boxes get stories here now; the body's go with the fragment.
        for (old, new) in &notes {
            let Some(part) = src.parts.get(old) else { continue };
            let mut blocks: Vec<Block> = part.blocks.iter().map(|b| (**b).clone()).collect();
            blocks.iter_mut().for_each(|b| link.block(b));
            self.adopt_text_boxes_with(&mut blocks, &parts, 0, budget, add_part);
            if let Some(p) = self.parts.get_mut(new) {
                p.blocks = blocks.into_iter().map(Arc::new).collect();
            }
        }
        for (id, c) in &src.comments {
            if let (Some(new), Some(part)) = (comments.get(id), notes.get(&c.part)) {
                let parent = c.parent.and_then(|p| comments.get(&p).copied());
                // Its durable id is unique in its own document only: the writer gives the copy one.
                self.comments.insert(*new, crate::Comment { parent, part: *part, durable_id: None, ..c.clone() });
            }
        }
        let mut blocks: Vec<Block> = src.body.iter().map(|b| (**b).clone()).collect();
        blocks.iter_mut().for_each(|b| link.block(b));
        Fragment::new(blocks, parts, self.media.clone())
    }

    /// [`Self::adopt_with`] as blocks to place in a story directly (a reader building one): its
    /// text boxes already have stories of their own here. `perms` is the first permission range
    /// id the reader hasn't given out (ranges it holds aren't in this document yet); it moves past
    /// the adopted ones.
    pub fn adopt_blocks(&mut self, src: Document, keep_styles: bool, perms: &mut u32) -> Vec<Block> {
        self.adopt_blocks_with(src, keep_styles, perms, &mut |doc, blocks| doc.try_add_part(PartKind::TextBox, blocks))
    }

    fn adopt_blocks_with<F>(&mut self, src: Document, keep_styles: bool, perms: &mut u32, add_part: &mut F) -> Vec<Block>
    where
        F: FnMut(&mut Self, Blocks) -> Result<u32>,
    {
        let mut notes = BoxBudget::new();
        let Fragment { mut blocks, parts, .. } = self.adopt_in_with(src, keep_styles, perms, &mut notes, add_part);
        // As with `adopt_with` and a paste, the body gets a copy limit of its own; only the
        // allocation-failure report is shared, so it warns once.
        let mut budget = BoxBudget::new();
        budget.alloc.merge(notes.alloc);
        self.adopt_text_boxes_with(&mut blocks, &parts, 0, &mut budget, add_part);
        budget.alloc.warn();
        blocks
    }

    /// Copies of the text box stories shapes in `blocks` show, nested boxes included.
    fn text_box_parts(&self, blocks: &[Block]) -> BTreeMap<u32, Part> {
        let mut out = BTreeMap::new();
        let mut todo = Vec::new();
        for b in blocks {
            each_para(b, 0, &mut |p| todo.extend(box_ids(p)));
        }
        while let Some(id) = todo.pop() {
            if out.contains_key(&id) {
                continue;
            }
            let Some(part) = self.parts.get(&id).filter(|p| p.kind == PartKind::TextBox) else { continue };
            for b in &part.blocks {
                each_para(b, 0, &mut |p| todo.extend(box_ids(p)));
            }
            out.insert(id, part.clone());
        }
        out
    }

    /// Media items referenced by objects in `blocks`, nested text box stories included.
    pub fn media_of_blocks(&self, blocks: &[Block]) -> BTreeMap<String, Arc<Vec<u8>>> {
        let mut keys = std::collections::BTreeSet::new();
        /// Collect media keys from an inline object recursively.
        fn collect_object(o: &InlineObject, keys: &mut std::collections::BTreeSet<String>, depth: usize) {
            match o {
                InlineObject::Image { media, .. } => {
                    keys.insert(media.clone());
                }
                InlineObject::Graphic { graphic, .. } => {
                    for item in &graphic.items {
                        if let crate::graphic::GraphicItem::Image { media, .. } = item {
                            keys.insert(media.clone());
                        }
                    }
                }
                InlineObject::Group { children, .. } if depth < MAX_BOX_DEPTH => {
                    for child in children {
                        collect_object(&child.obj, keys, depth + 1);
                    }
                }
                _ => {}
            }
        }
        let mut collect_para = |p: &Paragraph| {
            for o in &p.objects {
                collect_object(o, &mut keys, 0);
            }
        };
        for b in blocks {
            each_para(b, 0, &mut collect_para);
        }
        for part in self.text_box_parts(blocks).values() {
            for b in &part.blocks {
                each_para(b, 0, &mut collect_para);
            }
        }
        let mut out = BTreeMap::new();
        for k in keys {
            if let Some(data) = self.media.get(&k) {
                out.insert(k, data.clone());
            }
        }
        out
    }

    /// Copy paragraphs in linear document order between `a` and `b` inclusive (#5906).
    fn copy_para_range(&self, a: &Pos, b: &Pos) -> Vec<Block> {
        let (a, b) = order(a, b);
        let mut out = Vec::new();
        for p in self.paths_between(&a, &b) {
            if let Some(para) = self.para(a.story, &p) {
                let from = if p == a.path { a.off } else { 0 };
                let to = if p == b.path { b.off } else { para.len() };
                let clear = p == b.path && b.off < para.len();
                out.push(Block::Para(trim_para(para, from, to, clear)));
            }
        }
        out
    }

    /// Copy blocks spanning `a..b`, preserving whole tables when covered across containers (#5906).
    fn copy_blocks(&self, a: &Pos, b: &Pos) -> Vec<Block> {
        let (a, b) = order(a, b);
        let mut out = Vec::new();
        if a.story != b.story {
            return out;
        }
        if a.path.parent() == b.path.parent() {
            let Some(bl) = self.container(a.story, &a.path) else { return out };
            for i in a.path.last()..=b.path.last() {
                let Some(blk) = bl.get(i) else { break };
                match &**blk {
                    Block::Para(p) => {
                        let to = if i == b.path.last() { b.off } else { p.len() };
                        let from = if i == a.path.last() { a.off } else { 0 };
                        let clear = i == b.path.last() && to < p.len();
                        out.push(Block::Para(trim_para(p, from, to, clear)));
                    }
                    Block::Table(_) => out.push((**blk).clone()),
                }
            }
            return out;
        }

        // Across the cells of a whole table: the table itself, not its cells' paragraphs (#1744).
        if let Some(tp) = self.whole_table(&a, &b)
            && let Some(blk) = self.block(a.story, &tp)
        {
            out.push(blk.clone());
            return out;
        }

        // Find the lowest common ancestor container.
        let common = a.path.0.iter().zip(&b.path.0).take_while(|(x, y)| x == y).count();
        let level = common.saturating_sub(common % 3);
        let prefix = a.path.0.get(..level).unwrap_or_default().to_vec();
        let block_path = |i: usize| {
            let mut v = prefix.clone();
            v.push(i as u32);
            Path(v)
        };

        let (Some(&ia), Some(&ib)) = (a.path.0.get(level), b.path.0.get(level)) else {
            return self.copy_para_range(&a, &b);
        };
        let (ia, ib) = (ia as usize, ib as usize);
        if ia >= ib {
            return self.copy_para_range(&a, &b);
        }

        let Some(bl) = self.container(a.story, &block_path(ia)) else {
            return self.copy_para_range(&a, &b);
        };

        let edge_para = |i: usize, last: bool| -> Option<Path> {
            let blk = bl.get(i)?;
            if matches!(&**blk, Block::Para(_)) {
                return None;
            }
            let mut pre = block_path(i).0;
            edge_para_in_block(blk, &mut pre, level / 3, last)
        };
        let walked = |i: usize| bl.get(i).is_some_and(|b| !deeper_than_walk(b, level / 3));

        let a_covers = if a.path.0.len() == level + 1 {
            a.off == 0
        } else {
            a.path.0.len() > level + 1 && a.off == 0 && walked(ia) && edge_para(ia, false).as_ref() == Some(&a.path)
        };

        let b_at_end = self.para(b.story, &b.path).is_some_and(|p| p.len() == b.off);
        let b_covers = if b.path.0.len() == level + 1 {
            b_at_end
        } else {
            b.path.0.len() > level + 1 && walked(ib) && edge_para(ib, true).as_ref() == Some(&b.path) && b_at_end
        };

        // Start block ia:
        if a_covers {
            if let Some(blk) = bl.get(ia) {
                out.push((**blk).clone());
            }
        } else if a.path.0.len() == level + 1 {
            if let Some(blk) = bl.get(ia)
                && let Block::Para(p) = &**blk
            {
                out.push(Block::Para(trim_para(p, a.off, p.len(), false)));
            }
        } else if let Some(last_in_a) = edge_para(ia, true) {
            let end_pos = Pos { story: a.story, path: last_in_a.clone(), off: self.para(a.story, &last_in_a).map_or(0, Paragraph::len) };
            out.extend(self.copy_para_range(&a, &end_pos));
        }

        // Blocks strictly between ia and ib: whole blocks
        for i in ia + 1..ib {
            if let Some(blk) = bl.get(i) {
                out.push((**blk).clone());
            }
        }

        // End block ib:
        if b_covers {
            if let Some(blk) = bl.get(ib) {
                out.push((**blk).clone());
            }
        } else if b.path.0.len() == level + 1 {
            if let Some(blk) = bl.get(ib)
                && let Block::Para(p) = &**blk
            {
                let clear = b.off < p.len();
                out.push(Block::Para(trim_para(p, 0, b.off, clear)));
            }
        } else if let Some(first_in_b) = edge_para(ib, false) {
            let start_pos = Pos { story: b.story, path: first_in_b, off: 0 };
            out.extend(self.copy_para_range(&start_pos, &b));
        }

        out
    }

    /// Give every text box in `blocks` a new story of its own, copied from `parts` (or, for a
    /// fragment without them, from this document's text box of that id). A box whose story can't
    /// be found keeps no story rather than showing an unrelated one.
    #[cfg(test)]
    fn adopt_text_boxes(&mut self, blocks: &mut [Block], parts: &BTreeMap<u32, Part>, depth: usize, budget: &mut BoxBudget) {
        self.adopt_text_boxes_with(blocks, parts, depth, budget, &mut |doc, blocks| doc.try_add_part(PartKind::TextBox, blocks));
    }

    fn adopt_text_boxes_with<F>(&mut self, blocks: &mut [Block], parts: &BTreeMap<u32, Part>, depth: usize, budget: &mut BoxBudget, add_part: &mut F)
    where
        F: FnMut(&mut Self, Blocks) -> Result<u32>,
    {
        let mut any = false;
        for b in blocks.iter() {
            each_para(b, 0, &mut |p| any |= box_ids(p).next().is_some());
        }
        if !any {
            return;
        }
        for b in blocks.iter_mut() {
            each_para_mut(b, 0, &mut |p| {
                let mut changed = false;
                for o in p.objects.iter_mut() {
                    for story in o.text_box_slots() {
                        if let Some(old) = *story {
                            *story = self.adopt_text_box(old, parts, depth, budget, add_part);
                            changed = true;
                        }
                    }
                }
                if changed {
                    p.touch();
                }
            });
        }
    }

    /// A new text box story copied from `old`; its own boxes get new stories too. Blocks without
    /// text boxes are shared with the source (copy-on-write), the others copied. A box showing a
    /// story it is inside, or whose story the paste's budget can't hold, gets none (CWE-400);
    /// only that box: a later box with a smaller story is still copied while the budget lasts.
    fn adopt_text_box<F>(&mut self, old: u32, parts: &BTreeMap<u32, Part>, depth: usize, budget: &mut BoxBudget, add_part: &mut F) -> Option<u32>
    where
        F: FnMut(&mut Self, Blocks) -> Result<u32>,
    {
        if depth >= MAX_BOX_DEPTH || budget.active.contains(&old) {
            return None;
        }
        if budget.stories == 0 {
            budget.skipped = budget.skipped.saturating_add(1);
            return None;
        }
        let src = parts.get(&old).or_else(|| self.parts.get(&old).filter(|p| budget.local && p.kind == PartKind::TextBox))?;
        // Charge what the copy really allocates before making any of it: the block slots, and the
        // blocks holding text boxes (deep-copied below). The rest are shared `Arc`s, however many
        // boxes show them, so they cost nothing more. Worked out once per paste.
        let cost = *budget.costs.entry(old).or_insert_with(|| {
            let slots = src.blocks.len().saturating_mul(std::mem::size_of::<Arc<Block>>());
            src.blocks.iter().fold(slots, |a, b| match block_cost(b) {
                (c, true) => a.saturating_add(c),
                (_, false) => a,
            })
        });
        let Some(left) = budget.bytes.checked_sub(cost) else {
            budget.skipped = budget.skipped.saturating_add(1);
            return None;
        };
        budget.bytes = left;
        budget.stories -= 1;
        let src_blocks = src.blocks.clone();
        // The copy keeps its text direction and alignment, not its link (a copy stands alone),
        // unless the box moved here ([`KeptLinks`]).
        let kept = budget.links.as_mut().map(|l| l.keep(self, old, src.body.next, parts));
        let body = crate::TextBody { next: kept.as_ref().and_then(|k| k.next), ..src.body };
        budget.active.push(old);
        let mut blocks: Blocks = Vec::with_capacity(src_blocks.len());
        for b in src_blocks {
            let mut boxes = false;
            each_para(&b, 0, &mut |p| boxes |= box_ids(p).next().is_some());
            if boxes {
                let mut copy = (*b).clone();
                self.adopt_text_boxes_with(std::slice::from_mut(&mut copy), parts, depth + 1, budget, add_part);
                blocks.push(Arc::new(copy));
            } else {
                blocks.push(b);
            }
        }
        budget.active.pop();
        let id = match add_part(self, blocks) {
            Ok(id) => id,
            Err(e) => {
                budget.alloc.failed = budget.alloc.failed.saturating_add(1);
                if budget.alloc.error.is_none() {
                    budget.alloc.error = Some(e.to_string());
                }
                return None;
            }
        };
        if let Some(p) = self.parts.get_mut(&id) {
            p.body = body;
        }
        if let (Some(l), Some(k)) = (budget.links.as_mut(), kept) {
            l.made(old, id, &k);
        }
        Some(id)
    }

    /// Make the list references of `blocks`, which come from another document whose lists are
    /// `src`, name lists of this document (#6900: Compare puts the revised document's
    /// paragraphs in the original). A list of `src` whose definition this document has too
    /// (the same levels, start overrides and level overrides, as two versions of one document
    /// have) takes this document's list, the one of the same id first, so their numbers
    /// continue; each list here is taken once at most, so two lists of `src` keep counting
    /// apart. Any other is copied here with free ids of its own, its definition reused when this
    /// document has it. A reference to a list `src` doesn't have, or to one whose definition it
    /// lacks, names none (`0`), as it showed no numbers there. Every paragraph is changed, in
    /// tables too, and the old numbering of a tracked paragraph change with it.
    pub fn adopt_lists(&mut self, src: &crate::numbering::Numbering, blocks: &mut [Arc<Block>]) {
        let mut used = std::collections::BTreeSet::new();
        for b in blocks.iter() {
            each_para(b, 0, &mut |p| {
                let old = p.props.fmt_change.as_ref().and_then(|c| c.old.numbering);
                used.extend(p.props.numbering.iter().chain(old.iter()).map(|n| n.num).filter(|n| *n != 0));
            });
        }
        if used.is_empty() {
            return;
        }
        // A definition apart from its own id.
        let same_abs = |a: &crate::numbering::AbstractNum, b: &crate::numbering::AbstractNum| {
            a.levels == b.levels && a.name == b.name && a.nsid == b.nsid && a.tmpl == b.tmpl && a.multi_level_type == b.multi_level_type
        };
        let mut map: BTreeMap<u32, u32> = BTreeMap::new();
        // A list here is taken by one list of `src` at most, so two lists there keep counting
        // apart here. Those of the same id go first, so a list both have keeps its own.
        let mut taken = std::collections::BTreeSet::new();
        for same_id in [true, false] {
            for &id in &used {
                if map.contains_key(&id) {
                    continue;
                }
                let Some(n) = src.nums.iter().find(|n| n.id == id) else {
                    map.insert(id, 0);
                    continue;
                };
                let abs = src.abstracts.iter().find(|a| a.id == n.abstract_id);
                let same_list = |m: &crate::numbering::Num| {
                    m.start_overrides == n.start_overrides
                        && m.level_overrides == n.level_overrides
                        && match (abs, self.numbering.abstracts.iter().find(|a| a.id == m.abstract_id)) {
                            (Some(x), Some(y)) => same_abs(x, y),
                            (None, None) => true,
                            _ => false,
                        }
                };
                let here =
                    self.numbering.nums.iter().filter(|m| (!same_id || m.id == id) && !taken.contains(&m.id) && same_list(m)).map(|m| m.id).min();
                if let Some(here) = here {
                    map.insert(id, here);
                    taken.insert(here);
                    continue;
                }
                if same_id {
                    continue;
                }
                // A list whose definition `src` lacks shows no numbers there: none here either,
                // rather than a definition of this document that has the same id.
                let Some(a) = abs else {
                    map.insert(id, 0);
                    continue;
                };
                let abstracts = &self.numbering.abstracts;
                let abstract_id = match abstracts.iter().find(|b| same_abs(a, b)) {
                    Some(b) => Some(b.id),
                    None => crate::parts::free_id(abstracts.iter().map(|b| b.id).max(), abstracts.iter().map(|b| b.id), 0).inspect(|fresh| {
                        Arc::make_mut(&mut self.numbering).abstracts.push(crate::numbering::AbstractNum { id: *fresh, ..a.clone() });
                    }),
                };
                let nums = &self.numbering.nums;
                let fresh = crate::parts::free_id(nums.iter().map(|m| m.id).max(), nums.iter().map(|m| m.id), 1);
                // Every id taken: no list rather than another's.
                let (Some(abstract_id), Some(fresh)) = (abstract_id, fresh) else {
                    map.insert(id, 0);
                    continue;
                };
                Arc::make_mut(&mut self.numbering).nums.push(crate::numbering::Num { id: fresh, abstract_id, ..n.clone() });
                map.insert(id, fresh);
                taken.insert(fresh);
            }
        }
        if map.iter().all(|(a, b)| a == b) {
            return;
        }
        let remap = |n: &mut Option<crate::props::NumRef>| {
            if let Some(n) = n.as_mut()
                && let Some(to) = map.get(&n.num)
            {
                n.num = *to;
            }
        };
        for b in blocks.iter_mut() {
            let mut refers = false;
            each_para(b, 0, &mut |p| refers |= p.props.numbering.is_some_and(|n| n.num != 0) || p.props.fmt_change.is_some());
            if !refers {
                continue;
            }
            each_para_mut(Arc::make_mut(b), 0, &mut |p| {
                remap(&mut p.props.numbering);
                if let Some(c) = p.props.fmt_change.as_mut() {
                    remap(&mut c.old.numbering);
                }
                p.touch();
            });
        }
    }

    /// Copies `media` into `self.media`, returning a remap for keys whose bytes differ from an
    /// existing entry under the same key.
    fn adopt_media(&mut self, media: &BTreeMap<String, Arc<Vec<u8>>>) -> BTreeMap<String, String> {
        let mut media_remap = BTreeMap::new();
        for (k, v) in media {
            if let Some(existing) = self.media.get(k) {
                if existing.as_slice() != v.as_slice() {
                    let ext = k.rsplit_once('.').map_or("png", |(_, ext)| ext);
                    let new_key = self.add_media((**v).clone(), ext);
                    media_remap.insert(k.clone(), new_key);
                }
            } else {
                self.media.insert(k.clone(), v.clone());
            }
        }
        media_remap
    }

    /// The blocks of `frag`, a fragment of another document, with its media copied (remapping
    /// conflicting keys) and every text box given a new story of its own here copied from the
    /// fragment's parts (as a paste does), to place them in this document; a box the fragment
    /// has no story for keeps none.
    pub fn adopt_fragment(&mut self, frag: &Fragment) -> Vec<Block> {
        self.adopt_fragment_with(frag, &mut |doc, blocks| doc.try_add_part(PartKind::TextBox, blocks))
    }

    /// Return `style` with a stylesheet's document defaults folded into it when it is a *root*
    /// style (`based_on.is_none()` and not a character style). A root style leaves inherited
    /// properties such as font size unset; resolution then fills them from whatever defaults the
    /// destination sheet currently has. Folding the copy-time defaults into the root style makes
    /// those values travel with the style, so they win over the destination's live defaults
    /// (paragraph style chain beats document defaults, ECMA-376 §17.7.2). Non-root styles inherit
    /// through `based_on`, and injecting there would override table-style precedence and
    /// character-style inheritance — so they are deliberately left untouched. This mirrors the
    /// whole-document adopt path (edit.rs:1376) (#10123 round-7 review, edit.rs:1912).
    fn style_with_defaults(style: &crate::Style, styles: &crate::styles::StyleSheet) -> crate::Style {
        let mut out = style.clone();
        // #10123 review: an undefined parent (`based_on = "Missing"`) is a terminated chain —
        // fold source defaults so the imported style doesn't resolve at the destination default.
        let parent_defined = out.based_on.as_deref().map_or(true, |id| styles.get(id).is_some());
        if (out.based_on.is_none() || !parent_defined) && out.kind != crate::styles::StyleKind::Character {
            let mut chr = styles.default_chr.clone();
            chr.overlay(&out.chr);
            out.chr = chr;
            let mut para = styles.default_para.clone();
            // Spacing must stay *below* the table style while still surviving for ordinary
            // paragraphs. Park the copy-time spacing on a dedicated defaults-layer field that
            // resolution applies before the table style, instead of folding it into the style
            // chain (which would override TableGrid's spacing) or dropping it (which would lose
            // the copied spacing entirely). Character defaults, incl. copy-time font size, are
            // carried in the character layer above and untouched
            // (#10123 round-8 review edit.rs:1832; round-9 local review edit.rs:1831).
            // Start from spacing saved by an earlier adoption so a re-copy keeps its copy-time
            // values; fill only what this source leaves unset. An unset source default means the
            // implicit 0pt/0pt/single, stored explicitly so a destination's spacing cannot leak
            // in (#10123 round-9 local review, edit.rs:1839).
            let mut spacing = out.copied_default_para.take().map(|b| *b).unwrap_or_default();
            if spacing.space_before.is_none() {
                spacing.space_before = Some(styles.default_para.space_before.unwrap_or(0.0));
            }
            if spacing.space_after.is_none() {
                spacing.space_after = Some(styles.default_para.space_after.unwrap_or(0.0));
            }
            if spacing.line_spacing.is_none() {
                spacing.line_spacing = Some(styles.default_para.line_spacing
                    .unwrap_or(crate::props::LineSpacing::Multiple(1.0)));
            }
            // Automatic-spacing flags belong with their spacing amounts in the defaults layer.
            // Leaving `default_para`'s auto flags in `para` would let them override a table
            // style that explicitly turns automatic spacing back on (#10123 round-9 local
            // review, edit.rs:1848).
            // An unset copy-time flag means fixed spacing: store an explicit `false` so the
            // destination's automatic-spacing default cannot leak through the overlay. A table
            // style can still turn it on because this stays in the defaults layer
            // (#10123 round-9 local review, edit.rs:1852).
            if spacing.space_before_auto.is_none() {
                spacing.space_before_auto = Some(styles.default_para.space_before_auto.unwrap_or(false));
            }
            if spacing.space_after_auto.is_none() {
                spacing.space_after_auto = Some(styles.default_para.space_after_auto.unwrap_or(false));
            }
            out.copied_default_para = Some(Box::new(spacing));
            para.space_before = None;
            para.space_after = None;
            para.space_before_auto = None;
            para.space_after_auto = None;
            para.line_spacing = None;
            para.overlay(&out.para);
            out.para = para;
        }
        out
    }

    /// Collect every style id referenced by a fragment (body blocks and text-box stories).
    /// A paragraph with no explicit `props.style` is the implicit built-in "Normal"; include it
    /// so a copy-time Normal edited since the copy is adopted too. Tables and runs do not carry
    /// that implicit reference (#10123 round-7 review, edit.rs:1813).
    fn fragment_style_ids(frag: &Fragment, styles: &crate::styles::StyleSheet) -> std::collections::BTreeSet<String> {
        // A paragraph style the copy-time sheet never defined resolves through Normal there. Add
        // Normal as a dependency so it is adopted too; otherwise an undefined reference could
        // keep pointing at a destination style that happens to reuse that id (local review R10).
        // Character-style references are deliberately excluded: `None` there means no override.
        // `StyleSheet::get` walks its style vector, so ask about each distinct id once: a history
        // item with thousands of paragraphs sharing one style must not repeat the scan for every
        // paragraph (#10123 R11 review, edit.rs:1909).
        type Exists = std::collections::BTreeMap<String, bool>;
        fn para_style(id: &str, out: &mut std::collections::BTreeSet<String>, styles: &crate::styles::StyleSheet, exists: &mut Exists) {
            out.insert(id.to_string());
            let defined = exists.entry(id.to_string()).or_insert_with(|| styles.get(id).is_some());
            if !*defined { out.insert("Normal".into()); }
        }
        fn collect_para(p: &Paragraph, out: &mut std::collections::BTreeSet<String>, styles: &crate::styles::StyleSheet, exists: &mut Exists) {
            para_style(p.props.style.as_deref().unwrap_or("Normal"), out, styles, exists);
            if let Some(id) = &p.mark.style { out.insert(id.clone()); }
            for r in &p.runs {
                if let Some(id) = &r.props.style { out.insert(id.clone()); }
            }
            // A tracked paragraph-format change carries the old style id too; an absent one is
            // implicit Normal and must be adopted like the current style (#10123 full review,
            // Eck86). Character-format changes keep `None` = no character-style override.
            if let Some(c) = &p.props.fmt_change {
                para_style(c.old.style.as_deref().unwrap_or("Normal"), out, styles, exists);
            }
            for c in p.runs.iter().map(|r| &r.props).chain([&p.mark]) {
                if let Some(f) = &c.fmt_change {
                    if let Some(id) = &f.old.style { out.insert(id.clone()); }
                }
            }
        }
        fn collect_blocks(blocks: &[Block], out: &mut std::collections::BTreeSet<String>, styles: &crate::styles::StyleSheet, exists: &mut Exists) {
            for b in blocks {
                match b {
                    Block::Para(p) => collect_para(p, out, styles, exists),
                    Block::Table(t) => {
                        if let Some(id) = &t.props.style { out.insert(id.clone()); }
                        // A saved table-props change references the old style too: rejecting the
                        // change must resolve to the copy-time definition, not the edited live one
                        // (#10123 round-7 review, edit.rs:1873).
                        if let Some(c) = &t.props.fmt_change {
                            if let Some(id) = &c.old.style { out.insert(id.clone()); }
                        }
                        for row in &t.rows {
                            for cell in &row.cells {
                                for cb in &cell.blocks { collect_blocks(std::slice::from_ref(&**cb), out, styles, exists); }
                            }
                        }
                    }
                }
            }
        }
        let mut out = std::collections::BTreeSet::new();
        let mut exists = Exists::new();
        collect_blocks(&frag.blocks, &mut out, styles, &mut exists);
        for part in frag.parts.values() {
            for b in &part.blocks { collect_blocks(std::slice::from_ref(&**b), &mut out, styles, &mut exists); }
        }
        out
    }

    /// Remap style references in a fragment in place, following a `from -> to` rename map.
    /// `normal_target`, when set, is the imported Normal id: paragraphs with no explicit style
    /// carried the implicit Normal reference, so they must be retargeted to the copy-time
    /// definition too (#10123 round-7 review, edit.rs:1813).
    fn restyle_fragment(
        frag: &mut Fragment,
        renamed: &std::collections::BTreeMap<String, String>,
        normal_target: Option<&str>,
        defined: &std::collections::BTreeSet<String>,
    ) {
        fn apply(renamed: &std::collections::BTreeMap<String, String>, id: &mut Option<String>) {
            if let Some(new) = id.as_ref().and_then(|i| renamed.get(i)) {
                *id = Some(new.clone());
            }
        }
        // Paragraph style reference: an absent id is implicit Normal, and an id the copy-time
        // sheet never defined also resolves through copy-time Normal. Both must follow the
        // imported Normal so rejecting a saved change restores the copied formatting, not the
        // live Normal. Character references keep `None` = no override (#10123 full review,
        // Eb9fs / Eck86).
        fn para_ref(
            id: &mut Option<String>,
            renamed: &std::collections::BTreeMap<String, String>,
            normal_target: Option<&str>,
            defined: &std::collections::BTreeSet<String>,
        ) {
            let undefined = id.as_deref().is_some_and(|x| !defined.contains(x));
            if undefined {
                // An undefined style resolved through copy-time Normal. Even when Normal needed
                // no rename (`normal_target` is None), the reference must be normalized to the
                // literal Normal id — otherwise it could bind to an unrelated destination style
                // that happens to reuse the undefined id (local review R10).
                *id = Some(normal_target.unwrap_or("Normal").into());
                return;
            }
            if id.is_none() {
                if let Some(target) = normal_target { *id = Some(target.into()); }
                return;
            }
            apply(renamed, id);
        }
        fn restyle_para(
            p: &mut Paragraph,
            renamed: &std::collections::BTreeMap<String, String>,
            normal_target: Option<&str>,
            defined: &std::collections::BTreeSet<String>,
        ) {
            para_ref(&mut p.props.style, renamed, normal_target, defined);
            apply(renamed, &mut p.mark.style);
            for r in &mut p.runs { apply(renamed, &mut r.props.style); }
            if let Some(c) = &mut p.props.fmt_change {
                para_ref(&mut c.old.style, renamed, normal_target, defined);
            }
            for c in p.runs.iter_mut().map(|r| &mut r.props).chain([&mut p.mark]) {
                if let Some(f) = &mut c.fmt_change { apply(renamed, &mut f.old.style); }
            }
            p.touch();
        }
        fn restyle_blocks(
            blocks: &mut [Block],
            renamed: &std::collections::BTreeMap<String, String>,
            normal_target: Option<&str>,
            defined: &std::collections::BTreeSet<String>,
        ) {
            for b in blocks.iter_mut() {
                match b {
                    Block::Para(p) => restyle_para(p, renamed, normal_target, defined),
                    Block::Table(t) => {
                        apply(renamed, &mut t.props.style);
                        if let Some(c) = &mut t.props.fmt_change { apply(renamed, &mut c.old.style); }
                        for row in &mut t.rows {
                            for cell in &mut row.cells {
                                for cb in &mut cell.blocks {
                                    restyle_blocks(std::slice::from_mut(Arc::make_mut(cb)), renamed, normal_target, defined);
                                }
                            }
                        }
                    }
                }
            }
        }
        restyle_blocks(&mut frag.blocks, renamed, normal_target, defined);
        for part in frag.parts.values_mut() {
            for b in &mut part.blocks { restyle_blocks(std::slice::from_mut(Arc::make_mut(b)), renamed, normal_target, defined); }
        }
    }

    /// Re-adopt a copied fragment against the stylesheet it was copied with, producing a fragment
    /// whose style ids resolve to those definitions in this document. Only the style definitions
    /// actually referenced by the fragment are imported: a style whose copy-time definition equals
    /// the document's is reused as-is, while one that collides with a *different* definition is
    /// imported under a fresh id and the fragment's references remapped. This preserves the
    /// copy-time formatting after a style was edited, without the full `Document::adopt_with`
    /// side effects that would zero out numbering ids, dangle note/comment references and import
    /// unrelated styles (#10123 round-5 review + round-6 review, edit.rs:1815).
    pub fn adopt_fragment_with_styles(
        &mut self,
        frag: &Fragment,
        styles: &std::sync::Arc<crate::styles::StyleSheet>,
    ) -> Fragment {
        let styles = Self::copy_time_sheet(styles);
        self.adopt_fragment_with_styles_inner(
            frag,
            &styles,
            &std::collections::BTreeMap::new(),
            &std::collections::BTreeSet::new(),
            false,
        ).0
    }

    /// [`adopt_fragment_with_styles`] for a Clipboard History item: keeps the source style's
    /// tracked changes (`para_change`/`chr_change`), which the item's own revisions installed
    /// after the adoption make reviewable (#10131 review).
    pub fn adopt_fragment_with_styles_keeping_changes(
        &mut self,
        frag: &Fragment,
        styles: &std::sync::Arc<crate::styles::StyleSheet>,
    ) -> Fragment {
        let styles = Self::copy_time_sheet(styles);
        self.adopt_fragment_with_styles_inner(
            frag,
            &styles,
            &std::collections::BTreeMap::new(),
            &std::collections::BTreeSet::new(),
            true,
        ).0
    }

    /// Return the copy-time sheet with an explicit `Normal` when the source omitted it. An
    /// implicit or undefined paragraph style resolves through Normal at copy time; without a
    /// copy-time definition the adoption rewrites it to the destination's Normal and it silently
    /// takes the destination defaults. Insert a blank style (the keep-styles path does the same at
    /// edit.rs:1339) and let `style_with_defaults` fold the source defaults into the defaults
    /// layer, so both passes below reuse the ordinary adoption machinery (#10123 R11 review,
    /// edit.rs:1990; local R11 review, edit.rs:2088).
    fn copy_time_sheet(styles: &std::sync::Arc<crate::styles::StyleSheet>) -> std::sync::Arc<crate::styles::StyleSheet> {
        if styles.get("Normal").is_some() {
            return styles.clone();
        }
        let mut sheet = (**styles).clone();
        // Leave the style itself blank: `style_with_defaults` folds the source document defaults
        // into its defaults layer (spacing below the table style, character props in the style).
        // Copying `default_para` onto `para` here would let source spacing behave like direct
        // style formatting and beat an explicit table spacing override (local R11 review).
        let normal = crate::styles::Style {
            id: "Normal".into(),
            name: "Normal".into(),
            kind: crate::styles::StyleKind::Paragraph,
            ..Default::default()
        };
        sheet.upsert(normal);
        std::sync::Arc::new(sheet)
    }

    /// Root-first `based_on` id chain, cycle-safe with a generous cap. `StyleSheet::chain`
    /// stops at 32 levels as a resolution DoS guard; adoption must not silently drop a root
    /// beyond that cap, or a reused descendant would bind to the live root and lose the
    /// copy-time inheritance (#10123 round-9 local review, edit.rs:2010).
    fn adoption_chain(sheet: &crate::styles::StyleSheet, id: &str) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        let mut seen: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
        let mut cur = Some(id.to_string());
        while let Some(cid) = cur {
            if out.len() >= 256 || !seen.insert(cid.clone()) { break; }
            out.push(cid.clone());
            cur = sheet.get(&cid).and_then(|s| s.based_on.clone());
        }
        out.reverse();
        out
    }

    /// Expand the style ids a paste depends on: `based_on` ancestors supply inherited formatting,
    /// `next` links decide what Enter applies after the paste, and numbering levels can name styles
    /// no copied paragraph uses. The worklist is cycle-safe through `used` and cap-safe through
    /// `adoption_chain` (#10123 R11 review, edit.rs:2084/2096).
    fn style_dependency_closure(
        styles: &std::sync::Arc<crate::styles::StyleSheet>,
        seeds: std::collections::BTreeSet<String>,
    ) -> std::collections::BTreeSet<String> {
        let mut used = seeds;
        let mut pending: Vec<String> = used.iter().cloned().collect();
        while let Some(id) = pending.pop() {
            for ancestor in Self::adoption_chain(styles, &id) {
                if used.insert(ancestor.clone()) {
                    pending.push(ancestor);
                }
            }
            if let Some(style) = styles.get(&id) {
                // A link to an id the copy-time sheet never defined resolves through copy-time
                // Normal on install. Bring Normal into the closure so it is adopted *before* a
                // style that falls back to it; otherwise that style can be reused while still
                // pointing at the live Normal, whose formatting differs (#10123 local review
                // round2, edit.rs:2639).
                if [style.based_on.as_ref(), style.next.as_ref(), style.linked.as_ref()]
                    .into_iter().flatten().any(|link| styles.get(link.as_str()).is_none())
                    && used.insert("Normal".into())
                {
                    pending.push("Normal".into());
                }
                for follow in [style.next.as_ref(), style.linked.as_ref()].into_iter().flatten() {
                    if used.insert((*follow).clone()) {
                        pending.push((*follow).clone());
                    }
                }
            }
        }
        used
    }

    /// Normalize a style for cyclic reuse comparison. Returns the comparison key and, alongside
    /// it, explicit self-reference flags for `based_on`/`next`/`linked`. A true self-link is
    /// cleared in the key and recorded in the flag; a style ID that literally spells `@self` is
    /// left in the key, so the two can never be mistaken for each other (local R11 review round6,
    /// edit.rs:2160 — `@self` is a valid Word style ID). References inside the same component stay
    /// symbolic, so a whole component can be compared under one consistent mapping. External
    /// references on a copy are rewritten with the already-known renames (`renamed = Some`)
    /// before comparison: a copy whose `based_on` was imported as `Base1` must not be mistaken
    /// for a live style still pointing at the changed live `Base`. Destination candidates pass
    /// `None` — their ids are already destination ids (local R11 review round5, edit.rs:2364).
    fn normalize_style_for_reuse(
        style: &crate::Style,
        self_id: &str,
        component: &std::collections::BTreeSet<String>,
        renamed: Option<&std::collections::BTreeMap<String, String>>,
    ) -> (crate::Style, (bool, bool, bool)) {
        let mut style = style.clone();
        let mut self_refs = (false, false, false);
        for (link, is_self) in [
            (&mut style.based_on, &mut self_refs.0),
            (&mut style.next, &mut self_refs.1),
            (&mut style.linked, &mut self_refs.2),
        ] {
            let Some(current) = link.as_deref() else { continue };
            if current == self_id {
                *is_self = true;
                *link = None;
            } else if component.contains(current) {
                // In-component reference: keep symbolic under the batch mapping.
            } else if let Some(map) = renamed {
                if let Some(to) = map.get(current) {
                    *link = Some(to.clone());
                }
            }
        }
        style.id.clear();
        style.name.clear();
        style.default = false;
        // A prior import clears `builtin` so the alias is deletable; the source copy still carries
        // the built-in marker. Exclude it here so a singleton cyclic built-in P with P.next=P
        // reuses its P1 import instead of minting P2 on every paste (#10123 local review,
        // edit.rs:2760).
        style.builtin = false;
        style.para_change = None;
        style.chr_change = None;
        (style, self_refs)
    }

    /// Find a prior import of a whole cyclic component under a consistent id mapping. A reciprocal
    /// `linked` pair imported once as `P1/C1` must be reused as a pair on the next paste after the
    /// live `P` changes — the same-id check cannot see `P1/C1`, and a per-member check would reuse
    /// only half and leave its back-link pointing at the wrong style (#10123 full review,
    /// edit.rs:2413). Returns a source→destination map when every member's stored definition and
    /// all in-component links match under one mapping, otherwise `None`.
    fn matched_component_map(
        &self,
        members: &[String],
        styles: &crate::styles::StyleSheet,
        num_map: &std::collections::BTreeMap<u32, u32>,
        component: &std::collections::BTreeSet<String>,
        renamed: &std::collections::BTreeMap<String, String>,
    ) -> Option<std::collections::BTreeMap<String, String>> {
        // Compare the styles' own fields only. Links are validated later under a consistent id
        // mapping, so excluding them here is what lets a prior import under different ids (P1/C1)
        // be found at all: a key that blanked only *source*-component links still saw the import's
        // aliases P1/C1 and never matched (#10123 local review, edit.rs:2220).
        let key = |style: &crate::Style| {
            let mut k = style.clone();
            k.based_on = None; k.next = None; k.linked = None;
            k.id.clear(); k.name.clear(); k.default = false; k.builtin = false;
            k.para_change = None; k.chr_change = None;
            k
        };
        let source_effective: Vec<crate::Style> = members.iter().map(|member| {
            let mut source = Self::style_with_defaults(styles.get(member)?, styles);
            if let Some(n) = &mut source.para.numbering {
                if let Some(to) = num_map.get(&n.num) { n.num = *to; }
            }
            Some(source)
        }).collect::<Option<Vec<_>>>()?;
        // `is_normal_table` is name-based, so it must be recorded before `key` clears the name;
        // otherwise an ordinary table style could reuse a Normal Table with identical fields and
        // silently gain the copied fill/borders (#10123 local review, edit.rs:2238).
        let source_keys: Vec<(crate::Style, bool)> = source_effective.iter()
            .map(|s| (key(s), s.is_normal_table())).collect();
        let candidates: Vec<Vec<String>> = source_keys.iter().enumerate().map(|(i, (source_key, normal_table))| {
            let mut ids: Vec<String> = self.styles.styles.iter().filter(|candidate| {
                candidate.is_normal_table() == *normal_table && key(candidate) == *source_key
            }).map(|candidate| candidate.id.clone()).collect();
            // Prefer an unchanged same-ID style over an equivalent alias: with two distinct
            // reciprocal pairs of identical formatting, mapping both source pairs to the first
            // alias would merge styles the user kept separate. Search same-id first so the
            // identity mapping wins when it is valid (#10123 local review round2, edit.rs:2243).
            let same = &members[i];
            if let Some(pos) = ids.iter().position(|id| id == same) {
                let picked = ids.remove(pos);
                ids.insert(0, picked);
            }
            ids
        }).collect();
        if candidates.iter().any(|c| c.is_empty()) { return None; }

        // Resolve an expected destination link. `None` means "target not mapped yet, skip this
        // check" (partial validation); `Some(None)` means "expect no link"; `Some(Some(id))` is
        // the expected destination id. In-component links go through the current mapping, external
        // links through the already-known renames (a copied `Base` imported as `Base1` must expect
        // `Base1`, not the changed live `Base`; #10123 local review, edit.rs:2272).
        fn expected_link(
            want: Option<&str>,
            mapping: &std::collections::BTreeMap<&str, &str>,
            component: &std::collections::BTreeSet<String>,
            renamed: &std::collections::BTreeMap<String, String>,
            source: &crate::styles::StyleSheet,
        ) -> Option<Option<String>> {
            let Some(w) = want else { return Some(None) };
            // An undefined target resolves through copy-time Normal on install. Convert it to the
            // logical source id Normal and continue through the same component/external branches:
            // when Normal is itself a member of this cyclic component its destination id comes
            // from `mapping`, not from `renamed` (not yet populated) (#10123 local review round3).
            let w = if source.get(w).is_some() { w } else { "Normal" };
            if component.contains(w) {
                // Unmapped (not yet assigned in a partial mapping): defer to the leaf check.
                mapping.get(w).map(|s| Some((*s).to_string()))
            } else {
                Some(Some(renamed.get(w).map(String::as_str).unwrap_or(w).to_string()))
            }
        }
        fn links_match(
            member: &str,
            destination_id: &str,
            styles: &crate::styles::StyleSheet,
            mapping: &std::collections::BTreeMap<&str, &str>,
            component: &std::collections::BTreeSet<String>,
            renamed: &std::collections::BTreeMap<String, String>,
            live: &crate::styles::StyleSheet,
        ) -> bool {
            let Some(source) = styles.get(member) else { return false };
            let Some(destination) = live.get(destination_id) else { return false };
            for (want, have) in [
                (&source.based_on, &destination.based_on),
                (&source.next, &destination.next),
                (&source.linked, &destination.linked),
            ] {
                match expected_link(want.as_deref(), mapping, component, renamed, styles) {
                    None => continue, // target not mapped yet
                    Some(expected) if have.as_deref() == expected.as_deref() => {}
                    Some(_) => return false,
                }
            }
            true
        }

        fn search(
            index: usize,
            members: &[String],
            styles: &crate::styles::StyleSheet,
            component: &std::collections::BTreeSet<String>,
            renamed: &std::collections::BTreeMap<String, String>,
            candidates: &[Vec<String>],
            live: &crate::styles::StyleSheet,
            chosen: &mut Vec<String>,
            used: &mut std::collections::BTreeSet<String>,
            budget: &mut usize,
        ) -> Option<std::collections::BTreeMap<String, String>> {
            if index == members.len() {
                let mapping: std::collections::BTreeMap<&str, &str> = members.iter()
                    .map(|s| s.as_str()).zip(chosen.iter().map(|s| s.as_str())).collect();
                if members.iter().zip(chosen.iter()).all(|(member, destination_id)| {
                    links_match(member, destination_id, styles, &mapping, component, renamed, live)
                }) {
                    return Some(mapping.into_iter().map(|(k, v)| (k.to_string(), v.to_string())).collect());
                }
                return None;
            }
            let member = &members[index];
            for candidate in &candidates[index] {
                // Charge every candidate trial, not just recursive calls: a prefix whose links are
                // not yet assignable can reject hundreds of candidates without descending, which
                // previously went uncharged (#10123 local review round2, edit.rs:2306).
                if *budget == 0 { return None; }
                *budget -= 1;
                #[cfg(test)]
                SEARCH_TRIALS.with(|trials| trials.set(trials.get() + 1));
                if !used.insert(candidate.clone()) { continue; }
                chosen.push(candidate.clone());
                // Partial validation: once the mapping covers a member's in-component links, check
                // them now instead of enumerating every permutation. A 12-style ring with no valid
                // injective mapping used to walk all 12! assignments (#10123 local review,
                // edit.rs:2255). The budget bounds the residual search; exhausting it falls back
                // to importing the component rather than reusing, which is always safe.
                let partial: std::collections::BTreeMap<&str, &str> = members.iter()
                    .take(index + 1).map(|s| s.as_str()).zip(chosen.iter().map(|s| s.as_str())).collect();
                let accepted = links_match(member, candidate, styles, &partial, component, renamed, live);
                let found = if accepted {
                    search(index + 1, members, styles, component, renamed, candidates, live, chosen, used, budget)
                } else { None };
                if found.is_some() { return found; }
                chosen.pop();
                used.remove(candidate);
            }
            None
        }
        let mut chosen = Vec::with_capacity(members.len());
        let mut used = std::collections::BTreeSet::new();
        let mut budget = 100_000usize;
        search(0, members, styles, component, renamed, &candidates, &self.styles, &mut chosen, &mut used, &mut budget)
    }

    /// Strongly connected components of the `based_on`/`next` graph. A cyclic component has no
    /// topological order: its destination ids must be settled as a batch before dependants decide
    /// whether they can reuse live styles (#10123 local R11 review round3, edit.rs:2218).
    fn style_sccs(
        styles: &crate::styles::StyleSheet,
        used: &std::collections::BTreeSet<String>,
    ) -> Vec<std::collections::BTreeSet<String>> {
        fn deps_of(id: &str, styles: &crate::styles::StyleSheet, used: &std::collections::BTreeSet<String>) -> Vec<String> {
            styles.get(id).into_iter().flat_map(|style| {
                [style.based_on.as_ref(), style.next.as_ref(), style.linked.as_ref()]
            }).flatten().filter_map(|d| {
                // An undefined link resolves through copy-time Normal. Normalize it here exactly
                // as the component-dependency pass does, or the two graphs disagree: SCC sees
                // `A -> Missing` while ordering uses `A -> Normal`, manufacturing a cycle the SCC
                // never planned for and letting A be reused before Normal gets its destination id
                // (#10123 local review round3, edit.rs:2527).
                let key = if styles.get(d.as_str()).is_some() { d.as_str() } else { "Normal" };
                used.contains(key).then(|| key.to_string())
            }).collect()
        }
        // Iterative Tarjan: a long acyclic `next` chain must not consume one call frame per style
        // (local R11 review round4, edit.rs:2175). Undefined ids get an empty dependency list and
        // are emitted as leaf components, so a missing `next` target cannot strand a defined style
        // on the stack (local R11 review round4, edit.rs:2169).
        let mut index: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
        let mut low: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
        let mut stack: Vec<String> = Vec::new();
        let mut on_stack: std::collections::HashSet<String> = std::collections::HashSet::new();
        let mut out: Vec<std::collections::BTreeSet<String>> = Vec::new();
        let mut counter = 0usize;
        for root in used {
            if index.contains_key(root) { continue; }
            index.insert(root.clone(), counter);
            low.insert(root.clone(), counter);
            counter += 1;
            stack.push(root.clone());
            on_stack.insert(root.clone());
            let mut frames: Vec<(String, Vec<String>, usize)> =
                vec![(root.clone(), deps_of(root, styles, used), 0)];
            while let Some(frame) = frames.last_mut() {
                if frame.2 < frame.1.len() {
                    let dep = frame.1[frame.2].clone();
                    frame.2 += 1;
                    let node = frame.0.clone();
                    if !index.contains_key(&dep) {
                        index.insert(dep.clone(), counter);
                        low.insert(dep.clone(), counter);
                        counter += 1;
                        stack.push(dep.clone());
                        on_stack.insert(dep.clone());
                        frames.push((dep.clone(), deps_of(&dep, styles, used), 0));
                    } else if on_stack.contains(&dep) {
                        let d = index[&dep];
                        // #10131 review: no unwrap in production (the workspace denies clippy::unwrap_used).
                        if let Some(slot) = low.get_mut(&node) {
                            if d < *slot { *slot = d; }
                        }
                    }
                    continue;
                }
                // #10131 review: no unwrap in production.
                let Some((node, _, _)) = frames.pop() else { continue };

                if low[&node] == index[&node] {
                    let mut component = std::collections::BTreeSet::new();
                    while let Some(member) = stack.pop() {
                        on_stack.remove(&member);
                        component.insert(member.clone());
                        if member == node { break; }
                    }
                    out.push(component);
                }
                if let Some(parent) = frames.last().map(|frame| frame.0.clone()) {
                    let child_low = low[&node];
                    // #10131 review: no unwrap in production.
                    if let Some(slot) = low.get_mut(&parent) {
                        if child_low < *slot { *slot = child_low; }
                    }
                }
            }
        }
        out
    }

    /// Style ids reachable from a fragment for numbering discovery. An inline-only paste discards
    /// the outer paragraph's props, so its style (and any list that style supplies) is excluded;
    /// retained tables and text-box stories still contribute (#10123 R11 review, edit.rs:2276).
    fn numbering_style_bases(
        frag: &Fragment,
        styles: &crate::styles::StyleSheet,
        include_outer_para_numbering: bool,
    ) -> std::collections::BTreeSet<String> {
        if include_outer_para_numbering {
            Self::fragment_style_ids(frag, styles)
        } else {
            let retained = Fragment::new(
                frag.blocks.iter().filter(|b| matches!(b, Block::Table(_))).cloned().collect(),
                frag.parts.clone(),
                frag.media.clone(),
            );
            Self::fragment_style_ids(&retained, styles)
        }
    }

    /// Styles named by the selected source list levels and per-num overrides. These must be
    /// adopted before the lists are installed, or a level link can bind to an unrelated live
    /// style that reuses the id (#10123 R11 review, edit.rs:2084).
    fn numbering_style_seeds(
        numbering: &crate::numbering::Numbering,
        needed: &std::collections::BTreeSet<u32>,
    ) -> std::collections::BTreeSet<String> {
        // Discovery must use the same first-record ids as allocation. A duplicate num/abstract
        // that allocation ignores must not contribute styles or nested lists to discovery, or the
        // paste imports unrelated definitions (#10123 full review, edit.rs:2488/2494).
        let mut first_num: std::collections::BTreeMap<u32, &crate::numbering::Num> =
            std::collections::BTreeMap::new();
        for n in &numbering.nums { first_num.entry(n.id).or_insert(n); }
        let mut first_abs: std::collections::BTreeMap<u32, &crate::numbering::AbstractNum> =
            std::collections::BTreeMap::new();
        for a in &numbering.abstracts { first_abs.entry(a.id).or_insert(a); }
        let wanted_abs: std::collections::BTreeSet<u32> = first_num.values()
            .filter(|n| needed.contains(&n.id))
            .map(|n| n.abstract_id)
            .collect();
        let mut out = std::collections::BTreeSet::new();
        for a in first_abs.values().filter(|a| wanted_abs.contains(&a.id)) {
            for level in &a.levels {
                if let Some(style) = &level.style { out.insert(style.clone()); }
                if let Some(style) = &level.chr.style { out.insert(style.clone()); }
            }
        }
        for n in first_num.values().filter(|n| needed.contains(&n.id)) {
            for (_, level) in &n.level_overrides {
                if let Some(style) = &level.style { out.insert(style.clone()); }
                if let Some(style) = &level.chr.style { out.insert(style.clone()); }
            }
        }
        out
    }

    fn adopt_fragment_with_styles_inner(
        &mut self,
        frag: &Fragment,
        styles: &std::sync::Arc<crate::styles::StyleSheet>,
        num_map: &std::collections::BTreeMap<u32, u32>,
        seed_styles: &std::collections::BTreeSet<String>,
        keep_tracked_changes: bool,
    ) -> (Fragment, std::collections::BTreeMap<String, String>) {
        let mut bases = Self::fragment_style_ids(frag, styles);
        // Numbering levels can reference a style no copied paragraph uses; add those ids before
        // planning the import so the level links are remapped too (#10123 R11 review,
        // edit.rs:2084).
        bases.extend(seed_styles.iter().cloned());
        // Ancestors, `next` links and their own dependencies all travel with the paste; the
        // shared helper is also used by numbering discovery so both passes see the same closure
        // (#10123 local R11 review, edit.rs:2452).
        let used = Self::style_dependency_closure(styles, bases);
        // Process dependency components before their dependants. Acyclic singletons use the usual
        // reuse checks; a cyclic component is planned as a batch so no member can reuse a live
        // style while one of its links still points at an unresolved id (#10123 round-9 local
        // review, edit.rs:1984; local R11 review rounds 2–3, edit.rs:2218/2227).
        let sccs = Self::style_sccs(styles, &used);
        let mut component_of: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
        for (index, component) in sccs.iter().enumerate() {
            for id in component { component_of.insert(id.clone(), index); }
        }
        let mut component_deps: Vec<std::collections::BTreeSet<usize>> =
            (0..sccs.len()).map(|_| std::collections::BTreeSet::new()).collect();
        for id in &used {
            let Some(style) = styles.get(id.as_str()) else { continue };
            let from = component_of[id];
            for dep in [style.based_on.as_ref(), style.next.as_ref(), style.linked.as_ref()].into_iter().flatten() {
                // An undefined link target resolves through copy-time Normal; depend on the
                // Normal component instead of an id that is not in the graph (#10123 local
                // review round2, edit.rs:2639).
                let key = if styles.get(dep.as_str()).is_some() { dep.as_str() } else { "Normal" };
                if let Some(&to) = component_of.get(key) && to != from {
                    component_deps[from].insert(to);
                }
            }
        }
        let mut remaining: std::collections::BTreeSet<usize> = (0..sccs.len()).collect();
        let mut done_components: std::collections::BTreeSet<usize> = std::collections::BTreeSet::new();
        let mut groups: Vec<Vec<String>> = Vec::new();
        while let Some(&first) = remaining.iter().next() {
            let ready = |component: usize| -> bool {
                component_deps[component].iter().all(|dep| done_components.contains(dep))
            };
            let pick = if ready(first) {
                first
            } else {
                remaining.iter().copied().find(|&c| ready(c)).unwrap_or(first)
            };
            remaining.remove(&pick);
            done_components.insert(pick);
            groups.push(sccs[pick].iter().cloned().collect());
        }
        let mut renamed: std::collections::BTreeMap<String, String> = std::collections::BTreeMap::new();
        let mut given = std::collections::HashSet::new();
        // Every set that can exclude a candidate id must be counted: the live sheet, the
        // snapshot's reservations and the ids we allocate this pass. Otherwise snapshot-only
        // holes (A1..A4) exhaust a too-small bound and the import silently keeps the live A
        // (#10123 round-7 review, edit.rs:1907).
        let room = used.len().saturating_mul(2)
            .saturating_add(self.styles.styles.len())
            .saturating_add(styles.styles.len())
            .saturating_add(1);
        // Two phases: allocate and record every destination id first, then rewrite links. A
        // style renamed later in the batch must be visible to a `based_on`/`next`/`linked`
        // reference rewritten now (#10123 round-7 review, edit.rs:1935).
        let mut pending: Vec<(String, crate::Style)> = Vec::new();
        for members in groups {
            let cyclic = members.len() > 1 || members.first().is_some_and(|id| {
                styles.get(id.as_str()).is_some_and(|style| {
                    style.based_on.as_deref() == Some(id.as_str())
                        || style.next.as_deref() == Some(id.as_str())
                        || style.linked.as_deref() == Some(id.as_str())
                })
            });
            let member_count = members.len();
            let component: std::collections::BTreeSet<String> = members.iter().cloned().collect();
            // A multi-member cycle can be reused as a whole either under the same ids (an unchanged
            // live component) or under a consistent set of prior imports (P1/C1 after the live P
            // changed). This keeps a reciprocal `linked` pair from growing into P2/C2 on every
            // paste (#10123 full review, edit.rs:2413; local R11 review round5, edit.rs:2152).
            if cyclic && member_count > 1 {
                if let Some(map) = self.matched_component_map(&members, &styles, &num_map, &component, &renamed) {
                    for (from, to) in map {
                        if from != to { renamed.insert(from, to); }
                    }
                    continue;
                }
            }
            if cyclic && member_count > 1 && members.iter().all(|member| {
                let (Some(copy), Some(live)) = (styles.get(member), self.styles.get(member)) else { return false };
                let mut source = Self::style_with_defaults(copy, styles);
                if let Some(n) = &mut source.para.numbering {
                    if let Some(to) = num_map.get(&n.num) { n.num = *to; }
                }
                let destination = Self::style_with_defaults(live, &self.styles);
                if source.is_normal_table() != destination.is_normal_table() { return false; }
                Self::normalize_style_for_reuse(&source, member, &component, Some(&renamed))
                    == Self::normalize_style_for_reuse(&destination, member, &component, None)
            }) {
                continue;
            }
            for id in members {
            let Some(copy_style) = styles.get(&id) else { continue };
            // A cyclic component cannot be checked for reuse member by member: a live style can
            // match the copy while its link still names an unresolved id that is about to be
            // renamed. Import the whole component, then let the final link rewrite settle it
            // (#10123 local R11 review round3, edit.rs:2227).
            if cyclic {
                let mut effective = Self::style_with_defaults(copy_style, styles);
                if let Some(n) = &mut effective.para.numbering {
                    if let Some(to) = num_map.get(&n.num) { n.num = *to; }
                }
                // A self-link is location-independent: an earlier import under P1 is equivalent
                // to the copy's P.next=P. Compare normalized definitions before allocating a new
                // id so a second paste reuses that import instead of growing the sheet forever
                // (local R11 review round4, edit.rs:2332). This is only safe for a single-member
                // self-referential component: in a multi-member cycle, reusing one member whose
                // in-component link was renamed would leave that link pointing at the live style
                // instead of the imported one. There the whole component is planned as a batch.
                if member_count == 1 {
                    // Normalize undefined links to copy-time Normal before comparing, exactly as
                    // installation rewrites them. A self-next style whose `based_on` was Missing
                    // is stored with `based_on = Normal1` on the first paste; comparing the raw
                    // Missing on the next paste would mint another alias (#10123 full review,
                    // edit.rs:2637). An undefined `next` also becomes an effective self-link when
                    // Normal is the component member.
                    let mut comparable = effective.clone();
                    for link in [&mut comparable.based_on, &mut comparable.next, &mut comparable.linked] {
                        if let Some(w) = link.as_deref()
                            && styles.get(w).is_none()
                            && !component.contains(w)
                        {
                            // Use the logical source id, not the adopted destination id: the
                            // `normalize_style_for_reuse` call below applies `renamed` once. Writing
                            // the destination id here would be renamed a second time, and could turn
                            // an adopted Normal equal to `id` into a false self-reference
                            // (#10123 local review round5).
                            *link = Some("Normal".to_string());
                        }
                    }
                    let wanted = Self::normalize_style_for_reuse(&comparable, &id, &component, Some(&renamed));
                    let reused = self.styles.styles.iter().find(|candidate| {
                        if renamed.values().any(|mapped| mapped == &candidate.id) { return false; }
                        // A prior import is already stored in effective (folded) form: folding it
                        // again would mix in the destination defaults, so a style pasted twice
                        // stops matching its own first import when the source left a font unset.
                        // Compare the stored form for that case, and the folded form for an
                        // original live definition that was never imported — either match is a
                        // valid reuse (#10123 full review, edit.rs:2417).
                        // A self-referential table style must not collapse into a live Normal
                        // Table with the same normalized fields: that would drop its fill and
                        // borders (local R11 review round5, edit.rs:2367).
                        if effective.is_normal_table() != candidate.is_normal_table() { return false; }
                        let stored = Self::normalize_style_for_reuse(candidate, &candidate.id, &component, None);
                        stored == wanted
                            || Self::normalize_style_for_reuse(
                                &Self::style_with_defaults(candidate, &self.styles),
                                &candidate.id, &component, None,
                            ) == wanted
                    }).map(|candidate| candidate.id.clone());
                    if let Some(found) = reused {
                        renamed.insert(id.clone(), found);
                        continue;
                    }
                }
                // #10123 review: never install a copy-time `Normal` as the destination fallback.
                // When the destination omits `Normal`, an import under that id becomes its default
                // and changes the size of every unstyled paragraph; give the copy a fresh id and
                // remap the pasted references instead.
                let new_id = if id != "Normal" && self.styles.get(&id).is_none() && !given.contains(&id) {
                    id.clone()
                } else {
                    let fresh = (1..=room)
                        .map(|n| format!("{id}{n}"))
                        .find(|cand| self.styles.get(cand).is_none() && styles.get(cand).is_none() && !given.contains(cand));
                    let Some(fresh) = fresh else { continue };
                    given.insert(fresh.clone());
                    fresh
                };
                let mut style = effective;
                style.id = new_id.clone();
                style.default = false;
                // #10123 review: honor keep_tracked_changes for cyclic imports —
                // discarding the saved change leaves no baseline for Reject All.
                if !keep_tracked_changes {
                    style.para_change = None;
                    style.chr_change = None;
                }
                if new_id != id {
                    renamed.insert(id.clone(), new_id.clone());
                    // A renamed copy is a distinct, user-created style: keeping `builtin` would
                    // make the style-deletion command refuse to remove it even when nothing uses
                    // the alias (#10123 full review, edit.rs:2441).
                    style.builtin = false;
                    if !style.is_normal_table() { style.name = format!("{} ({new_id})", style.name); }
                }
                pending.push((id, style));
                continue;
            }
            // A copied link to an id the source sheet never defined is normalized to copy-time
            // Normal on install (see `normalize_link` below). Reuse comparison must apply the same
            // normalization, or the first import (`Missing` -> Normal) never matches a second
            // paste whose `adopted_next` still reads `Missing`, minting an alias each time
            // (#10123 local review, edit.rs:2545).
            let source_defined: std::collections::BTreeSet<String> = styles.styles.iter().map(|s| s.id.clone()).collect();
            let normal_target = renamed.get("Normal").map(|s| s.as_str()).unwrap_or("Normal");
            let adopt_link = |want: Option<&String>, kind: u8| -> Option<String> {
                let w = want?;
                if let Some(to) = renamed.get(w) {
                    return Some(to.clone());
                }
                if source_defined.contains(w) {
                    return Some(w.clone());
                }
                match kind {
                    // #10123 review: an undefined `based_on` ends the inheritance chain.
                    0 => None,
                    // #10123 review: an undefined `next` stays a transition to an undefined style,
                    // kept clear of any id a real destination style could take.
                    1 => {
                        let taken = |c: &str| {
                            self.styles.get(c).is_some()
                                || renamed.values().any(|v| v == c)
                                || pending.iter().any(|(pid, pst)| pid == c || pst.id == c)
                        };
                        let mut cand = w.clone();
                        let mut n = 1u32;
                        while taken(&cand) {
                            cand = format!("{w}~{n}");
                            n += 1;
                        }
                        Some(cand)
                    }
                    // `linked` resolves through the adopted Normal as before.
                    _ => Some(normal_target.to_string()),
                }
            };
            // The copy-time `based_on` as it will exist in the destination after adoption. A
            // reused child must point at this id; if a candidate still names the pre-rename
            // parent it inherits from the live parent and cannot be reused. On a repeated paste
            // a child already retargeted to the imported parent still reuses cleanly
            // (#10123 round-9 local review, edit.rs:1984/2045).
            let adopted_parent = adopt_link(copy_style.based_on.as_ref(), 0);
            let parent_ok = |candidate: &crate::Style| -> bool {
                match (&candidate.based_on, &adopted_parent) {
                    (None, None) => true,
                    (Some(have), Some(want)) => have == want,
                    _ => false,
                }
            };
            // The follow-on style has the same reuse hazard as `based_on`: when source and live A
            // match but source B was imported as B1, reusing live A would leave Enter on live B
            // (#10123 local R11 review, edit.rs:2140). Dependencies are ordered first so the
            // rename map is already known here.
            let adopted_next = adopt_link(copy_style.next.as_ref(), 1);
            let next_ok = |candidate: &crate::Style| -> bool {
                match (&candidate.next, &adopted_next) {
                    (None, None) => true,
                    (Some(have), Some(want)) => have == want,
                    _ => false,
                }
            };
            // A linked paragraph/character pair has the same back-link hazard: a reused character
            // style with `linked = P` would point at the live P after P was imported as P1
            // (local R11 review round4, edit.rs:2284).
            let adopted_linked = adopt_link(copy_style.linked.as_ref(), 2);
            let linked_ok = |candidate: &crate::Style| -> bool {
                match (&candidate.linked, &adopted_linked) {
                    (None, None) => true,
                    (Some(have), Some(want)) => have == want,
                    _ => false,
                }
            };
            // Compare *effective* definitions: a root style can leave its size unset and inherit
            // it from the document defaults, which the template may have changed between copy
            // and paste. Comparing raw styles would call two styles equal while they resolve to
            // different sizes (#10123 round-7 review, edit.rs:1912).
            let mut copy_effective = Self::style_with_defaults(copy_style, styles);
            // Compare numbering through the adopted list ids. `adopt_fragment_full` imports a
            // copied list under a fresh id; if a reused style kept the old id it would bind
            // inherited numbering to an unrelated destination list with the same original id
            // (#10123 round-9 local review, edit.rs:2015). Remapping before comparison makes a
            // style with a remapped list fail equivalence, so it is imported instead.
            if let Some(n) = &mut copy_effective.para.numbering {
                if let Some(to) = num_map.get(&n.num) { n.num = *to; }
            }
            // Reuse when this document already holds an identical definition under the same id,
            // defaults included — but not when an ancestor was renamed: the reused style would
            // inherit from the live parent (#10123 round-9 local review, edit.rs:1984).
            if self.styles.get(&id).is_some_and(|cur| {
                if !parent_ok(cur) || !next_ok(cur) || !linked_ok(cur) { return false; }
                let mut mine = Self::style_with_defaults(cur, &self.styles);
                let mut theirs = copy_effective.clone();
                // `parent_ok` already verified this candidate inherits from the adopted parent.
                // Compare `based_on` at that adopted id too, so the second paste of a renamed
                // Parent/Child reuses Child1 instead of minting Child2 (#10123 round-9 local
                // review, edit.rs:2118).
                theirs.based_on = cur.based_on.clone();
                // `next_ok` already matched the candidate's follow-on to the adopted one; align
                // it so a second paste reuses this import rather than minting another
                // (#10123 local R11 review, edit.rs:2140).
                theirs.next = cur.next.clone();
                theirs.linked = cur.linked.clone();
                // `default` is destination-owned: an imported copy clears it, so exclude it from
                // equivalence or a repeated paste would never recognise its own import
                // (#10123 round-8 review, edit.rs:2019).
                mine.default = false; theirs.default = false;
                // `builtin` is cleared on a renamed import; comparing a source built-in against
                // its own earlier alias must not force another copy (#10123 full review, 2441).
                mine.builtin = false; theirs.builtin = false;
                // Imports strip the source's revision indices on install; exclude them from a
                // snapshot so a repeat paste compares formatting-only and reuses the one import
                // (the destination style's own revision history is untouched) (#10123 full
                // review, Eck9J).
                mine.para_change = None; mine.chr_change = None;
                theirs.para_change = None; theirs.chr_change = None;
                mine == theirs
            }) {
                continue;
            }
            // Reuse an equivalent definition already imported under another id, so pasting the
            // same history item twice does not keep adding Accent1, Accent2, ... (#10123 round-7
            // review, edit.rs:544). Compare effective definitions ignoring id/name: those are what
            // differ after import.
            let equivalent = self.styles.styles.iter().find(|cur| {
                if !parent_ok(cur) || !next_ok(cur) || !linked_ok(cur) { return false; }
                // A Normal Table gives a table no properties at all (resolution ignores its own
                // parts). Collapsing an ordinary table style into it would silently drop the
                // copied fill/borders, so the name-based classification must match before reuse
                // (#10123 round-8 review, edit.rs:1997).
                if copy_effective.is_normal_table() != cur.is_normal_table() { return false; }
                let mut a = copy_effective.clone();
                // Compare the candidate as stored. A previously imported style already carries
                // the effective (folded) definition; folding it again would mix in the live
                // defaults and break reuse. A raw destination style has no folded defaults, but
                // then its missing values cannot equal the copy's effective ones anyway.
                let mut b = (*cur).clone();
                // `parent_ok` already matched this candidate's parent to the adopted parent;
                // align the copy's `based_on` to it so a renamed parent does not force a new
                // child on the second paste (#10123 round-9 local review, edit.rs:2118).
                a.based_on = b.based_on.clone();
                a.next = b.next.clone();
                a.linked = b.linked.clone();
                a.id.clear(); a.name.clear(); b.id.clear(); b.name.clear();
                // `default` is owned by the destination: an imported copy must never stay the
                // default of its kind, and clearing it here lets a repeated paste reuse that
                // import instead of adding another (#10123 round-8 review, edit.rs:2019).
                a.default = false; b.default = false;
                a.builtin = false; b.builtin = false;
                a.para_change = None; a.chr_change = None;
                b.para_change = None; b.chr_change = None;
                a == b
            }).map(|cur| cur.id.clone());
            if let Some(found) = equivalent {
                if found != id { renamed.insert(id, found); }
                continue;
            }
            // Free id: import under the original id. Collision (or a differing definition under
            // the same id): import under a fresh id and remap the fragment's references.
            // #10123 review: `Normal` is never taken as a fresh fallback id (see above).
            let new_id = if id != "Normal" && self.styles.get(&id).is_none() && !given.contains(&id) {
                id.clone()
            } else {
                let fresh = (1..=room)
                    .map(|n| format!("{id}{n}"))
                    .find(|cand| self.styles.get(cand).is_none() && styles.get(cand).is_none() && !given.contains(cand));
                let Some(fresh) = fresh else { continue };
                given.insert(fresh.clone());
                fresh
            };
            // Import the effective definition so a root style carries the copy-time defaults and
            // resolves to the same size/f spacing even after a template changed the live defaults
            // (#10123 round-7 review, edit.rs:1912).
            let mut style = copy_effective.clone();
            style.id = new_id.clone();
            // `copy_effective` already carries the adopted list id: it was remapped once before
            // the equivalence checks. Remapping again here could chain 7 -> 2 -> 3 when the
            // destination happens to allocate overlapping ids (#10123 round-9 local review).
            // An imported style must not become a second default of its kind: the destination
            // owns that marker. `adopt_with` does the same (#10123 round-8 review, edit.rs:2019).
            style.default = false;
            if new_id != id {
                // A renamed copy is deletable: the built-in marker belongs to the original style
                // only, and a named alias is user data (#10123 full review, edit.rs:2441).
                style.builtin = false;
                if !style.is_normal_table() {
                    // Keep the "Normal Table" classification: `is_normal_table` is name-based,
                    // so renaming it would make resolution start applying a saved fill
                    // (#10123 round-7 review, edit.rs:1929).
                    style.name = format!("{} ({new_id})", style.name);
                }
            }
            // A style adopted from a clipboard item has no revision records here. Keep the copied
            // formatting (in `para`/`chr`) but drop the source's revision indices so review cannot
            // attribute them to an unrelated local revision (#10123 round-7 review, edit.rs:1926).
            if !keep_tracked_changes {
                style.para_change = None;
                style.chr_change = None;
            }
            if new_id != id { renamed.insert(id.clone(), new_id); }
            pending.push((id, style));
            }
        }
        let normal_target = renamed.get("Normal").map(|s| s.as_str());
        let defined: std::collections::BTreeSet<String> = styles.styles.iter().map(|s| s.id.clone()).collect();
        // Destination ids after this adoption: used below to keep an unresolved `next` free of
        // any real destination style.
        let dest_ids: std::collections::BTreeSet<String> =
            self.styles.styles.iter().map(|s| s.id.clone()).chain(pending.iter().map(|(_, st)| st.id.clone())).collect();
        // Now the rename map is complete: rewrite each imported style's own links with it. A link
        // to an id the copy-time sheet never defined:
        //  - `based_on` ends the inheritance chain (no adopted Normal parent, #10123 review);
        //  - `next` stays a transition to an undefined style, so Enter still clears direct
        //    numbering and does not see a self-link, while never binding to an unrelated
        //    destination style that happens to carry the source name (#10123 review);
        //  - `linked` resolves through the adopted Normal as before.
        let normalize_based_on = |link: &mut Option<String>| {
            let Some(current) = link.as_deref().map(str::to_string) else { return };
            if let Some(to) = renamed.get(&current) {
                *link = Some(to.clone());
            } else if !defined.contains(&current) {
                *link = None;
            }
        };
        let normalize_next = |link: &mut Option<String>| {
            let Some(current) = link.as_deref().map(str::to_string) else { return };
            if let Some(to) = renamed.get(&current) {
                *link = Some(to.clone());
            } else if !defined.contains(&current) {
                let mut cand = current.clone();
                let mut n = 1u32;
                while dest_ids.contains(&cand) {
                    cand = format!("{current}~{n}");
                    n += 1;
                }
                *link = Some(cand);
            }
        };
        let normalize_link = |link: &mut Option<String>| {
            let Some(current) = link.as_deref() else { return };
            if let Some(to) = renamed.get(current) {
                *link = Some(to.clone());
            } else if !defined.contains(current) {
                *link = Some(normal_target.unwrap_or("Normal").to_string());
            }
        };
        for (_, mut style) in pending {
            normalize_based_on(&mut style.based_on);
            normalize_next(&mut style.next);
            normalize_link(&mut style.linked);
            Arc::make_mut(&mut self.styles).upsert(style);
        }
        let mut out = frag.clone();
        Self::restyle_fragment(&mut out, &renamed, normal_target, &defined);
        Self::renumber_fragment(&mut out, num_map);
        (out, renamed)
    }

    /// Collect every numbering id a fragment or its copy-time stylesheet can reference: direct
    /// paragraph numbering, numbering inherited from a paragraph style (including its `based_on`
    /// ancestors) and numbering changes. These are the lists a history paste must bring across
    /// so a nonzero id does not dangle or bind to an unrelated destination list (#10123 round-8
    /// review, edit.rs:2018).
    fn fragment_numbering_ids(
        frag: &Fragment,
        styles: &crate::styles::StyleSheet,
        include_outer_para_numbering: bool,
        style_ids: &std::collections::BTreeSet<String>,
    ) -> std::collections::BTreeSet<u32> {
        fn blocks_num(blocks: &[Block], out: &mut std::collections::BTreeSet<u32>, include_para: bool) {
            for b in blocks {
                match b {
                    Block::Para(p) => {
                        if include_para {
                            if let Some(n) = &p.props.numbering { if n.num != 0 { out.insert(n.num); } }
                            // A saved paragraph-format change names the old list too; rejecting the
                            // change must restore a resolvable copy-time list, not a destination
                            // list with the same id (#10123 round-9 local review, edit.rs:2111).
                            if let Some(c) = &p.props.fmt_change {
                                if let Some(n) = &c.old.numbering { if n.num != 0 { out.insert(n.num); } }
                            }
                        }
                    },
                    Block::Table(t) => for row in &t.rows {
                        for cell in &row.cells {
                            for cb in &cell.blocks { blocks_num(std::slice::from_ref(&**cb), out, true); }
                        }
                    },
                }
            }
        }
        let mut out = std::collections::BTreeSet::new();
        blocks_num(&frag.blocks, &mut out, include_outer_para_numbering);
        // Text-box stories and tables are retained even by an inline word paste, so their lists
        // still travel with the fragment (#10123 R11 review, edit.rs:2276).
        for part in frag.parts.values() {
            for b in &part.blocks { blocks_num(std::slice::from_ref(&**b), &mut out, true); }
        }
        // Only the expanded style dependency set matters. Walking the entire copied sheet would
        // import lists belonging to unrelated styles, growing the destination table on every
        // history paste (#10123 round-9 local review, edit.rs:2126). The caller computes the
        // closure and re-runs discovery when newly discovered `next`/level-only styles add lists
        // (#10123 local R11 review, edit.rs:2452).
        for id in style_ids {
            // Use the same adoption closure as `adopt_fragment_with_styles_inner`, not the
            // 32-level rendering chain: a root imported at depth >32 can carry a copy-time list
            // that collection would otherwise miss and bind to an unrelated destination list
            // (#10123 round-9 local review, edit.rs:2220).
            for aid in Self::adoption_chain(styles, id) {
                let Some(a) = styles.get(&aid) else { continue };
                if let Some(n) = &a.para.numbering { if n.num != 0 { out.insert(n.num); } }
                // A root style inherits `default_para.numbering` when it defines none of its own
                // (style_with_defaults folds it in). Import that effective reference too, or the
                // imported root style would bind to an unrelated destination list with that id
                // (#10123 round-9 local review, edit.rs:2173).
                // Match `style_with_defaults`, which folds `default_para.numbering` into every
                // non-character root style (paragraph AND table). Restricting collection to
                // paragraph roots would leave an unstyled table cell bound to an unrelated
                // destination list with the same id (#10123 round-9 local review, edit.rs:2197).
                if a.based_on.is_none() && a.kind != crate::styles::StyleKind::Character
                    && a.para.numbering.is_none() {
                    if let Some(n) = &styles.default_para.numbering {
                        if n.num != 0 { out.insert(n.num); }
                    }
                }
            }
        }
        out
    }

    /// Rewrite every numbering id in a fragment through `num_map` (#10123 round-8 review).
    fn renumber_fragment(frag: &mut Fragment, num_map: &std::collections::BTreeMap<u32, u32>) {
        fn walk(items: &mut [Block], m: &std::collections::BTreeMap<u32, u32>) {
            for b in items.iter_mut() {
                match b {
                    Block::Para(p) => {
                        if let Some(n) = &mut p.props.numbering { if let Some(to) = m.get(&n.num) { n.num = *to; } }
                        if let Some(c) = &mut p.props.fmt_change {
                            if let Some(n) = &mut c.old.numbering { if let Some(to) = m.get(&n.num) { n.num = *to; } }
                        }
                        p.touch();
                    },
                    Block::Table(t) => for row in &mut t.rows {
                        for cell in &mut row.cells {
                            for cb in &mut cell.blocks { walk(std::slice::from_mut(Arc::make_mut(cb)), m); }
                        }
                    },
                }
            }
        }
        walk(&mut frag.blocks, num_map);
        for part in frag.parts.values_mut() {
            for b in &mut part.blocks { walk(std::slice::from_mut(Arc::make_mut(b)), num_map); }
        }
    }

    /// Adopt a fragment against its copy-time stylesheet *and* numbering table. Styles are
    /// imported as in [`Self::adopt_fragment_with_styles`]; additionally, every list definition
    /// the fragment (or an inherited style) references is imported and remapped, and the
    /// fragment's numbering references are rewritten. Returns the remap so the caller can also
    /// rewrite imported styles' numbering when needed (#10123 round-8 review, edit.rs:2018).
    pub fn adopt_fragment_full(
        &mut self,
        frag: &Fragment,
        styles: &std::sync::Arc<crate::styles::StyleSheet>,
        numbering: &std::sync::Arc<crate::numbering::Numbering>,
    ) -> (Fragment, std::collections::BTreeMap<u32, u32>) {
        self.adopt_fragment_full_with_numbering(frag, styles, numbering, true)
    }

    /// As [`Self::adopt_fragment_full`], with an option to drop the outer paragraph's list when
    /// the paste will take only its runs (an inline word paste restores the destination's
    /// paragraph props). Retained tables and text boxes keep their lists either way
    /// (#10123 R11 review, edit.rs:2276).
    pub fn adopt_fragment_full_with_numbering(
        &mut self,
        frag: &Fragment,
        styles: &std::sync::Arc<crate::styles::StyleSheet>,
        numbering: &std::sync::Arc<crate::numbering::Numbering>,
        include_outer_para_numbering: bool,
    ) -> (Fragment, std::collections::BTreeMap<u32, u32>) {
        Self::adopt_fragment_full_with_numbering_impl(self, frag, styles, numbering, include_outer_para_numbering, false)
    }

    /// [`adopt_fragment_full_with_numbering`] for a Clipboard History item: keeps the source
    /// style's tracked changes so the item's own revisions stay reviewable (#10131 review).
    pub fn adopt_fragment_full_with_numbering_keeping_changes(
        &mut self,
        frag: &Fragment,
        styles: &std::sync::Arc<crate::styles::StyleSheet>,
        numbering: &std::sync::Arc<crate::numbering::Numbering>,
        include_outer_para_numbering: bool,
    ) -> (Fragment, std::collections::BTreeMap<u32, u32>) {
        Self::adopt_fragment_full_with_numbering_impl(self, frag, styles, numbering, include_outer_para_numbering, true)
    }

    fn adopt_fragment_full_with_numbering_impl(
        &mut self,
        frag: &Fragment,
        styles: &std::sync::Arc<crate::styles::StyleSheet>,
        numbering: &std::sync::Arc<crate::numbering::Numbering>,
        include_outer_para_numbering: bool,
        keep_tracked_changes: bool,
    ) -> (Fragment, std::collections::BTreeMap<u32, u32>) {
        // Use the same synthetic-Normal sheet for numbering discovery and style adoption: both
        // must see the copy-time Normal when the snapshot omitted its definition.
        let styles = Self::copy_time_sheet(styles);
        // Styles and lists form a dependency cycle: `next` links reveal styles that use lists,
        // and list levels reveal styles no paragraph names. Reach a fixed point before allocating
        // any ids so every adopted style sees a mapping for the list it uses (#10123 local R11
        // review, edit.rs:2452).
        let bases = Self::numbering_style_bases(frag, &styles, include_outer_para_numbering);
        let mut expanded = Self::style_dependency_closure(&styles, bases);
        let mut needed = Self::fragment_numbering_ids(frag, &styles, include_outer_para_numbering, &expanded);
        // Both sets only grow over the finite source references, so this terminates at the fixed
        // point without an arbitrary pass cap (local R11 review round2, edit.rs:2540). Process each
        // newly discovered seed once: re-running the full closure over all reached styles each pass
        // is quadratic (a 1,000-style chain did ~335M lookups in numbering discovery alone), while
        // the visited sets still stop a cycle (#10123 full review, edit.rs:2764).
        let mut seen_seeds: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
        loop {
            let seeds: std::collections::BTreeSet<String> = Self::numbering_style_seeds(numbering, &needed)
                .into_iter().filter(|s| seen_seeds.insert(s.clone())).collect();
            let mut changed = false;
            if !seeds.is_empty() {
                let discovered = Self::style_dependency_closure(&styles, seeds);
                for id in discovered {
                    changed |= expanded.insert(id);
                }
            }
            let next_needed = Self::fragment_numbering_ids(frag, &styles, include_outer_para_numbering, &expanded);
            for id in next_needed {
                changed |= needed.insert(id);
            }
            if !changed { break; }
        }
        // Use seeds for the final `needed` set (the loop may have advanced it on its last pass).
        let style_seeds = Self::numbering_style_seeds(numbering, &needed);
        let mut num_map: std::collections::BTreeMap<u32, u32> = std::collections::BTreeMap::new();
        let mut new_abstracts: Vec<crate::numbering::AbstractNum> = Vec::new();
        let mut new_nums: Vec<crate::numbering::Num> = Vec::new();
        if !needed.is_empty() {
            // Select only the needed nums and the abstracts they reference. A snapshot can hold
            // thousands of unrelated lists; cloning/allocating all of them (then retaining a few)
            // made a one-list paste O(n²). Read the largest reserved id from the ordered set's
            // back instead of scanning it each time; `free_id` still guards u32::MAX overflow
            // (#10123 full review, Eb9gD).
            // `NumberingIndex` uses the first record for each id. Native JSON can keep duplicates;
            // the source displays the first definition, so discovery and allocation must both pick
            // it — the last one winning here would change the pasted list's format (#10123 full
            // review, edit.rs:2782).
            let mut first_num: std::collections::BTreeMap<u32, &crate::numbering::Num> = std::collections::BTreeMap::new();
            for n in &numbering.nums { first_num.entry(n.id).or_insert(n); }
            let mut first_abs: std::collections::BTreeMap<u32, &crate::numbering::AbstractNum> = std::collections::BTreeMap::new();
            for a in &numbering.abstracts { first_abs.entry(a.id).or_insert(a); }
            let wanted_nums: Vec<&crate::numbering::Num> = needed.iter()
                .filter_map(|id| first_num.get(id).copied()).collect();
            // A discovered list id can have no num record at all (a saved numbering change that
            // outlived its list). Leaving it unmapped lets the pasted paragraph bind to an
            // unrelated destination list of the same id; map it to no-list like a missing abstract
            // (#10123 full review, edit.rs:2813).
            for id in needed.iter().filter(|id| !first_num.contains_key(*id)) {
                num_map.insert(*id, 0);
            }
            let wanted_abs: std::collections::BTreeSet<u32> = wanted_nums.iter().map(|n| n.abstract_id).collect();
            let mut used_abs: std::collections::BTreeSet<u32> = self.numbering.abstracts.iter().map(|a| a.id).collect();
            let mut abs_map: std::collections::BTreeMap<u32, u32> = std::collections::BTreeMap::new();
            for a in wanted_abs.iter().filter_map(|id| first_abs.get(id).copied()) {
                let largest_abs = used_abs.iter().next_back().copied();
                let Some(id) = crate::free_id(largest_abs, used_abs.iter().copied(), 0) else { break };
                used_abs.insert(id);
                abs_map.insert(a.id, id);
                new_abstracts.push(crate::numbering::AbstractNum { id, ..a.clone() });
            }
            let mut used_num: std::collections::BTreeSet<u32> = self.numbering.nums.iter().map(|n| n.id).collect();
            for n in wanted_nums {
                // A copied num can name a source abstract that was not copied (the source showed
                // no label for it). Keeping the raw id can bind the pasted paragraph to an
                // unrelated destination list with that id. Map it to num 0 — the explicit no-list
                // reference — instead (#10123 R11 review, edit.rs:2394).
                let Some(abstract_id) = abs_map.get(&n.abstract_id).copied() else {
                    num_map.insert(n.id, 0);
                    continue;
                };
                let largest_num = used_num.iter().next_back().copied();
                let Some(id) = crate::free_id(largest_num, used_num.iter().copied(), 1) else {
                    num_map.insert(n.id, 0);
                    break;
                };
                used_num.insert(id);
                num_map.insert(n.id, id);
                new_nums.push(crate::numbering::Num { id, abstract_id, ..n.clone() });
            }
        }
        let (out, renamed) = self.adopt_fragment_with_styles_inner(frag, &styles, &num_map, &style_seeds, keep_tracked_changes);
        // Imported list levels link to styles by copy-time id: `level.style` names the paragraph
        // style and `level.chr.style` the character style used to draw the label (layout resolves
        // it independently of the paragraph link). Style adoption may import either under a fresh
        // id, so both must be retargeted or the label binds to an unrelated live style — even when
        // only the label uses it and no copied run does (#10123 full review, Eb9gJ; full review,
        // edit.rs:2290). A style that was reused keeps its id and is absent from `renamed`.
        // Drop document-local revision indices from the imported level formatting too: the paste
        // carries no revision record, so a matching local index would make Accept All blame an
        // unrelated change and leave its record behind (#10123 full review, edit.rs:2791).
        let clean_level = |l: &mut crate::numbering::Level| {
            for link in [&mut l.style, &mut l.chr.style] {
                if let Some(to) = link.as_ref().and_then(|s| renamed.get(s)) {
                    *link = Some(to.clone());
                }
            }
            l.chr.fmt_change = None;
        };
        for a in &mut new_abstracts {
            for l in &mut a.levels { clean_level(l); }
        }
        for n in &mut new_nums {
            for (_, l) in &mut n.level_overrides { clean_level(l); }
        }
        if !new_abstracts.is_empty() { Arc::make_mut(&mut self.numbering).abstracts.extend(new_abstracts); }
        if !new_nums.is_empty() { Arc::make_mut(&mut self.numbering).nums.extend(new_nums); }
        (out, num_map)
    }

    fn adopt_fragment_with<F>(&mut self, frag: &Fragment, add_part: &mut F) -> Vec<Block>
    where
        F: FnMut(&mut Self, Blocks) -> Result<u32>,
    {
        let media_remap = self.adopt_media(&frag.media);
        let mut blocks = frag.blocks.clone();
        let mut remapped_parts;
        let parts = if media_remap.is_empty() {
            &frag.parts
        } else {
            remapped_parts = frag.parts.clone();
            remap_media_in(&mut blocks, &mut remapped_parts, &media_remap);
            &remapped_parts
        };
        let mut budget = BoxBudget { local: false, ..BoxBudget::new() };
        budget.alloc.merge(frag.box_alloc.take());
        self.adopt_text_boxes_with(&mut blocks, parts, 0, &mut budget, add_part);
        fresh_rev_blocks(&mut blocks);
        if budget.skipped > 0 {
            log::warn!(
                "{} text boxes are left empty; their stories are past what one copy brings ({MAX_PASTED_BOXES} stories, {MAX_PASTED_BOX_BYTES} bytes)",
                budget.skipped
            );
        }
        budget.alloc.warn();
        blocks
    }

    /// Insert a fragment at `pos`; returns the position after the pasted content. Pasted text
    /// boxes stand alone, except a box taken away from this document a moment ago, whose old story
    /// is still here, unshown and unchanged (what a one-step move leaves before the end-of-command
    /// prune): it keeps its link, as with [`Document::insert_fragment_linked`].
    pub fn insert_fragment(&mut self, pos: &Pos, frag: &Fragment) -> Result<Pos> {
        self.insert_fragment_inner(pos, frag, false, &mut |doc, blocks| doc.try_add_part(PartKind::TextBox, blocks))
    }

    /// [`Document::insert_fragment`] for a fragment cut or copied from this document: a text box
    /// that was cut or moved (no box here shows its story any more, whether or not it was
    /// dropped yet) keeps its link (Create Link) to a box still here, as Word keeps the chain
    /// (#10051). A copied box still stands alone.
    pub fn insert_fragment_linked(&mut self, pos: &Pos, frag: &Fragment) -> Result<Pos> {
        self.insert_fragment_inner(pos, frag, true, &mut |doc, blocks| doc.try_add_part(PartKind::TextBox, blocks))
    }

    /// Insert a fragment and, for a structural heading paste under Track Changes, report the
    /// block range whose paragraph marks are newly inserted. The ordinary `insert_fragment`
    /// callers keep their existing API; the paste command uses these bounds so a paste at the
    /// start or end of a paragraph does not leave the new break untracked or mark the original
    /// paragraph by mistake.
    pub fn insert_fragment_with_breaks(&mut self, pos: &Pos, frag: &Fragment, link_source: bool) -> Result<(Pos, Option<(usize, usize)>, bool, Pos)> {
        // Decide structural from the fitted blocks and the real placeholder flag, so a copy that
        // ends in an empty endpoint cannot make a plain merge look structural (#10131 review).
        let fitted = fitted_fragment_blocks(frag, pos);
        // A paste at the start of an empty destination paragraph takes the plain merge path in
        // `insert_fragment_inner`; both decisions must agree or the two callers disagree about
        // which paragraph the paste rewrites.
        let dest_empty_at_start = self.para(pos.story, &pos.path).is_some_and(|p| p.is_empty()) && pos.off == 0;
        let structural = frag.includes_paragraph_boundary
            && !dest_empty_at_start
            && structural_heading(self, &fitted, frag.trailing_endpoint_is_placeholder);
        let target_len = self.para(pos.story, &pos.path).map_or(0, Paragraph::len);
        let at_start = pos.off == 0;
        let at_end = pos.off >= target_len;
        let split_middle = !at_start && !at_end;
        // #10131 review 4903013903: a heading+table paste at the end of the last paragraph
        // creates its own caret paragraph. Its mark is new and must be tracked, while an existing
        // paragraph after the table must stay untracked. Check before the insertion moves blocks.
        let first_inserted = if at_start { pos.path.last() } else { pos.path.last() + 1 };
        // The block that was at `first_inserted` shifts to the caret index after the table, so a
        // paragraph there means the caret paragraph already existed and must stay untracked.
        let table_caret_existed = self.para(pos.story, &pos.path.with_last(first_inserted)).is_some();
        // A fragment that ends in a table reports the paragraph *after* the table as its caret.
        // Derive this from the effective (fitted, placeholder-dropped) blocks, not the raw tail.
        let ends_with_table = fragment_ends_with_table_at(frag, pos);
        let end = if link_source { self.insert_fragment_linked(pos, frag)? } else { self.insert_fragment(pos, frag)? };
        let breaks = if structural && self.settings.track_changes && pos.story == end.story && pos.path.parent() == end.path.parent() {
            let from = if at_start || !at_end { pos.path.last() } else { pos.path.last() + 1 };
            let to = if ends_with_table {
                // A mid-paragraph paste splits the destination: the right half after the table
                // already exists and still carries the original mark, so it must stay outside
                // the bound. Only the end-of-paragraph case with no following paragraph creates
                // a fresh caret paragraph whose mark needs tracking.
                end.path.last() + usize::from(!table_caret_existed && at_end)
            } else if at_start || at_end {
                end.path.last() + 1
            } else {
                end.path.last()
            };
            (from <= to).then_some((from, to))
        } else {
            None
        };
        // #10131 review 4904552775: the returned `end` of a mid-paragraph structural paste under
        // Track Changes is the *right half's* start — the exclusive bound for the inserted marks —
        // not a caret after the pasted heading. Return that caret separately so Paste All puts its
        // next item after the heading in both tracked and untracked mode. A fragment ending in a
        // table already reports its caret in `end`, so it stays unchanged.
        let caret = if structural && split_middle && self.settings.track_changes && !ends_with_table
            && end.story == pos.story && end.path.parent() == pos.path.parent()
        {
            let last = end.path.last().saturating_sub(1);
            let path = pos.path.with_last(last);
            let off = self.para(pos.story, &path).map_or(0, Paragraph::len);
            Pos { story: pos.story, path, off }
        } else {
            end.clone()
        };
        Ok((end, breaks, structural, caret))
    }


    #[cfg(test)]
    fn insert_fragment_with<F>(&mut self, pos: &Pos, frag: &Fragment, add_part: &mut F) -> Result<Pos>
    where
        F: FnMut(&mut Self, Blocks) -> Result<u32>,
    {
        self.insert_fragment_inner(pos, frag, false, add_part)
    }

    fn insert_fragment_inner<F>(&mut self, pos: &Pos, frag: &Fragment, same_doc: bool, add_part: &mut F) -> Result<Pos>
    where
        F: FnMut(&mut Self, Blocks) -> Result<u32>,
    {
        let media_remap = self.adopt_media(&frag.media);
        // Tables that would nest deeper than the limit here become their paragraphs (#1596).
        let room = MAX_TABLE_DEPTH.saturating_sub(pos.path.depth());
        let mut blocks = Vec::with_capacity(frag.blocks.len());
        for b in frag.blocks.iter().cloned() {
            fit_tables(b, room, &mut blocks);
        }
        if blocks.is_empty() {
            frag.box_alloc.take().warn();
            return Ok(pos.clone());
        }
        let Some(dest_para) = self.para_at(pos) else {
            return Err(DocError::BadPath(pos.path.to_string()));
        };
        let is_dest_empty = dest_para.is_empty();
        let table_para = table_style_para(self, pos);
        let destination_shading = self.styles.resolve_para_in(&dest_para.props, table_para.as_ref()).shading;
        let mut parts = frag.parts.clone();
        remap_media_in(&mut blocks, &mut parts, &media_remap);
        // Pasted text boxes get stories of their own (never shared with the copy's source).
        let mut budget = BoxBudget::new();
        budget.alloc.merge(frag.box_alloc.take());
        // A fragment without its parts shows this document's own stories (`BoxBudget::local`).
        if !frag.link_in.is_empty() || parts.values().chain(self.parts.values()).any(|p| p.kind == PartKind::TextBox && p.body.next.is_some()) {
            budget.links = Some(KeptLinks::new(self, frag, pos.story, same_doc));
        }
        self.adopt_text_boxes_with(&mut blocks, &parts, 0, &mut budget, add_part);
        if let Some(links) = budget.links.take() {
            links.finish(self);
        }
        fresh_rev_blocks(&mut blocks);
        if budget.skipped > 0 {
            // Once per paste, not once per box (review of #3874).
            log::warn!(
                "paste: {} text boxes are left empty; their stories are past what one paste copies ({MAX_PASTED_BOXES} stories, {MAX_PASTED_BOX_BYTES} bytes)",
                budget.skipped
            );
        }
        // A heading is a structural boundary: pasting it into another paragraph must not adopt
        // that paragraph's style. Keep heading-bearing fragments as whole paragraphs, splitting
        // the destination in the middle so both halves keep their own style (#1199). Ordinary
        // inline text, pictures and text boxes keep the existing merge behaviour.
        // A paste at the start of an empty destination paragraph has no formatting to protect:
        // the copied first block merges into that paragraph (its own props take over, the empty
        // mark is consumed) and the rest follow as ordinary insertions. Keeping it structural
        // would leave the empty paragraph behind and grow the document one paragraph per paste
        // (#10126 review, finding 4901569350 follow-up).
        let dest_empty_at_start = is_dest_empty && pos.off == 0;
        if !dest_empty_at_start
            && frag.includes_paragraph_boundary
            && structural_heading(self, &blocks, frag.trailing_endpoint_is_placeholder)
        {
            return self.insert_heading_fragment(pos, blocks, frag.trailing_endpoint_is_placeholder);
        }
        budget.alloc.warn();
        // Single paragraph: inline insert keeping runs.
        if blocks.len() == 1
            && let Some(Block::Para(src)) = blocks.first()
        {
            let src = src.clone();
            let src_shading = self.styles.resolve_para(&src.props).shading;
            let target = self.para_mut(pos.story, &pos.path)?;
            let tail = target.split_off(pos.off)?;
            let added = src.len();
            // #10131 review: a one-block fragment pasted into an empty destination whose own
            // properties are all default takes the source's paragraph properties, as the multi-block
            // path's `keep_empty` branch does; a destination with its own style keeps it (#6157).
            let keep = if is_dest_empty && target.props.is_empty() && destination_shading.is_none() { src.props.clone() } else { target.props.clone() };
            let sect = tail.section.clone();
            let mut src = src;
            src.section = None;
            target.append(src);
            target.append(tail);
            target.props = keep;
            // Paragraph shading is the pasted text's background (HTML container backgrounds
            // become paragraph shading), so an empty unshaded destination takes the source's.
            // A paste without a paragraph mark into an existing paragraph leaves the
            // destination paragraph's formatting unchanged (#6157).
            if is_dest_empty && destination_shading.is_none() {
                target.props.shading = src_shading;
            }
            target.section = sect;
            return Ok(Pos { off: pos.off + added, ..pos.clone() });
        }
        // Multi-block: split, merge first into left part, last into right part.
        let after = self.split_paragraph(pos)?;
        let left = pos.path.clone();
        let first = blocks.remove(0);
        let last = blocks.pop();
        let mut idx = left.last() + 1;
        match first {
            Block::Para(p) => {
                let src_shading = self.styles.resolve_para(&p.props).shading;
                let l = self.para_mut(pos.story, &left)?;
                let keep = l.props.clone();
                let keep_empty = keep.is_empty();
                let keep_shading = keep.shading;
                let mut p2 = p;
                let pprops = p2.props.clone();
                p2.section = None;
                l.append(p2);
                l.props = if keep_empty { pprops } else { keep };
                if destination_shading.is_some() {
                    // When adopting a source paragraph style into an empty destination,
                    // preserve the destination background as a direct override so the
                    // source style's shading does not win over it (#6157).
                    if keep_empty && l.props.style.is_some() {
                        l.props.shading = destination_shading;
                    } else {
                        l.props.shading = keep_shading;
                    }
                } else if is_dest_empty && !keep_empty && l.props.shading.is_none() {
                    l.props.shading = src_shading;
                }
            }
            t @ Block::Table(_) => {
                self.insert_block(pos.story, &left.with_last(idx), t)?;
                idx += 1;
            }
        }
        for b in blocks {
            self.insert_block(pos.story, &left.with_last(idx), b)?;
            idx += 1;
        }
        let right = after.path.with_last(idx);
        match last {
            Some(Block::Para(p)) => {
                let r = self.para_mut(pos.story, &right)?;
                // The right half is the destination's paragraph continued after the split. It
                // keeps its own paragraph properties even when the copied endpoint was an empty
                // heading; the endpoint still supplies the paragraph break, as an ordinary paste
                // expects. Taking the endpoint's style here would reformat the tail.
                // A fully copied final paragraph landing in an empty destination tail must keep
                // its own numbering/style; the destination tail has no formatting worth saving.
                // An endpoint placeholder or a non-empty tail still keeps the destination props.
                let tail_empty = r.is_empty();
                let keep = if (is_dest_empty || tail_empty) && !frag.trailing_endpoint_is_placeholder { p.props.clone() } else { r.props.clone() };
                let tail = std::mem::replace(r, p.clone());
                let off = r.len();
                let sect = tail.section.clone();
                r.append(tail);
                r.props = keep;
                r.section = sect;
                Ok(Pos { story: pos.story, path: right, off })
            }
            Some(t @ Block::Table(_)) => {
                self.insert_block(pos.story, &right, t)?;
                Ok(Pos { story: pos.story, path: right.with_last(idx + 1), off: 0 })
            }
            None => Ok(Pos { story: pos.story, path: right, off: 0 }),
        }
    }

    /// Insert a heading-bearing fragment as standalone blocks. At a paragraph boundary they go
    /// before or after the destination; in the middle the destination is split and the blocks go
    /// between its two halves. Each half keeps the destination's paragraph style; each pasted
    /// block keeps the source style and outline level.
    fn insert_heading_fragment(&mut self, pos: &Pos, mut blocks: Vec<Block>, drop_trailing_placeholder: bool) -> Result<Pos> {
        // When the copied range ended at the *next* paragraph's start, `copy_blocks` leaves an
        // empty endpoint block. The paragraph mark is carried by `includes_paragraph_boundary`;
        // inserting that empty block here would add a paragraph the user did not select. A real
        // empty heading copied by `nav.copy` also ends at offset 0, but is flagged as selected and
        // must survive the paste.
        if drop_trailing_placeholder
            && blocks.len() > 1
            && matches!(blocks.last(), Some(Block::Para(p)) if p.is_empty())
        {
            blocks.pop();
        }
        let story = pos.story;
        let target_len = self.para(story, &pos.path).map_or(0, Paragraph::len);
        // #10131 review 4904552707: this structural path bypasses the `split_off` validation
        // the ordinary merge takes, so an offset past the destination paragraph used to succeed.
        // An offset exactly at the end (including 6 for a six-character paragraph) stays valid.
        if pos.off > target_len {
            return Err(crate::DocError::BadOffset(pos.off));
        }
        let at_start = pos.off == 0;
        let at_end = pos.off == target_len;
        let split_middle = !at_start && !at_end;
        let mut idx = if at_start {
            pos.path.last()
        } else if at_end {
            pos.path.last() + 1
        } else {
            self.split_paragraph(pos)?;
            pos.path.last() + 1
        };
        let mut last_was_table = false;
        for block in blocks {
            let path = pos.path.with_last(idx);
            last_was_table = matches!(block, Block::Table(_));
            self.insert_block(story, &path, block)?;
            idx += 1;
        }
        // Splitting the destination makes two breaks: before the pasted blocks and after them.
        // The destination's own mark belongs to the right half, past the pasted blocks. Move it
        // there (the left half takes the fresh mark the split made) so the inserted-break marks
        // cover exactly the two new breaks, leaving the original mark untracked: Reject All then
        // restores the destination as the single paragraph it was.
        if split_middle && self.settings.track_changes {
            let original = self.para(story, &pos.path).map(|p| p.mark.clone());
            if let Some(original) = original {
                let tail = pos.path.with_last(idx);
                let fresh = if let Ok(tail_para) = self.para_mut(story, &tail) {
                    let fresh = std::mem::replace(&mut tail_para.mark, original);
                    tail_para.touch();
                    Some(fresh)
                } else {
                    None
                };
                if let (Some(fresh), Ok(first)) = (fresh, self.para_mut(story, &pos.path)) {
                    first.mark = fresh;
                    first.touch();
                }
            }
        }
        // A table is not a caret position. A structural paste ending in a table returns the
        // start of the paragraph after it, the same as the ordinary multi-block paste.
        if last_was_table {
            let after = pos.path.with_last(idx);
            if self.para(story, &after).is_none() {
                self.insert_block(story, &after, Block::Para(Paragraph::new()))?;
            }
            Ok(Pos { story, path: after, off: 0 })
        } else if split_middle && self.settings.track_changes {
            // End at the right half so the caller's inserted-break marking stops before its
            // original mark; its start is the caret just after the pasted paragraph.
            Ok(Pos { story, path: pos.path.with_last(idx), off: 0 })
        } else {
            let path = pos.path.with_last(idx.saturating_sub(1));
            let off = self.para(story, &path).map_or(0, Paragraph::len);
            Ok(Pos { story, path, off })
        }
    }

    /// Replace every block of a story.
    pub fn set_story(&mut self, story: crate::StoryRef, blocks: Blocks) -> Result<()> {
        let s = self.story_mut(story)?;
        *s = blocks;
        if s.is_empty() {
            s.push(para_block(Paragraph::new()));
        }
        Ok(())
    }
}

/// Overlay the source document's default run and paragraph properties onto an adopted style's
/// live properties and tracked-change baselines so rejecting restores the source defaults.
fn overlay_adopted_style_defaults(st: &mut crate::styles::Style, default_chr: &CharProps, para_defaults: &ParaProps) {
    let mut chr = default_chr.clone();
    chr.overlay(&st.chr);
    for slot in [chr.fmt_change.as_mut(), st.chr_change.as_mut()].into_iter().flatten() {
        let mut old = default_chr.clone();
        old.overlay(&slot.old);
        slot.old = old;
    }
    st.chr = chr;
    let mut para = para_defaults.clone();
    para.overlay(&st.para);
    para.fmt_change = st.para.fmt_change.take();
    para.num_change = st.para.num_change.take();
    for slot in [para.fmt_change.as_mut(), st.para_change.as_mut()].into_iter().flatten() {
        let mut old = para_defaults.clone();
        old.overlay(&slot.old);
        slot.old = old;
    }
    st.para = para;
}

/// Paragraph formatting of the table style enclosing `pos`, if any.
fn table_style_para(doc: &Document, pos: &Pos) -> Option<ParaProps> {
    let (tp, _, _) = pos.path.cell()?;
    let id = doc.table(pos.story, &tp)?.props.style.as_deref()?;
    Some(doc.styles.table_style(id)?.para.clone())
}

/// Whether a copied fragment carries a heading paragraph. Only these pastes need structural
/// insertion; keeping this narrow preserves Word's ordinary inline paste for text and objects.
fn fragment_has_heading(doc: &Document, blocks: &[Block]) -> bool {
    let mut found = false;
    for b in blocks {
        each_para(b, 0, &mut |p| {
            if found {
                return;
            }
            let resolved = doc.styles.resolve_para(&p.props);
            let style = resolved.style.to_ascii_lowercase();
            // Navigation excludes TOC entries by either id or localized display name. A copied
            // entry whose style keeps a non-TOC id (because TOC3 was already taken) must not
            // count as a heading just because it carries an outline level (#10131 review).
            // Include Word's built-in Chinese TOC names (`目录 1`..`目录 9`, `目录标题`) that
            // Navigation also excludes; a custom style such as `产品目录` stays a real heading
            // (#10131 review 4907467460).
            let named_toc = doc.styles.get(&resolved.style).is_some_and(|st| {
                let name = st.name.trim();
                let lower = name.to_ascii_lowercase();
                lower.starts_with("toc")
                    || (name.starts_with("目录")
                        && (name == "目录标题"
                            || {
                                let suffix = name["目录".len()..].trim();
                                suffix.len() == 1 && suffix.as_bytes()[0].is_ascii_digit() && suffix.as_bytes()[0] != b'0'
                            }))
            });
            if !style.starts_with("toc") && !named_toc && resolved.outline_level.is_some_and(|l| l < 9) {
                found = true;
            }
        });
        if found {
            break;
        }
    }
    found
}

/// A trailing empty heading is the endpoint of a copy that ended at the next paragraph's start.
/// It carries the paragraph break for an ordinary paste, not a structural heading the user chose;
/// counting it would split an inline paste into three paragraphs. A single empty heading (a real
/// empty numbered section copied by `nav.copy`) still counts as structural.
///
/// Only the fragment's two endpoint blocks merge into the destination's halves, so only a heading
/// there can adopt the destination's style - the very thing structural insertion exists to stop
/// (#1199). A heading among the interior blocks inserts whole with its own style either way, so a
/// plain inline paste keeps the three copied paragraphs joined to the three originals instead of
/// growing an extra paragraph around the destination's mark.
fn structural_heading(doc: &Document, blocks: &[Block], drop_trailing_placeholder: bool) -> bool {
    let mut scanned = blocks;
    // Only a flagged endpoint placeholder may be dropped: a selected empty heading copied by
    // `nav.copy` also ends at offset 0 but is not a placeholder and must stay structural.
    if drop_trailing_placeholder && blocks.len() > 1 && matches!(blocks.last(), Some(Block::Para(p)) if p.is_empty()) {
        scanned = &blocks[..blocks.len() - 1];
    }
    scanned.first().is_some_and(|b| fragment_has_heading(doc, std::slice::from_ref(b)))
        || scanned.last().is_some_and(|b| fragment_has_heading(doc, std::slice::from_ref(b)))
}

/// Take the drop cap (and its options) off a paragraph's properties.
fn clear_drop_cap(props: &mut crate::props::ParaProps) {
    props.drop_cap = None;
    props.drop_cap_margin = None;
    props.drop_cap_distance = None;
    props.drop_cap_font = None;
}

#[cfg(test)]
mod tests;
