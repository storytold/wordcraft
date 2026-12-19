//! Command implementations, one module per area. Each module exposes `specs()`.

pub mod accessibility;
pub mod canvas;
pub mod caret;
pub mod chart;
pub mod citations;
pub mod column;
pub mod connectors;
pub mod controls;
pub mod defaults;
pub mod design;
pub mod draw;
pub mod edit;
pub mod equation;
pub mod fields;
pub mod file;
pub mod find_pattern;
pub mod fmt_revisions;
pub mod font;
pub mod format;
pub mod index;
pub mod ink_shape;
pub mod insert;
pub mod inspector;
pub mod lists;
pub mod mailings;
pub mod md_source;
pub mod moves;
pub mod objects;
pub mod options;
pub mod outline;
pub mod packs;
pub mod page;
pub mod para;
pub mod paste;
pub mod paste_cells;
pub mod phonetic;
pub mod protect;
pub mod references;
pub mod review;
pub mod shape_fill;
pub mod smart_art;
pub mod speech;
pub mod table;
pub mod table_draw;
pub mod table_formula;
pub mod table_mouse;
pub mod table_resize;
pub mod table_style;
pub mod templates;
pub mod text;
pub mod tools;
pub mod user_templates;
pub mod view;
pub mod wordart;

use serde_json::{Value, json};
use wordcraft_doc::props::CharProps;
use wordcraft_doc::{Pos, Revision, RevisionKind, StoryRef};

use crate::{CmdError, CmdResult, Registry, Session};

/// The full registry.
pub fn registry() -> Registry {
    let mut v = Vec::new();
    v.extend(text::specs());
    v.extend(caret::specs());
    v.extend(column::specs());
    v.extend(edit::specs());
    v.extend(paste::specs());
    v.extend(format::specs());
    v.extend(font::specs());
    v.extend(phonetic::specs());
    v.extend(para::specs());
    v.extend(lists::specs());
    v.extend(inspector::specs());
    v.extend(view::specs());
    v.extend(md_source::specs());
    v.extend(outline::specs());
    v.extend(insert::specs());
    v.extend(equation::specs());
    v.extend(page::specs());
    v.extend(table::specs());
    v.extend(table_style::specs());
    v.extend(table_draw::specs());
    v.extend(table_resize::specs());
    v.extend(table_mouse::specs());
    v.extend(review::specs());
    v.extend(file::specs());
    v.extend(options::specs());
    v.extend(packs::specs());
    v.extend(design::specs());
    v.extend(defaults::specs());
    v.extend(references::specs());
    v.extend(fields::specs());
    v.extend(mailings::specs());
    v.extend(citations::specs());
    v.extend(index::specs());
    v.extend(objects::specs());
    v.extend(shape_fill::specs());
    v.extend(smart_art::specs());
    v.extend(chart::specs());
    v.extend(draw::specs());
    v.extend(canvas::specs());
    v.extend(wordart::specs());
    v.extend(connectors::specs());
    v.extend(tools::specs());
    v.extend(templates::specs());
    v.extend(user_templates::specs());
    v.extend(protect::specs());
    v.extend(speech::specs());
    v.extend(controls::specs());
    Registry::new(v)
}

/// A shortcut that differs on macOS, where Word for Mac moves it (⌘Q quits, ⌘Space is
/// Spotlight, ⌘⌥H hides other apps…): `mac` there, `other` everywhere else.
pub const fn mac_or(mac: &'static str, other: &'static str) -> &'static str {
    if cfg!(target_os = "macos") { mac } else { other }
}

