use super::{
    BTreeMap, BTreeSet, CmdError, CmdResult, Comment, Document, InlineObject, Paragraph, PartKind, Pos, Selection, Session, StoryRef, Value, json,
    now_iso, p, para_block, pos_json, sel_result,
};
use std::sync::Arc;
use wordcraft_doc::props::LineSpacing;
use wordcraft_doc::{CharProps, ParaProps, Style, StyleKind};

/// The id of the document's comment text style ("annotation text"), adding the style if the
/// document has none, so comment text doesn't take the body text's look (#11724). `None` when
/// formatting is limited and that style is locked: a locked style isn't applied.
fn comment_style(s: &mut Session) -> Option<String> {
    let styles = &s.doc.styles;
    let found = styles
        .styles
        .iter()
        .find(|st| st.kind == StyleKind::Paragraph && st.name.eq_ignore_ascii_case("annotation text"))
        .or_else(|| styles.get("CommentText").filter(|st| st.kind == StyleKind::Paragraph));
    if let Some(st) = found {
        let locked = st.locked && s.doc.settings.protect_formatting && crate::cmd::protect::enforced(&s.doc);
        return (!locked).then(|| st.id.clone());
    }
    let id = unused_comment_style_id(&s.doc);
    let based_on = styles.get("Normal").map(|n| n.id.clone());
    Arc::make_mut(&mut s.doc.styles).upsert(Style {
        id: id.clone(),
        name: "annotation text".into(),
        based_on,
        para: ParaProps { space_after: Some(0.0), line_spacing: Some(LineSpacing::Multiple(1.0)), ..Default::default() },
        chr: CharProps { size: Some(10.0), ..Default::default() },
        priority: Some(99),
        builtin: true,
        ..Default::default()
    });
    Some(id)
}

/// `CommentText`, or the first numbered form of it, that no style has and that neither a style's
/// base nor any text outside the comments names. A file may name a style it doesn't define, and
/// defining it here would reformat that text, protected or not.
fn unused_comment_style_id(doc: &Document) -> String {
    let mut taken: BTreeSet<&str> = doc.styles.styles.iter().flat_map(|st| std::iter::once(st.id.as_str()).chain(st.based_on.as_deref())).collect();
    let parts = doc.parts.iter().filter(|(_, part)| part.kind != PartKind::Comment).map(|(k, _)| StoryRef::Part(*k));
    for story in std::iter::once(StoryRef::Body).chain(parts) {
        for path in doc.para_paths(story) {
            let Some(para) = doc.para(story, &path) else { continue };
            let named = [&para.props.style, &para.mark.style].into_iter().chain(para.runs.iter().map(|r| &r.props.style));
            taken.extend(named.filter_map(|style| style.as_deref()));
        }
    }
    let mut id = "CommentText".to_string();
    let mut n = 0usize;
    // Ends: `taken` is finite.
    while taken.contains(id.as_str()) {
        n += 1;
        id = format!("CommentText{n}");
    }
    id
}

/// A paragraph of comment text, in `style` if there is one to give it.
fn comment_para(text: &str, style: Option<&str>) -> Paragraph {
    let mut para = Paragraph::with_text(text, Default::default());
    para.props.style = style.map(str::to_string);
    para
}

