use super::enter_tab::tab_indent_on;
use super::{
    Block, COLUMN_BREAK, CmdResult, NumRef, OBJ, PAGE_BREAK, Pos, Selection, Session, StoryRef, Value, delete_selection, delete_selection_effect,
    sel_result,
};

/// Ordinary text deletion can remove a box anchor while its predecessor still links to it.
/// Splice out removed followers before the session prunes stories. Cuts and tracked edits
/// retain their existing behavior, since their anchors may return or remain in revisions.
pub(in crate::cmd) fn delete_text_selection_effect(s: &mut Session) -> Result<super::super::SelectionDelete, super::super::CmdError> {
    if s.doc.settings.track_changes || !s.doc.parts.values().any(|p| p.kind == wordcraft_doc::PartKind::TextBox) {
        return delete_selection_effect(s);
    }
    let (a, b) = s.sel.ordered();
    if a.story == b.story && a.path == b.path && s.doc.para_at(&a).and_then(|p| p.text.get(a.off..b.off)).is_some_and(|text| !text.contains(OBJ)) {
        return delete_selection_effect(s);
    }
    if !s.doc.parts.values().any(|p| p.kind == wordcraft_doc::PartKind::TextBox && p.body.next.is_some()) {
        return delete_selection_effect(s);
    }
    let before = s.doc.shown_text_boxes();
    let effect = delete_selection_effect(s)?;
    super::super::repair_deleted_text_boxes(s, &before);
    Ok(effect)
}

/// The far edge of a one-symbol check box, seen from outside. Taking just the near marker
/// would leave it in place (the other marker is outside the deletion). Never sweep up extra
/// content, and keep the usual single steps through a pending deletion.
fn adjacent_check_box(p: &wordcraft_doc::Paragraph, caret: usize, backwards: bool) -> Option<usize> {
    use wordcraft_doc::{InlineObject, control::ControlKind};

    let start = if backwards {
        let before_end = p.text.get(..caret)?.strip_suffix(OBJ)?;
        before_end.char_indices().next_back()?.0.checked_sub(OBJ.len_utf8())?
    } else {
        caret
    };
    let InlineObject::ControlStart { control } = p.object_at(start)? else { return None };
    let ControlKind::CheckBox { checked_char, unchecked_char, .. } = control.kind else { return None };
    let mark = start.checked_add(OBJ.len_utf8())?;
    let ch = p.text.get(mark..)?.chars().next()?;
    // A symbol font's character is stored as the font's code or as U+F000 plus that code: the
    // control can name the one and hold the other (as `mark_of` in controls.rs accepts).
    let code = |c: char| match u32::from(c) {
        u @ 0xF020..=0xF0FF => u - 0xF000,
        u => u,
    };
    if ch == OBJ || (code(ch) != code(checked_char) && code(ch) != code(unchecked_char)) || !control.lock.can_edit() {
        return None;
    }
    let end = mark.checked_add(ch.len_utf8())?;
    if !matches!(p.object_at(end), Some(InlineObject::ControlEnd)) || [start, mark, end].iter().any(|&i| p.props_of_char(i).del.is_some()) {
        return None;
    }
    if backwards { Some(start) } else { end.checked_add(OBJ.len_utf8()) }
}

pub(super) fn backspace(s: &mut Session, v: &Value) -> CmdResult {
    let r = backspace_inner(s, v)?;
    crate::cmd::controls::restore_placeholder(s)?;
    // A content control's placeholder is back: typing replaces it, so nothing is carried.
    if s.doc.control_at(&s.sel.focus).is_some_and(|r| r.control.showing_placeholder) {
        s.pending = None;
        s.pending_at = None;
    }
    Ok(r)
}

/// Deletes the selection or the character before the caret. At a paragraph start it removes list
/// numbering while keeping the text position, takes a List Paragraph out of the list, outdents,
/// joins the previous paragraph or moves into a preceding table; the command wrapper restores a
/// content-control placeholder.
/// The first Backspace at a numbered paragraph's start removes the number but keeps the item's
/// indent (Word): the text stays where it was, so the indent becomes the paragraph's own.
fn remove_number(s: &mut Session, f: &Pos, n: NumRef) -> CmdResult {
    let text_at = s.doc.numbering.level(n.num, n.level).map(|l| l.indent);
    let p = s.doc.para_mut(f.story, &f.path)?;
    if p.props.style.as_deref() == Some("ListParagraph") {
        if p.props.indent_left.is_none() && p.props.indent_left_chars.is_none_or(|c| c == 0.0) {
            p.props.indent_left = text_at;
        }
        if p.props.indent_first.is_none() && p.props.indent_first_chars.is_none_or(|c| c == 0.0) {
            p.props.indent_first = Some(0.0);
        }
    }
    p.props.numbering = Some(NumRef { num: 0, level: 0 });
    p.touch();
    sel_result(s)
}