/// A shortcut with no macOS equivalent (Option+letter types the character there).
pub const fn non_mac(k: &'static str) -> &'static str {
    mac_or("", k)
}

/// Parse a position from JSON (`{"story":"body","path":[0],"off":3}` or `{"block":0,"off":3}`).
pub fn parse_pos(v: &Value) -> Option<Pos> {
    if let Ok(p) = serde_json::from_value::<Pos>(v.clone()) {
        return Some(p);
    }
    let block = v.get("block")?.as_u64()? as usize;
    let off = v.get("off").and_then(Value::as_u64).unwrap_or(0) as usize;
    Some(Pos::body(block, off))
}

pub fn pos_json(p: &Pos) -> Value {
    serde_json::to_value(p).unwrap_or(Value::Null)
}

/// The standard result: the selection after the command.
pub fn sel_result(s: &Session) -> CmdResult {
    Ok(json!({"anchor": pos_json(&s.sel.anchor), "focus": pos_json(&s.sel.focus)}))
}

/// The paragraphs the selection covers: those between its ends (not the next one when it ends at
/// that one's start, #418) or, for whole table cells that aren't one run of the text (part of a
/// column), just the cells' own.
pub fn selected_paths(s: &Session) -> Vec<wordcraft_doc::Path> {
    if s.cell_range().is_some()
        && let Some(segs) = s.column_segments()
    {
        return segs.iter().map(|(a, _)| a.path.clone()).collect();
    }
    let (a, b) = s.sel.ordered();
    s.doc.para_paths_in(&a, &b)
}

/// Capture anchored boxes before an ordinary physical deletion. Links can keep a removed
/// anchor's story alive, so pruning alone cannot identify the removed follower.
pub(crate) fn anchored_text_boxes_before_delete(s: &Session) -> Option<std::collections::BTreeSet<u32>> {
    if s.doc.settings.track_changes || !s.doc.parts.values().any(|p| p.kind == wordcraft_doc::PartKind::TextBox && p.body.next.is_some()) {
        return None;
    }
    Some(s.doc.shown_text_boxes())
}

/// Promote surviving followers when a chain's head is removed, and reconnect surviving anchors
/// across newly removed followers. Existing hidden links and aliases of still-anchored boxes
/// remain untouched.
pub(crate) fn repair_deleted_text_boxes(s: &mut Session, before: &std::collections::BTreeSet<u32>) {
    let after = s.doc.shown_text_boxes();
    for chain in s.doc.text_box_chains() {
        let Some(&head) = chain.first() else { continue };
        if !before.contains(&head) || after.contains(&head) {
            continue;
        }
        let Some(&succ) = chain.iter().skip(1).find(|id| after.contains(id)) else { continue };
        let blocks = s.doc.parts.get_mut(&head).map(|p| std::mem::take(&mut p.blocks)).unwrap_or_default();
        if let Some(p) = s.doc.parts.get_mut(&head) {
            p.body.next = None;
        }
        if let Some(p) = s.doc.parts.get_mut(&succ) {
            p.blocks = blocks;
        }
    }
    for id in before.intersection(&after) {
        let next = s.doc.parts.get(id).and_then(|p| p.body.next);
        if let Some(next) = next.filter(|n| before.contains(n) && !after.contains(n)) {
            let mut cursor = Some(next);
            let mut visited = std::collections::BTreeSet::new();
            while let Some(n) = cursor {
                if !before.contains(&n) || after.contains(&n) || !visited.insert(n) {
                    break;
                }
                cursor = s.doc.parts.get(&n).and_then(|p| p.body.next);
            }
            let successor = cursor.filter(|n| n != id && !visited.contains(n));
            if let Some(part) = s.doc.parts.get_mut(id) {
                part.body.next = successor;
            }
        }
    }
}

/// What one selection deletion actually did, for IME outcome classification.
#[derive(Clone, Debug, Default)]
pub(crate) struct SelectionDelete {
    pub at: Pos,
    pub content_changed: bool,
    pub state_changed: bool,
}

/// Delete the selection (respecting track changes), reporting whether committed content changed.
///
/// Under Track Changes an all-already-deleted range is a real no-op: no revision record is
/// created and the effect says so.
pub(crate) fn delete_selection_effect(s: &mut Session) -> Result<SelectionDelete, CmdError> {
    let (a, b) = s.sel.ordered();
    if a == b {
        return Ok(SelectionDelete { at: a, content_changed: false, state_changed: false });
    }
    canvas::check_member_replacement(s)?;
    controls::check_delete(s, &a, &b)?;
    let effect = if s.doc.settings.track_changes {
        if !track_delete_would_change(s, &a, &b) {
            SelectionDelete { at: a.clone(), content_changed: false, state_changed: false }
        } else {
            let rid = new_revision(s, RevisionKind::Delete);
            let deleted = track_delete_as(s, &a, &b, rid)?;
            SelectionDelete { at: deleted.at, content_changed: deleted.changed, state_changed: deleted.changed }
        }
    } else {
        let at = s.doc.delete_range(&a, &b)?;
        SelectionDelete { at, content_changed: true, state_changed: true }
    };
    s.sel = crate::Selection::caret(effect.at.clone());
    Ok(effect)
}

/// Delete the selection (respecting track changes); returns the collapsed position. With a
/// Drawing Canvas member picked (#2637) the selection is the whole canvas, which a command that
/// replaces the selection (Insert › Table, Equation, Symbol, Field…) would take away: refused.
/// A linked text box it removes leaves its chain (#11477); a cut, whose box may be pasted back
/// linked, uses [`delete_selection_effect`].
pub fn delete_selection(s: &mut Session) -> Result<Pos, CmdError> {
    text::delete_text_selection_effect(s).map(|e| e.at)
}

/// A revision record for the current author.
pub fn new_revision(s: &mut Session, kind: RevisionKind) -> u32 {
    let date = now_iso();
    // Never one end of a move, nor the deletion a cut may still turn into one.
    let held = s.pending_move.as_ref().map(|m| m.rev);
    if let Some((i, _)) = s
        .doc
        .revisions
        .iter()
        .enumerate()
        .rev()
        .find(|(i, r)| r.kind == kind && r.author == s.author && r.instant() == date && r.move_name.is_none() && held != Some(*i as u32))
    {
        return i as u32;
    }
    s.doc.revisions.push(made_revision(kind, s.author.clone(), date));
    (s.doc.revisions.len() - 1) as u32
}

/// A revision record for a change made at `utc` (ISO 8601, UTC): dated in local wall-clock time,
/// as Word writes `w:date`, with the UTC time beside it, so a save writes it as it is (#6851).
pub fn made_revision(kind: RevisionKind, author: String, utc: String) -> Revision {
    let date = crate::io_ext::word_date(&utc, local_offset_secs).unwrap_or_else(|| utc.clone());
    Revision::made_at(kind, author, date, utc)
}

/// Whether the paragraph at `path` is followed by another paragraph in the same container (so
/// its paragraph mark can be removed by joining the two).
pub fn has_next_para(s: &Session, story: StoryRef, path: &wordcraft_doc::Path) -> bool {
    matches!(s.doc.block(story, &path.with_last(path.last().saturating_add(1))), Some(wordcraft_doc::Block::Para(_)))
}

/// Remove the paragraph mark of the paragraph at `path`: the next paragraph in the same container
/// joins it. The joined paragraph keeps this paragraph's properties and ends with the next one's
/// mark (and that mark's revisions). Returns `false`, changing nothing, when no paragraph follows
/// in the container (a story's or cell's last mark can't be removed).
pub fn join_next_para(s: &mut Session, story: StoryRef, path: &wordcraft_doc::Path) -> Result<bool, CmdError> {
    let next = path.with_last(path.last().saturating_add(1));
    // The first mark goes away, including its formatting change. The surviving mark's current
    // formatting and its revision snapshot belong together, even when both marks had one.
    let Some(mark) = s.doc.para(story, &next).map(|p| p.mark.clone()) else { return Ok(false) };
    let len = s.doc.para(story, path).map(|p| p.len()).unwrap_or(0);
    s.doc.delete_range(&Pos { story, path: path.clone(), off: len }, &Pos { story, path: next, off: 0 })?;
    let p = s.doc.para_mut(story, path)?;
    p.mark = mark;
    p.touch();
    Ok(true)
}

/// Remove the paragraph at `path` when it is empty, carries no section break and another
/// paragraph follows in the same container: the next paragraph keeps its own properties. Returns
/// `false`, changing nothing, otherwise.
pub fn remove_empty_para(s: &mut Session, story: StoryRef, path: &wordcraft_doc::Path) -> Result<bool, CmdError> {
    let empty = s.doc.para(story, path).is_some_and(|p| p.is_empty() && p.section.is_none());
    if !empty || !has_next_para(s, story, path) {
        return Ok(false);
    }
    s.doc.remove_block(story, path)?;
    Ok(true)
}

/// Whether a tracked deletion of `a..b` would change anything: any non-deleted run intersects
/// the range, or a removable/markable paragraph mark lies inside it.
pub(crate) fn track_delete_would_change(s: &Session, a: &Pos, b: &Pos) -> bool {
    let paths = s.doc.paths_between(a, b);
    for path in &paths {
        let Some(p) = s.doc.para(a.story, path) else { continue };
        let from = if *path == a.path { a.off } else { 0 };
        let to = if *path == b.path { b.off } else { p.len() };
        if p.run_ranges().any(|(r, c)| r.end > from && r.start < to && c.del.is_none()) {
            return true;
        }
        if *path != b.path && has_next_para(s, a.story, path) && p.mark.del.is_none() {
            return true;
        }
    }
    false
}

/// What one tracked deletion did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct TrackDeleteEffect {
    pub at: Pos,
    /// At least one run was removed/marked deleted, or a paragraph mark was removed/marked.
    pub changed: bool,
}