pub(super) fn new_comment(s: &mut Session, v: &Value) -> CmdResult {
    let text = p::str(v, "text").unwrap_or("").to_string();
    let (a, b) = s.sel.ordered();
    let (a, b) = if a == b {
        // Comment on the word at the caret.
        match s.doc.para_at(&a) {
            Some(para) if !para.is_empty() => {
                let (x, y) = para.word_at(a.off);
                let y = para.text.get(x..y).map(|w| x + w.trim_end().len()).unwrap_or(y);
                (Pos { off: x, ..a.clone() }, Pos { off: y, ..a })
            }
            _ => (a.clone(), a),
        }
    } else {
        (a, b)
    };
    let style = comment_style(s);
    let part = s.doc.try_add_part(PartKind::Comment, vec![para_block(comment_para(&text, style.as_deref()))])?;
    let id = comment_id(s)?;
    let initials = s.user_initials();
    let now = now_iso();
    s.doc.comments.insert(
        id,
        Comment {
            author: s.author.clone(),
            initials,
            date: now.clone(),
            date_utc: Some(now),
            parent: None,
            resolved: false,
            part,
            ..Default::default()
        },
    );
    // The start anchor takes the formatting at it, so text typed after it (the caret moves past
    // it) keeps that formatting. Read before the end anchor goes in, which an empty range shares.
    // Not a tracked change or a link: rejecting a change or removing a link must not remove it.
    let start_props = CharProps {
        link: None,
        ins: None,
        del: None,
        fmt_change: None,
        ..s.doc.para_at(&a).map(|para| para.props_at(a.off).clone()).unwrap_or_default()
    };
    s.doc.insert_object(&b, InlineObject::CommentEnd { id }, &Default::default())?;
    s.doc.insert_object(&a, InlineObject::CommentStart { id }, &start_props)?;
    // Keep the selection on the same text: past the start anchor, before the end anchor.
    let shift = |p: &mut Pos| {
        let n = wordcraft_doc::para::OBJ.len_utf8();
        if p.story == b.story && p.path == b.path && p.off > b.off {
            p.off += n;
        }
        if p.story == a.story && p.path == a.path && p.off >= a.off {
            p.off += n;
        }
    };
    // Formatting Backspace carried over to the caret moves with it (#6518).
    if s.sel.is_collapsed()
        && let Some(at) = s.pending_at.as_mut().filter(|at| **at == s.sel.focus)
    {
        shift(at);
    }
    shift(&mut s.sel.anchor);
    shift(&mut s.sel.focus);
    if !s.balloons_shown() || !s.prefs.markup.comments {
        s.view.comments_pane = true;
    }
    Ok(json!({"id": id, "story": part}))
}

/// An omitted ID permits caret targeting; an explicit malformed value must not.
/// Unlike the general numeric parameter helper, comment IDs never coerce floats.
pub(super) fn validate_comment_id(v: &Value) -> Result<(), CmdError> {
    if v.get("id").is_some_and(|id| id.as_u64().is_none_or(|n| u32::try_from(n).is_err())) {
        return Err(CmdError::Params("`id` must be a non-negative 32-bit JSON integer".into()));
    }
    Ok(())
}

pub(super) fn reply(s: &mut Session, v: &Value) -> CmdResult {
    validate_comment_id(v)?;
    let parent = p::u64(v, "id").map(|x| x as u32).ok_or_else(|| CmdError::Params("`id` required".into()))?;
    if !s.doc.comments.contains_key(&parent) {
        return Err(CmdError::Params("no such comment".into()));
    }
    let text = p::req_str(v, "text")?;
    let style = comment_style(s);
    let part = s.doc.try_add_part(PartKind::Comment, vec![para_block(comment_para(text, style.as_deref()))])?;
    let id = comment_id(s)?;
    let initials = s.user_initials();
    let now = now_iso();
    s.doc.comments.insert(
        id,
        Comment {
            author: s.author.clone(),
            initials,
            date: now.clone(),
            date_utc: Some(now),
            parent: Some(parent),
            resolved: false,
            part,
            ..Default::default()
        },
    );
    Ok(json!({"id": id}))
}

/// An id no comment has: one past the largest, or the lowest free one once a file used `u32::MAX`.
fn comment_id(s: &Session) -> Result<u32, CmdError> {
    let ids = &s.doc.comments;
    wordcraft_doc::free_id(ids.keys().next_back().copied(), ids.keys().copied(), 0).ok_or_else(|| CmdError::Failed("no free comment id".into()))
}

/// Comments can't be written or edited in a document protected as read only or for filling in
/// forms (the comment fields are read-only there, #1348).
pub(super) fn comments_change(s: &Session) -> Option<&'static str> {
    match s.doc.settings.protection.as_deref() {
        Some("readOnly" | "forms") => Some("the document is protected"),
        _ => None,
    }
}

