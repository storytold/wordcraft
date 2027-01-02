//! Tracked moves (Review › Track Changes, ECMA-376 §17.13.5.21–28): with Track Changes on, a
//! paragraph or sentence cut and pasted elsewhere is recorded as a move, its source (`w:moveFrom`,
//! a deletion revision) and destination (`w:moveTo`, an insertion revision) linked by a move
//! name. Accepting or rejecting either end resolves both.

use std::collections::BTreeSet;

use wordcraft_doc::edit::Fragment;
use wordcraft_doc::{Block, Paragraph, Path, Pos, Revision, RevisionKind, StoryRef};

use super::{now_iso, track_delete_as};
use crate::{CmdError, Selection, Session};

/// The deletion the last tracked cut recorded, which the paste right after it makes a move.
#[derive(Clone, Debug)]
pub struct PendingMove {
    /// Its revision (made for this cut alone).
    pub rev: u32,
    /// [`move_key`] of the cut, to know the paste of it whatever the paste does to its fonts.
    key: MoveKey,
    pub author: String,
}

/// What a move compares: each paragraph's story (by its order, not its id), its path (so a table's
/// cell and row boundaries count) and its text.
type MoveKey = Vec<(usize, wordcraft_doc::Path, String)>;

/// A fragment as a move compares it: its paragraphs with the characters as stored. Not the
/// clipboard text, which reads symbol-font characters by their font, and Merge Formatting changes
/// the font before the paste is taken for a move (#3383). A paragraph is an entry of its own, so a
/// manual line break (stored as `\n`) is never taken for a paragraph mark, a text box's paragraph
/// for a body paragraph, or a table's cells for paragraphs.
fn move_key(f: &Fragment) -> MoveKey {
    let d = f.to_document();
    let mut key = MoveKey::new();
    for (i, st) in std::iter::once(StoryRef::Body).chain(d.parts.keys().map(|k| StoryRef::Part(*k))).enumerate() {
        for path in d.para_paths(st) {
            if let Some(p) = d.para(st, &path) {
                key.push((i, path, p.plain_text()));
            }
        }
    }
    key
}

/// Whether cut text is big enough to be moved rather than deleted and inserted, as Word does: a
/// whole paragraph (it ends in, or holds, a paragraph mark) or at least a sentence.
pub fn move_sized(text: &str) -> bool {
    let t = text.trim_end_matches([' ', '\u{a0}']);
    if t.contains('\n') {
        return true;
    }
    let t = t.trim_end_matches(['"', '\'', '\u{201d}', '\u{2019}', ')']);
    t.ends_with(['.', '!', '?', '\u{2026}']) && t.split_whitespace().nth(1).is_some()
}

/// Every story.
fn stories(s: &Session) -> Vec<StoryRef> {
    std::iter::once(StoryRef::Body).chain(s.doc.parts.keys().map(|k| StoryRef::Part(*k))).collect()
}

/// Whether some text or paragraph mark carries revision `rev` as its insertion or deletion.
fn in_use(s: &Session, rev: u32) -> bool {
    stories(s).into_iter().any(|st| {
        s.doc.para_paths(st).iter().any(|path| {
            s.doc.para(st, path).is_some_and(|p| {
                p.mark.ins == Some(rev) || p.mark.del == Some(rev) || p.runs.iter().any(|r| r.props.ins == Some(rev) || r.props.del == Some(rev))
            })
        })
    })
}