/// Replace `a..b` (within one paragraph) with `text`, as Track Changes records typing over a
/// selection when it is on: the old text is marked deleted (or removed, when this author inserted
/// it) and the new text marked inserted, so Reject restores the old. With tracking off it is a
/// plain replacement. Modules use this for an automatic correction. Returns the end of the new text.
pub fn replace_text(s: &mut Session, a: &Pos, b: &Pos, text: &str) -> Result<Pos, CmdError> {
    if a.story != b.story || a.path != b.path || b.off < a.off {
        return Err(CmdError::Params("replace_text works within one paragraph".into()));
    }
    let props = s.doc.para(a.story, &a.path).map(|p| p.props_of_char(a.off).clone()).ok_or_else(|| CmdError::Failed("no paragraph there".into()))?;
    if !s.doc.settings.track_changes {
        let p = s.doc.para_mut(a.story, &a.path)?;
        p.delete(a.off, b.off)?;
        p.insert_text(a.off, text, &props)?;
        p.touch();
        return Ok(Pos { off: a.off + text.len(), ..a.clone() });
    }
    // The new text goes in after the old first, so deleting the old can't move it.
    let rid = new_revision(s, RevisionKind::Insert);
    let ins = CharProps { ins: Some(rid), del: None, ..props };
    let p = s.doc.para_mut(a.story, &a.path)?;
    p.insert_text(b.off, text, &ins)?;
    p.touch();
    let before = s.doc.para(a.story, &a.path).map_or(0, |p| p.len());
    track_delete(s, a, b)?;
    let removed = before.saturating_sub(s.doc.para(a.story, &a.path).map_or(0, |p| p.len()));
    Ok(Pos { off: b.off - removed + text.len(), ..a.clone() })
}

/// Replace top-level blocks `from..to` of `story` with `blocks`, as one tracked change when Track
/// Changes is on: the new paragraphs go in marked inserted and the old ones are marked deleted,
/// so Reject All brings the old ones back. With tracking off the old blocks are simply replaced.
pub fn replace_blocks(s: &mut Session, story: StoryRef, from: usize, to: usize, blocks: Vec<wordcraft_doc::Block>) -> Result<(), CmdError> {
    use wordcraft_doc::{Block, Path};
    if !s.doc.settings.track_changes {
        for i in (from..to).rev() {
            s.doc.remove_block(story, &Path::top(i))?;
        }
        for (k, b) in blocks.into_iter().enumerate() {
            s.doc.insert_block(story, &Path::top(from + k), b)?;
        }
        return Ok(());
    }
    // A tracked deletion marks text, not a table's rows and cells: Accept All would leave the
    // table behind, empty. Refused before anything changes.
    if (from..to).any(|i| matches!(s.doc.block(story, &Path::top(i)), Some(Block::Table(_)))) {
        return Err(CmdError::Failed(
            "with Track Changes on, a table can't be replaced as a tracked change: turn Track Changes off, or remove the table first".into(),
        ));
    }
    let rid = new_revision(s, RevisionKind::Insert);
    let n = blocks.len();
    let new_ends_in_para = matches!(blocks.last(), Some(Block::Para(_)));
    for (k, mut b) in blocks.into_iter().enumerate() {
        if let Block::Para(p) = &mut b {
            let len = p.len();
            p.format(0, len, &|c| c.ins = Some(rid))?;
            p.mark.ins = Some(rid);
        }
        s.doc.insert_block(story, &Path::top(from + k), b)?;
    }
    if to > from {
        // The old blocks now sit after the new ones. Their paragraph marks go too: the deletion
        // runs to the start of the block after them when there is one.
        let (old_from, old_to) = (from + n, to + n);
        let a = Pos { story, path: Path::top(old_from), off: 0 };
        let ends_story = !matches!(s.doc.block(story, &Path::top(old_to)), Some(Block::Para(_)));
        let b = if ends_story {
            let last = Path::top(old_to - 1);
            let len = s.doc.para(story, &last).map_or(0, |p| p.len());
            Pos { story, path: last, off: len }
        } else {
            Pos { story, path: Path::top(old_to), off: 0 }
        };
        let text_changes = track_delete_would_change(s, &a, &b);
        // At the end of the story the last old paragraph's mark has no next block to merge into,
        // so it is deleted itself, as long as the new paragraphs end the story in its place:
        // Accept All then leaves no empty paragraph, and Reject All brings the mark back.
        let last = Path::top(old_to - 1);
        let mark_goes = ends_story && new_ends_in_para && s.doc.para(story, &last).is_some_and(|p| p.mark.del.is_none());
        if text_changes || mark_goes {
            let del = new_revision(s, RevisionKind::Delete);
            if text_changes {
                track_delete_as(s, &a, &b, del)?;
            }
            // Still the old paragraph (a deletion of one's own insertion removes it outright).
            if mark_goes
                && let Ok(p) = s.doc.para_mut(story, &last)
                && p.mark.ins != Some(rid)
            {
                p.mark.del = Some(del);
            }
        }
    }
    Ok(())
}

/// Tracked deletion: own insertions are removed, other text is marked deleted.
///
/// Preflights first: an all-already-deleted range does nothing and creates no revision record.
pub(crate) fn track_delete(s: &mut Session, a: &Pos, b: &Pos) -> Result<Pos, CmdError> {
    if !track_delete_would_change(s, a, b) {
        return Ok(a.clone());
    }
    let rid = new_revision(s, RevisionKind::Delete);
    track_delete_as(s, a, b, rid).map(|e| e.at)
}