/// Replace a comment's (or reply's) text; each line becomes a paragraph.
pub(super) fn edit_comment(s: &mut Session, v: &Value) -> CmdResult {
    validate_comment_id(v)?;
    let id = p::u64(v, "id").and_then(|x| u32::try_from(x).ok()).ok_or_else(|| CmdError::Params("`id` required".into()))?;
    let text = p::req_str(v, "text")?;
    let part = s.doc.comments.get(&id).map(|c| c.part).ok_or_else(|| CmdError::Params("no such comment".into()))?;
    const MAX_PARAGRAPHS: usize = 10_000;
    if text.matches('\n').nth(MAX_PARAGRAPHS - 1).is_some() {
        return Err(CmdError::Params(format!("a comment can have at most {MAX_PARAGRAPHS} paragraphs")));
    }
    let style = comment_style(s);
    let blocks = text.split('\n').map(|l| para_block(comment_para(l.trim_end_matches('\r'), style.as_deref()))).collect();
    s.doc.set_story(StoryRef::Part(part), blocks)?;
    Ok(json!({"id": id}))
}

/// Whether a comment has a start marker in any story the reader sees.
fn has_start_marker(s: &Session, id: u32) -> bool {
    s.doc.shown_stories().into_iter().any(|story| {
        s.doc.para_paths(story).iter().any(|path| {
            s.doc.para(story, path).is_some_and(|p| {
                p.object_offsets().into_iter().any(|o| matches!(p.object_at(o), Some(InlineObject::CommentStart { id: x }) if *x == id))
            })
        })
    })
}

/// The comment whose end marker, with no start marker anywhere, sits at the caret: the spot
/// Next and Previous Comment land on for a comment attached to a single point.
fn lone_end_at_caret(s: &Session) -> Option<u32> {
    let f = &s.sel.focus;
    let p = s.doc.para_at(f)?;
    p.object_offsets().into_iter().filter(|o| *o == f.off).find_map(|o| match p.object_at(o) {
        Some(InlineObject::CommentEnd { id }) if s.doc.comments.contains_key(id) && !has_start_marker(s, *id) => Some(*id),
        _ => None,
    })
}

/// The comment the caret is on: the lone reference mark at the caret, else the innermost
/// comment whose range holds the caret.
pub fn comment_range_at_caret(s: &Session) -> Option<u32> {
    if let Some(id) = lone_end_at_caret(s) {
        return Some(id);
    }
    let f = &s.sel.focus;
    let p = s.doc.para_at(f)?;
    let mut open: Vec<u32> = Vec::new();
    for off in p.object_offsets() {
        if off > f.off {
            break;
        }
        match p.object_at(off) {
            Some(InlineObject::CommentStart { id }) => open.push(*id),
            Some(InlineObject::CommentEnd { id }) => open.retain(|x| x != id),
            _ => {}
        }
    }
    open.last().copied()
}

/// Comment anchored around the caret, else the first one in its paragraph.
pub(super) fn comment_at_caret(s: &Session) -> Option<u32> {
    let f = &s.sel.focus;
    let p = s.doc.para_at(f)?;
    comment_range_at_caret(s).or_else(|| {
        p.object_offsets().into_iter().find_map(|o| match p.object_at(o) {
            Some(InlineObject::CommentStart { id }) | Some(InlineObject::CommentEnd { id }) => Some(*id),
            _ => None,
        })
    })
}

/// Removes the comments' anchors from every story: the body, headers, footers, notes and text
/// boxes (#1345).
fn remove_anchors(s: &mut Session, ids: &BTreeSet<u32>) -> Result<(), CmdError> {
    let stories: Vec<StoryRef> = std::iter::once(StoryRef::Body).chain(s.doc.parts.keys().map(|k| StoryRef::Part(*k))).collect();
    for story in stories {
        for path in s.doc.para_paths(story) {
            let offs: Vec<usize> = s
                .doc
                .para(story, &path)
                .map(|p| {
                    p.object_offsets()
                        .into_iter()
                        .filter(|o| matches!(p.object_at(*o), Some(InlineObject::CommentStart { id }) | Some(InlineObject::CommentEnd { id }) if ids.contains(id)))
                        .collect()
                })
                .unwrap_or_default();
            if offs.is_empty() {
                continue;
            }
            let para = s.doc.para_mut(story, &path)?;
            for o in offs.into_iter().rev() {
                para.delete(o, o + wordcraft_doc::para::OBJ.len_utf8())?;
            }
        }
    }
    Ok(())
}