/// Cut's deletion under Track Changes: a cut big enough to be moved gets a revision of its own
/// and is remembered, so the paste right after it can make it a move. Returns `false` (nothing
/// done) when it isn't such a cut.
pub fn cut_tracked(s: &mut Session) -> Result<bool, CmdError> {
    let (a, b) = s.sel.ordered();
    if !s.doc.settings.track_changes || !s.doc.settings.track_moves || a == b || a.story != b.story || !move_sized(&s.clipboard_text) {
        return Ok(false);
    }
    crate::cmd::controls::check_delete(s, &a, &b)?;
    s.doc.revisions.push(crate::cmd::made_revision(RevisionKind::Delete, s.author.clone(), now_iso()));
    let rid = (s.doc.revisions.len() - 1) as u32;
    let at = track_delete_as(s, &a, &b, rid)?.at;
    s.sel = Selection::caret(at);
    // Only the author's own insertions were cut: they are gone, not moved.
    if in_use(s, rid) {
        let key = s.clipboard.as_ref().map(move_key).unwrap_or_default();
        s.pending_move = Some(PendingMove { rev: rid, key, author: s.author.clone() });
    }
    Ok(true)
}

/// A tracked paste of what the last command cut: makes that cut the source of a move and
/// returns the revision for the pasted text (the destination). `None` = an ordinary insertion.
/// Only this document's own copy can be that paste, whatever formatting the command changed in it:
/// another program's HTML or RTF and plain text (which have no source) are insertions, even when
/// their stored text is the cut's.
pub fn take_paste(s: &mut Session, frag: &Fragment) -> Option<u32> {
    let m = s.pending_move.take()?;
    if !s.doc.settings.track_moves
        || m.author != s.author
        || frag.source != Some(s.document_id())
        || frag.is_foreign_radio_copy(s.document_id())
        || move_key(frag) != m.key
        || !in_use(s, m.rev)
    {
        return None;
    }
    let src = s.doc.revisions.get(m.rev as usize).filter(|r| r.kind == RevisionKind::Delete && r.move_name.is_none())?;
    let (date, date_utc) = (src.date.clone(), src.date_utc.clone());
    let taken: BTreeSet<&str> = s.doc.revisions.iter().filter_map(|r| r.move_name.as_deref()).collect();
    let name = (1..).map(|n: u64| format!("move{n}")).find(|n| !taken.contains(n.as_str()))?;
    if let Some(r) = s.doc.revisions.get_mut(m.rev as usize) {
        r.move_name = Some(name.clone());
    }
    s.doc.revisions.push(Revision { kind: RevisionKind::Insert, author: s.author.clone(), date, move_name: Some(name), date_utc });
    Some((s.doc.revisions.len() - 1) as u32)
}