/// The formatting Backspace carries over from the character between `a` and `f` (#6518): only an
/// ordinary character, not an object, field or anchor marker or a page or column break. With Track
/// Changes on it carries too, as in Word: the character stays, marked deleted (or goes, when this
/// author inserted it), and the caret sits before it. Cleaned up the way the caret's own
/// formatting is: no hyperlink, symbol font, note-number style or revision marks, so typed text
/// gets its own insertion mark and never the deletion.
fn deleted_char_props(s: &Session, a: &Pos, f: &Pos) -> Option<wordcraft_doc::props::CharProps> {
    let p = s.doc.para_at(f)?;
    let text = p.text.get(a.off..f.off).filter(|t| !t.is_empty())?;
    if text.contains([OBJ, PAGE_BREAK, COLUMN_BREAK]) {
        return None;
    }
    let mut props = p.props_of_char(a.off).unlinked().without_symbol();
    if matches!(props.style.as_deref(), Some("FootnoteReference" | "EndnoteReference")) {
        props.style = None;
    }
    props.ins = None;
    props.del = None;
    props.fmt_change = None;
    Some(props)
}

fn backspace_inner(s: &mut Session, _: &Value) -> CmdResult {
    s.goal_x = None;
    // Kept for a Backspace that changes nothing, which leaves Word's carried formatting alone.
    let kept = (s.pending.take(), s.pending_at.take());
    if !s.sel.is_collapsed() {
        let effect = delete_text_selection_effect(s)?;
        s.set_ime_edit_outcome(crate::ImeEditOutcome {
            classified: true,
            content_changed: effect.content_changed,
            state_changed: effect.state_changed,
            transformed: false,
            selection_changed: false,
        });
        return sel_result(s);
    }
    let mut f = s.sel.focus.clone();
    let Some(para) = s.doc.para_at(&f) else { return sel_result(s) };
    // Only floating objects before the caret: they are anchors, not characters, so this is the
    // paragraph start and the shape stays (Word).
    let before = para.text.get(..f.off).unwrap_or_default();
    if !before.is_empty()
        && before.chars().all(|c| c == OBJ)
        && para.objects_with_offsets().take_while(|(o, _)| *o < f.off).all(|(_, o)| o.is_marker() || o.is_floating())
    {
        f.off = 0;
    }
    if f.off > 0 {
        let off = adjacent_check_box(para, f.off, true).unwrap_or_else(|| para.backspace_from(f.off));
        let a = Pos { off, ..f.clone() };
        let carried = deleted_char_props(s, &a, &f);
        let (content_changed, state_changed, transformed) = if let Some(start) =
            s.autocap.as_ref().and_then(|c| c.pronoun_before_separator(&a, &f, s.undo_steps_so_far()))
            && matches!(para.text.get(start.off..f.off), Some("I " | "I," | "I." | "I;" | "I:" | "I!" | "I?"))
        {
            // This restores a letter in place. Ordinary typing over a selection removes its link.
            let props = para.props_of_char(start.off);
            let linked_letter = props.link.as_ref().map(|_| props.clone());
            s.sel = Selection { anchor: start.clone(), focus: f.clone() };
            let pending = std::mem::replace(&mut s.pending, linked_letter);
            let effect = crate::cmd::type_text_effect(s, "i");
            s.pending = pending;
            let effect = effect?;
            if let Some(c) = &mut s.autocap {
                c.note_backspace(&start, &f);
            }
            (effect.content_changed, effect.state_changed, true)
        } else {
            if let Some(c) = s.autocap.as_mut() {
                c.note_backspace(&a, &f);
            }
            s.sel = Selection { anchor: a.clone(), focus: f };
            let effect = delete_text_selection_effect(s)?;
            (effect.content_changed, effect.state_changed, false)
        };
        s.set_ime_edit_outcome(crate::ImeEditOutcome { classified: true, content_changed, state_changed, transformed, selection_changed: false });
        // As in Word, text typed next takes the deleted character's formatting until the caret
        // moves (#6518): it applies here only, so whatever puts the caret elsewhere drops it.
        if content_changed && s.sel.is_collapsed() && s.sel.focus == a {
            s.pending_at = carried.as_ref().map(|_| a.clone());
            s.pending = carried;
        }
        return sel_result(s);
    }
    // At the start of a paragraph.
    if let Some(n) = para.props.numbering.filter(|n| n.num != 0) {
        return remove_number(s, &f, n);
    }
    if para.props.style.as_deref() == Some("ListParagraph") {
        // The second one takes it out of the list's indent instead of joining paragraphs.
        crate::cmd::leave_list(s.doc.para_mut(f.story, &f.path)?);
        return sel_result(s);
    }
    if para.props.indent_first.is_some_and(|x| x > 0.0) || para.props.indent_first_chars.is_some_and(|x| x > 0.0) {
        let p = s.doc.para_mut(f.story, &f.path)?;
        p.props.indent_first = Some(0.0);
        p.props.cancel_char_indents(false, false, true);
        p.touch();
        return sel_result(s);
    }
    if tab_indent_on(s) && (para.props.indent_left.is_some_and(|x| x > 0.0) || para.props.indent_left_chars.is_some_and(|x| x > 0.0)) {
        // Set left- and first-indent with tabs and backspaces: the paragraph's own left indent
        // (in points or characters) goes back one tab stop at a time before the paragraphs join.
        return crate::cmd::para::outdent(s, &Value::Null);
    }
    let i = f.path.last();
    if i == 0 {
        // Start of a story or cell: nothing changes, so formatting waiting at the caret (carried
        // from a deleted character, or set there) still applies to the next typed text (Word).
        (s.pending, s.pending_at) = kept;
        return sel_result(s);
    }
    let prev_path = f.path.with_last(i - 1);
    match s.doc.block(f.story, &prev_path) {
        Some(Block::Para(prev)) => {
            let a = Pos { story: f.story, path: prev_path, off: prev.len() };
            // An empty paragraph before a non-empty one takes the latter's formatting (Word).
            if s.doc.settings.track_changes {
                // Tracked: the paragraph mark above is marked deleted (or removed, when this
                // author inserted it) and the caret moves before it, as in Word.
                s.sel = Selection { anchor: a, focus: f };
                delete_selection(s)?;
                return sel_result(s);
            }
            // Joining moves a content control whose start is at the paragraph edge. Check its
            // contents explicitly: the paragraph-mark range itself ends before those contents.
            for control in s.doc.control_ranges(f.story).into_iter().filter(|r| r.start.path == f.path && r.start.off == f.off) {
                crate::cmd::controls::check_edit(s, &control.content_start(), &control.end)?;
            }
            crate::cmd::controls::check_delete(s, &a, &f)?;
            let at = s.doc.delete_range(&a, &f)?;
            s.sel = Selection::caret(at);
        }
        Some(Block::Table(_)) => {
            // Move into the table's last cell. The table is matched by its whole path: a table
            // nested in a cell shares only its first index with the table around it.
            let last = s.doc.para_paths(f.story).into_iter().rfind(|q| q.0.len() > prev_path.0.len() && q.0.starts_with(&prev_path.0));
            if let Some(q) = last {
                let off = s.doc.para(f.story, &q).map(|x| x.len()).unwrap_or(0);
                if s.doc.para_at(&f).is_some_and(|x| x.is_empty()) && s.doc.container(f.story, &f.path).is_some_and(|c| c.len() > i + 1) {
                    s.doc.remove_block(f.story, &f.path)?;
                }
                s.sel = Selection::caret(Pos { story: f.story, path: q, off });
            }
        }
        None => {}
    }
    sel_result(s)
}