/// The comments and every reply below them, replies to replies included (#1345), each once. A
/// parent cycle from a hostile file ends the walk instead of looping.
fn threads_of(s: &Session, roots: impl IntoIterator<Item = u32>) -> Vec<u32> {
    let mut children: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
    for (k, c) in &s.doc.comments {
        if let Some(parent) = c.parent {
            children.entry(parent).or_default().push(*k);
        }
    }
    let mut seen = BTreeSet::new();
    let mut ids: Vec<u32> = roots.into_iter().filter(|id| seen.insert(*id)).collect();
    let mut i = 0;
    while let Some(&at) = ids.get(i) {
        for k in children.get(&at).into_iter().flatten() {
            if seen.insert(*k) {
                ids.push(*k);
            }
        }
        i += 1;
    }
    ids
}

/// Validates `review.resolveComment` parameters and resolves the target comment id (#9389).
pub fn resolve_comment_target(s: &Session, v: &Value) -> Result<u32, CmdError> {
    validate_comment_id(v)?;
    let id = p::u64(v, "id").map(|x| x as u32).or_else(|| comment_at_caret(s)).ok_or_else(|| CmdError::Params("`id` required".into()))?;
    if !s.doc.comments.contains_key(&id) {
        return Err(CmdError::Params("no such comment".into()));
    }
    Ok(id)
}

/// The root comment of `id`'s discussion, walking `parent` links until a top-level comment
/// (or a cycle / missing parent) is reached.
pub fn discussion_root(doc: &Document, id: u32) -> u32 {
    let mut root = id;
    let mut seen = BTreeSet::new();
    while seen.insert(root) {
        match doc.comments.get(&root).and_then(|c| c.parent).filter(|p| doc.comments.contains_key(p)) {
            Some(parent) => root = parent,
            None => break,
        }
    }
    root
}

/// Resolve or reopen the whole discussion, even when the target is a reply. A toggle uses
/// the target's state, matching its Resolve/Reopen button even in a mixed-state file.
pub(super) fn resolve_comment(s: &mut Session, v: &Value) -> CmdResult {
    let id = resolve_comment_target(s, v)?;
    let c = &s.doc.comments[&id];
    let resolved = p::bool(v, "value").unwrap_or(!c.resolved);
    let root = discussion_root(&s.doc, id);
    for id in threads_of(s, [root]) {
        if let Some(c) = s.doc.comments.get_mut(&id) {
            c.resolved = resolved;
        }
    }
    sel_result(s)
}

pub(super) fn delete_comment(s: &mut Session, v: &Value) -> CmdResult {
    validate_comment_id(v)?;
    let ids: Vec<u32> = if p::bool(v, "resolved").unwrap_or(false) {
        // Delete All Resolved Comments (#7818): each resolved comment goes with its replies.
        let resolved: Vec<u32> = s.doc.comments.iter().filter(|(_, c)| c.resolved).map(|(k, _)| *k).collect();
        threads_of(s, resolved)
    } else if p::bool(v, "all").unwrap_or(false) {
        s.doc.comments.keys().copied().collect()
    } else {
        let id = p::u64(v, "id").map(|x| x as u32).or_else(|| comment_at_caret(s)).ok_or_else(|| CmdError::Params("no comment here".into()))?;
        if !s.doc.comments.contains_key(&id) {
            return Err(CmdError::Params("no such comment".into()));
        }
        threads_of(s, [id])
    };
    remove_anchors(s, &ids.iter().copied().collect())?;
    for id in &ids {
        if let Some(c) = s.doc.comments.remove(id) {
            s.doc.parts.remove(&c.part);
        }
    }
    s.clamp_selection();
    Ok(json!({"deleted": ids}))
}