/// [`track_delete`] marking the deleted text with revision `rid`.
pub(crate) fn track_delete_as(s: &mut Session, a: &Pos, b: &Pos, rid: u32) -> Result<TrackDeleteEffect, CmdError> {
    let author = s.author.clone();
    let mut changed = false;
    // Remove text this author inserted (it never existed for the reader); mark the rest.
    let paths = s.doc.paths_between(a, b);
    for path in paths.iter().rev() {
        let Some(p) = s.doc.para(a.story, path) else { continue };
        let from = if *path == a.path { a.off } else { 0 };
        let to = if *path == b.path { b.off } else { p.len() };
        // Text already deleted keeps its deletion (and its author), like Word.
        let ranges: Vec<(usize, usize, bool)> = p
            .run_ranges()
            .filter(|(r, c)| r.end > from && r.start < to && c.del.is_none())
            .map(|(r, c)| {
                let own = c.ins.and_then(|i| s.doc.revisions.get(i as usize)).is_some_and(|rv| rv.author == author);
                (r.start.max(from), r.end.min(to), own)
            })
            .collect();
        let para = s.doc.para_mut(a.story, path)?;
        for (x, y, own) in ranges.into_iter().rev() {
            if own {
                para.delete(x, y)?;
            } else {
                para.format(x, y, &|c| c.del = Some(rid))?;
            }
            changed = true;
        }
        // The paragraph mark is inside the range unless this is its last paragraph. Like text,
        // a mark this author inserted is removed (the paragraphs join again), any other is
        // marked deleted; one already deleted keeps its deletion. Done after the text so a join
        // can't pull the next paragraph's text into this one's range.
        if *path != b.path && has_next_para(s, a.story, path) {
            let (ins, del) = s.doc.para(a.story, path).map(|p| (p.mark.ins, p.mark.del)).unwrap_or_default();
            if del.is_none() {
                let own = ins.and_then(|i| s.doc.revisions.get(i as usize)).is_some_and(|rv| rv.author == author);
                if own {
                    join_next_para(s, a.story, path)?;
                } else {
                    let p = s.doc.para_mut(a.story, path)?;
                    p.mark.del = Some(rid);
                    p.touch();
                }
                changed = true;
            }
        }
    }
    Ok(TrackDeleteEffect { at: a.clone(), changed })
}

/// What one text insertion/deletion commit changed, for IME outcome classification.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct InsertEffect {
    pub content_changed: bool,
    pub state_changed: bool,
}

/// Insert typed text at the caret (replacing the selection), with pending formatting and track changes.
pub fn type_text(s: &mut Session, text: &str) -> Result<(), CmdError> {
    insert_text(s, text, true, None, Pasting::default()).map(|_| ())
}

/// Type a page break. In the main text it gets a paragraph of its own, as in Word: the paragraph
/// is split before and after it, and the caret goes on at the top of the next page. At the start
/// of a paragraph there is nothing to split off before it. In a table cell, where a break starts
/// no page, and in a one-line control, which refuses Enter, it stays inside the paragraph.
pub fn type_page_break(s: &mut Session) -> Result<(), CmdError> {
    let (at, _) = s.sel.ordered();
    if at.story != StoryRef::Body || at.path.depth() != 0 || controls::refuses_paragraph(s) {
        return type_text(s, "\u{000C}");
    }
    type_text(s, if at.off == 0 { "\u{000C}\r" } else { "\r\u{000C}\r" })
}

/// [`type_text`] with the effect the insertion had.
pub(crate) fn type_text_effect(s: &mut Session, text: &str) -> Result<InsertEffect, CmdError> {
    insert_text(s, text, true, None, Pasting::default())
}

/// Insert pasted plain text like [`type_text`], except that its paragraph separators are text
/// being transferred, not Enter key presses: an empty list item between them stays (Enter on
/// one would end the list).
pub fn paste_text(s: &mut Session, text: &str) -> Result<(), CmdError> {
    insert_text(s, text, false, None, Pasting::default()).map(|_| ())
}

/// [`paste_text`] for a paste that may need the space after sentence punctuation: once a control's
/// placeholder is gone and the selection deleted, the text gets the same space a pasted fragment
/// does (see `paste::wants_space`), in the same revision and undo step.
pub(crate) fn paste_text_spaced(s: &mut Session, text: &str) -> Result<(), CmdError> {
    insert_text(s, text, false, None, Pasting { smart_space: true, rev: None }).map(|_| ())
}

/// [`paste_text`] in the given insertion revision (tracked changes on), for text that belongs to
/// another paste, such as the space in front of a tracked move.
pub(crate) fn paste_text_in(s: &mut Session, text: &str, rev: Option<u32>) -> Result<(), CmdError> {
    insert_text(s, text, false, None, Pasting { smart_space: false, rev }).map(|_| ())
}

/// How [`insert_text`] treats pasted text.
#[derive(Clone, Copy, Default)]
struct Pasting {
    /// Put a space first when the text lands right after sentence punctuation.
    smart_space: bool,
    /// The revision of the insertion, instead of a new one.
    rev: Option<u32>,
}

/// Insert typed text in a chosen language without losing caret formatting or tracked changes.
pub fn type_text_with_lang(s: &mut Session, text: &str, language: Option<&str>) -> Result<(), CmdError> {
    insert_text(s, text, true, language, Pasting::default()).map(|_| ())
}

/// Inserts typed or pasted text at the caret: resolves field ends and content-control placeholders,
/// deletes the selection, applies tracked-change insertions, and splits paragraphs at every typed
/// line break or pasted paragraph separator. A pasted separator keeps the list semantics of pasted
/// text; a one-line control suppresses typed breaks only. It gives an otherwise undirected paragraph
/// right-to-left direction when its first strong letter is RTL, and returns whether content or state
/// changed.
fn insert_text(s: &mut Session, text: &str, enter: bool, language: Option<&str>, pasting: Pasting) -> Result<InsertEffect, CmdError> {
    // Formatting Backspace carried over is for typing at the place it was deleted (#6518).
    if enter {
        s.drop_stale_carried();
    } else {
        s.forget_carried();
    }
    let mut props = s.typing_props();
    if s.sel.is_collapsed() {
        s.sel = crate::Selection::caret(s.doc.past_field_ends(&s.sel.focus));
    }
    // Content controls: a placeholder is replaced, locked ones refuse.
    let prepared = controls::prepare_edit(s)?;
    let placeholder_changed = prepared.is_some();
    if let Some(p) = prepared {
        props = p;
    }
    // Pasted text is text: pending properties left by AutoCorrect don't give it a symbol's font (#2036).
    if !enter {
        props = props.without_symbol();
    }
    if let Some(language) = language {
        props.lang = Some(language.to_string());
    }
    // The space is judged with the placeholder gone from the text before the caret and the
    // selection still there to read, and goes in once it is deleted.
    let space = pasting.smart_space && paste::wants_space(s, text.chars().next());
    let deletion = text::delete_text_selection_effect(s)?;
    // Typed text is new: never deleted, and not a formatting change of the text around it.
    props.fmt_change = None;
    // Its direction comes from its own letters, as on screen, not from the run it's typed into:
    // Latin typed into reopened Hebrew must not be saved as right-to-left (#1543). The DOCX
    // writer marks the right-to-left pieces itself. Combining marks alone (a haraka, a Hebrew
    // point) have no direction of their own: they take the run they are typed into, their
    // letter's, so the font places them on it (#6766); in a run of their own they were shaped
    // apart, beside the letter.
    props.rtl = if !text.is_empty() && text.chars().all(wordcraft_doc::bidi::attaches_to_previous) { s.caret_props().rtl } else { None };
    if s.doc.settings.track_changes && !text.is_empty() {
        props.ins = Some(pasting.rev.unwrap_or_else(|| new_revision(s, RevisionKind::Insert)));
        props.del = None;
    } else {
        props.ins = None;
        props.del = None;
    }
    let spaced;
    let text = if space {
        spaced = format!(" {text}");
        &spaced
    } else {
        text
    };
    let mut at = s.sel.focus.clone();
    let mut first = true;
    let mut inserted = false;
    // Typed line breaks are the Enter key between the lines: in a one-line control it does
    // nothing, so the lines run together and the control stays one paragraph (pasted text keeps
    // its breaks, as before).
    let no_breaks = enter && controls::refuses_paragraph(s);
    for part in text.split(['\r', '\u{2029}']) {
        if !first && !no_breaks {
            at = split_para_as(s, &at, enter)?;
            inserted = true;
        }
        first = false;
        let part = part.replace('\u{000B}', "\n");
        if !part.is_empty() {
            inserted = true;
            let starts_para = direction_unset(s, &at);
            at = s.doc.insert_text(&at, &part, &props)?;
            // Typing Arabic, Hebrew… as the first letters of a paragraph whose direction nothing
            // sets makes it a right-to-left paragraph, so the caret and text start at the right
            // margin. Paragraphs that already have letters, or a direction, keep theirs.
            if starts_para
                && let Ok(p) = s.doc.para_mut(at.story, &at.path)
                && wordcraft_doc::bidi::first_strong_is_rtl(&p.text)
            {
                p.props.bidi = Some(true);
                p.touch();
            }
        }
    }
    // Formatting Backspace carried over goes on applying to the text typed after this (#6518).
    if s.pending_at.is_some() {
        s.pending_at = Some(at.clone());
    }
    s.sel = crate::Selection::caret(at);
    s.goal_x = None;
    let content_changed = deletion.content_changed || inserted;
    Ok(InsertEffect { content_changed, state_changed: deletion.state_changed || content_changed || placeholder_changed })
}

