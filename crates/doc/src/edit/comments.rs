//! Comments on content that is pasted in: a copy of commented text gets a comment of its own
//! (#11741).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use super::{CommentMark, Fragment, each_para, each_para_mut};
use crate::para::{InlineObject, OBJ, next_rev};
use crate::{Block, Comment, Document, Paragraph, Part, PartKind, StoryRef, free_id};

/// The comment ids of the start and of the end markers in some text.
#[derive(Default)]
struct Marks {
    starts: BTreeSet<u32>,
    ends: BTreeSet<u32>,
}

impl Marks {
    /// Add the markers among `objects`, of the comments in `only` when it is given.
    fn add<'a>(&mut self, objects: impl IntoIterator<Item = &'a InlineObject>, only: Option<&Marks>) {
        let wanted = |id: &u32| only.is_none_or(|m| m.starts.contains(id) || m.ends.contains(id));
        for o in objects {
            match o {
                InlineObject::CommentStart { id } if wanted(id) => self.starts.insert(*id),
                InlineObject::CommentEnd { id } if wanted(id) => self.ends.insert(*id),
                _ => false,
            };
        }
    }

    fn ids(&self) -> impl Iterator<Item = u32> + '_ {
        self.starts.union(&self.ends).copied()
    }
}

/// Point the comment markers of `p` at the comments `new` gives them, and take out those in `gone`.
fn relabel(p: &mut Paragraph, new: &BTreeMap<u32, u32>, gone: &BTreeSet<u32>) {
    let mut changed = false;
    let mut remove = Vec::new();
    for (off, o) in p.object_offsets().into_iter().zip(p.objects.iter_mut()) {
        let (InlineObject::CommentStart { id } | InlineObject::CommentEnd { id }) = o else { continue };
        if let Some(n) = new.get(id) {
            *id = *n;
            changed = true;
        } else if gone.contains(id) {
            remove.push(off);
        }
    }
    for off in remove.into_iter().rev() {
        // The offsets are those of the paragraph's own object characters.
        let _ = p.delete(off, off + OBJ.len_utf8());
    }
    if changed {
        p.touch();
    }
}

/// [`relabel`] for all of some content: its blocks and the text box stories that come with it. A
/// story with no marker to change is left as it is, shared.
fn relabel_all(blocks: &mut [Block], parts: &mut BTreeMap<u32, Part>, new: &BTreeMap<u32, u32>, gone: &BTreeSet<u32>) {
    if new.is_empty() && gone.is_empty() {
        return;
    }
    for b in blocks.iter_mut() {
        each_para_mut(b, 0, &mut |p| relabel(p, new, gone));
    }
    for part in parts.values_mut() {
        let touched = part.blocks.iter().any(|b| {
            let mut found = Marks::default();
            each_para(b, 0, &mut |p| found.add(&p.objects, None));
            found.ids().any(|id| new.contains_key(&id) || gone.contains(&id))
        });
        if touched {
            for b in &mut part.blocks {
                each_para_mut(Arc::make_mut(b), 0, &mut |p| relabel(p, new, gone));
            }
        }
    }
}

/// The comment markers in `blocks` and in the stories `parts`.
fn marks_in(blocks: &[Block], parts: &BTreeMap<u32, Part>) -> Marks {
    let mut found = Marks::default();
    for b in blocks.iter().chain(parts.values().flat_map(|part| part.blocks.iter().map(Arc::as_ref))) {
        each_para(b, 0, &mut |p| found.add(&p.objects, None));
    }
    found
}

/// The change stamps of the paragraphs of story `part`, a comment's text: an edit to the text
/// gives it new ones.
fn paragraph_stamps(doc: &Document, part: u32) -> Vec<u64> {
    doc.story(StoryRef::Part(part)).into_iter().flatten().filter_map(|b| b.as_para().map(|p| p.rev)).collect()
}

/// The comments the markers in `blocks` and `parts` name, as `doc` has them now, for
/// [`Fragment::comment_marks`].
pub(super) fn comment_marks(doc: &Document, blocks: &[Block], parts: &BTreeMap<u32, Part>) -> BTreeMap<u32, CommentMark> {
    if doc.comments.is_empty() {
        return BTreeMap::new();
    }
    let named = |id: u32| {
        let c = doc.comments.get(&id)?;
        Some((id, CommentMark { id, stamp: c.stamp, text: paragraph_stamps(doc, c.part) }))
    };
    marks_in(blocks, parts).ids().filter_map(named).collect()
}