/// Under Track Changes, moves body paragraphs `start..end` before body block `before` (or to the
/// end, `before` = the number of blocks), as Word records a heading dragged in the Navigation
/// pane: the paragraphs stay where they were, marked moved away (`w:moveFrom`), and a copy of
/// them lands at `before`, marked moved there (`w:moveTo`); with Track moves off, a deletion and
/// an insertion. Returns the body index the copy starts at. Sections holding a table or a pending
/// deletion are refused.
pub fn move_blocks_tracked(s: &mut Session, start: usize, end: usize, before: usize) -> Result<usize, CmdError> {
    let len = s.doc.body.len();
    let n = end.saturating_sub(start);
    if n == 0 || end > len || before > len || (start..=end).contains(&before) {
        return Err(CmdError::Failed("nothing to move there".into()));
    }
    let at_end = before == len;
    if at_end && !matches!(s.doc.body.last().map(|b| &**b), Some(Block::Para(_))) {
        return Err(CmdError::Failed("the document has to end with a paragraph".into()));
    }
    let src: Vec<Paragraph> = s
        .doc
        .body
        .get(start..end)
        .and_then(|bl| bl.iter().map(|b| b.as_para().cloned()).collect())
        .ok_or_else(|| CmdError::Failed("with Track Changes on, a heading whose content holds a table doesn't move".into()))?;
    // `track_delete_as` skips runs and paragraph marks that already carry a pending deletion,
    // which would leave those deletions stranded at the source once the move is accepted (and
    // duplicate them if later rejected). Refuse until pending deletions in the section are resolved.
    let has_pending_del = src.iter().any(|p| p.mark.del.is_some() || p.runs.iter().any(|r| r.props.del.is_some()));
    if has_pending_del {
        return Err(CmdError::Failed("with Track Changes on, accept or reject pending deletions in this section before moving it".into()));
    }
    // Moving a pending move's destination (or a section holding an unresolved move) would let
    // `track_delete_as` drop the author's prior move-to revision while leaving the original source
    // orphaned. Refuse until existing moves in the section are accepted or rejected.
    let has_pending_move = src.iter().any(|p| {
        s.doc.move_name(p.mark.ins).is_some()
            || s.doc.move_name(p.mark.del).is_some()
            || p.runs.iter().any(|r| s.doc.move_name(r.props.ins).is_some() || s.doc.move_name(r.props.del).is_some())
    });
    if has_pending_move {
        return Err(CmdError::Failed("with Track Changes on, accept or reject pending moves in this section before moving it again".into()));
    }
    let last_len = src.last().map(Paragraph::len).unwrap_or(0);
    let frag = s.doc.copy_range(&Pos::body(start, 0), &Pos::body(end - 1, last_len));
    if frag.blocks.len() != n || !frag.blocks.iter().all(|b| matches!(b, Block::Para(_))) {
        return Err(CmdError::Failed("this content can't be moved with Track Changes on".into()));
    }
    // Linked text boxes cannot transfer their story chain while the original anchors remain in
    // place for Track Changes; refuse rather than silently detaching the chain on accept.
    let has_linked_box = frag.parts.values().any(|p| p.kind == wordcraft_doc::PartKind::TextBox && p.body.next.is_some())
        || s.doc.parts.values().any(|p| p.kind == wordcraft_doc::PartKind::TextBox && p.body.next.is_some_and(|id| frag.parts.contains_key(&id)));
    if has_linked_box {
        return Err(CmdError::Failed("with Track Changes on, a heading whose content holds linked text boxes doesn't move".into()));
    }
    // The two ends of the move, linked by a name no other move has.
    let (from, to) = if s.doc.settings.track_moves {
        let taken: BTreeSet<&str> = s.doc.revisions.iter().filter_map(|r| r.move_name.as_deref()).collect();
        let name = (1..).map(|k: u64| format!("move{k}")).find(|k| !taken.contains(k.as_str()));
        let utc = now_iso();
        let mut push = |kind| {
            let mut rev = crate::cmd::made_revision(kind, s.author.clone(), utc.clone());
            rev.move_name = name.clone();
            s.doc.revisions.push(rev);
            (s.doc.revisions.len() - 1) as u32
        };
        (push(RevisionKind::Delete), push(RevisionKind::Insert))
    } else {
        (super::new_revision(s, RevisionKind::Delete), super::new_revision(s, RevisionKind::Insert))
    };
    // The copy goes into a new empty paragraph, so each moved paragraph lands with its own mark
    // and nothing merges into the paragraphs around it; text boxes get stories of their own, and
    // any skipped/unallocated text box aborts the move before the source is modified.
    s.doc.insert_block(StoryRef::Body, &Path::top(before), Block::Para(Paragraph::new()))?;
    s.doc.insert_fragment_complete(&Pos::body(before, 0), &frag)?;
    if s.doc.body.len() != len + n {
        return Err(CmdError::Failed("this content can't be moved with Track Changes on".into()));
    }
    // Every copied paragraph (including the last one when appending at `"end"`) carries `ins = to`
    // on its own mark, leaving the preceding paragraph completely untouched so rejecting removes
    // the appended paragraphs via `remove_trailing_para` and preserves an empty Normal final
    // paragraph's properties and mark.
    for (k, p) in src.iter().enumerate() {
        let d = s.doc.para_mut(StoryRef::Body, &Path::top(before + k))?;
        d.props = p.props.clone();
        d.mark = p.mark.clone();
        d.section = None;
        for run in &mut d.runs {
            run.props.ins = Some(to);
            run.props.fmt_change = None;
        }
        d.mark.ins = Some(to);
        d.mark.del = None;
        d.mark.fmt_change = None;
        d.touch();
    }
    // The paragraphs where they were, now after or before the copy.
    let (src_start, after) = if before < start { (start + n, true) } else { (start, false) };
    let src_end = src_start + n;
    let src_at_end = src_end == s.doc.body.len();
    let (a, b) =
        if !src_at_end { (Pos::body(src_start, 0), Pos::body(src_end, 0)) } else { (Pos::body(src_start, 0), Pos::body(src_end - 1, last_len)) };
    let blocks = s.doc.body.len();
    track_delete_as(s, &a, &b, from)?;
    // When the source ends the document, `track_delete_as` leaves its trailing paragraph mark
    // untouched. Mark that trailing mark deleted (or remove the paragraph if it was an empty
    // own-author insertion) instead of touching the preceding paragraph's mark, so accepting the
    // move drops the trailing paragraphs cleanly via `remove_trailing_para` without altering an
    // empty preceding paragraph's properties.
    if src_at_end && let Some(last_idx) = s.doc.body.len().checked_sub(1) {
        let last_path = Path::top(last_idx);
        let author = s.author.clone();
        let own_mark = s
            .doc
            .para(StoryRef::Body, &last_path)
            .and_then(|p| p.mark.ins)
            .and_then(|id| s.doc.revisions.get(id as usize))
            .is_some_and(|rv| rv.author == author);
        if own_mark && super::remove_trailing_para(s, StoryRef::Body, &last_path)? {
            // Own-author trailing paragraph removed completely.
        } else if let Ok(p) = s.doc.para_mut(StoryRef::Body, &last_path)
            && p.mark.del.is_none()
        {
            p.mark.del = Some(from);
            p.touch();
        }
    }
    // Removing this author's own insertions there may have joined paragraphs before the copy.
    let at = if after { before } else { before.saturating_sub(blocks.saturating_sub(s.doc.body.len())) };
    // Nothing was left to move away (it was all this author's own insertion): an insertion.
    if !in_use(s, from)
        && let Some(r) = s.doc.revisions.get_mut(to as usize)
    {
        r.move_name = None;
    }
    Ok(at)
}