/// Is the paragraph at `at` still without letters (empty, or only spaces, digits and
/// punctuation), with no direction set on it, its style chain or the document defaults?
fn direction_unset(s: &Session, at: &Pos) -> bool {
    let Some(p) = s.doc.para_at(at) else { return false };
    if p.props.bidi.is_some() || p.text.chars().any(char::is_alphabetic) || s.doc.styles.default_para.bidi.is_some() {
        return false;
    }
    let style = p.props.style.as_deref().unwrap_or("Normal");
    !s.doc.styles.chain(style).iter().any(|st| st.para.bidi.is_some())
}

/// Take a paragraph out of its list like Word does when Enter or Backspace ends a list: a
/// "List Paragraph" goes back to Normal; any other style keeps itself with numbering switched off.
pub fn leave_list(para: &mut wordcraft_doc::Paragraph) {
    if para.props.style.as_deref() == Some("ListParagraph") {
        para.props.style = None;
        para.props.numbering = None;
    } else {
        // `num: 0` overrides numbering a style may carry.
        para.props.numbering = Some(wordcraft_doc::props::NumRef { num: 0, level: 0 });
    }
    para.props.indent_left = None;
    para.props.indent_first = None;
    para.props.indent_left_chars = None;
    para.props.indent_first_chars = None;
    para.touch();
}

/// Split the paragraph at `at` like Enter does: an empty list paragraph leaves the list, the
/// next paragraph gets the style's "next" style when Enter is at the end.
pub fn split_para(s: &mut Session, at: &Pos) -> Result<Pos, CmdError> {
    split_para_as(s, at, true)
}

/// [`split_para`]; without `enter` an empty list item is split like any other paragraph.
fn split_para_as(s: &mut Session, at: &Pos, enter: bool) -> Result<Pos, CmdError> {
    // `num: 0` means "explicitly not in a list", so it isn't a list item. The list may come from
    // the paragraph's style (List Number 2 in a Word file) rather than the paragraph itself.
    let (at_end, style, empty_list) = match s.doc.para_at(at) {
        Some(p) => (
            at.off >= p.len(),
            p.props.style.clone(),
            p.props.numbering.or_else(|| s.doc.styles.resolve_para(&p.props).numbering).filter(|n| enter && n.num != 0 && p.is_empty()),
        ),
        None => return Err(CmdError::Failed("no paragraph at caret".into())),
    };
    if let Some(n) = empty_list {
        // Enter on an empty list item: a nested item moves up a level, a top-level one ends
        // the list (Word behaviour).
        let para = s.doc.para_mut(at.story, &at.path)?;
        if n.level > 0 {
            para.props.numbering = Some(wordcraft_doc::props::NumRef { num: n.num, level: n.level - 1 });
            para::drop_direct_indents(&mut para.props);
            para.touch();
        } else {
            leave_list(para);
        }
        return Ok(at.clone());
    }
    let mark_revs = s.doc.para_at(at).map(|p| (p.mark.ins, p.mark.del)).unwrap_or_default();
    let new = s.doc.split_paragraph(at)?;
    if at_end && let Some(st) = style.as_deref() {
        let next = s.doc.styles.get(st).and_then(|x| x.next.clone());
        if let Some(n) = next
            && n != st
        {
            let p = s.doc.para_mut(new.story, &new.path)?;
            p.props.style = Some(n);
            p.props.numbering = None;
            // A heading's character formatting doesn't carry into body text.
            p.mark = CharProps::default();
        }
    }
    if s.doc.settings.track_changes {
        let rid = new_revision(s, RevisionKind::Insert);
        let p = s.doc.para_mut(at.story, &at.path)?;
        // The split adds a new mark, not the deletion of the original mark it copied.
        (p.mark.ins, p.mark.del) = (Some(rid), None);
        // The paragraph after the split ends with the original mark: it keeps that mark's
        // revisions, never those of the text at the split point (which would credit the split
        // to the author who inserted that text).
        let t = s.doc.para_mut(new.story, &new.path)?;
        (t.mark.ins, t.mark.del) = mark_revs;
    }
    Ok(new)
}

/// ISO-8601 timestamp (UTC, seconds) for `secs` since the Unix epoch.
pub fn iso_from_unix_secs(secs: u64) -> String {
    use chrono::Datelike;
    let t = secs % 86_400;
    let hms = format!("{:02}:{:02}:{:02}", t / 3600, t / 60 % 60, t % 60);
    // Within chrono's range, read the date from it; past it, keep the proleptic Gregorian answer
    // `civil_from_days` gives rather than falling back to the epoch.
    let (y, m, d) = match i64::try_from(secs).ok().and_then(|s| chrono::DateTime::from_timestamp(s, 0)) {
        Some(dt) => (i64::from(dt.year()), dt.month(), dt.day()),
        None => civil_from_days((secs / 86_400) as i64),
    };
    // `{y:04}` rather than `%Y`, which writes a `+` before years past 9999.
    format!("{y:04}-{m:02}-{d:02}T{hms}Z")
}