/// Bring what `piece`'s comment markers name into `all`, the Spike that `piece` is about to join.
/// Two pieces can name two comments by one id: the id was used again between the two collections,
/// or the pieces come from two documents. The later piece's markers get an id nothing in the
/// Spike has then, and [`CommentMark::id`] keeps the comment's own, so each piece's markers go
/// to the comment they were made for when the Spike is put in, or are taken out.
pub(super) fn collect_comment_marks(all: &mut Fragment, piece: &mut Fragment) {
    if piece.comment_marks.is_empty() {
        return;
    }
    // A marker with no entry holds its id too: an entry under that id would speak for it.
    let mut taken: BTreeSet<u32> = marks_in(&all.blocks, &all.parts).ids().chain(all.comment_marks.keys().copied()).collect();
    let mut used: BTreeSet<u32> = marks_in(&piece.blocks, &piece.parts).ids().chain(taken.iter().copied()).collect();
    let mut new = BTreeMap::new();
    let mut gone = BTreeSet::new();
    for (key, mark) in std::mem::take(&mut piece.comment_marks) {
        let known = all.comment_marks.iter().find(|(_, m)| m.id == mark.id && m.stamp == mark.stamp).map(|(k, _)| *k);
        let free = || (0..=u32::MAX).find(|id| !used.contains(id));
        let Some(to) = known.or_else(|| (!taken.contains(&key)).then_some(key)).or_else(free) else {
            gone.insert(key);
            continue;
        };
        if to != key {
            new.insert(key, to);
        }
        taken.insert(to);
        used.insert(to);
        // The comment as the latest piece saw it.
        all.comment_marks.insert(to, mark);
    }
    relabel_all(&mut piece.blocks, &mut piece.parts, &new, &gone);
}

impl Fragment {
    /// Take out every comment marker: for content that was kept without what tells its comments
    /// ([`Fragment::comment_marks`]), such as a building block stored in the document. Its
    /// markers would name whichever comments have their ids when it is put in.
    pub fn drop_comment_markers(&mut self) {
        let gone: BTreeSet<u32> = marks_in(&self.blocks, &self.parts).ids().collect();
        relabel_all(&mut self.blocks, &mut self.parts, &BTreeMap::new(), &gone);
        self.comment_marks.clear();
    }
}