/// The move names and revision IDs in `a..b` (and on the paragraph marks it
/// covers; `caret_mark` = the mark of the paragraph at that path, for a caret before it).
pub fn selected_moves(s: &Session, a: &Pos, b: &Pos, caret_mark: Option<&wordcraft_doc::Path>) -> (BTreeSet<String>, BTreeSet<u32>) {
    let mut names = BTreeSet::new();
    let mut revisions = BTreeSet::new();
    let mut add = |r: Option<u32>| {
        if let (Some(id), Some(n)) = (r, s.doc.move_name(r)) {
            names.insert(n.to_string());
            revisions.insert(id);
        }
    };
    for path in s.doc.paths_between(a, b) {
        let Some(p) = s.doc.para(a.story, &path) else { continue };
        let from = if path == a.path { a.off } else { 0 };
        let to = if path == b.path { b.off } else { p.len() };
        for (r, c) in p.run_ranges() {
            if (r.end > from && r.start < to) || (from == to && r.start <= from && from <= r.end) {
                add(c.ins);
                add(c.del);
            }
        }
        if path != b.path || caret_mark == Some(&path) {
            add(p.mark.ins);
            add(p.mark.del);
        }
    }
    (names, revisions)
}

/// Accept or reject every end of the moves named `names`: accepting removes the source and
/// keeps the destination, rejecting removes the destination and restores the source.
pub fn resolve(s: &mut Session, names: &BTreeSet<String>, accept: bool) -> Result<(), CmdError> {
    if names.is_empty() {
        return Ok(());
    }
    let named = |s: &Session, r: Option<u32>| s.doc.move_name(r).is_some_and(|n| names.contains(n));
    for st in stories(s) {
        for path in s.doc.para_paths(st).into_iter().rev() {
            let Some(p) = s.doc.para(st, &path) else { continue };
            let ranges: Vec<(usize, usize, bool, bool)> =
                p.run_ranges().map(|(r, c)| (r.start, r.end, named(s, c.ins), named(s, c.del))).filter(|(_, _, ins, del)| *ins || *del).collect();
            let (mark_ins, mark_del) = (named(s, p.mark.ins), named(s, p.mark.del));
            if ranges.is_empty() && !mark_ins && !mark_del {
                continue;
            }
            let para = s.doc.para_mut(st, &path)?;
            for (a, b, ins, del) in ranges.into_iter().rev() {
                if (del && accept) || (ins && !accept) {
                    para.delete(a, b)?;
                } else {
                    para.format(a, b, &|c| {
                        if ins {
                            c.ins = None;
                        }
                        if del {
                            c.del = None;
                        }
                    })?;
                }
            }
            if !mark_ins && !mark_del {
                continue;
            }
            // A moved paragraph mark that goes away removes an empty paragraph whole (preserving the
            // next paragraph's properties), joins a non-empty paragraph with the next, or drops an
            // empty trailing paragraph at the end of its container.
            if (mark_del && accept) || (mark_ins && !accept) {
                if super::remove_empty_para(s, st, &path)? || super::join_next_para(s, st, &path)? {
                    continue;
                }
                let is_last = s.doc.block(st, &path.with_last(path.last().saturating_add(1))).is_none();
                if is_last && super::remove_trailing_para(s, st, &path)? {
                    continue;
                }
            }
            let para = s.doc.para_mut(st, &path)?;
            if mark_ins {
                para.mark.ins = None;
            }
            if mark_del {
                para.mark.del = None;
            }
            para.touch();
        }
    }
    Ok(())
}