pub(super) fn delete(s: &mut Session, v: &Value) -> CmdResult {
    let r = delete_inner(s, v)?;
    crate::cmd::controls::restore_placeholder(s)?;
    Ok(r)
}

/// Deletes the selection or the character after the caret, joins the next paragraph, handles a
/// following table and removes a trailing section break; tracked changes keep their marks.
fn delete_inner(s: &mut Session, _: &Value) -> CmdResult {
    s.goal_x = None;
    s.pending = None;
    if !s.sel.is_collapsed() {
        let effect = delete_text_selection_effect(s)?;
        s.set_ime_edit_outcome(crate::ImeEditOutcome {
            classified: true,
            content_changed: effect.content_changed,
            state_changed: effect.state_changed,
            transformed: false,
            selection_changed: false,
        });
        return sel_result(s);
    }
    let f = s.sel.focus.clone();
    let Some(para) = s.doc.para_at(&f) else { return sel_result(s) };
    let len = para.len();
    if f.off < len {
        let off = adjacent_check_box(para, f.off, false).unwrap_or_else(|| para.next_boundary(f.off));
        let b = Pos { off, ..f.clone() };
        let selected_bytes = b.off.saturating_sub(f.off);
        s.sel = Selection { anchor: f, focus: b };
        let effect = delete_text_selection_effect(s)?;
        if s.doc.settings.track_changes
            && let Some(para) = s.doc.para_at(&effect.at)
        {
            // Step over the bytes kept as tracked deletions. Bytes removed from the
            // current author's insertions no longer count toward the caret position.
            let removed_bytes = len.saturating_sub(para.len());
            let retained_bytes = selected_bytes.saturating_sub(removed_bytes);
            s.sel = Selection::caret(Pos { off: effect.at.off + retained_bytes, ..effect.at.clone() });
        }
        s.set_ime_edit_outcome(crate::ImeEditOutcome {
            classified: true,
            content_changed: effect.content_changed,
            state_changed: effect.state_changed,
            transformed: false,
            selection_changed: false,
        });
        return sel_result(s);
    }
    // At the end: join with the next paragraph in the same container.
    let next = f.path.with_last(f.path.last() + 1);
    if let Some(Block::Para(_)) = s.doc.block(f.story, &next) {
        let b = Pos { story: f.story, path: next, off: 0 };
        if s.doc.settings.track_changes {
            // Tracked: the paragraph mark is marked deleted (or removed, when this author
            // inserted it). A mark left in place as a deletion is stepped over, as in Word.
            let blocks = s.doc.container(f.story, &f.path).map(|c| c.len());
            s.sel = Selection { anchor: f.clone(), focus: b.clone() };
            delete_selection(s)?;
            if s.doc.container(f.story, &f.path).map(|c| c.len()) == blocks && s.doc.para_at(&f).is_some_and(|p| p.mark.del.is_some()) {
                s.sel = Selection::caret(b);
            }
            return sel_result(s);
        }
        let at = s.doc.delete_range(&f, &b)?;
        s.sel = Selection::caret(at);
    } else if let Some(Block::Table(_)) = s.doc.block(f.story, &next) {
        // An empty paragraph before a table is removed; else nothing.
        if para.is_empty() && f.path.last() > 0 {
            s.doc.remove_block(f.story, &f.path)?;
            let mut path = next.0.clone();
            if let Some(l) = path.last_mut() {
                *l -= 1;
            }
            path.extend([0, 0, 0]);
            s.sel = Selection::caret(Pos { story: f.story, path: wordcraft_doc::Path(path), off: 0 });
        }
    } else if f.story == StoryRef::Body && f.path.0.len() == 1 && !s.doc.settings.track_changes {
        // The last paragraph: no paragraph to join, but a section break on its mark (the last
        // section then holds no paragraph) still goes, as in Word (#2127).
        s.doc.remove_section_break(f.path.last());
    }
    sel_result(s)
}