impl Document {
    /// Settle the comment markers of content about to be put into this document (`blocks`, and the
    /// text box stories `parts` that come with it), as Word does for a paste:
    ///
    /// - a marker whose comment this document doesn't have is taken out, so it can't attach
    ///   itself to a later comment that gets the same id. So is one that names another comment
    ///   than the one this document has under its id, by `marks`, the fragment's
    ///   [`Fragment::comment_marks`]: a comment made after the copied one was deleted, or one of
    ///   another document;
    /// - markers this document's text has no other copy of stay as they are: the text was cut or
    ///   moved, and its comment moves with it, also when the comment's text was changed since
    ///   (text in a tracked deletion doesn't count, nor does the text of a text box that is in
    ///   one, nor that of a story nothing shows any more, such as a removed header);
    /// - markers the document's text still has too are a copy. A copy that holds the whole
    ///   commented range (every marker the comment has here) gets a comment of its own: the same
    ///   author, date and text, and copies of the replies, under new ids. A copy that holds one
    ///   end of the range only leaves the comment behind, and the copied marker is taken out
    ///   (Word 16.118 for Mac does both for a paste in the same document). A copy of a comment
    ///   whose text was changed since brings none either. A reply with a range of its own is
    ///   copied with the comment it answers only.
    ///
    /// Returns the new id of each comment copied, for [`Document::drop_unplaced_comments`].
    pub(super) fn own_pasted_comments(
        &mut self,
        blocks: &mut [Block],
        parts: &mut BTreeMap<u32, Part>,
        marks: &BTreeMap<u32, CommentMark>,
    ) -> BTreeMap<u32, u32> {
        let mut pasted = marks_in(blocks, parts);
        if pasted.starts.is_empty() && pasted.ends.is_empty() {
            return BTreeMap::new();
        }
        // First, which comment each marker names: one of this document's, under the comment's own
        // id from here on, or none.
        let mut named = BTreeMap::new();
        let mut gone = BTreeSet::new();
        let mut texts: BTreeMap<u32, &Vec<u64>> = BTreeMap::new();
        for id in pasted.ids() {
            let Some(mark) = marks.get(&id) else { continue };
            if self.comments.get(&mark.id).is_some_and(|c| c.stamp == mark.stamp) {
                texts.insert(mark.id, &mark.text);
                if mark.id != id {
                    named.insert(id, mark.id);
                }
            } else {
                gone.insert(id);
            }
        }
        if !named.is_empty() || !gone.is_empty() {
            relabel_all(blocks, parts, &named, &gone);
            pasted = marks_in(blocks, parts);
        }
        let mut here = Marks::default();
        // Text cut while changes are tracked is still here, as a deletion: its markers don't
        // count, so pasting it moves its comment as an untracked cut and paste does. Nor does the
        // text of a text box that was cut so, or that this paste replaced (its story is here
        // until the command ends), nor a story nothing shows (Remove Header leaves the header's).
        let box_story = |s: &StoryRef| matches!(s, StoryRef::Part(id) if self.parts.get(id).is_some_and(|p| p.kind == PartKind::TextBox));
        let roots: Vec<StoryRef> = self.shown_stories().into_iter().filter(|s| !box_story(s)).collect();
        let boxes = self.box_stories(roots.iter().filter_map(|s| self.story(*s)).flatten().map(Arc::as_ref), true);
        let stories = roots.iter().copied().chain(boxes.into_iter().map(StoryRef::Part));
        for b in stories.filter_map(|s| self.story(s)).flatten() {
            each_para(b, 0, &mut |p| here.add(p.live_objects(), Some(&pasted)));
        }
        let mut gone = BTreeSet::new();
        let mut copied = Vec::new();
        for id in pasted.ids() {
            let again = (pasted.starts.contains(&id) && here.starts.contains(&id)) || (pasted.ends.contains(&id) && here.ends.contains(&id));
            // The whole of what the comment hangs from: a comment from a file may have one marker.
            let whole = (pasted.starts.contains(&id) || !here.starts.contains(&id)) && (pasted.ends.contains(&id) || !here.ends.contains(&id));
            let text = self.comments.get(&id).map(|c| paragraph_stamps(self, c.part));
            // Only a copy is checked against the text's stamps: an edit to the comment's text
            // changes them, and text that was cut keeps its comment all the same.
            let stale = again && texts.get(&id).is_some_and(|m| text.as_ref() != Some(*m));
            if text.is_none() || stale {
                gone.insert(id);
            } else if again && whole {
                copied.push(id);
            } else if again {
                gone.insert(id);
            }
        }
        // A reply goes with the comment it answers, which `copy_comments` follows down from the
        // comment: copied by itself it would answer the original.
        let answers = |id: &u32| self.comments.get(id).and_then(|c| c.parent).is_some_and(|p| self.comments.contains_key(&p));
        let roots: Vec<u32> = copied.iter().copied().filter(|id| !answers(id)).collect();
        let new = self.copy_comments(&roots);
        gone.extend(copied.into_iter().filter(|id| !new.contains_key(id)));
        relabel_all(blocks, parts, &new, &gone);
        new
    }

