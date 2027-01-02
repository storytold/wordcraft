//! Working with fields like Word's field keys: show codes instead of results (Alt+F9, Shift+F9),
//! edit a field's code, unlink a field to plain text (Ctrl+Shift+F9), lock and unlock it against
//! updates (Ctrl+F11, Ctrl+Shift+F11) and move from field to field (Alt+F1, Shift+F11 / Alt+Shift+F1; F11 is full screen, #980).
//!
//! Two kinds of field are handled: a simple field ([`InlineObject::Field`], one object whose result
//! is cached text) and a range field ([`InlineObject::FieldStart`] … [`InlineObject::FieldEnd`],
//! whose result is the ordinary content between the markers, e.g. a Zotero citation). Showing the
//! code instead of the result applies to simple fields; range fields keep showing their result.

use serde_json::{Value, json};
use wordcraft_doc::para::{InlineObject, OBJ};
use wordcraft_doc::{Pos, StoryRef};

use super::sel_result;
use crate::{CmdError, CmdResult, CommandSpec, Selection, Session, p};

/// Longest field code accepted.
const MAX_CODE: usize = 4096;

pub fn specs() -> Vec<CommandSpec> {
    vec![
        CommandSpec::new("view.fieldCodes", "Field Codes", "View › Show", |s, v| {
            s.view.field_codes = p::bool(v, "value").unwrap_or(!s.view.field_codes);
            s.relayout();
            Ok(json!({"value": s.view.field_codes}))
        })
        .key("Alt+F9")
        .params(r#"{"value"?: bool}"#)
        .pure(),
        CommandSpec::new("fields.toggleCode", "Toggle Field Codes", "Insert › Text › Quick Parts", toggle_code).key("Shift+F9"),
        CommandSpec::new("fields.setCode", "Edit Field Code", "Insert › Text › Quick Parts", set_code).params(r#"{"code": string}"#),
        CommandSpec::new("fields.unlink", "Unlink Fields", "Insert › Text › Quick Parts", unlink).key("Mod+Shift+F9"),
        CommandSpec::new("fields.lock", "Lock Fields", "Insert › Text › Quick Parts", |s, _| set_locked(s, true)).key("Mod+F11"),
        CommandSpec::new("fields.unlock", "Unlock Fields", "Insert › Text › Quick Parts", |s, _| set_locked(s, false)).key("Mod+Shift+F11"),
        CommandSpec::new("fields.next", "Next Field", "Insert › Text › Quick Parts", |s, _| go(s, true)).key("Alt+F1").pure(),
        CommandSpec::new("fields.previous", "Previous Field", "Insert › Text › Quick Parts", |s, _| go(s, false))
            .key("Shift+F11 / Alt+Shift+F1")
            .pure(),
        CommandSpec::new("fields.selected", "Selected Fields", "Insert › Text › Quick Parts", |s, _| {
            Ok(Value::Array(selected(s).iter().map(|f| f.json()).collect()))
        })
        .pure(),
    ]
}

/// A field in the document: where its object (or start marker) is, and for a range field where
/// its end marker is.
#[derive(Clone, Debug, PartialEq)]
pub struct FieldAt {
    pub at: Pos,
    /// The `FieldEnd` of a range field; `None` for a simple field.
    pub end: Option<Pos>,
    pub instr: String,
    pub locked: bool,
    /// Simple fields: shows its code instead of its result (relative to View › Field Codes).
    pub code: bool,
}

impl FieldAt {
    fn json(&self) -> Value {
        json!({
            "pos": super::pos_json(&self.at),
            "instr": self.instr,
            "locked": self.locked,
            "range": self.end.is_some(),
            "code": self.code,
        })
    }
}

/// Every field of a story in document order: simple fields and range fields (by their start).
pub fn story_fields(s: &Session, story: StoryRef) -> Vec<FieldAt> {
    let mut out = Vec::new();
    for path in s.doc.para_paths(story) {
        let Some(para) = s.doc.para(story, &path) else { continue };
        for off in para.object_offsets() {
            if let Some(InlineObject::Field { instr, locked, code, .. }) = para.object_at(off) {
                out.push(FieldAt { at: Pos::new(story, path.clone(), off), end: None, instr: instr.clone(), locked: *locked, code: *code });
            }
        }
    }
    for r in s.doc.field_ranges(story) {
        out.push(FieldAt { at: r.start, end: Some(r.end), instr: r.instr, locked: r.locked, code: false });
    }
    out.sort_by(|a, b| a.at.cmp(&b.at));
    out
}

/// The fields the selection holds: every field starting inside it; with a caret (or a selection
/// holding none), the simple field right after or right before the caret, else the innermost
/// range field around it.
pub fn selected(s: &Session) -> Vec<FieldAt> {
    let (a, b) = s.sel.ordered();
    let all = story_fields(s, a.story);
    if a != b {
        let inside: Vec<FieldAt> = all.iter().filter(|f| f.at >= a && f.at < b).cloned().collect();
        if !inside.is_empty() {
            return inside;
        }
    }
    let width = OBJ.len_utf8();
    let simple = |off: usize| all.iter().find(|f| f.end.is_none() && f.at.path == a.path && f.at.off == off).cloned();
    if let Some(f) = simple(a.off).or_else(|| a.off.checked_sub(width).and_then(simple)) {
        return vec![f];
    }
    // The innermost range field around the caret: the last-starting one that contains it.
    all.into_iter().rfind(|f| f.end.as_ref().is_some_and(|e| f.at < a && a <= *e)).into_iter().collect()
}

fn none_selected() -> CmdError {
    CmdError::Failed("there is no field in the selection".into())
}

/// Change the object a field's position names (the simple field or the range field's start).
fn with_field(s: &mut Session, at: &Pos, f: impl FnOnce(&mut InlineObject)) -> Result<(), CmdError> {
    let para = s.doc.para_mut(at.story, &at.path)?;
    if let Some(o) = para.object_at_mut(at.off) {
        f(o);
    }
    para.touch();
    Ok(())
}

/// Shift+F9: the selected simple fields switch between showing their code and their result.
fn toggle_code(s: &mut Session, _: &Value) -> CmdResult {
    let fields: Vec<FieldAt> = selected(s).into_iter().filter(|f| f.end.is_none()).collect();
    if fields.is_empty() {
        return Err(none_selected());
    }
    for f in &fields {
        with_field(s, &f.at, |o| {
            if let InlineObject::Field { code, .. } = o {
                *code = !*code;
            }
        })?;
    }
    Ok(json!({"fields": fields.len()}))
}

/// Selected simple fields show their results again (after F9).
pub fn show_results(s: &mut Session) -> Result<(), CmdError> {
    for f in selected(s).into_iter().filter(|f| f.code) {
        with_field(s, &f.at, |o| {
            if let InlineObject::Field { code, .. } = o {
                *code = false;
            }
        })?;
    }
    Ok(())
}

/// Set the selected field's code (the first one, when several are selected), then update fields
/// so its result follows.
fn set_code(s: &mut Session, v: &Value) -> CmdResult {
    let code = p::req_str(v, "code")?.trim().to_string();
    if code.is_empty() || code.len() > MAX_CODE || code.contains(OBJ) {
        return Err(CmdError::Params("`code` must be non-empty, at most 4096 UTF-8 bytes, and contain no U+FFFC object markers".into()));
    }
    let Some(f) = selected(s).into_iter().next() else { return Err(none_selected()) };
    with_field(s, &f.at, |o| match o {
        InlineObject::Field { instr, .. } | InlineObject::FieldStart { instr, .. } => *instr = code.clone(),
        _ => {}
    })?;
    super::references::update_fields(s)?;
    Ok(json!({"instr": code}))
}

/// Ctrl+F11 / Ctrl+Shift+F11: lock or unlock the selected fields (a locked field keeps its result
/// when fields update). A page number, page total or section number is drawn from the page it
/// lands on while unlocked, whatever is stored: locking it stores what it shows now, the result
/// it keeps from then on. Its lock decides what it shows, the stored result or the page's, here
/// or on another page that repeats it: in a content control whose contents can't be edited it is
/// neither locked nor unlocked. Storing a result that differs from the one in the file is refused
/// as well while the document tracks changes: the new result would replace the stored one with
/// no revision to accept or reject. A field that stores what it shows already locks there, since
/// only its lock changes.
fn set_locked(s: &mut Session, value: bool) -> CmdResult {
    let fields = selected(s);
    if fields.is_empty() {
        return Err(none_selected());
    }
    let width = OBJ.len_utf8();
    for f in fields.iter().filter(|f| f.end.is_none() && f.locked != value && wordcraft_layout::fields::keeps_locked_result(&f.instr)) {
        super::controls::check_edit(s, &f.at, &Pos { off: f.at.off.saturating_add(width), ..f.at.clone() })?;
    }
    let page_field = |f: &&FieldAt| value && !f.locked && f.end.is_none() && wordcraft_layout::fields::keeps_locked_result(&f.instr);
    let kept: Vec<FieldAt> = fields.iter().filter(page_field).cloned().collect();
    let texts: Vec<(Pos, String)> = kept.iter().map(|f| f.at.clone()).zip(shown_texts(s, &kept)?).collect();
    // Every result to store is checked before any field changes: all of them lock, or none.
    for (at, shown) in &texts {
        let stored = matches!(s.doc.para_at(at).and_then(|p| p.object_at(at.off)), Some(InlineObject::Field { result, .. }) if result == shown);
        if stored {
            continue;
        }
        // Tracking is on here too where the document's protection enforces it.
        if s.doc.settings.track_changes {
            return Err(CmdError::Disabled(
                "the document tracks changes: locking this field would change its stored result without a tracked change".into(),
            ));
        }
    }
    let mut texts = texts.into_iter().peekable();
    for f in &fields {
        let shown = texts.next_if(|(at, _)| *at == f.at).map(|(_, text)| text);
        with_field(s, &f.at, |o| match o {
            InlineObject::Field { locked, result, .. } => {
                *locked = value;
                if let Some(shown) = shown {
                    *result = shown;
                }
            }
            InlineObject::FieldStart { locked, .. } => *locked = value,
            _ => {}
        })?;
    }
    Ok(json!({"fields": fields.len(), "locked": value}))
}

/// The text each of the simple fields `fields` shows as its result now. A field whose text comes
/// from the page it lands on is read from the pages as they are laid out, so it is what layout
/// draws: the field's own section's number and pages where sections share a page, the page a
/// repeated header or footer is being edited on, the page of a header's `PAGEREF` bookmark.
fn shown_texts(s: &mut Session, fields: &[FieldAt]) -> Result<Vec<String>, CmdError> {
    let paged = |f: &&FieldAt| !f.locked && wordcraft_layout::fields::keeps_locked_result(&f.instr);
    // Each section's pages, counted once for all the fields, and only when one of them asks.
    let mut section_pages = None;
    if !fields.iter().any(|f| paged(&f)) {
        return Ok(fields.iter().map(|f| field_text(s, f, None, &mut section_pages)).collect());
    }
    // The pages show a field's code in place of its result where codes show (View › Field Codes,
    // or the field's own switch): those are laid out showing results meanwhile, as a revision of
    // its own so that these pages are not taken for the document's.
    let codes = std::mem::take(&mut s.view.field_codes);
    let coded: Vec<&FieldAt> = fields.iter().filter(paged).filter(|f| f.code).collect();
    let show_code = |s: &mut Session, value: bool| {
        coded.iter().try_for_each(|f| {
            with_field(s, &f.at, |o| {
                if let InlineObject::Field { code, .. } = o {
                    *code = value;
                }
            })
        })
    };
    let hidden = show_code(s, false);
    if !coded.is_empty() {
        s.touch();
    }
    let hint = s.page_hint;
    let l = s.page_layout();
    let texts = fields.iter().map(|f| field_text(s, f, paged(&f).then(|| l.shown_at(&f.at, hint)).flatten(), &mut section_pages)).collect();
    let restored = show_code(s, true);
    if !coded.is_empty() {
        s.touch();
    }
    s.view.field_codes = codes;
    hidden.and(restored)?;
    Ok(texts)
}

/// The text a simple field shows as its result: `drawn`, what layout draws for it, when it has
/// that; else worked out here from where the field is in the document (a page field in hidden
/// text is not drawn): the page its place in its paragraph is on, and its own section.
/// `section_pages` keeps each section's pages from one field to the next, counted for the first
/// `SECTIONPAGES` that needs them: the fields are all read from the same pages.
fn field_text(s: &mut Session, f: &FieldAt, drawn: Option<&str>, section_pages: &mut Option<Vec<u32>>) -> String {
    let Some(InlineObject::Field { instr, result, locked, .. }) = s.doc.para_at(&f.at).and_then(|p| p.object_at(f.at.off)).cloned() else {
        return String::new();
    };
    if locked && wordcraft_layout::fields::keeps_locked_result(&instr) {
        return result;
    }
    if let Some(drawn) = drawn {
        return drawn.to_string();
    }
    let hint = s.page_hint;
    let l = s.page_layout();
    let page = l.caret_on(&f.at, hint).and_then(|c| l.pages.get(c.page));
    // A body field is in the section its paragraph is in, whichever section the page starts in,
    // and its page number is written that section's way; a header's, footer's or note's goes
    // with the page it is shown on.
    let section = match (f.at.story, f.at.path.0.first()) {
        (StoryRef::Body, Some(&block)) => Some(s.doc.section_index_of(block as usize)),
        _ => page.map(|p| p.section),
    };
    let pages = u32::try_from(l.pages.len()).unwrap_or(u32::MAX);
    let page_format = section.and_then(|si| s.doc.sections().get(si).map(|(_, sec)| sec.page_num_format)).unwrap_or_default();
    let (fn_name, fn_path) = s.resolved_filenames();
    // Counting a section's pages walks every page: only `SECTIONPAGES` shows the count.
    let counted = wordcraft_layout::fields::field_name(&instr) == "SECTIONPAGES";
    let in_section = section.filter(|_| counted).map(|si| section_pages.get_or_insert_with(|| l.section_pages(&s.doc)).get(si).copied().unwrap_or(1));
    let ctx = wordcraft_layout::fields::FieldCtx {
        page: page.map(|p| p.number).unwrap_or(1),
        page_format,
        pages,
        section_pages: in_section.unwrap_or(pages),
        section: section.map_or(1, |si| u32::try_from(si + 1).unwrap_or(u32::MAX)),
        title: s.doc.core.title.as_str().into(),
        author: s.doc.core.creator.as_str().into(),
        filename: fn_name.into(),
        filepath: fn_path.into(),
        ..Default::default()
    };
    wordcraft_layout::fields::field_text(&instr, &result, &ctx).0
}

/// Ctrl+Shift+F9: replace the selected fields with what they show (a simple field becomes its
/// result text; a range field loses its markers and keeps its content).
fn unlink(s: &mut Session, _: &Value) -> CmdResult {
    let fields = selected(s);
    if fields.is_empty() {
        return Err(none_selected());
    }
    // Unlinking rewrites the field into text: refused in content locked against editing.
    // Not tracked (Word doesn't track it either); the result stays as ordinary text.
    let width = OBJ.len_utf8();
    for f in &fields {
        let end = f.end.as_ref().unwrap_or(&f.at);
        let end = Pos { off: end.off.saturating_add(width), ..end.clone() };
        super::controls::check_edit(s, &f.at, &end)?;
    }
    let simple: Vec<FieldAt> = fields.iter().filter(|f| f.end.is_none()).cloned().collect();
    let mut shown = shown_texts(s, &simple)?.into_iter();
    let texts: Vec<String> = fields.iter().map(|f| if f.end.is_none() { shown.next().unwrap_or_default() } else { String::new() }).collect();
    // Markers to remove and text to put in their place, last first so earlier positions hold.
    let mut edits: Vec<(Pos, String)> = Vec::new();
    for (f, t) in fields.iter().zip(texts) {
        if let Some(end) = &f.end {
            edits.push((end.clone(), String::new()));
        }
        edits.push((f.at.clone(), t));
    }
    edits.sort_by(|a, b| b.0.cmp(&a.0));
    edits.dedup_by(|a, b| a.0 == b.0);
    for (at, text) in &edits {
        let para = s.doc.para_mut(at.story, &at.path)?;
        if para.object_at(at.off).is_none() {
            continue;
        }
        let props = para.props_of_char(at.off).clone();
        para.delete(at.off, at.off + width)?;
        para.insert_text(at.off, text, &props)?;
    }
    s.clamp_selection();
    Ok(json!({"fields": fields.len()}))
}

/// Alt+F1 / Shift+F11: select the next or previous field in the story (wrapping around).
fn go(s: &mut Session, forward: bool) -> CmdResult {
    let (a, _) = s.sel.ordered();
    let all = story_fields(s, a.story);
    let target = if forward {
        let after = |f: &&FieldAt| if s.sel.is_collapsed() { f.at >= a } else { f.at > a };
        all.iter().find(after).or(all.first())
    } else {
        all.iter().rev().find(|f| f.at < a).or(all.last())
    };
    let Some(f) = target else { return Err(CmdError::Failed("the document has no fields".into())) };
    let width = OBJ.len_utf8();
    let end = match &f.end {
        Some(e) => Pos { off: e.off + width, ..e.clone() },
        None => Pos { off: f.at.off + width, ..f.at.clone() },
    };
    s.sel = Selection { anchor: f.at.clone(), focus: end };
    sel_result(s)
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use wordcraft_doc::para::InlineObject;

    use crate::Session;

    fn session_with_fields() -> Session {
        let mut s = Session::new(wordcraft_doc::Document::new());
        s.run("text.insert", &json!({"text": "Made by "})).unwrap();
        s.run("insert.field", &json!({"instr": "AUTHOR", "result": "Old"})).unwrap();
        s.run("text.insert", &json!({"text": " on "})).unwrap();
        s.run("insert.field", &json!({"instr": "TITLE", "result": "T"})).unwrap();
        s.doc.core.creator = "Ada".into();
        s
    }

    /// #1798: Update Field evaluates `DOCPROPERTY` against custom and built-in document
    /// properties (with a `\* MERGEFORMAT` switch), instead of leaving the cached result.
    #[test]
    fn update_fields_evaluates_docproperty() {
        let mut s = Session::new(wordcraft_doc::Document::new());
        s.run("file.properties", &json!({"custom": {"ProjectName": "Atlas"}})).unwrap();
        s.run("insert.field", &json!({"instr": "DOCPROPERTY \"ProjectName\" \\* MERGEFORMAT", "result": "stale"})).unwrap();
        s.run("text.insert", &json!({"text": " "})).unwrap();
        s.doc.core.title = "Report".into();
        s.run("insert.field", &json!({"instr": "DOCPROPERTY Title", "result": ""})).unwrap();
        s.run("references.updateFields", &json!({})).unwrap();
        let results: Vec<String> = s
            .doc
            .body
            .first()
            .and_then(|b| b.as_para())
            .map(|p| {
                p.objects
                    .iter()
                    .filter_map(|o| match o {
                        InlineObject::Field { result, .. } => Some(result.clone()),
                        _ => None,
                    })
                    .collect()
            })
            .unwrap_or_default();
        assert_eq!(results, ["Atlas", "Report"]);
    }

    /// `DOCPROPERTY LastSavedBy`, Word's name for the last author, reads the last-modified-by
    /// property.
    #[test]
    fn update_fields_evaluates_docproperty_last_saved_by() {
        let mut s = Session::new(wordcraft_doc::Document::new());
        s.doc.core.last_modified_by = "Ada".into();
        s.run("insert.field", &json!({"instr": "DOCPROPERTY LastSavedBy", "result": "stale"})).unwrap();
        s.run("references.updateFields", &json!({})).unwrap();
        let result = s.doc.body.first().and_then(|b| b.as_para()).and_then(|p| {
            p.objects.iter().find_map(|o| match o {
                InlineObject::Field { result, .. } => Some(result.clone()),
                _ => None,
            })
        });
        assert_eq!(result.as_deref(), Some("Ada"));
    }

    fn page_text(s: &mut Session) -> String {
        let l = s.layout();
        let mut out = String::new();
        for page in &l.pages {
            for it in &page.items {
                if let wordcraft_layout::Placed::Lines { para, .. } = it {
                    for (_, shown, _) in &para.shown {
                        out.push_str(shown);
                        out.push('|');
                    }
                }
            }
        }
        out
    }

    /// #1765: ASK and SET fields draw nothing on the page; their stored results are kept (and
    /// saved), and code view still shows them.
    #[test]
    fn ask_and_set_fields_draw_nothing() {
        let mut s = Session::new(wordcraft_doc::Document::new());
        s.run("insert.field", &json!({"instr": "ASK Nominativo \"Inserire nome\" \\d \"N\"", "result": "«NOME» «COGNOME»"})).unwrap();
        s.run("insert.field", &json!({"instr": "SET Codice \"COD\"", "result": "COD"})).unwrap();
        s.run("text.insert", &json!({"text": "Title"})).unwrap();
        let shown = page_text(&mut s);
        assert!(!shown.contains("NOME") && !shown.contains("COD"), "{shown}");
        let para = s.doc.para(wordcraft_doc::StoryRef::Body, &wordcraft_doc::Path::top(0)).unwrap();
        let results: Vec<&str> = para
            .objects
            .iter()
            .filter_map(|o| match o {
                InlineObject::Field { result, .. } => Some(result.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(results, ["«NOME» «COGNOME»", "COD"]);
        s.run("view.fieldCodes", &json!({})).unwrap();
        assert!(page_text(&mut s).contains("{ SET Codice \"COD\" }"));
    }

    /// Alt+F9 shows every field's code in braces; Shift+F9 flips just the selected one; F9 shows
    /// its result again.
    #[test]
    fn field_codes_show_in_place_of_results() {
        let mut s = session_with_fields();
        s.run("caret.docStart", &json!({})).unwrap();
        s.run("fields.next", &json!({})).unwrap();
        assert!(!page_text(&mut s).contains("{ AUTHOR }"));
        s.run("view.fieldCodes", &json!({})).unwrap();
        let shown = page_text(&mut s);
        assert!(shown.contains("{ AUTHOR }") && shown.contains("{ TITLE }"), "{shown}");
        s.run("view.fieldCodes", &json!({"value": false})).unwrap();
        // Shift+F9 on the selected (first) field only.
        s.run("fields.toggleCode", &json!({})).unwrap();
        let shown = page_text(&mut s);
        assert!(shown.contains("{ AUTHOR }") && !shown.contains("{ TITLE }"), "{shown}");
        // F9 updates and shows the result again.
        s.run("references.updateFields", &json!({})).unwrap();
        let shown = page_text(&mut s);
        assert!(!shown.contains("{ AUTHOR }") && shown.contains("Ada"), "{shown}");
        // The toggle is undoable and never saved to files.
        s.run("fields.toggleCode", &json!({})).unwrap();
        assert!(serde_json::to_string(&s.doc).unwrap().contains("\"code\":true"));
        assert!(s.undo());
        assert!(!page_text(&mut s).contains("{ AUTHOR }"));
    }

    /// #980: F11 is full screen, as people expect of a desktop app; the field walk keeps Word's
    /// other keys, Alt+F1 and Alt+Shift+F1 (and Shift+F11).
    #[test]
    fn f11_is_full_screen_and_alt_f1_walks_fields() {
        let s = Session::new(wordcraft_doc::Document::new());
        let keymap = crate::keymap::registry_keymap(&s.registry, s.keymap());
        let chord = |c: &str| craft_keymap::Chord::parse(c).unwrap();
        let key = |k: &str| keymap.holder(&chord(k)).map(|c| c.id);
        assert_eq!(key("F11").as_deref(), Some("view.fullScreen"));
        assert_eq!(key("Alt+F1").as_deref(), Some("fields.next"));
        assert_eq!(key("Alt+Shift+F1").as_deref(), Some("fields.previous"));
        assert_eq!(key("Shift+F11").as_deref(), Some("fields.previous"));
        assert_eq!(key("Mod+F11").as_deref(), Some("fields.lock"));
        let shortcut = s.registry.get("view.fullScreen").map(|c| c.shortcut);
        if cfg!(target_os = "macos") {
            assert_eq!(shortcut, Some("Mod+Ctrl+F / F11"));
            assert_eq!(key("Mod+Ctrl+F").as_deref(), Some("view.fullScreen"));
        } else {
            assert_eq!(shortcut, Some("F11"));
        }
    }

    /// Editing a code changes the instruction and the result; lock keeps a result through updates;
    /// unlink turns the field into its text in one undo step; Alt+F1/Shift+F11 walk the fields.
    #[test]
    fn edit_lock_unlink_and_walk_fields() {
        let mut s = session_with_fields();
        s.run("caret.docStart", &json!({})).unwrap();
        s.run("fields.next", &json!({})).unwrap();
        assert_eq!(s.run("fields.selected", &json!({})).unwrap()[0]["instr"], "AUTHOR");
        s.run("fields.next", &json!({})).unwrap();
        assert_eq!(s.run("fields.selected", &json!({})).unwrap()[0]["instr"], "TITLE");
        s.run("fields.next", &json!({})).unwrap();
        assert_eq!(s.run("fields.selected", &json!({})).unwrap()[0]["instr"], "AUTHOR", "wraps around");
        s.run("fields.previous", &json!({})).unwrap();
        assert_eq!(s.run("fields.selected", &json!({})).unwrap()[0]["instr"], "TITLE");
        s.run("fields.previous", &json!({})).unwrap();

        // Edit the code: the result follows.
        s.doc.core.title = "Report".into();
        s.run("fields.setCode", &json!({"code": "TITLE"})).unwrap();
        let objs = |s: &Session| s.doc.body.first().and_then(|b| b.as_para()).map(|p| p.objects.clone()).unwrap_or_default();
        assert!(matches!(objs(&s).first(), Some(InlineObject::Field { instr, result, .. }) if instr == "TITLE" && result == "Report"));
        assert!(matches!(
            s.run("fields.setCode", &json!({"code": ""})),
            Err(crate::CmdError::Params(message)) if message == "`code` must be non-empty, at most 4096 UTF-8 bytes, and contain no U+FFFC object markers"
        ));

        // A locked field keeps its result.
        s.run("fields.lock", &json!({})).unwrap();
        s.doc.core.title = "Changed".into();
        s.run("references.updateFields", &json!({})).unwrap();
        assert!(matches!(objs(&s).first(), Some(InlineObject::Field { result, locked: true, .. }) if result == "Report"));
        s.run("fields.unlock", &json!({})).unwrap();
        s.run("references.updateFields", &json!({})).unwrap();
        assert!(matches!(objs(&s).first(), Some(InlineObject::Field { result, locked: false, .. }) if result == "Changed"));

        // Unlink: the field becomes its text; Undo brings it back.
        s.run("fields.unlink", &json!({})).unwrap();
        assert_eq!(objs(&s).len(), 1);
        assert!(s.doc.plain_text(wordcraft_doc::StoryRef::Body).starts_with("Made by Changed on "));
        assert!(s.undo());
        assert_eq!(objs(&s).len(), 2);
        // Nothing selected: an error, not a no-op undo step.
        s.run("caret.docStart", &json!({})).unwrap();
        assert!(s.run("fields.lock", &json!({})).is_err());
    }

    #[test]
    fn unlink_uses_section_context() {
        let mut s = Session::new(wordcraft_doc::Document::new());
        // Insert section break so there are 2 sections
        s.run("layout.break", &json!({"kind": "nextPage"})).unwrap();
        // In section 2: insert SECTION and SECTIONPAGES fields
        s.run("insert.field", &json!({"instr": "SECTION"})).unwrap();
        s.run("text.insert", &json!({"text": " of "})).unwrap();
        s.run("insert.field", &json!({"instr": "SECTIONPAGES"})).unwrap();
        // Select both and unlink
        s.run("select.all", &json!({})).unwrap();
        s.run("fields.unlink", &json!({})).unwrap();
        let text = s.doc.plain_text(wordcraft_doc::StoryRef::Body);
        assert!(text.contains("2 of 1"), "unlinked text should reflect section 2: {text}");
    }

    /// Locking a section number stores what it shows, and the field keeps that result when its
    /// section changes: it is drawn from the stored result, and unlinked to it.
    #[test]
    fn locking_a_page_field_keeps_what_it_shows() {
        let mut s = Session::new(wordcraft_doc::Document::new());
        s.run("layout.break", &json!({"kind": "nextPage"})).unwrap();
        s.run("insert.field", &json!({"instr": "SECTION"})).unwrap();
        s.run("fields.lock", &json!({})).unwrap();
        // The break goes: the field is in the first section now.
        s.doc.para_mut(wordcraft_doc::StoryRef::Body, &wordcraft_doc::Path::top(0)).unwrap().section = None;
        assert_eq!(s.doc.sections().len(), 1);
        s.run("select.all", &json!({})).unwrap();
        s.run("fields.unlink", &json!({})).unwrap();
        assert_eq!(s.doc.plain_text(wordcraft_doc::StoryRef::Body).trim(), "2");
    }

    /// The results of a story's simple fields, in order.
    fn results(s: &Session, story: wordcraft_doc::StoryRef) -> Vec<String> {
        let paths = s.doc.para_paths(story);
        let paras = paths.iter().filter_map(|p| s.doc.para(story, p));
        paras
            .flat_map(|p| p.objects.iter().filter_map(|o| if let InlineObject::Field { result, .. } = o { Some(result.clone()) } else { None }))
            .collect()
    }

    /// A section that starts on the page of the one before it (a continuous break) and runs onto
    /// a page of its own: its `SECTION` on the shared page and its `SECTIONPAGES` lock to what
    /// they show, the section's own number and both of its pages, not the shared page's owner's.
    #[test]
    fn locking_keeps_a_continuous_sections_number_and_pages() {
        let mut s = Session::new(wordcraft_doc::Document::new());
        s.run("text.insert", &json!({"text": "One"})).unwrap();
        s.run("layout.break", &json!({"kind": "continuous"})).unwrap();
        s.run("insert.field", &json!({"instr": "SECTION"})).unwrap();
        s.run("layout.break", &json!({"kind": "page"})).unwrap();
        s.run("insert.field", &json!({"instr": "SECTIONPAGES"})).unwrap();
        let l = s.layout();
        assert_eq!((l.pages.len(), l.pages.first().map(|p| p.section)), (2, Some(0)), "the second section starts on the first one's page");
        s.run("select.all", &json!({})).unwrap();
        s.run("fields.lock", &json!({})).unwrap();
        assert_eq!(results(&s, wordcraft_doc::StoryRef::Body), ["2", "2"]);
    }

    /// A footer repeats: its `PAGE` locks to the number on the page it is edited on, and its
    /// `PAGEREF` to the page of its bookmark, which the footer shows, not to the result stored.
    #[test]
    fn locking_a_footer_field_keeps_what_the_edited_page_shows() {
        let mut s = Session::new(wordcraft_doc::Document::new());
        s.run("text.insert", &json!({"text": "One"})).unwrap();
        s.run("layout.break", &json!({"kind": "page"})).unwrap();
        s.run("text.insert", &json!({"text": "Two"})).unwrap();
        s.run("layout.break", &json!({"kind": "page"})).unwrap();
        s.run("text.insert", &json!({"text": "Three"})).unwrap();
        s.run("caret.docStart", &json!({})).unwrap();
        s.run("insert.bookmark", &json!({"name": "Mark"})).unwrap();
        let story = wordcraft_doc::StoryRef::Part(s.run("insert.editFooter", &json!({"page": 2})).unwrap()["story"].as_u64().unwrap() as u32);
        s.run("insert.field", &json!({"instr": "PAGE"})).unwrap();
        s.run("insert.field", &json!({"instr": "PAGEREF Mark"})).unwrap();
        // The stored results are not what the footer shows.
        for o in &mut s.doc.para_mut(story, &wordcraft_doc::Path::top(0)).unwrap().objects {
            if let InlineObject::Field { result, .. } = o {
                *result = "9".into();
            }
        }
        s.touch();
        s.run("select.all", &json!({})).unwrap();
        s.run("fields.lock", &json!({})).unwrap();
        assert_eq!(results(&s, story), ["3", "1"]);
    }

    /// Fields showing their codes lock to the results they would show, not to the codes.
    #[test]
    fn locking_under_field_codes_keeps_the_results() {
        let mut s = Session::new(wordcraft_doc::Document::new());
        s.run("layout.break", &json!({"kind": "page"})).unwrap();
        s.run("insert.field", &json!({"instr": "PAGE"})).unwrap();
        s.run("insert.field", &json!({"instr": "NUMPAGES"})).unwrap();
        s.run("fields.toggleCode", &json!({})).unwrap();
        s.run("view.fieldCodes", &json!({"value": true})).unwrap();
        s.run("select.all", &json!({})).unwrap();
        s.run("fields.lock", &json!({})).unwrap();
        assert_eq!(results(&s, wordcraft_doc::StoryRef::Body), ["2", "2"]);
        assert!(s.view.field_codes, "the view is as it was");
    }

    /// Hidden text is left out of the layout, so no page draws a field in it: it locks to what
    /// its place in the document gives it. In a section that starts on the page of the one before
    /// it and runs onto a second page, that is the section's own number, its way of writing page
    /// numbers and both of its pages, not the shared page's owner's.
    #[test]
    fn locking_a_hidden_page_field_keeps_its_own_section() {
        let mut s = Session::new(wordcraft_doc::Document::new());
        s.run("text.insert", &json!({"text": "One"})).unwrap();
        s.run("layout.break", &json!({"kind": "continuous"})).unwrap();
        s.run("text.insert", &json!({"text": "Two"})).unwrap();
        let from = s.sel.focus.clone();
        for instr in ["SECTION", "PAGE", "SECTIONPAGES"] {
            s.run("insert.field", &json!({"instr": instr})).unwrap();
        }
        let fields = crate::Selection { anchor: from.clone(), focus: s.sel.focus.clone() };
        s.run("layout.break", &json!({"kind": "page"})).unwrap();
        s.run("text.insert", &json!({"text": "Three"})).unwrap();
        // Only the second section writes its page numbers in roman numerals.
        s.doc.last_section.page_num_format = wordcraft_doc::section::NumFormat::LowerRoman;
        s.touch();
        s.sel = fields;
        s.run("format.hidden", &json!({})).unwrap();
        let l = s.page_layout();
        assert_eq!((l.pages.len(), l.pages.first().map(|p| p.section)), (2, Some(0)), "the second section starts on the first one's page");
        assert_eq!(l.shown_at(&from, 0), None, "the hidden field is not drawn");
        s.run("fields.lock", &json!({})).unwrap();
        assert_eq!(results(&s, wordcraft_doc::StoryRef::Body), ["2", "i", "2"]);
    }

    /// A content control whose contents can't be edited keeps what its page fields show: Lock
    /// Fields is refused there and changes nothing, not even the field outside the control it
    /// was asked to lock with it, whether or not the field stores what it shows already; and a
    /// locked one is not unlocked, which would show the page in place of its result.
    #[test]
    fn a_control_that_cant_be_edited_keeps_its_page_fields_lock() {
        let second = wordcraft_doc::Path::top(1);
        let fields = |s: &Session| {
            let field = |o: &InlineObject| if let InlineObject::Field { result, locked, .. } = o { Some((result.clone(), *locked)) } else { None };
            s.doc.para(wordcraft_doc::StoryRef::Body, &second).map(|p| p.objects.iter().filter_map(field).collect::<Vec<_>>()).unwrap_or_default()
        };
        let mut s = Session::new(wordcraft_doc::Document::new());
        s.run("text.insert", &json!({"text": "One"})).unwrap();
        s.run("layout.break", &json!({"kind": "nextPage"})).unwrap();
        s.run("text.insert", &json!({"text": "Two"})).unwrap();
        let from = s.sel.focus.clone();
        s.run("insert.field", &json!({"instr": "SECTION"})).unwrap();
        s.sel = crate::Selection { anchor: from, focus: s.sel.focus.clone() };
        s.run("developer.richText", &json!({"tag": "kept"})).unwrap();
        s.run("developer.properties", &json!({"control": "kept", "lockEdit": true})).unwrap();
        s.run("caret.docEnd", &json!({})).unwrap();
        s.run("insert.field", &json!({"instr": "PAGE"})).unwrap();
        s.run("select.all", &json!({})).unwrap();
        let before = fields(&s);
        assert!(
            matches!(before.as_slice(), [(section, false), (_, false)] if section != "2"),
            "two unlocked fields, the first not storing what it shows: {before:?}"
        );
        assert!(s.run("fields.lock", &json!({})).is_err());
        assert_eq!(fields(&s), before, "nothing changed, in the control or outside it");
        // Storing what it shows already, and then locked: its lock is left as it is each time.
        for lock in [false, true] {
            for o in &mut s.doc.para_mut(wordcraft_doc::StoryRef::Body, &second).unwrap().objects {
                if let InlineObject::Field { instr, result, locked, .. } = o
                    && instr == "SECTION"
                {
                    *result = "2".into();
                    *locked = lock;
                }
            }
            s.touch();
            let before = fields(&s);
            assert!(s.run(if lock { "fields.unlock" } else { "fields.lock" }, &json!({})).is_err(), "locked: {lock}");
            assert_eq!(fields(&s), before, "locked: {lock}");
        }
    }

    /// While the document tracks changes, by the user's choice or because its protection
    /// enforces it, Lock Fields does not replace a stored result: nothing records the old one
    /// for a reviewer to bring back. It is refused and changes nothing, not even the field of
    /// another kind it was asked to lock with it. A field already storing what it shows locks, as
    /// a field of any other kind does: only its lock changes.
    #[test]
    fn locking_does_not_rewrite_a_result_while_changes_are_tracked() {
        let fields = |s: &Session| {
            let field = |o: &InlineObject| if let InlineObject::Field { result, locked, .. } = o { Some((result.clone(), *locked)) } else { None };
            let paths = s.doc.para_paths(wordcraft_doc::StoryRef::Body);
            paths
                .iter()
                .filter_map(|p| s.doc.para(wordcraft_doc::StoryRef::Body, p))
                .flat_map(|p| p.objects.iter().filter_map(field))
                .collect::<Vec<_>>()
        };
        for (cmd, params) in [("review.trackChanges", json!({"value": true})), ("review.restrict", json!({"mode": "trackedChanges"}))] {
            let mut s = Session::new(wordcraft_doc::Document::new());
            s.run("text.insert", &json!({"text": "One"})).unwrap();
            s.run("layout.break", &json!({"kind": "nextPage"})).unwrap();
            s.run("insert.field", &json!({"instr": "SECTION"})).unwrap();
            s.run("insert.field", &json!({"instr": "AUTHOR", "result": "Ada"})).unwrap();
            s.run(cmd, &params).unwrap();
            s.run("select.all", &json!({})).unwrap();
            let before = fields(&s);
            assert!(
                matches!(before.as_slice(), [(section, false), (_, false)] if section != "2"),
                "{cmd}: two unlocked fields, the first not storing what it shows: {before:?}"
            );
            let revisions = s.doc.revisions.clone();
            assert!(matches!(s.run("fields.lock", &json!({})), Err(crate::CmdError::Disabled(_))), "{cmd}");
            assert_eq!(fields(&s), before, "{cmd}: nothing changed");
            // Storing what it shows already, the page field locks with the other one.
            for path in s.doc.para_paths(wordcraft_doc::StoryRef::Body) {
                for o in &mut s.doc.para_mut(wordcraft_doc::StoryRef::Body, &path).unwrap().objects {
                    if let InlineObject::Field { instr, result, .. } = o
                        && instr == "SECTION"
                    {
                        *result = "2".into();
                    }
                }
            }
            s.touch();
            s.run("fields.lock", &json!({})).unwrap();
            let after = fields(&s);
            assert!(matches!(after.as_slice(), [(section, true), (_, true)] if section == "2"), "{cmd}: both locked: {after:?}");
            assert_eq!(after.last().map(|f| &f.0), before.last().map(|f| &f.0), "{cmd}: the other field's result is as it was");
            assert_eq!(s.doc.revisions, revisions, "{cmd}: the lock alone is no revision");
        }
    }
}