pub(super) fn delete_word_back(s: &mut Session, v: &Value) -> CmdResult {
    if !s.sel.is_collapsed() {
        return backspace(s, v);
    }
    let f = s.sel.focus.clone();
    let Some(para) = s.doc.para_at(&f) else { return sel_result(s) };
    if f.off == 0 {
        return backspace(s, v);
    }
    let a = Pos { off: para.word_start(f.off), ..f.clone() };
    // Formatting a Backspace just carried over belongs to that deletion, not this one.
    s.pending = None;
    s.pending_at = None;
    s.sel = Selection { anchor: a, focus: f };
    delete_text_selection_effect(s)?;
    crate::cmd::controls::restore_placeholder(s)?;
    sel_result(s)
}

pub(super) fn delete_word_fwd(s: &mut Session, v: &Value) -> CmdResult {
    if !s.sel.is_collapsed() {
        return delete(s, v);
    }
    let f = s.sel.focus.clone();
    let Some(para) = s.doc.para_at(&f) else { return sel_result(s) };
    if f.off >= para.len() {
        return delete(s, v);
    }
    let len = para.len();
    let b = Pos { off: para.word_end(f.off), ..f.clone() };
    let selected_bytes = b.off.saturating_sub(f.off);
    s.sel = Selection { anchor: f, focus: b };
    let effect = delete_text_selection_effect(s)?;
    if s.doc.settings.track_changes
        && let Some(para) = s.doc.para_at(&effect.at)
    {
        // Step over bytes retained as tracked deletions. Current-author insertions are removed
        // outright, so they do not contribute to the resulting caret offset.
        let removed_bytes = len.saturating_sub(para.len());
        let retained_bytes = selected_bytes.saturating_sub(removed_bytes);
        s.sel = Selection::caret(Pos { off: effect.at.off + retained_bytes, ..effect.at.clone() });
    }
    crate::cmd::controls::restore_placeholder(s)?;
    sel_result(s)
}

/// Delete to the current sentence start, or the preceding sentence when exactly at its boundary.
/// Sentence boundaries match Select Sentence. Never remove a paragraph or cell boundary.
pub(super) fn delete_sentence_back(s: &mut Session, v: &Value) -> CmdResult {
    if !s.sel.is_collapsed() {
        return backspace(s, v);
    }
    let mut f = s.sel.focus.clone();
    let Some(para) = s.doc.para_at(&f) else { return sel_result(s) };
    f.off = para.clamp(f.off);
    let Some((previous, _)) = para.text.get(..f.off).and_then(|text| text.char_indices().next_back()) else { return sel_result(s) };
    let start = para.sentence_at(previous).0;
    s.sel = Selection { anchor: Pos { off: start, ..f.clone() }, focus: f };
    delete_text_selection_effect(s)?;
    crate::cmd::controls::restore_placeholder(s)?;
    sel_result(s)
}