    /// Take away the comments a paste made (`new`, from [`Document::own_pasted_comments`]) whose
    /// text didn't come in after all: `blocks` is what the paste puts in, with the text box
    /// stories it was given here. A box past what one paste copies is left empty, and a comment
    /// on its text would be one on nothing. A reply goes with its comment.
    pub(super) fn drop_unplaced_comments(&mut self, new: &BTreeMap<u32, u32>, blocks: &[Block]) {
        if new.is_empty() {
            return;
        }
        let mut placed = Marks::default();
        for b in blocks {
            each_para(b, 0, &mut |p| placed.add(&p.objects, None));
        }
        for b in self.box_stories(blocks.iter(), false).into_iter().filter_map(|id| self.story(StoryRef::Part(id))).flatten() {
            each_para(b, 0, &mut |p| placed.add(&p.objects, None));
        }
        let made: BTreeSet<u32> = new.values().copied().collect();
        let mut replies: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
        for id in &made {
            if let Some(parent) = self.comments.get(id).and_then(|c| c.parent) {
                replies.entry(parent).or_default().push(*id);
            }
        }
        // Each comment once, however long the chain of replies.
        let mut kept = BTreeSet::new();
        let mut queue: Vec<u32> = placed.ids().filter(|id| made.contains(id)).collect();
        while let Some(id) = queue.pop() {
            if kept.insert(id) {
                queue.extend(replies.get(&id).into_iter().flatten().copied());
            }
        }
        // A kept reply whose comment goes answers nothing: left naming the removed id, it would
        // answer whichever later comment is given that id.
        let removed: BTreeSet<u32> = made.difference(&kept).copied().collect();
        for id in &kept {
            if let Some(c) = self.comments.get_mut(id).filter(|c| c.parent.is_some_and(|p| removed.contains(&p))) {
                c.parent = None;
            }
        }
        for id in &removed {
            if let Some(c) = self.comments.remove(id) {
                self.parts.remove(&c.part);
            }
        }
    }

    /// The text box stories of this document that `blocks` show, and the ones those show in
    /// turn; with `live`, not the ones shown only from a tracked deletion.
    fn box_stories<'a>(&'a self, blocks: impl Iterator<Item = &'a Block>, live: bool) -> BTreeSet<u32> {
        let mut found = BTreeSet::new();
        let mut queue: Vec<u32> = Vec::new();
        let mut scan = |b: &'a Block, queue: &mut Vec<u32>| {
            each_para(b, 0, &mut |p| {
                let objects = if live { p.live_objects() } else { p.objects.iter().collect() };
                for id in objects.into_iter().flat_map(InlineObject::text_boxes) {
                    if self.parts.get(&id).is_some_and(|part| part.kind == PartKind::TextBox) && found.insert(id) {
                        queue.push(id);
                    }
                }
            });
        };
        for b in blocks {
            scan(b, &mut queue);
        }
        while let Some(id) = queue.pop() {
            for b in self.parts.get(&id).into_iter().flat_map(|part| part.blocks.iter()) {
                scan(b, &mut queue);
            }
        }
        found
    }

    /// Copies of the comments `roots` and of every reply below them, each with a new id and its
    /// own text; a copied reply answers the copy of its comment. Returns the new id of each
    /// comment copied. A comment there is no free id or story for isn't copied.
    fn copy_comments(&mut self, roots: &[u32]) -> BTreeMap<u32, u32> {
        let mut replies: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
        for (id, c) in &self.comments {
            if let Some(parent) = c.parent {
                replies.entry(parent).or_default().push(*id);
            }
        }
        // Each comment once, so a parent cycle from a hostile file ends the walk.
        let mut seen = BTreeSet::new();
        let mut thread: Vec<u32> = roots.iter().copied().filter(|id| seen.insert(*id)).collect();
        let mut i = 0;
        while let Some(at) = thread.get(i).copied() {
            thread.extend(replies.get(&at).into_iter().flatten().copied().filter(|id| seen.insert(*id)));
            i += 1;
        }
        let mut new = BTreeMap::new();
        let mut made: Vec<(u32, Comment)> = Vec::new();
        for old in thread {
            let Some(c) = self.comments.get(&old).cloned() else { continue };
            let text = self.parts.get(&c.part).map(|p| p.blocks.clone()).unwrap_or_default();
            let Some(id) = free_id(self.comments.keys().next_back().copied(), self.comments.keys().copied(), 0) else {
                log::warn!("paste: a copied comment is left out; no comment id is free");
                continue;
            };
            let Ok(part) = self.try_add_part(PartKind::Comment, text) else {
                log::warn!("paste: a copied comment is left out; no story id is free");
                continue;
            };
            new.insert(old, id);
            // The durable id names the original; the copy gets one of its own when saved.
            let copy = Comment { part, durable_id: None, stamp: next_rev(), ..c };
            // In the map at once, so the next id is a new one.
            self.comments.insert(id, copy.clone());
            made.push((id, copy));
        }
        for (id, mut c) in made {
            if let Some(parent) = c.parent.and_then(|p| new.get(&p)) {
                c.parent = Some(*parent);
                self.comments.insert(id, c);
            }
        }
        new
    }
}