/// Whether the body has moved text (cheap: stops at the first).
pub fn has_moves(doc: &wordcraft_doc::Document) -> bool {
    if !doc.revisions.iter().any(|r| r.move_name.is_some()) {
        return false;
    }
    doc.para_paths(StoryRef::Body).iter().any(|path| {
        doc.para(StoryRef::Body, path).is_some_and(|p| {
            doc.move_name(p.mark.ins).is_some()
                || doc.move_name(p.mark.del).is_some()
                || p.runs.iter().any(|r| doc.move_name(r.props.ins).is_some() || doc.move_name(r.props.del).is_some())
        })
    })
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};
    use wordcraft_doc::{Document, Pos};

    use crate::Session;

    fn texts(s: &Session) -> Vec<String> {
        s.doc.body.iter().filter_map(|b| b.as_para()).map(|p| p.text.clone()).collect()
    }

    /// Three paragraphs; with Track Changes on, the second (with its mark) cut and pasted
    /// before the first.
    fn moved() -> Session {
        let mut s = Session::new(Document::new());
        s.run("document.setText", &json!({"text": "First one.\nSecond one.\nThird one."})).unwrap();
        s.run("file.setAuthor", &json!({"name": "Ana"})).unwrap();
        s.run("review.trackChanges", &json!({"value": true})).unwrap();
        s.run("select.range", &json!({"anchor": {"block": 1, "off": 0}, "focus": {"block": 2, "off": 0}})).unwrap();
        s.run("edit.cut", &json!({})).unwrap();
        s.run("caret.set", &json!({"pos": {"block": 0, "off": 0}})).unwrap();
        s.run("edit.paste", &json!({})).unwrap();
        s
    }

    /// A copied table is not the same text as the paragraphs of its cells.
    #[test]
    fn a_table_is_not_the_paragraphs_of_its_cells_in_a_move() {
        use wordcraft_doc::edit::Fragment;
        use wordcraft_doc::{Block, CharProps, Paragraph, Table};

        let mut table = Table::new(2, 2, 200.0);
        for (i, text) in ["A", "B", "C", "D"].into_iter().enumerate() {
            table.rows[i / 2].cells[i % 2].blocks = vec![std::sync::Arc::new(Block::Para(Paragraph::with_text(text, CharProps::default())))];
        }
        let mut frag = Fragment::default();
        frag.blocks.push(Block::Table(table));
        let table = frag;
        let paras = Fragment::from_text("A\nB\nC\nD");
        assert_ne!(super::move_key(&table), super::move_key(&paras));
        assert_eq!(super::move_key(&table), super::move_key(&table.clone()));
    }

    fn kinds(s: &mut Session) -> Vec<(String, Value)> {
        let ch = s.run("review.changes", &json!({})).unwrap();
        ch.as_array().unwrap().iter().map(|c| (c["kind"].as_str().unwrap().to_string(), c["move"].clone())).collect()
    }

    #[test]
    fn a_tracked_cut_and_paste_of_a_paragraph_is_a_move() {
        let mut s = moved();
        assert_eq!(texts(&s), ["Second one.", "First one.", "Second one.", "Third one."]);
        let p = |i: usize| s.doc.para_at(&Pos::body(i, 0)).unwrap().clone();
        let name = |r: Option<u32>| s.doc.move_name(r).map(str::to_string);
        let (to, from) = (p(0), p(2));
        assert_eq!(name(to.runs[0].props.ins).as_deref(), Some("move1"));
        assert_eq!(name(to.mark.ins).as_deref(), Some("move1"), "the pasted paragraph mark is moved too");
        assert_eq!(name(from.runs[0].props.del).as_deref(), Some("move1"));
        assert_eq!(name(from.mark.del).as_deref(), Some("move1"));
        assert_eq!(p(1).runs[0].props.ins, None);
        let k = kinds(&mut s);
        assert!(k.iter().all(|(k, m)| k.starts_with("move") && m == "move1"), "{k:?}");
        // Saved and opened again, it is still a move.
        let back = wordcraft_docx::read(&wordcraft_docx::write(&s.doc).unwrap()).unwrap();
        let b0 = back.body[0].as_para().unwrap();
        assert!(back.move_name(b0.runs[0].props.ins).is_some() && back.move_name(b0.mark.ins).is_some());
        let b2 = back.body[2].as_para().unwrap();
        assert_eq!(back.move_name(b2.runs[0].props.del), back.move_name(b0.runs[0].props.ins));

        // A word is no move: a deletion and an insertion.
        let mut s = Session::new(Document::new());
        s.run("document.setText", &json!({"text": "one two"})).unwrap();
        s.run("review.trackChanges", &json!({"value": true})).unwrap();
        s.run("select.range", &json!({"anchor": {"block": 0, "off": 0}, "focus": {"block": 0, "off": 4}})).unwrap();
        s.run("edit.cut", &json!({})).unwrap();
        s.run("caret.docEnd", &json!({})).unwrap();
        s.run("edit.paste", &json!({})).unwrap();
        let k: Vec<String> = kinds(&mut s).into_iter().map(|(k, _)| k).collect();
        assert_eq!(k, ["delete", "insert"]);
    }

    /// Gap #5: with Track moves off (`w:doNotTrackMoves`), a tracked cut and paste of a
    /// paragraph is an ordinary deletion and insertion, with no move names.
    #[test]
    fn with_track_moves_off_a_cut_and_paste_is_a_deletion_and_an_insertion() {
        let mut s = Session::new(Document::new());
        s.run("document.setText", &json!({"text": "First one.\nSecond one.\nThird one."})).unwrap();
        s.run("review.trackChanges", &json!({"value": true})).unwrap();
        s.run("review.trackingOptions", &json!({"trackMoves": false})).unwrap();
        s.run("select.range", &json!({"anchor": {"block": 1, "off": 0}, "focus": {"block": 2, "off": 0}})).unwrap();
        s.run("edit.cut", &json!({})).unwrap();
        s.run("caret.set", &json!({"pos": {"block": 0, "off": 0}})).unwrap();
        s.run("edit.paste", &json!({})).unwrap();
        assert_eq!(texts(&s), ["Second one.", "First one.", "Second one.", "Third one."]);
        assert!(s.doc.revisions.iter().all(|r| r.move_name.is_none()), "{:?}", s.doc.revisions);
        let k = kinds(&mut s);
        assert!(k.iter().all(|(k, m)| (k == "insert" || k == "delete") && m.is_null()), "{k:?}");
        assert!(k.iter().any(|(k, _)| k == "insert") && k.iter().any(|(k, _)| k == "delete"), "{k:?}");
    }

    #[test]
    fn accepting_one_end_of_a_move_accepts_both() {
        let mut s = moved();
        // The caret in the text moved away.
        s.run("caret.set", &json!({"pos": {"block": 2, "off": 3}})).unwrap();
        s.run("review.accept", &json!({})).unwrap();
        assert_eq!(texts(&s), ["Second one.", "First one.", "Third one."]);
        assert!(kinds(&mut s).is_empty());
    }

    #[test]
    fn accepting_a_moved_insertion_keeps_only_the_destination() {
        for block in [0, 2] {
            let mut s = moved();
            let id = u32::try_from(s.doc.revisions.len()).unwrap();
            s.doc.revisions.push(wordcraft_doc::Revision::new(wordcraft_doc::RevisionKind::Insert, "Bea", ""));
            let source = s.doc.para_mut(wordcraft_doc::StoryRef::Body, &wordcraft_doc::Path::top(2)).unwrap();
            source.format(0, source.len(), &|c| c.ins = Some(id)).unwrap();
            source.mark.ins = Some(id);
            s.run("select.range", &json!({"anchor": {"block": block, "off": 0}, "focus": {"block": block + 1, "off": 0}})).unwrap();
            s.run("review.accept", &json!({})).unwrap();
            assert_eq!(texts(&s), ["Second one.", "First one.", "Third one."]);
            assert!(kinds(&mut s).is_empty());
        }
    }

    #[test]
    fn rejecting_a_move_puts_the_text_back() {
        let mut s = moved();
        // The caret in the moved text.
        s.run("caret.set", &json!({"pos": {"block": 0, "off": 3}})).unwrap();
        s.run("review.reject", &json!({})).unwrap();
        assert_eq!(texts(&s), ["First one.", "Second one.", "Third one."]);
        assert!(kinds(&mut s).is_empty());
    }

    /// A command that fails between a tracked cut and its paste changed nothing, so the move
    /// the cut recorded is still there: the paste is a move, as it was before the command.
    #[test]
    fn a_failed_command_between_a_tracked_cut_and_its_paste_leaves_the_move() {
        let mut s = Session::new(Document::new());
        s.run("document.setText", &json!({"text": "First one.\nSecond one.\nThird one."})).unwrap();
        s.run("file.setAuthor", &json!({"name": "Ana"})).unwrap();
        s.run("review.trackChanges", &json!({"value": true})).unwrap();
        s.run("select.range", &json!({"anchor": {"block": 1, "off": 0}, "focus": {"block": 2, "off": 0}})).unwrap();
        s.run("edit.cut", &json!({})).unwrap();
        // A command that fails: there is no such character style.
        assert!(s.run("format.charStyle", &json!({"style": "NoSuchStyle"})).is_err());
        s.run("caret.set", &json!({"pos": {"block": 0, "off": 0}})).unwrap();
        s.run("edit.paste", &json!({})).unwrap();
        let k = kinds(&mut s);
        assert!(k.iter().any(|(k, m)| k == "moveTo" && m == "move1"), "{k:?}");
        assert!(k.iter().any(|(k, m)| k == "moveFrom" && m == "move1"), "{k:?}");
        // And nothing else: no insertion or deletion recorded beside the move.
        assert!(k.iter().all(|(k, m)| matches!(k.as_str(), "moveTo" | "moveFrom") && m == "move1"), "{k:?}");
    }
}
