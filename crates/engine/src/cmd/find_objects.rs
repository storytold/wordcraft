//! Replace: the objects in found text that `^&` or a group puts back (#11889).
//!
//! The replacement is text, in which an object's character stands for a footnote mark, a picture, a
//! field, one end of a bookmark and so on. Text goes in without those characters, so the search notes
//! which object each one stands for ([`carried`]), and the replace puts them back into the new text
//! ([`put_back`]).

use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;

use wordcraft_doc::para::OBJ;
use wordcraft_doc::{CharProps, ControlRange, Document, InlineObject, Pos};

use super::find_pattern::Piece;
use crate::{CmdError, Session};

/// An object that a replacement puts back.
pub(crate) struct Carried {
    /// Which of the replacement's object characters it is, counted from 0.
    nth: usize,
    obj: InlineObject,
    props: CharProps,
}

/// What to tell the user about matches that Replace left alone ([`carried`] returned `None`).
pub(crate) fn left_alone(n: usize) -> String {
    format!("{n} left as found: replacing would take apart a field, content control, bookmark, comment, editable range or linked text boxes.")
}

/// For each object character in a replacement made of `pieces`, in order: where in the searched
/// text `hay` the object it stands for is, or `None` for a character that was typed or pasted.
/// `found` is the match and `group(n)` a group's range. This walks the pieces as
/// `find_pattern::expand` does.
pub(crate) fn sources(
    pieces: &[Piece],
    hay: &str,
    found: Range<usize>,
    group: &dyn Fn(usize) -> Option<Range<usize>>,
    clip: &str,
) -> Vec<Option<usize>> {
    let mut out = Vec::new();
    for piece in pieces {
        let (text, at) = match piece {
            Piece::Lit(t) => (t.as_str(), None),
            Piece::Clip => (clip, None),
            Piece::Found => (hay.get(found.clone()).unwrap_or(""), Some(found.start)),
            Piece::Group(n) => match group(*n) {
                Some(r) => (hay.get(r.clone()).unwrap_or(""), Some(r.start)),
                None => continue,
            },
            Piece::Named(_) | Piece::Quote(_) => continue,
        };
        out.extend(text.match_indices(OBJ).map(|(i, _)| at.map(|at| at + i)));
    }
    out
}

/// A second copy of the text may bring this object again. A note, a comment, a bookmark, a content
/// control and a text box are what they are once: a second copy of the text comes without them.
/// The two ends of a field repeat together ([`carried`]).
fn repeats(obj: &InlineObject) -> bool {
    match obj {
        InlineObject::Image { .. }
        | InlineObject::Graphic { .. }
        | InlineObject::Field { .. }
        | InlineObject::Equation { .. }
        | InlineObject::Ruby { .. }
        | InlineObject::PositionalTab { .. } => true,
        InlineObject::Shape { .. } | InlineObject::Group { .. } => obj.text_boxes().is_empty(),
        _ => false,
    }
}

/// The ends of the ranges a file keeps with no mark of who inserted or deleted them: with Track
/// Changes on they stay with the struck-out text ([`carried`]).
fn untracked(obj: &InlineObject) -> bool {
    matches!(
        obj,
        InlineObject::BookmarkStart { .. }
            | InlineObject::BookmarkEnd { .. }
            | InlineObject::CommentStart { .. }
            | InlineObject::CommentEnd { .. }
            | InlineObject::PermStart { .. }
            | InlineObject::PermEnd { .. }
            | InlineObject::ControlStart { .. }
            | InlineObject::ControlEnd
    )
}

/// The two ends of a field or a content control, which nest.
fn nests(obj: &InlineObject) -> bool {
    matches!(obj, InlineObject::FieldStart { .. } | InlineObject::FieldEnd | InlineObject::ControlStart { .. } | InlineObject::ControlEnd)
}