/// Seconds since the Unix epoch (UTC): the system clock, or the browser's on the web.
pub fn now_unix() -> u64 {
    #[cfg(test)]
    if let Some(now) = TEST_NOW.with(std::cell::Cell::get) {
        return now;
    }
    #[cfg(not(all(target_arch = "wasm32", target_os = "unknown")))]
    {
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
    }
    // `SystemTime::now()` panics on wasm32-unknown-unknown, so ask the browser's clock.
    #[cfg(all(target_arch = "wasm32", target_os = "unknown"))]
    {
        let ms = js_sys::Date::now();
        // Clamp a NaN or pre-epoch clock to 0 rather than fail.
        if ms.is_finite() && ms > 0.0 { (ms / 1000.0) as u64 } else { 0 }
    }
}

/// ISO-8601 timestamp (UTC, seconds): the clock, for an event that happened now -- a comment, a
/// tracked change, a version. Not for what a saved or exported file records: see [`saved_iso`].
pub fn now_iso() -> String {
    iso_from_unix_secs(now_unix())
}

/// The timestamp a saved or exported file records (its created and modified properties):
/// `SOURCE_DATE_EPOCH` when it holds a non-negative whole number of seconds, else the clock. With
/// it set, separate conversions of unchanged input can produce the same bytes. Repeated saves
/// of one session still advance the document revision
/// (<https://reproducible-builds.org/specs/source-date-epoch/>).
///
/// The clock stays in [`now_iso`]: an editing event's time is not the file's, and pinning it would
/// misdate comments and tracked changes.
///
/// A value that is set but not one of those is ignored with a warning, so a build that meant to
/// pin its dates hears that it did not.
pub fn saved_iso() -> String {
    let raw = std::env::var("SOURCE_DATE_EPOCH").ok();
    if let Some(problem) = epoch_problem(raw.as_deref()) {
        log::warn!("{problem}");
    }
    iso_from_unix_secs(pinned_or(|_| raw.clone(), now_unix))
}

/// Why `SOURCE_DATE_EPOCH` is set and still not used, for a caller with no logger to say so (the
/// command line). `None` when it is unset, empty, or a value [`saved_iso`] takes.
pub fn source_date_epoch_problem() -> Option<String> {
    epoch_problem(std::env::var("SOURCE_DATE_EPOCH").ok().as_deref())
}

/// An empty value counts as unset, as a CI file's `SOURCE_DATE_EPOCH=` with nothing after it
/// means; anything else that does not pin a date is worth a warning.
fn epoch_problem(value: Option<&str>) -> Option<String> {
    let v = value?;
    if v.trim().is_empty() || pinned(v).is_some() {
        return None;
    }
    Some(format!(
        "SOURCE_DATE_EPOCH={v:?} is not a whole number of seconds from 1970 to 9999-12-31, so saved and exported files take the clock's date"
    ))
}

/// The seconds a `SOURCE_DATE_EPOCH` value pins, if it pins any.
fn pinned(v: &str) -> Option<u64> {
    v.trim().parse::<u64>().ok().filter(|secs| *secs <= LAST_DATE)
}

/// [`saved_iso`]'s choice, with the environment and the clock given so a test can show which wins.
pub(crate) fn pinned_or(get: impl Fn(&str) -> Option<String>, clock: impl Fn() -> u64) -> u64 {
    get("SOURCE_DATE_EPOCH").as_deref().and_then(pinned).unwrap_or_else(clock)
}

/// The last date a document can record, as Unix seconds: 9999-12-31T23:59:59Z. A year runs to
/// four digits in `xsd:dateTime`, which is what a .docx core property holds, so a value past this
/// would be written as something no reader accepts -- `292277026596-12-04T15:30:07Z` for
/// `i64::MAX`. Such a value is left to the clock, as a malformed one is.
const LAST_DATE: u64 = 253_402_300_799;

/// The local time zone's offset from UTC in seconds (east positive) at `unix`, daylight saving
/// included: the system's zone, or the browser's on the web. 0 (UTC) when it can't be found.
pub fn local_offset_secs(unix: u64) -> i64 {
    #[cfg(test)]
    if let Some(zone) = TEST_ZONE.with(std::cell::Cell::get) {
        return zone(unix);
    }
    system_offset_secs(unix).clamp(-26 * 3600, 26 * 3600)
}

#[cfg(test)]
thread_local! {
    /// The clock [`now_unix`] reads on this thread in place of the system's, so a test can make
    /// edits at the instants it needs.
    pub static TEST_NOW: std::cell::Cell<Option<u64>> = const { std::cell::Cell::new(None) };
    /// The zone [`local_offset_secs`] gives on this thread in place of the system's. CI runs on
    /// UTC, where local time is UTC, so a test sets a zone that isn't to tell them apart.
    pub static TEST_ZONE: std::cell::Cell<Option<fn(u64) -> i64>> = const { std::cell::Cell::new(None) };
}

#[cfg(not(target_arch = "wasm32"))]
fn system_offset_secs(unix: u64) -> i64 {
    use chrono::Offset;
    let Some(utc) = i64::try_from(unix).ok().and_then(|secs| chrono::DateTime::from_timestamp(secs, 0)) else {
        return 0;
    };
    // chrono's `Local` has internal `expect`s (unreadable zone data, an unmapped Windows year), so
    // fence it: a failure means UTC, never a crash. A caught panic is still reported by the app's
    // panic hook (logged, no abort); the document is untouched.
    std::panic::catch_unwind(|| i64::from(utc.with_timezone(&chrono::Local).offset().fix().local_minus_utc())).unwrap_or(0)
}

/// On the web the browser's `Date` gives the offset directly (chrono isn't used there).
#[cfg(all(target_arch = "wasm32", target_os = "unknown"))]
fn system_offset_secs(unix: u64) -> i64 {
    let ms = (unix as f64) * 1000.0;
    if !ms.is_finite() {
        return 0;
    }
    // `getTimezoneOffset` is minutes *west* of UTC (UTC+13 gives -780); NaN for an invalid date.
    let west_min = js_sys::Date::new(&js_sys::wasm_bindgen::JsValue::from_f64(ms)).get_timezone_offset();
    if west_min.is_finite() && west_min.abs() <= 26.0 * 60.0 { -(west_min as i64) * 60 } else { 0 }
}

