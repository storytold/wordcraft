//! Range editing on a [`Document`]: insert text, split paragraphs, delete ranges across
//! paragraphs and tables, apply character/paragraph formatting, copy a range to a fragment and
//! paste a fragment.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::para::{InlineObject, OBJ, Run};
use crate::props::{CellMergeChange, CellProps, CharProps, ParaProps};
use crate::{Block, Blocks, DocError, Document, Paragraph, Part, PartKind, Path, Pos, Result, para_block};
use crate::{Table, table::MAX_TABLE_DEPTH};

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
    /// A form ID in these blocks and the document and original ID it came from.
    #[serde(skip)]
    radio_origins: BTreeMap<u32, (u64, u32)>,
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
            box_alloc: DeferredBoxAlloc::default(),
            radio_origins: BTreeMap::new(),
            source: None,
            link_marks: BTreeMap::new(),
            link_in: BTreeMap::new(),
        }
    }

    fn radio_forms(&self) -> BTreeSet<u32> {
        radio_form_ids(self.blocks.iter().chain(self.parts.values().flat_map(|part| part.blocks.iter().map(Arc::as_ref))))
    }

    /// Remember which document supplied copied radios. Other clipboard items keep their old
    /// equality and deduplication behavior, and the session id is never serialized.
    pub fn record_radio_origin(&mut self, document: u64) {
        self.radio_origins = self.radio_forms().into_iter().map(|form| (form, (document, form))).collect();
    }

    pub fn is_foreign_radio_copy(&self, document: u64) -> bool {
        self.radio_origins.values().any(|&(source, _)| source != document)
    }

    pub fn needs_radio_form_remap(&self, document_id: u64) -> bool {
        self.radio_origins.iter().any(|(&id, &(source, form))| source != document_id || id != form)
    }

    /// The original form IDs in this fragment are reserved only in their own document.
    pub fn reserve_local_radio_forms(&self, document_id: u64, used: &mut BTreeSet<u32>) {
        used.extend(self.radio_origins.values().filter_map(|&(source, form)| (source == document_id).then_some(form)));
    }

    /// Restore local identities and give each foreign form a fresh one.
    pub fn remap_pasted_radio_forms(&mut self, document_id: u64, mut used: BTreeSet<u32>) -> Result<()> {
        self.reserve_local_radio_forms(document_id, &mut used);
        used.extend(self.radio_forms().into_iter().filter(|id| !self.radio_origins.contains_key(id)));
        let mut mapping = BTreeMap::new();
        for (&id, &(source, form)) in &self.radio_origins {
            let target = if source == document_id { form } else { allocate_radio_form_id(&mut used)? };
            mapping.insert(id, target);
        }
        self.apply_radio_form_mapping(&mapping);
        Ok(())
    }

    fn apply_radio_form_mapping(&mut self, mapping: &BTreeMap<u32, u32>) {
        for b in self.blocks.iter_mut().chain(self.parts.values_mut().flat_map(|part| part.blocks.iter_mut().map(Arc::make_mut))) {
            each_para_mut(b, 0, &mut |p| {
                let mut changed = false;
                for object in &mut p.objects {
                    if let InlineObject::ControlStart { control } = object
                        && let Some(radio) = &mut control.radio
                        && let Some(&id) = mapping.get(&radio.form)
                        && id != radio.form
                    {
                        radio.form = id;
                        changed = true;
                    }
                }
                if changed {
                    p.touch();
                }
            });
        }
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
    /// Collect a cut for the Spike. Two pieces from the same form reuse one identity in the
    /// aggregate; a different source may have the same original number and needs its own.
    pub fn append_spike_piece(&mut self, mut piece: Fragment, document_id: u64) -> Result<()> {
        let forms = piece.radio_forms();
        if !forms.is_empty() {
            let mut known: BTreeMap<_, _> = self.radio_origins.iter().map(|(&id, &origin)| (origin, id)).collect();
            let mut used = self.radio_forms();
            let mut mapping = BTreeMap::new();
            for form in forms {
                let origin = (document_id, form);
                let id = match known.get(&origin) {
                    Some(&id) => id,
                    None if used.insert(form) => form,
                    None => allocate_radio_form_id(&mut used)?,
                };
                known.insert(origin, id);
                mapping.insert(form, id);
            }
            piece.apply_radio_form_mapping(&mapping);
            self.radio_origins = known.into_iter().map(|(origin, id)| (id, origin)).collect();
        }
        self.append_piece(piece);
        Ok(())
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
    /// A paragraph per line of `s`, with vertical tabs as manual line breaks.
    pub fn from_text(s: &str) -> Fragment {
        let para = |l: &str| Paragraph::with_text(&l.trim_end_matches('\r').replace('\u{B}', "\n"), CharProps::default());
        Fragment { blocks: s.split('\n').map(|l| Block::Para(para(l))).collect(), ..Default::default() }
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

/// Radio identities in a document and its recoverable snapshots. An unchanged block can
/// be shared across many undo records and needs to be walked only once.
pub fn document_radio_form_ids<'a>(documents: impl Iterator<Item = &'a Document>) -> BTreeSet<u32> {
    let mut seen = HashSet::new();
    let stories = documents.flat_map(|doc| {
        std::iter::once(&doc.body).chain(doc.parts.values().map(|part| &part.blocks)).chain(doc.glossary.iter().map(|entry| &entry.blocks))
    });
    let blocks = stories.flatten().filter(|block| seen.insert(Arc::as_ptr(block)));
    radio_form_ids(blocks.map(Arc::as_ref))
}

fn allocate_radio_form_id(used: &mut BTreeSet<u32>) -> Result<u32> {
    let id =
        crate::free_id(used.last().copied(), used.iter().copied(), 1).ok_or_else(|| DocError::Invalid("No free radio form identities".into()))?;
    used.insert(id);
    Ok(id)
}

/// The ODF radio identities on inline controls in these blocks.
fn radio_form_ids<'a>(blocks: impl Iterator<Item = &'a Block>) -> BTreeSet<u32> {
    let mut ids = BTreeSet::new();
    for b in blocks {
        each_para(b, 0, &mut |p| {
            for object in &p.objects {
                if let InlineObject::ControlStart { control } = object
                    && let Some(radio) = control.radio_state()
                {
                    ids.insert(radio.form);
                }
            }
        });
    }
    ids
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
                            remap_cell_picture(&mut cell.props, self.media);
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

/// Remap media references in an inline object and in every group nested in it, however deep: a
/// reference left on a key that was not adopted would name no media.
fn remap_media_object(o: &mut InlineObject, map: &BTreeMap<String, String>) {
    let mut todo = vec![o];
    while let Some(o) = todo.pop() {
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
            InlineObject::Group { children, .. } => todo.extend(children.iter_mut().map(|c| &mut c.obj)),
            _ => {}
        }
    }
}

/// Remap a cell's background picture and the ones in its tracked formatting changes (the
/// properties a rejected change restores).
fn remap_cell_picture(props: &mut crate::props::CellProps, map: &BTreeMap<String, String>) {
    let mut props = Some(props);
    while let Some(p) = props {
        if let Some(pic) = &mut p.picture
            && let Some(k) = map.get(&pic.media)
        {
            pic.media = k.clone();
        }
        props = p.fmt_change.as_deref_mut().map(|ch| &mut ch.old);
    }
}

/// Remap media references in a block, cell background pictures included.
fn remap_media_block(b: &mut Block, map: &BTreeMap<String, String>) {
    let mut todo = vec![b];
    while let Some(b) = todo.pop() {
        match b {
            Block::Para(p) => {
                for o in &mut p.objects {
                    remap_media_object(o, map);
                }
            }
            Block::Table(t) => {
                for cell in t.rows.iter_mut().flat_map(|r| &mut r.cells) {
                    remap_cell_picture(&mut cell.props, map);
                    todo.extend(cell.blocks.iter_mut().map(Arc::make_mut));
                }
            }
        }
    }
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

/// Find the first or last paragraph without collecting the entire story's paths.
pub(crate) fn story_edge(blocks: &Blocks, last: bool) -> Option<Path> {
    find_in_slice(blocks, last, |i, block| edge_para_in_block(block, &mut vec![i as u32], 0, last))
}

/// First (`last == false`) or last (`last == true`) paragraph path inside `blk`,
/// matching [`crate::text_walk::walk`] order and bounded by [`crate::PARA_WALK_DEPTH`].
fn edge_para_in_block(blk: &Block, prefix: &mut Vec<u32>, depth: usize, last: bool) -> Option<Path> {
    if depth > crate::PARA_WALK_DEPTH {
        return None;
    }
    crate::work::steps(1);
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

/// Flatten any tables in `frag` that would exceed `MAX_TABLE_DEPTH` at `pos` into their paragraphs,
/// matching `insert_fragment`.
pub fn fit_fragment_tables(pos: &Pos, frag: &mut Fragment) {
    let room = MAX_TABLE_DEPTH.saturating_sub(pos.path.depth());
    if frag.blocks.iter().all(|b| b.as_table().is_none_or(|t| table_height(t) <= room)) {
        return;
    }
    let mut blocks = Vec::with_capacity(frag.blocks.len());
    for b in frag.blocks.drain(..) {
        fit_tables(b, room, &mut blocks);
    }
    frag.blocks = blocks;
}

/// Whether `p` holds more than bookmark starts and ends from `off` onward.
fn has_content(p: &Paragraph, off: usize) -> bool {
    let Some(text) = p.text.get(off..) else { return false };
    if text.chars().any(|c| c != crate::para::OBJ) {
        return true;
    }
    let count = text.len() / crate::para::OBJ.len_utf8();
    p.objects.iter().rev().take(count).any(|o| !matches!(o, InlineObject::BookmarkStart { .. } | InlineObject::BookmarkEnd { .. }))
}

/// Where whole pasted paragraphs go in `p` for a caret at `off`: at the start when nothing but
/// bookmark starts come before the caret, so those bookmarks stay with the paragraph's text.
fn paste_off(p: &Paragraph, off: usize) -> usize {
    let mut starts = 0;
    for (at, o) in p.objects_with_offsets() {
        if at != starts || at >= off || !matches!(o, InlineObject::BookmarkStart { .. }) {
            break;
        }
        starts = at + crate::para::OBJ.len_utf8();
    }
    if starts == off { 0 } else { off }
}

/// Walk every bookmark marker in `p` in offset order with its byte offset and run revision flags
/// `(deleted, inserted)`.
fn each_bookmark_marker(p: &Paragraph, mut visit: impl FnMut(usize, &InlineObject, bool, bool)) {
    if !p.objects.iter().any(|o| matches!(o, InlineObject::BookmarkStart { .. } | InlineObject::BookmarkEnd { .. })) {
        return;
    }
    let mut runs = p.run_ranges().peekable();
    for (off, o) in p.objects_with_offsets() {
        if !matches!(o, InlineObject::BookmarkStart { .. } | InlineObject::BookmarkEnd { .. }) {
            continue;
        }
        while runs.next_if(|(r, _)| r.end <= off).is_some() {}
        let (del, ins) = runs.peek().map_or((false, false), |(_, props)| (props.del.is_some(), props.ins.is_some()));
        visit(off, o, del, ins);
    }
}

#[derive(Clone, Copy)]
struct BookmarkMark {
    loc: (usize, usize),
    del: bool,
    ins: bool,
}

/// Text-box parts in `parts` reachable from non-deleted anchors in `blocks` (and transitively from
/// live text-box parts), mapped to whether every live anchor reaching the box is a tracked insertion.
fn incoming_live_text_boxes(blocks: &[Block], parts: &BTreeMap<u32, Part>) -> BTreeMap<u32, bool> {
    let mut live: BTreeMap<u32, bool> = BTreeMap::new();
    let mut todo: Vec<u32> = Vec::new();
    let scan = |bl: &[Block], inherited_ins: bool, live: &mut BTreeMap<u32, bool>, todo: &mut Vec<u32>| {
        for b in bl {
            each_para(b, 0, &mut |p| {
                if p.objects.is_empty() {
                    return;
                }
                let mut runs = p.run_ranges().peekable();
                for (off, o) in p.objects_with_offsets() {
                    while runs.next_if(|(r, _)| r.end <= off).is_some() {}
                    let (del, ins) = runs.peek().map_or((false, false), |(_, props)| (props.del.is_some(), props.ins.is_some()));
                    if del {
                        continue;
                    }
                    let all_ins = inherited_ins || ins;
                    for id in o.text_boxes() {
                        if !parts.contains_key(&id) {
                            continue;
                        }
                        match live.get_mut(&id) {
                            Some(flag) => *flag &= all_ins,
                            None => {
                                live.insert(id, all_ins);
                                todo.push(id);
                            }
                        }
                    }
                }
            });
        }
    };
    scan(blocks, false, &mut live, &mut todo);
    while let Some(id) = todo.pop() {
        let inherited_ins = live.get(&id).copied().unwrap_or(false);
        if let Some(part) = parts.get(&id) {
            let pblocks: Vec<Block> = part.blocks.iter().map(|b| (**b).clone()).collect();
            scan(&pblocks, inherited_ins, &mut live, &mut todo);
        }
    }
    live
}

/// Reconcile bookmark markers in `blocks` against non-deleted markers already in the destination
/// (`existing_starts`, `existing_ends`), recording any kept live markers in those sets:
/// - a live complete pair (`!del` on both ends) takes precedence over deleted pairs and keeps only
///   the first pair when the destination has no live `BookmarkStart` of that name; if that live
///   pair is itself a tracked insertion, one deleted pair is also kept so Reject All restores it;
/// - if only a deleted pair exists and the destination has no live marker of that name (or a live
///   tracked-inserted pair of that name was just kept in another story of this paste), it stays
///   without marking the name live;
/// - otherwise, a mixed pair (only one end tracked-deleted) stays when the destination has neither
///   a live start nor a live end of that name, and marks both present;
/// - lone non-deleted markers stay only when the destination holds their live partner.
fn reconcile_bookmarks_in(
    existing_starts: &mut std::collections::HashSet<String>,
    existing_ends: &mut std::collections::HashSet<String>,
    kept_live_ins: &mut std::collections::HashSet<String>,
    story_del: bool,
    story_ins: bool,
    blocks: &mut [Block],
) {
    let mut by_name: BTreeMap<String, (Vec<BookmarkMark>, Vec<BookmarkMark>)> = BTreeMap::new();
    let mut pi = 0usize;
    for b in blocks.iter() {
        each_para(b, 0, &mut |p| {
            each_bookmark_marker(p, |off, o, del, ins| {
                let mark = BookmarkMark { loc: (pi, off), del: del || story_del, ins: ins || story_ins };
                match o {
                    InlineObject::BookmarkStart { name } => by_name.entry(name.clone()).or_default().0.push(mark),
                    InlineObject::BookmarkEnd { name } => by_name.entry(name.clone()).or_default().1.push(mark),
                    _ => {}
                }
            });
            pi += 1;
        });
    }
    if by_name.is_empty() {
        return;
    }
    let mut drop = Vec::new();
    for (name, (starts, ends)) in by_name {
        let mut kept = [None; 4];
        let live_pair = starts.iter().filter(|s| !s.del).find_map(|&s| ends.iter().find(|e| !e.del && e.loc > s.loc).map(|&e| (s, e)));
        let del_pair = starts.iter().filter(|s| s.del).find_map(|&s| ends.iter().find(|e| e.del && e.loc > s.loc).map(|&e| (s, e)));
        if let Some((s, e)) = live_pair {
            if !existing_starts.contains(&name) {
                kept[0] = Some(s.loc);
                kept[1] = Some(e.loc);
                existing_starts.insert(name.clone());
                existing_ends.insert(name.clone());
                if s.ins && e.ins {
                    kept_live_ins.insert(name);
                    if let Some((ds, de)) = del_pair {
                        kept[2] = Some(ds.loc);
                        kept[3] = Some(de.loc);
                    }
                }
            }
        } else if let Some((ds, de)) = del_pair {
            if (!existing_starts.contains(&name) && !existing_ends.contains(&name)) || kept_live_ins.contains(&name) {
                kept[0] = Some(ds.loc);
                kept[1] = Some(de.loc);
            }
        } else if let Some((s, e)) = starts.iter().find_map(|&s| ends.iter().find(|e| e.loc > s.loc).map(|&e| (s, e)))
            && !existing_starts.contains(&name)
            && !existing_ends.contains(&name)
        {
            kept[0] = Some(s.loc);
            kept[1] = Some(e.loc);
            existing_starts.insert(name.clone());
            existing_ends.insert(name);
        } else if let Some(s) = starts.iter().find(|s| !s.del)
            && !existing_starts.contains(&name)
            && existing_ends.contains(&name)
        {
            kept[0] = Some(s.loc);
            existing_starts.insert(name);
        } else if let Some(e) = ends.iter().find(|e| !e.del)
            && existing_starts.contains(&name)
            && !existing_ends.contains(&name)
        {
            kept[0] = Some(e.loc);
            existing_ends.insert(name);
        }
        drop.extend(starts.into_iter().chain(ends).map(|m| m.loc).filter(|&loc| !kept.contains(&Some(loc))));
    }
    if drop.is_empty() {
        return;
    }
    drop.sort_unstable();
    let mut cur = 0usize;
    let mut di = 0usize;
    let mark = crate::para::OBJ.len_utf8();
    for b in blocks.iter_mut() {
        each_para_mut(b, 0, &mut |p| {
            let start = di;
            while di < drop.len() && drop[di].0 == cur {
                di += 1;
            }
            for &(_, off) in drop[start..di].iter().rev() {
                let _ = p.delete(off, off + mark);
            }
            cur += 1;
        });
    }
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
        if story == crate::StoryRef::Body
            && path.0.len() == 1
            && let Some(sec) = b.as_para().and_then(|p| p.section.as_ref())
            && (sec.compare_title_page.0.is_some() || self.has_live_compare_title_page())
        {
            self.sync_compare_hf_title_page();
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
                let mut dropped = between.iter().chain(before.iter()).peekable();
                if dropped.peek().is_some() && (dropped.any(|s| s.compare_title_page.0.is_some()) || self.has_live_compare_title_page()) {
                    self.sync_compare_hf_title_page();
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

    /// Reconcile pasted bookmark markers in `blocks` and text-box `parts` against the non-deleted
    /// bookmark markers already present in this document.
    fn reconcile_pasted_bookmarks(&self, dest_story: crate::StoryRef, blocks: &mut [Block], parts: &mut BTreeMap<u32, Part>) {
        let has_bookmark = |b: &Block| {
            let mut found = false;
            each_para(b, 0, &mut |p| {
                found |= p.objects.iter().any(|o| matches!(o, InlineObject::BookmarkStart { .. } | InlineObject::BookmarkEnd { .. }));
            });
            found
        };
        if !blocks.iter().any(&has_bookmark) && !parts.values().flat_map(|p| p.blocks.iter()).any(|b| has_bookmark(b)) {
            return;
        }
        let mut existing_starts = std::collections::HashSet::new();
        let mut existing_ends = std::collections::HashSet::new();
        let mut stories = self.live_shown_stories();
        if !stories.contains(&dest_story) {
            stories.push(dest_story);
        }
        for story in stories {
            let Some(story_blocks) = self.story(story) else { continue };
            for b in story_blocks {
                each_para(b, 0, &mut |p| {
                    each_bookmark_marker(p, |_, o, del, _| {
                        if del {
                            return;
                        }
                        match o {
                            InlineObject::BookmarkStart { name } => {
                                existing_starts.insert(name.clone());
                            }
                            InlineObject::BookmarkEnd { name } => {
                                existing_ends.insert(name.clone());
                            }
                            _ => {}
                        }
                    });
                });
            }
        }
        let mut kept_live_ins = std::collections::HashSet::new();
        let live_boxes = incoming_live_text_boxes(blocks, parts);
        reconcile_bookmarks_in(&mut existing_starts, &mut existing_ends, &mut kept_live_ins, false, false, blocks);
        // Reconcile live text-box parts before boxes reached only through tracked-deleted anchors,
        // so a deleted incoming box cannot displace a live incoming box of the same bookmark name.
        for deleted_pass in [false, true] {
            for (id, part) in parts.iter_mut() {
                let live_ins = live_boxes.get(id).copied();
                if live_ins.is_some() == deleted_pass || !part.blocks.iter().any(|b| has_bookmark(b)) {
                    continue;
                }
                let mut pblocks: Vec<Block> = part.blocks.iter().map(|b| (**b).clone()).collect();
                reconcile_bookmarks_in(
                    &mut existing_starts,
                    &mut existing_ends,
                    &mut kept_live_ins,
                    deleted_pass,
                    live_ins.unwrap_or(false),
                    &mut pblocks,
                );
                part.blocks = pblocks.into_iter().map(Arc::new).collect();
            }
        }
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
        let mut blocks = self.copy_blocks(a, b);
        // Half a content control (one marker without the other) isn't copied.
        crate::control::balance_blocks(&mut blocks);
        let parts = self.text_box_parts(&blocks);
        let media = self.media_of_blocks(&blocks);
        self.with_link_marks(Fragment::new(blocks, parts, media))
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
                    overlay_adopted_style_defaults(&mut st, &src.styles.default_chr, &para_defaults);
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

    /// Media items referenced by objects and cell backgrounds (tracked formatting changes too) in
    /// `blocks`, nested text box stories included.
    pub fn media_of_blocks(&self, blocks: &[Block]) -> BTreeMap<String, Arc<Vec<u8>>> {
        let mut keys = std::collections::BTreeSet::new();
        /// Collect media keys from an inline object, however many groups deep (no recursion).
        fn collect_object(o: &InlineObject, keys: &mut std::collections::BTreeSet<String>) {
            let mut todo = vec![o];
            while let Some(o) = todo.pop() {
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
                    InlineObject::Group { children, .. } => todo.extend(children.iter().map(|c| &c.obj)),
                    _ => {}
                }
            }
        }
        let parts = self.text_box_parts(blocks);
        let mut todo: Vec<&Block> = blocks.iter().chain(parts.values().flat_map(|p| p.blocks.iter().map(|b| &**b))).collect();
        while let Some(b) = todo.pop() {
            match b {
                Block::Para(p) => {
                    for o in &p.objects {
                        collect_object(o, &mut keys);
                    }
                }
                Block::Table(t) => {
                    for cell in t.rows.iter().flat_map(|r| &r.cells) {
                        let mut props = Some(&cell.props);
                        while let Some(p) = props {
                            keys.extend(p.picture.iter().map(|pic| pic.media.clone()));
                            props = p.fmt_change.as_deref().map(|ch| &ch.old);
                        }
                        todo.extend(cell.blocks.iter().map(|b| &**b));
                    }
                }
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

    #[cfg(test)]
    fn insert_fragment_with<F>(&mut self, pos: &Pos, frag: &Fragment, add_part: &mut F) -> Result<Pos>
    where
        F: FnMut(&mut Self, Blocks) -> Result<u32>,
    {
        self.insert_fragment_inner(pos, frag, false, add_part)
    }

    /// Where a multi-block paste splits the destination paragraph, and whether the last pasted
    /// paragraph takes the formatting of the destination text that follows it.
    pub fn fragment_split(&self, pos: &Pos, last: Option<&Block>) -> (usize, bool) {
        // A pasted list item at the end takes the words after the caret into the list.
        if matches!(last, Some(Block::Para(p)) if has_content(p, 0) && self.styles.resolve_para(&p.props).numbering.is_some()) {
            return (pos.off, false);
        }
        let Some(p) = self.para_at(pos) else { return (pos.off, false) };
        let off = paste_off(p, pos.off);
        (off, matches!(last, Some(Block::Para(_))) && has_content(p, off))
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
        self.reconcile_pasted_bookmarks(pos.story, &mut blocks, &mut parts);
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
        if budget.skipped > 0 {
            // Once per paste, not once per box (review of #3874).
            log::warn!(
                "paste: {} text boxes are left empty; their stories are past what one paste copies ({MAX_PASTED_BOXES} stories, {MAX_PASTED_BOX_BYTES} bytes)",
                budget.skipped
            );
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
            let keep = target.props.clone();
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
        let (off, keep_tail_format) = self.fragment_split(pos, blocks.last());
        let pos = &Pos { off, ..pos.clone() };
        // Taken before the split, which gives the second half the formatting and revision at the caret.
        let end_mark = self.para_at(pos).map(|p| p.mark.clone()).unwrap_or_default();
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
                let tail = std::mem::replace(r, p.clone());
                let off = r.len();
                let sect = tail.section.clone();
                // Words after the paste end with the paragraph's own mark and keep its formatting.
                let own = keep_tail_format.then(|| {
                    let mut props = tail.props.clone();
                    // A split at zero (also before leading bookmarks) keeps the drop cap.
                    // Keep it on the tail only when the paste leaves its first letter intact.
                    if pos.off == 0 && has_content(r, 0) {
                        clear_drop_cap(&mut props);
                    }
                    (props, end_mark)
                });
                r.append(tail);
                r.section = sect;
                if let Some((props, mark)) = own {
                    (r.props, r.mark) = (props, mark);
                }
                Ok(Pos { story: pos.story, path: right, off })
            }
            Some(t @ Block::Table(_)) => {
                self.insert_block(pos.story, &right, t)?;
                Ok(Pos { story: pos.story, path: right.with_last(idx + 1), off: 0 })
            }
            None => Ok(Pos { story: pos.story, path: right, off: 0 }),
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

/// Take the drop cap (and its options) off a paragraph's properties.
fn clear_drop_cap(props: &mut crate::props::ParaProps) {
    props.drop_cap = None;
    props.drop_cap_margin = None;
    props.drop_cap_distance = None;
    props.drop_cap_font = None;
}

#[cfg(test)]
mod tests;