/// The objects the replacement of the match `a..b` puts back: `from` says for each of its object
/// characters where the object stands in the match ([`sources`], as positions).
///
/// `None` when the replacement would take a range apart: one end of a field, content control,
/// bookmark, comment or editable range put back and the other deleted, or the ends out of order.
/// Also for a text box that is linked to another: taking it out of the text, even for a moment,
/// rearranges the text of its chain. Replace leaves such a match alone and says so.
///
/// `controls` holds the story's content controls once one is needed. A content control marker
/// whose other end is outside the match is not carried: the deletion leaves it where it is.
///
/// With Track Changes on, the ends of bookmarks, comments, editable ranges and content controls
/// are not carried ([`untracked`]): they stay with the struck-out text, as in Word. A file keeps
/// them with no mark of who inserted or deleted them, so a copy in the insertion would stand
/// beside the struck-out one for good once the document is saved and opened again: two bookmarks
/// of one name, a comment listed twice, and neither Accept nor Reject taking one away.
pub(crate) fn carried(doc: &Document, a: &Pos, b: &Pos, from: Vec<Option<Pos>>, controls: &mut Option<Vec<ControlRange>>) -> Option<Vec<Carried>> {
    if from.is_empty() {
        return Some(Vec::new());
    }
    // The objects of the match, in document order.
    let mut found: BTreeMap<Pos, (&InlineObject, &CharProps)> = BTreeMap::new();
    for path in doc.paths_between(a, b) {
        let Some(p) = doc.para(a.story, &path) else { continue };
        let lo = if path == a.path { a.off } else { 0 };
        let hi = if path == b.path { b.off } else { p.len() };
        let mut runs = p.run_ranges().peekable();
        for (off, obj) in p.objects_with_offsets().filter(|(off, _)| (lo..hi).contains(off)) {
            while runs.next_if(|(r, _)| r.end <= off).is_some() {}
            let props = runs.peek().map_or(&p.mark, |(_, c)| *c);
            found.insert(Pos { story: a.story, path: path.clone(), off }, (obj, props));
        }
    }
    // Ranges with both ends in the match, as (start, end).
    let mut pairs: Vec<(&Pos, &Pos)> = Vec::new();
    let mut open_fields = Vec::new();
    // Each whole field's start, by its end.
    let mut fields: BTreeMap<&Pos, &Pos> = BTreeMap::new();
    let mut named: BTreeMap<(u8, &str, u32), &Pos> = BTreeMap::new();
    for (pos, (obj, _)) in &found {
        match obj {
            InlineObject::FieldStart { .. } => open_fields.push(pos),
            InlineObject::FieldEnd => {
                if let Some(start) = open_fields.pop() {
                    pairs.push((start, pos));
                    fields.insert(pos, start);
                }
            }
            InlineObject::BookmarkStart { name } => {
                named.insert((0, name.as_str(), 0), pos);
            }
            InlineObject::BookmarkEnd { name } => pairs.extend(named.remove(&(0, name.as_str(), 0)).map(|start| (start, pos))),
            InlineObject::CommentStart { id } => {
                named.insert((1, "", *id), pos);
            }
            InlineObject::CommentEnd { id } => pairs.extend(named.remove(&(1, "", *id)).map(|start| (start, pos))),
            InlineObject::PermStart { id, .. } => {
                named.insert((2, "", *id), pos);
            }
            InlineObject::PermEnd { id } => pairs.extend(named.remove(&(2, "", *id)).map(|start| (start, pos))),
            _ => {}
        }
    }
    let field_starts: BTreeSet<&Pos> = fields.values().copied().collect();
    // Whole content controls in the match. The deletion takes these along, and leaves the markers
    // of all others, unless it is tracked.
    let mut whole: BTreeSet<&Pos> = BTreeSet::new();
    if found.values().any(|(obj, _)| matches!(obj, InlineObject::ControlStart { .. } | InlineObject::ControlEnd)) {
        for r in controls.get_or_insert_with(|| doc.control_ranges(a.story)).iter() {
            if let (Some((start, _)), Some((end, _))) = (found.get_key_value(&r.start), found.get_key_value(&r.end)) {
                whole.extend([start, end]);
                pairs.push((start, end));
            }
        }
    }
    let mut out = Vec::new();
    // Where each object of the match first stands in the replacement.
    let mut placed: BTreeMap<&Pos, usize> = BTreeMap::new();
    let mut last_nested = None;
    // The ends of whole fields as the replacement has them, each with its place in `out` and
    // whether it is a second copy.
    let mut field_ends: Vec<(&Pos, usize, bool)> = Vec::new();
    for (nth, pos) in from.iter().enumerate() {
        let Some((pos, (obj, props))) = pos.as_ref().and_then(|pos| found.get_key_value(pos)) else { continue };
        let boxes = obj.text_boxes();
        if !boxes.is_empty() && doc.text_box_chains().iter().flatten().any(|id| boxes.contains(id)) {
            return None;
        }
        if doc.settings.track_changes && untracked(obj) {
            continue;
        }
        if !whole.contains(pos) && matches!(obj, InlineObject::ControlStart { .. } | InlineObject::ControlEnd) {
            continue;
        }
        let whole_field = fields.contains_key(pos) || field_starts.contains(pos);
        let again = placed.contains_key(pos);
        if whole_field {
            field_ends.push((pos, out.len(), again));
        }
        if again {
            if !repeats(obj) && !whole_field {
                continue;
            }
        } else {
            placed.insert(pos, out.len());
            if nests(obj) {
                // Fields and content controls nest, so their ends keep the order they have.
                if last_nested.is_some_and(|last| last > pos) {
                    return None;
                }
                last_nested = Some(pos);
            }
        }
        out.push(Carried { nth, obj: (*obj).clone(), props: (*props).clone() });
    }
    let whole_or_gone = pairs.iter().all(|(start, end)| match (placed.get(start), placed.get(end)) {
        (Some(start), Some(end)) => start < end,
        (None, None) => true,
        _ => false,
    });
    if !whole_or_gone {
        return None;
    }
    // A second copy of a field comes with both its ends, each start before its end. Should the
    // copies not make whole fields, they come as text.
    let mut open = Vec::new();
    let closed = field_ends.iter().all(|(pos, ..)| match fields.get(pos) {
        Some(start) => open.pop() == Some(*start),
        None => {
            open.push(*pos);
            true
        }
    });
    if !(closed && open.is_empty()) {
        let copies: BTreeSet<usize> = field_ends.iter().filter(|(.., again)| *again).map(|(_, at, _)| *at).collect();
        let mut at = 0;
        out.retain(|_| {
            at += 1;
            !copies.contains(&(at - 1))
        });
    }
    Some(out)
}