/// Other wasm targets (WASI) have neither chrono's clock nor a browser: UTC.
#[cfg(all(target_arch = "wasm32", not(target_os = "unknown")))]
fn system_offset_secs(_unix: u64) -> i64 {
    0
}

/// The local civil date and time now: see [`local_civil`].
pub fn local_now() -> (i64, u32, u32, (u32, u32, u32), i64) {
    let now = now_unix();
    local_civil(now, local_offset_secs(now))
}

/// Local civil date and time for an instant: (year, month, day, (hour, minute, second), days since
/// 1970-01-01 of that local day, for the weekday). `offset_secs` is the local zone's offset from
/// UTC (east positive). Saturating, so a hostile offset or clock never overflows.
pub fn local_civil(unix: u64, offset_secs: i64) -> (i64, u32, u32, (u32, u32, u32), i64) {
    let local = i64::try_from(unix).unwrap_or(i64::MAX).saturating_add(offset_secs);
    let days = local.div_euclid(86_400);
    let t = local.rem_euclid(86_400) as u32;
    let (y, m, d) = civil_from_days(days);
    (y, m, d, (t / 3600, t / 60 % 60, t % 60), days)
}

/// Days since 1970-01-01 → (year, month, day).
///
/// `NaiveDate` only covers about ±262143 years, but this is reached by the system clock (and by
/// [`iso_from_unix_secs`] for a `u64` seconds count past it), so it must stay exact for every
/// `z`. The Gregorian calendar repeats every 400 years (146_097 days): chrono converts the day
/// within its cycle and whole cycles go back into the year (an i128 so i64::MIN/MAX can't
/// overflow). 1970-01-01 is `num_days_from_ce` 719_163, and 0..146_097 days from CE day 0 always
/// fit chrono. The result matches the proleptic Gregorian count the old hand-rolled code gave.
pub fn civil_from_days(z: i64) -> (i64, u32, u32) {
    use chrono::Datelike;
    let (cycles, rest) = (z.div_euclid(146_097), z.rem_euclid(146_097));
    match i32::try_from(rest + 719_163).ok().and_then(chrono::NaiveDate::from_num_days_from_ce_opt) {
        Some(d) => {
            let y = i128::from(d.year()) + i128::from(cycles) * 400;
            (i64::try_from(y).unwrap_or(if y < 0 { i64::MIN } else { i64::MAX }), d.month(), d.day())
        }
        // Unreachable: `rest + 719_163` is 719_163..865_259, always a valid CE day.
        None => (1970, 1, 1),
    }
}

/// Story given in params (`"story": "body"` / `{"part": 3}`), else the caret's.
pub fn story_param(s: &Session, v: &Value) -> StoryRef {
    v.get("story").and_then(|x| serde_json::from_value(x.clone()).ok()).unwrap_or(s.sel.focus.story)
}

/// The language (`w:lang`) of a paragraph's text: that of its first run with text (else of the
/// paragraph mark), through styles and the document defaults. Sorting and number parsing follow it.
pub fn para_lang(doc: &wordcraft_doc::Document, p: &wordcraft_doc::Paragraph) -> Option<String> {
    let run = p.runs.iter().find(|r| r.len > 0).map(|r| &r.props).unwrap_or(&p.mark);
    doc.styles.resolve_char(p.props.style.as_deref(), run).lang
}

/// The document's default text language (`w:docDefaults`, the Normal style).
pub fn doc_lang(doc: &wordcraft_doc::Document) -> Option<String> {
    doc.styles.resolve_char(None, &wordcraft_doc::CharProps::default()).lang
}

/// The language of text that names none: the document's default, else the editing language (a
/// Polish interface writes Polish), else none (English). As AutoCorrect decides it.
pub fn default_lang(s: &Session) -> Option<String> {
    doc_lang(&s.doc).or_else(|| s.editing_lang.clone())
}

#[cfg(test)]
mod iso_tests {
    use super::{civil_from_days, iso_from_unix_secs};

    #[test]
    fn formats_epoch_and_known_timestamps() {
        assert_eq!(iso_from_unix_secs(0), "1970-01-01T00:00:00Z");
        assert_eq!(iso_from_unix_secs(1_760_082_785), "2025-10-10T07:53:05Z");
    }

    #[test]
    fn formats_leap_day_and_year_end() {
        assert_eq!(iso_from_unix_secs(1_709_164_800), "2024-02-29T00:00:00Z");
        assert_eq!(iso_from_unix_secs(951_782_400), "2000-02-29T00:00:00Z");
        assert_eq!(iso_from_unix_secs(1_735_689_599), "2024-12-31T23:59:59Z");
    }

    #[test]
    fn formats_dates_outside_chronos_range() {
        // Year 10000 is still inside chrono's range: a plain zero-padded year, no leading `+`.
        assert_eq!(iso_from_unix_secs(253_402_300_800), "10000-01-01T00:00:00Z");
        // Past chrono's range, keep the proleptic Gregorian date instead of the Unix epoch.
        assert_eq!(iso_from_unix_secs(10_000_000_000_000), "318857-05-20T17:46:40Z");
    }

    #[test]
    fn civil_from_days_is_exact_beyond_chronos_range() {
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        assert_eq!(civil_from_days(20_734), (2026, 10, 8));
        // Past `NaiveDate`'s ±262143 the 400-year cycles carry the year; values from the
        // pre-chrono formula, both directions, both sides of the epoch.
        assert_eq!(civil_from_days(95_026_602), (262_144, 1, 1));
        assert_eq!(civil_from_days(99_000_000), (273_022, 10, 18));
        assert_eq!(civil_from_days(-96_465_964), (-262_145, 3, 1));
        assert_eq!(civil_from_days(-99_000_000), (-269_083, 3, 17));
        // The extremes must not overflow or panic (i128 intermediates).
        let _ = (civil_from_days(i64::MAX), civil_from_days(i64::MIN));
    }
}

#[cfg(test)]
mod tracked_edit_tests {
    use serde_json::json;
    use wordcraft_doc::{Block, Document, Paragraph, Path, Pos, StoryRef};

    use super::{replace_blocks, replace_text};
    use crate::Session;

    fn body(s: &Session) -> String {
        s.doc.plain_text(StoryRef::Body)
    }

    fn at(off: usize) -> Pos {
        Pos { story: StoryRef::Body, path: Path::top(0), off }
    }