/// Comments in reading order with their anchors: every story the reader sees, in
/// `Document::shown_stories` order (#2289). A comment with no start marker hangs from its end
/// marker, the reference mark a file gives it alone (ISO/IEC 29500-1 §17.13.4.3, §17.13.4.5) or
/// an edit leaves behind, and takes that marker's place in the order. A comment anchored only in
/// a story nothing shows (a removed header) has no anchor and comes last.
pub fn comment_list(s: &Session) -> Vec<(u32, Option<Pos>)> {
    let mut found: Vec<(u32, Option<Pos>)> = Vec::new();
    // The balloons ask every frame; most documents have no comments.
    if s.doc.comments.is_empty() {
        return found;
    }
    let shown = s.doc.shown_stories();
    let mut ends: BTreeMap<u32, Pos> = BTreeMap::new();
    for story in shown.iter().copied() {
        for path in s.doc.para_paths(story) {
            let Some(p) = s.doc.para(story, &path) else { continue };
            for o in p.object_offsets() {
                let at = || Pos { story, path: path.clone(), off: o };
                match p.object_at(o) {
                    Some(InlineObject::CommentStart { id }) => found.push((*id, Some(at()))),
                    Some(InlineObject::CommentEnd { id }) => {
                        ends.entry(*id).or_insert_with(at);
                    }
                    _ => {}
                }
            }
        }
    }
    let mut by_end = false;
    for id in s.doc.comments.keys() {
        if !found.iter().any(|(x, _)| x == id) {
            let at = ends.get(id).cloned();
            by_end |= at.is_some();
            found.push((*id, at));
        }
    }
    if by_end {
        // The list stays in reading order, which Next and Previous Comment rely on.
        let rank: BTreeMap<StoryRef, usize> = shown.into_iter().enumerate().map(|(i, story)| (story, i)).collect();
        found.sort_by(|a, b| match (&a.1, &b.1) {
            (Some(x), Some(y)) => reading_order(&rank, x, y),
            (Some(_), None) => std::cmp::Ordering::Less,
            (None, Some(_)) => std::cmp::Ordering::Greater,
            (None, None) => std::cmp::Ordering::Equal,
        });
    }
    found
}

/// Where `x` comes against `y` in reading order: the story's place in `Document::shown_stories`,
/// then the place in the story.
fn reading_order(rank: &BTreeMap<StoryRef, usize>, x: &Pos, y: &Pos) -> std::cmp::Ordering {
    (rank.get(&x.story), &x.path, x.off).cmp(&(rank.get(&y.story), &y.path, y.off))
}

pub(super) fn list_comments(s: &mut Session, _: &Value) -> CmdResult {
    let list = comment_list(s);
    Ok(Value::Array(
        list.iter()
            .filter_map(|(id, pos)| {
                let c = s.doc.comments.get(id)?;
                Some(json!({
                    "id": id, "author": c.author, "date": c.date, "resolved": c.resolved, "parent": c.parent,
                    "text": s.doc.plain_text(StoryRef::Part(c.part)),
                    "anchor": pos.as_ref().map(pos_json),
                }))
            })
            .collect(),
    ))
}

pub(super) fn nav_comment(s: &mut Session, dir: i32) -> CmdResult {
    let list: Vec<Pos> = comment_list(s).into_iter().filter_map(|(_, p)| p).collect();
    // Reading order: the story's place in `shown_stories`, then the place in the story. Part ids
    // follow creation, not reading, so `Pos` order won't do across stories.
    let rank: BTreeMap<StoryRef, usize> = s.doc.shown_stories().into_iter().enumerate().map(|(i, st)| (st, i)).collect();
    let key = |p: &Pos| rank.get(&p.story).map(|i| (*i, p.path.clone(), p.off));
    let caret = key(&s.sel.focus);
    let t = if dir > 0 {
        list.iter().find(|p| caret.is_some() && key(p) > caret).or(list.first())
    } else {
        list.iter().rev().find(|p| caret.is_some() && key(p) < caret).or(list.last())
    };
    if let Some(p) = t {
        s.sel = Selection::caret(p.clone());
    }
    sel_result(s)
}