/// Put `carried` into the replacement `with`, which went in as text and ends at `end`: each object
/// where its character stands in `with`. With Track Changes on they are part of the insertion
/// `ins`, the revision the text went in with. Returns where the replacement ends now.
pub(crate) fn put_back(s: &mut Session, with: &str, carried: Vec<Carried>, end: Pos, ins: Option<u32>) -> Result<Pos, CmdError> {
    if carried.is_empty() {
        return Ok(end);
    }
    // Each paragraph's part of the replacement: its text as it went in, and how much text stands
    // before each of its object characters.
    let parts: Vec<(String, Vec<usize>)> = with
        .split(['\r', '\u{2029}'])
        .map(|part| {
            let before = part.match_indices(OBJ).enumerate().map(|(k, (i, _))| i - k * OBJ.len_utf8()).collect();
            (part.replace(OBJ, ""), before)
        })
        .collect();
    // Where each part starts: the last one ends at `end`, the others end their paragraphs.
    let last = parts.len() - 1;
    let starts: Option<Vec<Pos>> = parts
        .iter()
        .enumerate()
        .map(|(j, (text, _))| {
            let path = end.path.with_last(end.path.last().checked_sub(last - j)?);
            let p = s.doc.para(end.story, &path)?;
            let off = if j == last { end.off } else { p.len() }.checked_sub(text.len())?;
            (p.text.get(off..off + text.len()) == Some(text.as_str())).then_some(Pos { story: end.story, path, off })
        })
        .collect();
    // Each object character of `with`: its part and the text before it there.
    let mut places = parts.iter().enumerate().flat_map(|(j, (_, before))| before.iter().map(move |off| (j, *off)));
    // How many objects each part has got so far.
    let mut put = vec![0; parts.len()];
    let mut end = end;
    let mut nth = 0;
    for c in carried {
        let place = places.by_ref().nth(c.nth.saturating_sub(nth));
        nth = c.nth + 1;
        let mut props = c.props;
        if let Some(ins) = ins {
            (props.ins, props.del, props.fmt_change) = (Some(ins), None, None);
        }
        let start = place.and_then(|(j, off)| Some((j, off, starts.as_ref()?.get(j)?)));
        let at = match start {
            Some((j, off, start)) => {
                let before = put.get_mut(j).map_or(0, |n| std::mem::replace(n, *n + 1));
                Pos { off: start.off + off + before * OBJ.len_utf8(), ..start.clone() }
            }
            // Should the text not stand where it is expected, the objects go behind it: never lost.
            None => end.clone(),
        };
        s.doc.insert_object(&at, c.obj, &props)?;
        if at.path == end.path {
            end.off += OBJ.len_utf8();
        }
    }
    Ok(end)
}