    /// A module's automatic correction is a tracked change while Track Changes is on: Reject All
    /// brings the old text back, Accept All keeps the new.
    #[test]
    fn replace_text_is_tracked_when_tracking_is_on() {
        for (answer, want) in [("review.rejectAll", "Section 1"), ("review.acceptAll", "Section\u{a0}1")] {
            let mut s = Session::new(Document::from_text("Section 1"));
            s.run("review.trackChanges", &json!({"value": true})).unwrap();
            replace_text(&mut s, &at(7), &at(8), "\u{a0}").unwrap();
            assert!(!s.doc.revisions.is_empty(), "recorded as revisions");
            s.run(answer, &json!({})).unwrap();
            assert_eq!(body(&s), want, "{answer}");
        }
        let mut s = Session::new(Document::from_text("Section 1"));
        replace_text(&mut s, &at(7), &at(8), "\u{a0}").unwrap();
        assert_eq!(body(&s), "Section\u{a0}1");
        assert!(s.doc.revisions.is_empty(), "untracked without Track Changes");
    }

    /// Replacing whole paragraphs is one tracked change: Reject All restores the old ones.
    #[test]
    fn replace_blocks_is_tracked_when_tracking_is_on() {
        let new = || {
            vec![Block::Para(Paragraph::with_text("New one", Default::default())), Block::Para(Paragraph::with_text("New two", Default::default()))]
        };
        for (answer, want) in [("review.rejectAll", "Heading\nOld one\nOld two\nAfter"), ("review.acceptAll", "Heading\nNew one\nNew two\nAfter")] {
            let mut s = Session::new(Document::from_text("Heading\nOld one\nOld two\nAfter"));
            s.run("review.trackChanges", &json!({"value": true})).unwrap();
            replace_blocks(&mut s, StoryRef::Body, 1, 3, new()).unwrap();
            s.run(answer, &json!({})).unwrap();
            assert_eq!(body(&s), want, "{answer}");
        }

        let mut s = Session::new(Document::from_text("Heading\nOld one\nOld two\nAfter"));
        replace_blocks(&mut s, StoryRef::Body, 1, 3, new()).unwrap();
        assert_eq!(body(&s), "Heading\nNew one\nNew two\nAfter");
        assert!(s.doc.revisions.is_empty());
    }

    /// Replacing through the end of the story leaves no empty paragraph after Accept All, and
    /// Reject All still brings the old paragraphs back whole.
    #[test]
    fn a_tracked_replacement_at_the_end_of_the_story_leaves_no_empty_paragraph() {
        let new = || vec![Block::Para(Paragraph::with_text("New", Default::default()))];
        for (answer, want) in [("review.rejectAll", "Heading\nOld one\nOld two"), ("review.acceptAll", "Heading\nNew")] {
            let mut s = Session::new(Document::from_text("Heading\nOld one\nOld two"));
            s.run("review.trackChanges", &json!({"value": true})).unwrap();
            replace_blocks(&mut s, StoryRef::Body, 1, 3, new()).unwrap();
            s.run(answer, &json!({})).unwrap();
            assert_eq!(body(&s), want, "{answer}");
            assert_eq!(s.doc.body.len(), want.lines().count(), "{answer}: no paragraph left over");
        }
    }

    /// A table in the range can't be marked deleted: the tracked replacement is refused before it
    /// changes anything, rather than leave an empty table behind after Accept All.
    #[test]
    fn a_tracked_replacement_over_a_table_is_refused() {
        let mut s = Session::new(Document::from_text("Heading\nOld one"));
        s.doc.body.push(std::sync::Arc::new(Block::Table(wordcraft_doc::Table::new(1, 1, 100.0))));
        s.doc.body.push(std::sync::Arc::new(Block::Para(Paragraph::with_text("After", Default::default()))));
        s.run("review.trackChanges", &json!({"value": true})).unwrap();
        let before = s.doc.clone();
        assert!(replace_blocks(&mut s, StoryRef::Body, 1, 3, vec![Block::Para(Paragraph::with_text("New", Default::default()))]).is_err());
        assert_eq!(s.doc.body, before.body, "nothing changed");
    }
}

#[cfg(test)]
mod saved_time_tests {
    use super::{epoch_problem, iso_from_unix_secs, pinned_or};

    /// What a saved or exported file records: `SOURCE_DATE_EPOCH` when it holds a non-negative
    /// whole number of seconds, the clock whenever it does not. The environment and the clock are
    /// given here rather than set, so no test changes this process's environment -- that is
    /// `unsafe` under edition 2024 and would reach every test beside it.
    #[test]
    fn a_pinned_epoch_is_preferred_and_the_clock_answers_otherwise() {
        let env = |v: Option<&'static str>| move |_: &str| v.map(str::to_owned);
        let clock = || 1_000_000;
        assert_eq!(pinned_or(env(Some("1791208980")), clock), 1_791_208_980, "the variable wins");
        assert_eq!(pinned_or(env(Some("0")), clock), 0, "the epoch itself counts");
        assert_eq!(pinned_or(env(Some("  1791208980  ")), clock), 1_791_208_980, "spaces around it are allowed");
        // The last date a document can write is honoured; past it the year would not fit
        // `xsd:dateTime` and the clock answers instead.
        assert_eq!(pinned_or(env(Some("253402300799")), clock), 253_402_300_799);
        assert_eq!(iso_from_unix_secs(253_402_300_799), "9999-12-31T23:59:59Z");
        for ignored in [
            None,
            Some(""),
            Some("   "),
            Some("-1"),
            Some("later"),
            Some("1791208980.5"),
            Some("99999999999999999999"),
            Some("253402300800"),
            Some("9223372036854775807"),
        ] {
            assert_eq!(pinned_or(env(ignored), clock), 1_000_000, "{ignored:?} leaves it to the clock");
        }
        // Only that variable is read.
        assert_eq!(pinned_or(|name: &str| (name == "TZ").then(|| "1791208980".to_owned()), clock), 1_000_000);
        // And it reaches the stamp as that instant, not as something near it.
        assert_eq!(iso_from_unix_secs(pinned_or(env(Some("1791208980")), clock)), "2026-10-05T14:03:00Z");
    }

    /// A value that is set and still ignored is reported, so a build that meant to pin its dates
    /// hears that it did not (noted in review). Unset and empty say nothing: an empty value is
    /// how a CI file leaves the variable off.
    #[test]
    fn a_set_but_unusable_epoch_is_reported_and_nothing_else_is() {
        for quiet in [None, Some(""), Some("   "), Some("0"), Some("1791208980"), Some(" 1791208980 "), Some("253402300799")] {
            assert_eq!(epoch_problem(quiet), None, "{quiet:?}");
        }
        for loud in ["later", "-1", "1791208980.5", "1e9", "253402300800", "99999999999999999999"] {
            let problem = epoch_problem(Some(loud)).unwrap_or_else(|| panic!("{loud:?} should be reported"));
            assert!(problem.contains(&format!("{loud:?}")) && problem.contains("clock"), "{problem}");
        }
    }
}
