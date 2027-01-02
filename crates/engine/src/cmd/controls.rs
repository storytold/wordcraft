//! Developer › Controls: content controls (see [`wordcraft_doc::control`]) — insert each kind,
//! set their properties, tick check boxes, choose list entries and dates, Design Mode.
//!
//! Typing into a control that shows its placeholder replaces the placeholder; deleting all of a
//! control's content brings the placeholder back; locked controls refuse to be deleted
//! (`sdtLocked`) or edited (`contentLocked`). Those rules live here and are called from the
//! typing and deleting commands.

use serde_json::{Value, json};
use std::sync::Arc;
use wordcraft_doc::control::{ContentControl, ControlKind, ControlLock, ControlRange, ListItem, MAX_CONTROL_TEXT, MAX_LIST_ITEMS};
use wordcraft_doc::para::OBJ;
use wordcraft_doc::props::{CharProps, Rgb, TextColor};
use wordcraft_doc::styles::{Style, StyleKind};
use wordcraft_doc::{InlineObject, Pos, StoryRef};

use super::{delete_selection, sel_result};
use crate::{CmdError, CmdResult, CommandSpec, Selection, Session, p};

const LOC: &str = "Developer › Controls";
/// The character style placeholder text is shown in.
pub const PLACEHOLDER_STYLE: &str = "PlaceholderText";

pub fn specs() -> Vec<CommandSpec> {
    const INSERT: &str = r#"{"title"?: string, "tag"?: string}"#;
    const LIST: &str = r#"{"title"?: string, "tag"?: string, "items"?: [string | {"display": string, "value"?: string}]}"#;
    vec![
        CommandSpec::new("developer.richText", "Rich Text Content Control", LOC, |s, v| insert(s, v, ControlKind::RichText)).params(INSERT),
        CommandSpec::new("developer.plainText", "Plain Text Content Control", LOC, |s, v| insert(s, v, ControlKind::Text { multi_line: false }))
            .params(INSERT),
        CommandSpec::new("developer.picture", "Picture Content Control", LOC, |s, v| insert(s, v, ControlKind::Picture)).params(INSERT),
        CommandSpec::new("developer.buildingBlock", "Building Block Gallery Content Control", LOC, |s, v| {
            insert(s, v, ControlKind::Gallery { list: true, gallery: "Quick Parts".into(), category: "General".into(), unique: false })
        })
        .params(INSERT),
        CommandSpec::new("developer.checkBox", "Check Box Content Control", LOC, |s, v| insert(s, v, ControlKind::check_box()))
            .params(r#"{"title"?: string, "tag"?: string, "checked"?: bool}"#),
        CommandSpec::new("developer.comboBox", "Combo Box Content Control", LOC, |s, v| {
            insert(s, v, ControlKind::ComboBox { items: Vec::new(), last_value: String::new() })
        })
        .params(LIST),
        CommandSpec::new("developer.dropDown", "Drop-Down List Content Control", LOC, |s, v| {
            insert(s, v, ControlKind::DropDown { items: Vec::new(), last_value: String::new() })
        })
        .params(LIST),
        CommandSpec::new("developer.datePicker", "Date Picker Content Control", LOC, |s, v| {
            insert(
                s,
                v,
                ControlKind::Date { full_date: String::new(), format: "M/d/yyyy".into(), lid: "en-US".into(), calendar: "gregorian".into(), store_as: "dateTime".into() },
            )
        })
        .params(r#"{"title"?: string, "tag"?: string, "format"?: "M/d/yyyy", "date"?: "YYYY-MM-DD"}"#),
        CommandSpec::new("developer.repeatingSection", "Repeating Section Content Control", LOC, |s, v| {
            insert(s, v, ControlKind::RepeatingSection { title: String::new(), no_insert_delete: false })
        })
        .params(INSERT),
        CommandSpec::new("developer.designMode", "Design Mode", LOC, design_mode).params(r#"{"value"?: bool}"#).pure(),
        CommandSpec::new("developer.properties", "Properties", LOC, properties).params(
            r#"{"control"?: tag or title, "title"?: string, "tag"?: string, "lockDelete"?: bool, "lockEdit"?: bool, "temporary"?: bool, "multiLine"?: bool, "placeholder"?: string, "items"?: [string | {"display", "value"}], "format"?: "M/d/yyyy", "checkedSymbol"?: char, "uncheckedSymbol"?: char}"#,
        ),
        CommandSpec::new("developer.control", "Content Control at Selection", LOC, info).params(r#"{"control"?: tag or title, "at"?: pos}"#).pure(),
        CommandSpec::new("developer.toggleCheckBox", "Toggle Check Box", LOC, toggle_check_box).params(r#"{"control"?: tag or title, "at"?: pos, "value"?: bool}"#),
        CommandSpec::new("developer.chooseItem", "Choose List Item", LOC, choose_item)
            .params(r#"{"control"?: tag or title, "at"?: pos, "index"?: number, "value"?: string, "text"?: string}"#),
        CommandSpec::new("developer.setDate", "Set Date", LOC, set_date).params(r#"{"control"?: tag or title, "at"?: pos, "date": "YYYY-MM-DD"}"#),
        CommandSpec::new("developer.removeControl", "Remove Content Control", LOC, remove_control).params(r#"{"control"?: tag or title, "at"?: pos}"#),
    ]
}

fn locked(s: &mut Session, msg: &str) -> CmdError {
    s.status = msg.to_string();
    CmdError::Failed(msg.to_string())
}

const CANT_DELETE: &str = "This content control can't be deleted.";
const CANT_EDIT: &str = "The contents of this content control can't be edited.";
const CLICK_CHECK_BOX: &str = "Click the check box (or use Toggle Check Box) to change it.";

/// A string param, trimmed to what a control keeps.
fn short(v: &Value, k: &str) -> Option<String> {
    p::str(v, k).map(|t| t.chars().filter(|c| !c.is_control() && *c != OBJ).take(MAX_CONTROL_TEXT).collect())
}

/// List entries from `items`: strings, or `{display, value}` objects.
fn items_param(v: &Value) -> Option<Vec<ListItem>> {
    let arr = v.get("items")?.as_array()?;
    let clean = |t: &str| -> String { t.chars().filter(|c| !c.is_control() && *c != OBJ).take(MAX_CONTROL_TEXT).collect() };
    Some(
        arr.iter()
            .take(MAX_LIST_ITEMS)
            .filter_map(|i| match i {
                Value::String(t) => Some(ListItem { display: clean(t), value: clean(t) }),
                Value::Object(_) => {
                    let display = clean(i.get("display").and_then(Value::as_str)?);
                    let value = i.get("value").and_then(Value::as_str).map(clean).unwrap_or_else(|| display.clone());
                    Some(ListItem { display, value })
                }
                _ => None,
            })
            .filter(|i| !i.display.is_empty())
            .collect(),
    )
}

/// A symbol param: one character, not a control or object character.
fn symbol_param(v: &Value, k: &str) -> Option<char> {
    let t = p::str(v, k)?;
    let mut it = t.chars();
    let c = it.next()?;
    (it.next().is_none() && !c.is_control() && c != OBJ).then_some(c)
}

/// A date `YYYY-MM-DD` (a full ISO date-time is fine too): (year, month, day), checked.
pub fn parse_date(t: &str) -> Option<(i64, u32, u32)> {
    let t = t.trim();
    // Digits only: `str::parse` would also accept a leading '+'.
    let field = |r: std::ops::Range<usize>| t.get(r).filter(|s| s.bytes().all(|b| b.is_ascii_digit()));
    let y: i64 = field(0..4)?.parse().ok()?;
    let m: u32 = field(5..7)?.parse().ok()?;
    let d: u32 = field(8..10)?.parse().ok()?;
    if t.get(4..5) != Some("-") || t.get(7..8) != Some("-") || !(1..=9999).contains(&y) || !(1..=12).contains(&m) || d == 0 || d > days_in_month(y, m)
    {
        return None;
    }
    Some((y, m, d))
}

pub fn days_in_month(y: i64, m: u32) -> u32 {
    // The length of a month is the day before the first of the next month. Month lengths repeat
    // every 400 years, so the year within its Gregorian cycle (`rem_euclid(400)`) is enough and
    // always fits chrono, for any `y`. An invalid month keeps the old 31-day default.
    let y = y.rem_euclid(400);
    let first = |y: i64, m: u32| i32::try_from(y).ok().and_then(|y| chrono::NaiveDate::from_ymd_opt(y, m, 1));
    match (first(y, m), if m == 12 { first(y + 1, 1) } else { first(y, m + 1) }) {
        (Some(a), Some(b)) => u32::try_from((b - a).num_days()).unwrap_or(31),
        _ => 31,
    }
}

/// Days since 1970-01-01 for a date (inverse of [`super::civil_from_days`]), exact for any year.
///
/// The Gregorian calendar repeats every 400 years (146_097 days): chrono converts the year
/// within its cycle and whole cycles are added back as days (an i128 so the extremes can't
/// overflow). 1970-01-01 is `num_days_from_ce` 719_163; the result matches the proleptic
/// Gregorian count the old hand-rolled code gave.
pub fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let (cycles, year) = (i128::from(y.div_euclid(400)), y.rem_euclid(400));
    i32::try_from(year)
        .ok()
        .and_then(|year| chrono::NaiveDate::from_ymd_opt(year, m, d))
        .and_then(|date| {
            let days = i128::from(chrono::Datelike::num_days_from_ce(&date)) - 719_163 + cycles * 146_097;
            i64::try_from(days).ok()
        })
        .unwrap_or(0)
}

/// The built-in name of the placeholder style. Its id is localized: German Word writes
/// `Platzhaltertext`, English `PlaceholderText`.
const PLACEHOLDER_STYLE_NAME: &str = "Placeholder Text";

/// The id of the document's placeholder style: the one named "Placeholder Text", else the
/// English id.
fn placeholder_style_id(doc: &wordcraft_doc::Document) -> String {
    doc.styles
        .styles
        .iter()
        .find(|st| st.kind == StyleKind::Character && st.name.eq_ignore_ascii_case(PLACEHOLDER_STYLE_NAME))
        .map(|st| st.id.clone())
        .unwrap_or_else(|| PLACEHOLDER_STYLE.into())
}

/// The placeholder style, added to the document when it hasn't one.
fn ensure_placeholder_style(s: &mut Session) {
    if s.doc.styles.get(&placeholder_style_id(&s.doc)).is_none() {
        Arc::make_mut(&mut s.doc.styles).styles.push(Style {
            id: PLACEHOLDER_STYLE.into(),
            name: PLACEHOLDER_STYLE_NAME.into(),
            kind: StyleKind::Character,
            based_on: Some("DefaultParagraphFont".into()),
            chr: CharProps { color: Some(TextColor::Rgb(Rgb(0x66, 0x66, 0x66))), ..Default::default() },
            priority: Some(99),
            builtin: true,
            ..Default::default()
        });
    }
}

/// Formatting for placeholder text based on `base`.
fn placeholder_props(s: &mut Session, base: &CharProps) -> CharProps {
    ensure_placeholder_style(s);
    CharProps { style: Some(placeholder_style_id(&s.doc)), link: None, ..base.clone() }
}

/// `base` without the placeholder style or tracked revisions (for real content), whatever its
/// localized id.
fn content_props(doc: &wordcraft_doc::Document, base: &CharProps) -> CharProps {
    let mut p = base.clone();
    if p.style.as_deref().is_some_and(|id| id == PLACEHOLDER_STYLE || id == placeholder_style_id(doc)) {
        p.style = None;
    }
    p.ins = None;
    p.del = None;
    p.fmt_change = None;
    p
}

/// An id no control in the document has.
fn new_id(s: &Session) -> i64 {
    let mut used = std::collections::BTreeSet::new();
    let mut add = |bl: &wordcraft_doc::Blocks| {
        wordcraft_doc::control::walk_controls(bl, &mut |c| {
            if let Some(id) = c.id {
                used.insert(id);
            }
        })
    };
    add(&s.doc.body);
    for p in s.doc.parts.values() {
        add(&p.blocks);
    }
    let mut id = 1_000_000 + used.len() as i64;
    while used.contains(&id) {
        id += 1;
    }
    id
}

// ---------------------------------------------------------------------------------------------
// Finding the control a command is about

/// The control at `p`, also when `p` is just outside its markers (a click beside a check box).
fn control_near(s: &Session, at: &Pos) -> Option<ControlRange> {
    if let Some(r) = s.doc.control_at(at) {
        return Some(r);
    }
    let para = s.doc.para_at(at)?;
    let w = OBJ.len_utf8();
    if matches!(para.object_at(at.off), Some(InlineObject::ControlStart { .. })) {
        return s.doc.control_at(&Pos { off: at.off + w, ..at.clone() });
    }
    if at.off >= w && matches!(para.object_at(at.off - w), Some(InlineObject::ControlEnd)) {
        return s.doc.control_at(&Pos { off: at.off - w, ..at.clone() });
    }
    None
}

/// The control a command acts on: `control` (a tag or title) in the caret's story, else the one
/// at `at` (a position), else the one at the caret.
fn target(s: &Session, v: &Value) -> Result<ControlRange, CmdError> {
    if let Some(name) = p::str(v, "control") {
        let story = s.sel.focus.story;
        let stories = std::iter::once(story).chain(std::iter::once(StoryRef::Body));
        for st in stories {
            if let Some(r) =
                s.doc.control_ranges(st).into_iter().filter(|r| r.control.tag == name || r.control.title == name).min_by(|a, b| a.start.cmp(&b.start))
            {
                return Ok(r);
            }
        }
        return Err(CmdError::Failed(format!("no content control is called {name:?}")));
    }
    let at = v.get("at").and_then(super::parse_pos).unwrap_or_else(|| s.sel.focus.clone());
    control_near(s, &at).ok_or_else(|| CmdError::Disabled("the selection isn't in a content control".into()))
}

/// Replace a control's content with `text` (one paragraph's worth) in `props`; returns the end.
fn set_content(s: &mut Session, r: &ControlRange, text: &str, props: &CharProps) -> Result<Pos, CmdError> {
    let a = r.content_start();
    s.doc.delete_range(&a, &r.end)?;
    let end = s.doc.insert_text(&a, text, props)?;
    Ok(end)
}

/// The formatting of a control's content (its first character's), without placeholder styling.
fn content_base(s: &Session, r: &ControlRange) -> CharProps {
    let a = r.content_start();
    let props = s
        .doc
        .para_at(&a)
        .map(|p| if r.is_empty() { p.props_of_char(r.start.off).clone() } else { p.props_of_char(a.off).clone() })
        .unwrap_or_default();
    content_props(&s.doc, &props)
}

/// The formatting of what replaces a control's content: typed text, a list entry, a date or a
/// check box's mark. In place of the placeholder, that is the control's own run properties
/// (ECMA-376 §17.5.2.27), else the content's formatting without the placeholder style: the
/// showing placeholder's own character style is that style, whatever a producer called it (Word
/// localizes only the id; another program may localize the name too). In place of a value, it is
/// that value's formatting.
fn replacement_props(s: &Session, r: &ControlRange) -> CharProps {
    if !r.control.showing_placeholder {
        return content_base(s, r);
    }
    match &r.control.run_props {
        Some(rp) => content_props(&s.doc, rp),
        None => CharProps { style: None, ..content_base(s, r) },
    }
}

// ---------------------------------------------------------------------------------------------
// Rules for typing and deleting

/// Before text goes in at the selection: refuse what a locked or list-only control doesn't
/// take; a control showing its placeholder gets the placeholder selected (so it is replaced)
/// and stops showing it. Returns the formatting the text should get, when it changes.
pub fn prepare_edit(s: &mut Session) -> Result<Option<CharProps>, CmdError> {
    if s.sel.is_collapsed() {
        let at = super::protect::typing_pos(s, &s.doc.typing_pos(&s.sel.focus));
        if at != s.sel.focus {
            s.sel = Selection::caret(at);
        }
    }
    // A caret at the very edge of a control that takes no typing types beside it instead.
    for _ in 0..16 {
        if !s.sel.is_collapsed() {
            break;
        }
        let f = s.sel.focus.clone();
        let Some(r) = s.doc.control_at(&f) else { break };
        if r.control.lock.can_edit() && r.control.kind.takes_typing() {
            break;
        }
        let w = OBJ.len_utf8();
        if f == r.end {
            s.sel = Selection::caret(Pos { off: r.end.off + w, ..r.end.clone() });
        } else if f == r.content_start() {
            s.sel = Selection::caret(r.start.clone());
        } else {
            break;
        }
    }
    let (a, b) = s.sel.ordered();
    let Some(r) = s.doc.control_at(&a) else { return Ok(None) };
    if !r.control.lock.can_edit() {
        return Err(locked(s, CANT_EDIT));
    }
    if !r.control.kind.takes_typing() {
        let msg = match r.control.kind {
            ControlKind::CheckBox { .. } => CLICK_CHECK_BOX,
            ControlKind::DropDown { .. } => "Choose an entry from the list.",
            _ => "This content control holds a picture.",
        };
        return Err(locked(s, msg));
    }
    if !r.control.showing_placeholder || !r.contains(&b) {
        return Ok(None);
    }
    // Text typed in place of the placeholder takes the control's own run properties, as in Word.
    let props = replacement_props(s, &r);
    s.sel = Selection { anchor: r.content_start(), focus: r.end.clone() };
    if let Some(c) = s.doc.control_mut(&r.start) {
        c.showing_placeholder = false;
    }
    Ok(Some(props))
}

/// Enter in a one-line plain text control does nothing. A selection is replaced from its start,
/// so that is where it counts, whichever way the selection was made.
pub fn refuses_paragraph(s: &Session) -> bool {
    s.doc.control_at(&s.sel.ordered().0).is_some_and(|r| {
        matches!(r.control.kind, ControlKind::Text { multi_line: false } | ControlKind::CheckBox { .. } | ControlKind::DropDown { .. })
    })
}

/// Before a deletion or a cut: a selection from in front of a check box to behind its mark takes
/// the control's end too, one more step that nobody sees, so that the box goes whole. Where a box
/// that was put in behind a mark ends together with the box around it, both go. One whose contents
/// are locked is left to [`check_delete`], which refuses.
pub fn take_whole_check_box(s: &mut Session) {
    let (a, mut b) = s.sel.ordered();
    // Cheap test first: finding the control reads the whole story.
    while s.doc.para_at(&b).is_some_and(|p| matches!(p.object_at(b.off), Some(InlineObject::ControlEnd)))
        && let Some(r) = s.doc.control_at(&b)
        && matches!(r.control.kind, ControlKind::CheckBox { .. })
        && r.control.lock.can_edit()
        && !r.is_empty()
        && a <= r.start
    {
        b = after(&b);
        s.sel = Selection { anchor: a.clone(), focus: b.clone() };
    }
}

/// The mark of check box `r`, and whether it is marked as deleted: the first of the box's two
/// symbols in the control. Other text, a picture or another control can stand beside it (the caret
/// is still in there after Developer › Check Box). A file can show a symbol that the control
/// doesn't name: then it is the first text. Of the symbols, and of the text, what is marked as
/// deleted counts only where nothing else is left.
fn mark_of(s: &Session, controls: &[ControlRange], r: &ControlRange) -> Option<(Pos, bool)> {
    let ControlKind::CheckBox { checked_char, unchecked_char, .. } = r.control.kind else { return None };
    // A symbol font's character is stored as the font's code, or as U+F000 plus that code (see
    // `wordcraft_doc::symbol_fonts`): the control can name the one and hold the other.
    let code = |c: char| match u32::from(c) {
        u @ 0xF020..=0xF0FF => u - 0xF000,
        u => u,
    };
    let symbols = [code(checked_char), code(unchecked_char)];
    let story = r.start.story;
    let mut mark: Option<((bool, bool), Pos)> = None;
    for path in s.doc.paths_between(&r.start, &r.end) {
        let Some(p) = s.doc.para(story, &path) else { continue };
        let start = if path == r.start.path { r.start.off } else { 0 };
        let end = if path == r.end.path { r.end.off } else { p.len() };
        for (run, props) in p.run_ranges() {
            let from = run.start.max(start);
            for (i, c) in p.text.get(from..run.end.min(end)).unwrap_or_default().char_indices() {
                let rank = (!symbols.contains(&code(c)), props.del.is_some());
                if c == OBJ || mark.as_ref().is_some_and(|(best, _)| *best <= rank) {
                    continue;
                }
                let at = Pos { story, path: path.clone(), off: from + i };
                if !controls.iter().any(|inner| inner.start > r.start && inner.contains(&at)) {
                    mark = Some((rank, at));
                }
            }
        }
    }
    mark.map(|((_, deleted), at)| (at, deleted))
}

/// Before a deletion of `a..b`: refuse deleting a control that can't be deleted, or editing
/// content that can't be edited. A check box's mark goes only with its control: without it there
/// is nothing to see or to click.
pub fn check_delete(s: &mut Session, a: &Pos, b: &Pos) -> Result<(), CmdError> {
    check_deletions(s, a.story, std::iter::once((a, b)))
}

/// Check a batch before editing, reading the story's control ranges only once. An empty
/// control list needs no per-match work, including for large Replace All operations.
pub fn check_deletions<'a>(s: &mut Session, story: StoryRef, deletions: impl IntoIterator<Item = (&'a Pos, &'a Pos)>) -> Result<(), CmdError> {
    let controls = s.doc.control_ranges(story);
    if controls.is_empty() {
        return Ok(());
    }
    let w = OBJ.len_utf8();
    for (a, b) in deletions {
        if a.story != story || b.story != story {
            continue;
        }
        for r in &controls {
            let whole = (&a.path, a.off) <= (&r.start.path, r.start.off) && (&r.end.path, r.end.off + w) <= (&b.path, b.off);
            let cs = r.content_start();
            let touches = (&a.path, a.off) < (&r.end.path, r.end.off) && (&b.path, b.off) > (&cs.path, cs.off);
            if whole && !r.control.lock.can_delete() {
                return Err(locked(s, CANT_DELETE));
            }
            if !whole && touches && !r.control.lock.can_edit() {
                return Err(locked(s, CANT_EDIT));
            }
            // Under Track Changes a mark that is already deleted is stepped over, as other text is.
            if !whole
                && touches
                && let Some((at, deleted)) = mark_of(s, &controls, r)
                && (*a <= at && at < *b)
                && !(deleted && s.doc.settings.track_changes)
            {
                return Err(locked(s, CLICK_CHECK_BOX));
            }
        }
    }
    Ok(())
}

/// Before an edit that rewrites the text of `a..b` in place (Change Case, unlinking a field):
/// refuse when it touches the content of a control that can't be edited. Unlike a deletion,
/// the control itself stays, so a control locked only against deletion takes the edit.
pub fn check_edit(s: &mut Session, a: &Pos, b: &Pos) -> Result<(), CmdError> {
    if a.story != b.story {
        return Ok(());
    }
    let refused = s.doc.control_ranges(a.story).into_iter().any(|r| {
        let cs = r.content_start();
        !r.control.lock.can_edit() && (&a.path, a.off) < (&r.end.path, r.end.off) && (&b.path, b.off) > (&cs.path, cs.off)
    });
    if refused { Err(locked(s, CANT_EDIT)) } else { Ok(()) }
}

/// Before an object (a picture) goes in at the selection: refuse when it lands in the content of a
/// control that can't be edited. An object inserted at the edge of a control's content is part of
/// that content, so the edges count. A selection being replaced is also checked by its deletion.
pub fn check_insert(s: &mut Session) -> Result<(), CmdError> {
    let (a, _) = s.sel.ordered();
    let refused = s.doc.insertion_locked(&a);
    if refused { Err(locked(s, CANT_EDIT)) } else { Ok(()) }
}

/// After the user deleted something: a control left empty shows its placeholder again.
pub fn restore_placeholder(s: &mut Session) -> Result<(), CmdError> {
    let at = s.sel.focus.clone();
    let Some(r) = s.doc.control_at(&at) else { return Ok(()) };
    if !r.is_empty() || r.control.showing_placeholder {
        return Ok(());
    }
    if show_placeholder(s, &r)? > 0 {
        s.sel = Selection::caret(r.content_start());
    }
    Ok(())
}

/// Put the placeholder into the empty control `r`, which shows it from then on. A control that has
/// none to show isn't showing one. Returns the length of the text that went in.
fn show_placeholder(s: &mut Session, r: &ControlRange) -> Result<usize, CmdError> {
    let text = r.control.placeholder_shown().to_string();
    if !text.is_empty() {
        let base = content_base(s, r);
        let props = placeholder_props(s, &base);
        s.doc.insert_text(&r.content_start(), &text, &props)?;
    }
    if let Some(c) = s.doc.control_mut(&r.start) {
        c.showing_placeholder = !text.is_empty();
    }
    Ok(text.len())
}

/// Where the text from `a` up to `b` begins that is more than a control's marker: a deletion can
/// leave a marker where it is, and takes no word with it. A paragraph mark is text.
pub fn first_text(doc: &wordcraft_doc::Document, a: &Pos, b: &Pos) -> Option<Pos> {
    let para = doc.para_at(a)?;
    let to = if a.path == b.path { b.off } else { para.len() };
    let mut off = a.off;
    for c in para.text.get(a.off..to)?.chars() {
        if !matches!(para.object_at(off), Some(InlineObject::ControlStart { .. } | InlineObject::ControlEnd)) {
            break;
        }
        off += c.len_utf8();
    }
    (off < to || a.path != b.path).then(|| Pos { off, ..a.clone() })
}

/// After Replace All put its text in from `a` to `at` (#12658): a control that the text reaches into
/// holds content now, not its placeholder, so typing there adds to it. What is left of the
/// placeholder's words is content too, in the formatting typed text would get; its revision marks
/// and links are not formatting and stay. A control left empty shows its placeholder: also one
/// whose marker the match took in from outside, which stays behind the new text with the other
/// `kept` markers. `changed` has the start markers of the controls that lost text to the match or
/// got the new text: one that the match took only markers of keeps its placeholder. Returns `at`,
/// moved along with a placeholder that went in before it.
pub fn after_replacement(s: &mut Session, a: &Pos, mut at: Pos, kept: usize, changed: &[&Pos]) -> Result<Pos, CmdError> {
    let behind = Pos { off: at.off + kept * OBJ.len_utf8(), ..at.clone() };
    let mut reached: Vec<ControlRange> = s.doc.control_ranges(a.story).into_iter().filter(|r| r.content_start() <= behind && *a <= r.end).collect();
    // A control inside another one is formatted after it, so that its own formatting is what its
    // content ends with. Each is formatted as typing there would have it before any of them changes.
    reached.sort_by(|x, y| x.start.cmp(&y.start));
    let showing = |r: &&ControlRange| r.control.showing_placeholder && !r.is_empty() && changed.contains(&&r.start);
    let formats: Vec<CharProps> = reached.iter().filter(showing).map(|r| replacement_props(s, r)).collect();
    for (r, props) in reached.iter().filter(showing).zip(formats) {
        s.doc.format_range(&r.content_start(), &r.end, &|p| {
            *p = CharProps { link: p.link.take(), ins: p.ins, del: p.del, fmt_change: p.fmt_change.take(), ..props.clone() };
        })?;
        if let Some(c) = s.doc.control_mut(&r.start) {
            c.showing_placeholder = false;
        }
    }
    // The last one first: a placeholder that goes in moves what is behind it in its paragraph.
    for r in reached.iter().rev().filter(|r| r.is_empty()) {
        let len = show_placeholder(s, r)?;
        if r.end.path == at.path && r.end < at {
            at.off += len;
        }
    }
    Ok(at)
}

// ---------------------------------------------------------------------------------------------
// Insert

fn insert(s: &mut Session, v: &Value, kind: ControlKind) -> CmdResult {
    let mut ctl = ContentControl::new(kind);
    ctl.id = Some(new_id(s));
    if let Some(t) = short(v, "title") {
        ctl.title = t;
    }
    if let Some(t) = short(v, "tag") {
        ctl.tag = t;
    }
    match &mut ctl.kind {
        ControlKind::ComboBox { items, .. } | ControlKind::DropDown { items, .. } => {
            if let Some(i) = items_param(v) {
                *items = i;
            }
        }
        ControlKind::Date { format, .. } => {
            if let Some(f) = short(v, "format").filter(|f| !f.trim().is_empty()) {
                *format = f;
            }
        }
        ControlKind::CheckBox { checked, .. } => *checked = p::bool(v, "checked").unwrap_or(false),
        _ => {}
    }
    let (a, b) = s.sel.ordered();
    if a.story != b.story || s.doc.para_at(&a).is_none() || s.doc.para_at(&b).is_none() {
        return Err(CmdError::Failed("no paragraph at the selection".into()));
    }
    if s.doc.control_at(&a).is_some_and(|r| !r.control.lock.can_edit()) {
        return Err(locked(s, CANT_EDIT));
    }
    let whole_para = a.path == b.path && a.off == 0 && s.doc.para_at(&b).is_some_and(|p| !p.is_empty() && b.off == p.len());
    let block = matches!(ctl.kind, ControlKind::RepeatingSection { .. } | ControlKind::Gallery { .. }) || a.path != b.path || whole_para;
    if block && matches!(ctl.kind, ControlKind::RichText | ControlKind::RepeatingSection { .. } | ControlKind::Gallery { .. }) {
        return insert_block(s, ctl, &a, &b);
    }
    // An inline control: around the selection (text and pictures), else at the caret with its
    // placeholder or value.
    let wraps = a != b && a.path == b.path && matches!(ctl.kind, ControlKind::RichText | ControlKind::Text { .. } | ControlKind::Picture);
    let base = s.doc.para_at(&a).map(|p| content_props(&s.doc, &p.props_of_char(a.off).clone())).unwrap_or_default();
    if wraps {
        s.doc.insert_object(&b, InlineObject::ControlEnd, &base)?;
        let start = a.clone();
        s.doc.insert_object(&start, InlineObject::ControlStart { control: Box::new(ctl) }, &base)?;
        let w = OBJ.len_utf8();
        s.sel = Selection { anchor: Pos { off: a.off + w, ..a.clone() }, focus: Pos { off: b.off + w, ..b.clone() } };
        return sel_result(s);
    }
    let at = delete_selection(s)?;
    let at = s.doc.typing_pos(&at);
    let (text, props) = match &mut ctl.kind {
        ControlKind::CheckBox { checked, checked_char, unchecked_char, .. } => {
            ((if *checked { *checked_char } else { *unchecked_char }).to_string(), base.clone())
        }
        ControlKind::Date { full_date, format, .. } if p::str(v, "date").is_some() => {
            let (y, m, d) = p::str(v, "date").and_then(parse_date).ok_or_else(|| CmdError::Params("date: YYYY-MM-DD".into()))?;
            *full_date = format!("{y:04}-{m:02}-{d:02}T00:00:00Z");
            (format_date_value(format, y, m, d), base.clone())
        }
        _ => {
            ctl.showing_placeholder = true;
            let t = ctl.placeholder_shown().to_string();
            (t, placeholder_props(s, &base))
        }
    };
    let after_start = s.doc.insert_object(&at, InlineObject::ControlStart { control: Box::new(ctl) }, &base)?;
    let end = s.doc.insert_text(&after_start, &text, &props)?;
    s.doc.insert_object(&end, InlineObject::ControlEnd, &base)?;
    s.sel = Selection::caret(after_start);
    s.goal_x = None;
    sel_result(s)
}

/// A block-level control around the paragraphs from `a`'s to `b`'s (same block list).
fn insert_block(s: &mut Session, mut ctl: ContentControl, a: &Pos, b: &Pos) -> CmdResult {
    let story = a.story;
    // Paragraphs in the same block list as `a`'s, up to `b`'s.
    let last = if b.path.parent() == a.path.parent() { b.path.clone() } else { a.path.clone() };
    ctl.block = true;
    let empty = a.path == last && s.doc.para(story, &a.path).is_some_and(|p| p.is_empty());
    let base = s.doc.para(story, &a.path).map(|p| content_props(&s.doc, &p.props_of_char(0).clone())).unwrap_or_default();
    let item = matches!(ctl.kind, ControlKind::RepeatingSection { .. }).then(|| {
        let mut i = ContentControl::new(ControlKind::RepeatingSectionItem);
        i.block = true;
        i.id = ctl.id.map(|x| x + 1);
        i
    });
    if empty && !ctl.placeholder_shown().is_empty() {
        ctl.showing_placeholder = true;
        let props = placeholder_props(s, &base);
        let text = ctl.placeholder_shown().to_string();
        s.doc.insert_text(&Pos::new(story, a.path.clone(), 0), &text, &props)?;
    }
    let end_off = s.doc.para(story, &last).map(|p| p.len()).unwrap_or(0);
    let end_props = s.doc.para(story, &last).map(|p| content_props(&s.doc, p.props_at(end_off))).unwrap_or_default();
    let mut end = Pos::new(story, last.clone(), end_off);
    if item.is_some() {
        end = s.doc.insert_object(&end, InlineObject::ControlEnd, &end_props)?;
    }
    s.doc.insert_object(&end, InlineObject::ControlEnd, &end_props)?;
    let mut at = Pos::new(story, a.path.clone(), 0);
    at = s.doc.insert_object(&at, InlineObject::ControlStart { control: Box::new(ctl) }, &base)?;
    if let Some(i) = item {
        at = s.doc.insert_object(&at, InlineObject::ControlStart { control: Box::new(i) }, &base)?;
    }
    s.sel = Selection::caret(at);
    s.goal_x = None;
    sel_result(s)
}

// ---------------------------------------------------------------------------------------------
// Acting on a control

fn design_mode(s: &mut Session, v: &Value) -> CmdResult {
    s.view.design_mode = p::bool(v, "value").unwrap_or(!s.view.design_mode);
    Ok(json!({"designMode": s.view.design_mode}))
}

/// What a command or dialog needs to know about a control.
pub fn describe(s: &Session, r: &ControlRange) -> Value {
    let c = &r.control;
    let mut out = json!({
        "type": c.kind.name(),
        "title": c.title,
        "tag": c.tag,
        "id": c.id,
        "lockDelete": !c.lock.can_delete(),
        "lockEdit": !c.lock.can_edit(),
        "temporary": c.temporary,
        "block": c.block,
        "showingPlaceholder": c.showing_placeholder,
        "placeholder": c.placeholder_shown(),
        "text": if c.showing_placeholder { String::new() } else { s.doc.control_text(r) },
        "start": super::pos_json(&r.start),
        "end": super::pos_json(&r.end),
    });
    match &c.kind {
        ControlKind::Text { multi_line } => out["multiLine"] = json!(multi_line),
        ControlKind::CheckBox { checked, checked_char, unchecked_char, .. } => {
            out["checked"] = json!(checked);
            out["checkedSymbol"] = json!(checked_char.to_string());
            out["uncheckedSymbol"] = json!(unchecked_char.to_string());
        }
        ControlKind::ComboBox { items, last_value } | ControlKind::DropDown { items, last_value } => {
            out["items"] = json!(items.iter().map(|i| json!({"display": i.display, "value": i.value()})).collect::<Vec<_>>());
            out["value"] = json!(last_value);
        }
        ControlKind::Date { full_date, format, .. } => {
            out["date"] = json!(full_date.get(..10).unwrap_or(""));
            out["format"] = json!(format);
        }
        _ => {}
    }
    out
}

fn info(s: &mut Session, v: &Value) -> CmdResult {
    let r = target(s, v)?;
    Ok(describe(s, &r))
}

fn apply_kind_properties(c: &mut ContentControl, v: &Value) -> Option<String> {
    let mut content = None;
    match &mut c.kind {
        ControlKind::Text { multi_line } => {
            if let Some(m) = p::bool(v, "multiLine") {
                *multi_line = m;
            }
        }
        ControlKind::ComboBox { items, .. } | ControlKind::DropDown { items, .. } => {
            if let Some(i) = items_param(v) {
                *items = i;
            }
        }
        ControlKind::Date { format, full_date, .. } => {
            if let Some(f) = short(v, "format").filter(|f| !f.trim().is_empty()) {
                *format = f;
                // The shown date follows the new format.
                if let Some((y, m, d)) = parse_date(full_date)
                    && !c.showing_placeholder
                {
                    content = Some(format_date_value(format, y, m, d));
                }
            }
        }
        ControlKind::CheckBox { checked, checked_char, unchecked_char, .. } => {
            if let Some(ch) = symbol_param(v, "checkedSymbol") {
                *checked_char = ch;
            }
            if let Some(ch) = symbol_param(v, "uncheckedSymbol") {
                *unchecked_char = ch;
            }
            content = Some((if *checked { *checked_char } else { *unchecked_char }).to_string());
        }
        _ => {}
    }
    content
}

fn properties(s: &mut Session, v: &Value) -> CmdResult {
    let r = target(s, v)?;
    let mut c = r.control.clone();
    let mut content: Option<String> = None;
    if let Some(t) = short(v, "title") {
        c.title = t;
    }
    if let Some(t) = short(v, "tag") {
        c.tag = t;
    }
    let (no_delete, no_edit) = (p::bool(v, "lockDelete").unwrap_or(!c.lock.can_delete()), p::bool(v, "lockEdit").unwrap_or(!c.lock.can_edit()));
    c.lock = ControlLock::from_flags(no_delete, no_edit);
    if let Some(t) = p::bool(v, "temporary") {
        c.temporary = t;
    }
    if let Some(t) = short(v, "placeholder").filter(|t| !t.trim().is_empty()) {
        if c.showing_placeholder && t != c.placeholder_shown() {
            content = Some(t.clone());
        }
        c.placeholder_text = t;
    }
    if let Some(kc) = apply_kind_properties(&mut c, v) {
        content = Some(kc);
    }
    if let Some(text) = content {
        let base = content_base(s, &r);
        let props = if c.showing_placeholder { placeholder_props(s, &base) } else { base };
        set_content(s, &r, &text, &props)?;
    }
    if let Some(slot) = s.doc.control_mut(&r.start) {
        *slot = c;
    }
    match s.doc.control_at(&r.content_start()) {
        Some(r) => Ok(describe(s, &r)),
        None => sel_result(s),
    }
}

fn toggle_check_box(s: &mut Session, v: &Value) -> CmdResult {
    let r = target(s, v)?;
    let ControlKind::CheckBox { checked, .. } = r.control.kind else {
        return Err(CmdError::Disabled("the selection isn't in a check box".into()));
    };
    if let Some(radio) = r.control.radio_state() {
        if !r.control.lock.can_edit() {
            return Err(locked(s, CANT_EDIT));
        }
        if p::bool(v, "value") == Some(false) {
            return Err(CmdError::Params("Select a different radio choice to change the group.".into()));
        }
        let mut changes: Vec<_> = s
            .doc
            .control_ranges(r.start.story)
            .into_iter()
            .filter(|peer| {
                peer.start != r.start
                    && peer.control.radio_state().is_some_and(|state| state.form == radio.form && state.group == radio.group)
                    && matches!(peer.control.kind, ControlKind::CheckBox { checked: true, .. })
            })
            .map(|peer| (peer, false))
            .collect();
        if !checked {
            changes.push((r, true));
        }
        // Replacing a mark can change its UTF-8 width. Apply later ranges first so earlier
        // positions remain valid. Imported radio choices occupy an ordinary inline range.
        changes.sort_unstable_by(|(a, _), (b, _)| b.start.cmp(&a.start));
        if changes.iter().any(|(range, _)| range.start.path != range.end.path) || changes.windows(2).any(|pair| pair[1].0.end > pair[0].0.start) {
            return Err(CmdError::Disabled("The radio choices overlap or span multiple paragraphs.".into()));
        }
        for (range, value) in changes {
            set_checkbox_state(s, &range, value)?;
        }
        return Ok(json!({"checked": true}));
    }
    let now = p::bool(v, "value").unwrap_or(!checked);
    set_checkbox_state(s, &r, now)?;
    Ok(json!({"checked": now}))
}

fn set_checkbox_state(s: &mut Session, r: &ControlRange, now: bool) -> Result<(), CmdError> {
    let ControlKind::CheckBox { checked_char, checked_font, unchecked_char, unchecked_font, .. } = &r.control.kind else {
        return Err(CmdError::Disabled("the selection isn't in a check box".into()));
    };
    if !r.control.lock.can_edit() {
        return Err(locked(s, CANT_EDIT));
    }
    let (ch, font) = if now { (*checked_char, checked_font) } else { (*unchecked_char, unchecked_font) };
    let mut props = replacement_props(s, r);
    if !font.is_empty() {
        props.font = Some(font.clone());
    }
    set_content(s, r, &ch.to_string(), &props)?;
    if let Some(c) = s.doc.control_mut(&r.start) {
        if let ControlKind::CheckBox { checked, .. } = &mut c.kind {
            *checked = now;
        }
        c.showing_placeholder = false;
    }
    Ok(())
}

fn choose_item(s: &mut Session, v: &Value) -> CmdResult {
    let r = target(s, v)?;
    let Some(items) = r.control.kind.items() else { return Err(CmdError::Disabled("the selection isn't in a combo box or drop-down list".into())) };
    if !r.control.lock.can_edit() {
        return Err(locked(s, CANT_EDIT));
    }
    let item = if let Some(i) = p::u64(v, "index") {
        items.get(usize::try_from(i).unwrap_or(usize::MAX))
    } else if let Some(val) = p::str(v, "value") {
        items.iter().find(|i| i.value() == val)
    } else if let Some(t) = p::str(v, "text") {
        items.iter().find(|i| i.display == t)
    } else {
        return Err(CmdError::Params("give index, value or text".into()));
    };
    let Some(item) = item.cloned() else { return Err(CmdError::Params("no such entry".into())) };
    let props = replacement_props(s, &r);
    let end = set_content(s, &r, &item.display, &props)?;
    if let Some(c) = s.doc.control_mut(&r.start) {
        if let ControlKind::ComboBox { last_value, .. } | ControlKind::DropDown { last_value, .. } = &mut c.kind {
            *last_value = item.value().to_string();
        }
        c.showing_placeholder = false;
    }
    s.sel = Selection::caret(after(&end));
    Ok(json!({"display": item.display, "value": item.value()}))
}

fn set_date(s: &mut Session, v: &Value) -> CmdResult {
    let r = target(s, v)?;
    let ControlKind::Date { format, .. } = &r.control.kind else { return Err(CmdError::Disabled("the selection isn't in a date picker".into())) };
    if !r.control.lock.can_edit() {
        return Err(locked(s, CANT_EDIT));
    }
    let (y, m, d) = p::str(v, "date").and_then(parse_date).ok_or_else(|| CmdError::Params("date: YYYY-MM-DD".into()))?;
    let text = format_date_value(format, y, m, d);
    let props = replacement_props(s, &r);
    let end = set_content(s, &r, &text, &props)?;
    if let Some(c) = s.doc.control_mut(&r.start) {
        if let ControlKind::Date { full_date, .. } = &mut c.kind {
            *full_date = format!("{y:04}-{m:02}-{d:02}T00:00:00Z");
        }
        c.showing_placeholder = false;
    }
    s.sel = Selection::caret(after(&end));
    Ok(json!({"date": format!("{y:04}-{m:02}-{d:02}"), "text": text}))
}

/// Just after the end marker at `end` (the caret leaves a control whose value was chosen).
fn after(end: &Pos) -> Pos {
    Pos { off: end.off + OBJ.len_utf8(), ..end.clone() }
}

fn remove_control(s: &mut Session, v: &Value) -> CmdResult {
    let r = target(s, v)?;
    if !r.control.lock.can_delete() {
        return Err(locked(s, CANT_DELETE));
    }
    let w = OBJ.len_utf8();
    // A placeholder goes with its control; real content stays.
    if r.control.showing_placeholder {
        s.doc.delete_range(&r.content_start(), &r.end)?;
    }
    let end = s.doc.control_at(&r.content_start()).map(|x| x.end).unwrap_or(r.end.clone());
    s.doc.para_mut(end.story, &end.path)?.delete(end.off, end.off + w)?;
    s.doc.para_mut(r.start.story, &r.start.path)?.delete(r.start.off, r.start.off + w)?;
    s.sel = Selection::caret(s.doc.clamp(&r.start));
    sel_result(s)
}

/// A date with a date picture (`M/d/yyyy`, `dddd, MMMM d, yyyy`…).
pub fn format_date_value(fmt: &str, y: i64, m: u32, d: u32) -> String {
    super::insert::format_date_parts(fmt, y, m as usize, d, (0, 0, 0), days_from_civil(y, m, d))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_parse_and_format() {
        assert_eq!(parse_date("2026-10-11"), Some((2026, 10, 11)));
        assert_eq!(parse_date("2024-02-29T00:00:00Z"), Some((2024, 2, 29)));
        assert_eq!(parse_date("2025-02-29"), None);
        assert_eq!(parse_date("20x6-1-1"), None);
        assert_eq!(parse_date("é"), None);
        assert_eq!(format_date_value("dddd, MMMM d, yyyy", 2026, 10, 11), "Sunday, October 11, 2026");
        assert_eq!(format_date_value("M/d/yyyy", 1970, 1, 1), "1/1/1970");
        assert_eq!(days_from_civil(1970, 1, 1), 0);
        assert_eq!(super::super::civil_from_days(days_from_civil(2000, 3, 1)), (2000, 3, 1));
    }

    #[test]
    fn parse_date_rejects_signs_and_non_digits() {
        for bad in ["2024-+1-+5", "+123-01-01", "2024-01-+5", "2024-+1-05", "-024-01-01"] {
            assert_eq!(parse_date(bad), None, "{bad}");
        }
        assert_eq!(parse_date("2024-01-05"), Some((2024, 1, 5)));
        assert_eq!(parse_date("2024-01-05T10:00:00"), Some((2024, 1, 5)));
    }

    #[test]
    fn days_from_civil_and_days_in_month_exact_beyond_chronos_range() {
        // Past `NaiveDate`'s ±262143 the 400-year cycles carry the result; values from the
        // pre-chrono formula, both directions, both sides of the epoch.
        for (y, m, d, days) in
            [(262_144i64, 1u32, 1u32, 95_026_602i64), (273_022, 10, 18, 99_000_000), (-262_145, 3, 1, -96_465_964), (-271_821, 4, 21, -99_999_999)]
        {
            assert_eq!(days_from_civil(y, m, d), days, "{y}-{m}-{d}");
            assert_eq!(super::super::civil_from_days(days), (y, m, d), "{days}");
        }
        assert_eq!(days_in_month(272_952, 2), 29, "272952 is a leap year");
        assert_eq!(days_in_month(-269_153, 2), 28);
        // The extremes must not overflow or panic (i128 intermediates / `rem_euclid`).
        let _ = (days_from_civil(i64::MAX, 12, 31), days_from_civil(i64::MIN, 1, 1), days_in_month(i64::MAX, 2), days_in_month(i64::MIN, 2));
    }
}

#[cfg(test)]
mod editing_tests {
    use std::sync::Arc;

    use serde_json::json;
    use wordcraft_doc::control::ControlKind;
    use wordcraft_doc::{Pos, StoryRef};

    use crate::Session;

    fn run(s: &mut Session, id: &str, v: serde_json::Value) -> serde_json::Value {
        s.run(id, &v).unwrap_or_else(|e| panic!("{id}: {e}"))
    }
    fn text(s: &Session) -> String {
        s.doc.plain_text(StoryRef::Body)
    }
    fn info(s: &mut Session) -> serde_json::Value {
        run(s, "developer.control", json!({}))
    }

    /// A form from German Word names its placeholder style `Platzhaltertext` ("Placeholder Text"),
    /// and each control's `w:rPr` gives the style entered text takes (`Eingabe`, bold black).
    /// Text typed over the placeholder takes the control's run properties, as in Word (17 of 17
    /// values filled in Word did); without them it drops the placeholder style whatever its id.
    /// WordCraft kept the German placeholder style, so entries stayed grey.
    #[test]
    fn typing_over_a_localized_placeholder_takes_the_controls_formatting() {
        use wordcraft_doc::props::{CharProps, Rgb, TextColor};
        use wordcraft_doc::styles::{Style, StyleKind};
        let style =
            |id: &str, name: &str, chr: CharProps| Style { id: id.into(), name: name.into(), kind: StyleKind::Character, chr, ..Default::default() };
        let typed_style = |run_props: Option<CharProps>| {
            let mut s = Session::new(wordcraft_doc::Document::new());
            let grey = CharProps { color: Some(TextColor::Rgb(Rgb(0x80, 0x80, 0x80))), ..Default::default() };
            Arc::make_mut(&mut s.doc.styles).styles.push(style("Platzhaltertext", "Placeholder Text", grey));
            Arc::make_mut(&mut s.doc.styles).styles.push(style("Eingabe", "Eingabe", CharProps { bold: Some(true), ..Default::default() }));
            run(&mut s, "text.insert", json!({"text": "Name: "}));
            run(&mut s, "developer.plainText", json!({"tag": "name"}));
            let start = s.doc.control_at(&s.sel.focus).unwrap().start;
            s.doc.control_mut(&start).unwrap().run_props = run_props;
            // The placeholder uses the document's own placeholder style; none is added.
            let r = s.doc.control_at(&s.sel.focus).unwrap();
            let shown = s.doc.para_at(&r.content_start()).unwrap().props_of_char(r.content_start().off).style.clone();
            assert_eq!(shown.as_deref(), Some("Platzhaltertext"));
            assert_eq!(s.doc.styles.styles.iter().filter(|st| st.name == "Placeholder Text").count(), 1);
            run(&mut s, "caret.right", json!({}));
            run(&mut s, "text.insert", json!({"text": "Ada"}));
            let r = s.doc.control_at(&s.sel.focus).unwrap();
            s.doc.para_at(&r.content_start()).unwrap().props_of_char(r.content_start().off).style.clone()
        };
        let eingabe = CharProps { style: Some("Eingabe".into()), ..Default::default() };
        assert_eq!(typed_style(Some(eingabe)).as_deref(), Some("Eingabe"), "the control's run properties");
        assert_eq!(typed_style(None), None, "no placeholder style left");
        // A producer that localizes the style's name as well: the showing placeholder's own
        // style goes all the same.
        let mut s = Session::new(wordcraft_doc::Document::new());
        let grey = CharProps { color: Some(TextColor::Rgb(Rgb(0x80, 0x80, 0x80))), ..Default::default() };
        Arc::make_mut(&mut s.doc.styles).styles.push(style("TexteEspaceReserve", "Texte de l'espace réservé", grey));
        run(&mut s, "text.insert", json!({"text": "Nom : "}));
        run(&mut s, "developer.plainText", json!({"tag": "nom"}));
        let r = s.doc.control_at(&s.sel.focus).unwrap();
        s.doc.format_range(&r.content_start(), &r.end, &|c| c.style = Some("TexteEspaceReserve".into())).unwrap();
        run(&mut s, "caret.right", json!({}));
        run(&mut s, "text.insert", json!({"text": "Ada"}));
        let r = s.doc.control_at(&s.sel.focus).unwrap();
        let typed = s.doc.para_at(&r.content_start()).unwrap().props_of_char(r.content_start().off).style.clone();
        assert_eq!(typed, None, "a placeholder style localized in id and name");
    }

    /// Typed text with line breaks in it (`type_text` with paragraphs, a typed paste) is the
    /// Enter key pressed between the lines, so a one-line control, where Enter does nothing, stays
    /// one paragraph, and a multi-line one splits (#3973: the line breaks went in as one command
    /// and split a one-line control).
    #[test]
    fn typed_line_breaks_do_not_split_a_one_line_control() {
        for (multi_line, paragraphs) in [(false, 1), (true, 2)] {
            let mut s = Session::new(wordcraft_doc::Document::new());
            run(&mut s, "text.insert", json!({"text": "Name: "}));
            run(&mut s, "developer.plainText", json!({"title": "Name", "tag": "name"}));
            run(&mut s, "developer.properties", json!({"control": "name", "multiLine": multi_line}));
            run(&mut s, "caret.right", json!({}));
            run(&mut s, "text.insert", json!({"text": "Ada\rLovelace", "raw": true}));
            assert_eq!(s.doc.body.len(), paragraphs, "multi-line control: {multi_line}");
            let r = s.doc.control_at(&s.sel.focus).unwrap();
            assert_eq!(r.control.tag, "name", "still inside the control");
        }
    }

    /// #9943 review: Shift+Enter (`text.lineBreak`) in a one-line control adds no line, and in a
    /// multi-line one it breaks the line.
    #[test]
    fn a_line_break_does_nothing_in_a_one_line_control() {
        for (multi_line, breaks) in [(false, 0), (true, 1)] {
            let mut s = Session::new(wordcraft_doc::Document::new());
            run(&mut s, "text.insert", json!({"text": "Name: "}));
            run(&mut s, "developer.plainText", json!({"title": "Name", "tag": "name"}));
            run(&mut s, "developer.properties", json!({"control": "name", "multiLine": multi_line}));
            run(&mut s, "caret.right", json!({}));
            run(&mut s, "text.insert", json!({"text": "Ada"}));
            run(&mut s, "text.lineBreak", json!({}));
            run(&mut s, "text.insert", json!({"text": "Lovelace"}));
            let text = s.doc.para(wordcraft_doc::StoryRef::Body, &wordcraft_doc::Path::top(0)).unwrap().plain_text();
            assert_eq!(text.matches('\n').count(), breaks, "multi-line control: {multi_line}: {text:?}");
            assert!(text.contains("Ada") && text.contains("Lovelace"));
        }
    }

    #[test]
    fn typing_replaces_the_placeholder_and_emptying_brings_it_back() {
        let mut s = Session::new(wordcraft_doc::Document::new());
        run(&mut s, "text.insert", json!({"text": "Name: "}));
        run(&mut s, "developer.plainText", json!({"title": "Name", "tag": "name"}));
        let i = info(&mut s);
        assert_eq!((i["type"].as_str(), i["showingPlaceholder"].as_bool()), (Some("plainText"), Some(true)));
        let placeholder = i["placeholder"].as_str().unwrap().to_string();
        assert_eq!(text(&s), format!("Name: {placeholder}"));
        // Typing anywhere in the placeholder replaces all of it, in ordinary formatting.
        run(&mut s, "caret.right", json!({}));
        run(&mut s, "text.insert", json!({"text": "A"}));
        run(&mut s, "text.insert", json!({"text": "da"}));
        assert_eq!(text(&s), "Name: Ada");
        let i = info(&mut s);
        assert_eq!((i["showingPlaceholder"].as_bool(), i["text"].as_str()), (Some(false), Some("Ada")));
        let r = s.doc.control_at(&s.sel.focus).unwrap();
        let para = s.doc.para_at(&r.content_start()).unwrap();
        assert_eq!(para.props_of_char(r.content_start().off).style, None, "not placeholder-styled");
        // Enter in a one-line control does nothing.
        run(&mut s, "text.newParagraph", json!({}));
        assert_eq!(s.doc.body.len(), 1);
        // Deleting all of it shows the placeholder again; Backspace at the content's start keeps the control.
        for _ in 0..3 {
            run(&mut s, "text.backspace", json!({}));
        }
        assert_eq!(text(&s), format!("Name: {placeholder}"));
        assert_eq!(info(&mut s)["showingPlaceholder"], true);
        run(&mut s, "text.backspace", json!({}));
        assert_eq!(text(&s), format!("Name: {placeholder}"));
        assert_eq!(s.doc.control_ranges(StoryRef::Body).len(), 1);
        // Undo goes back through the edits.
        run(&mut s, "edit.undo", json!({}));
        run(&mut s, "edit.undo", json!({}));
        assert_eq!(text(&s), "Name: A");
        // And the file keeps it.
        let back = wordcraft_docx::read(&wordcraft_docx::write(&s.doc).unwrap()).unwrap();
        assert_eq!(back.control_ranges(StoryRef::Body).first().map(|r| r.control.tag.clone()), Some("name".into()));
    }

    #[test]
    fn check_boxes_toggle_and_locks_refuse() {
        let mut s = Session::new(wordcraft_doc::Document::new());
        run(&mut s, "developer.checkBox", json!({"tag": "ok"}));
        assert_eq!(text(&s), "\u{2610}");
        // A check box takes no typing: at its edge the text goes beside it, over it it's refused.
        run(&mut s, "text.insert", json!({"text": "x"}));
        assert_eq!(text(&s), "x\u{2610}");
        run(&mut s, "edit.undo", json!({}));
        let r = s.doc.control_ranges(StoryRef::Body)[0].clone();
        s.sel = crate::Selection { anchor: r.content_start(), focus: r.end.clone() };
        assert!(s.run("text.insert", &json!({"text": "x"})).is_err());
        assert_eq!(run(&mut s, "developer.toggleCheckBox", json!({}))["checked"], true);
        assert_eq!(text(&s), "\u{2612}");
        assert!(matches!(s.doc.control_ranges(StoryRef::Body)[0].control.kind, ControlKind::CheckBox { checked: true, .. }));
        // Content locked: no toggling.
        run(&mut s, "developer.properties", json!({"control": "ok", "lockEdit": true}));
        assert!(s.run("developer.toggleCheckBox", &json!({"control": "ok"})).is_err());
        assert_eq!(text(&s), "\u{2612}");
        // Control locked: selecting it whole and deleting is refused, the document unchanged.
        run(&mut s, "developer.properties", json!({"control": "ok", "lockEdit": false, "lockDelete": true}));
        run(&mut s, "select.all", json!({}));
        let before = s.doc.clone();
        assert!(s.run("text.delete", &json!({})).is_err());
        assert_eq!(s.doc, before);
        assert!(s.status.contains("can't be deleted"));
        // Unlocked, it goes.
        run(&mut s, "developer.properties", json!({"control": "ok", "lockDelete": false}));
        run(&mut s, "select.all", json!({}));
        run(&mut s, "text.delete", json!({}));
        assert!(s.doc.control_ranges(StoryRef::Body).is_empty());
    }

    #[test]
    fn toggling_a_check_box_drops_tracked_revisions_from_the_old_mark() {
        use wordcraft_doc::props::{CharProps, PropChange};
        use wordcraft_doc::{Revision, RevisionKind};
        for track_changes in [false, true] {
            let mut s = Session::new(wordcraft_doc::Document::new());
            run(&mut s, "developer.checkBox", json!({"tag": "ok"}));
            let del_id = s.doc.revisions.len() as u32;
            s.doc.revisions.push(Revision::new(RevisionKind::Delete, "Ada", "2026-12-01T00:00:00Z"));
            let ins_id = s.doc.revisions.len() as u32;
            s.doc.revisions.push(Revision::new(RevisionKind::Insert, "Ada", "2026-12-01T00:00:00Z"));
            let fmt_id = s.doc.revisions.len() as u32;
            s.doc.revisions.push(Revision::new(RevisionKind::Format, "Ada", "2026-12-01T00:00:00Z"));
            let r = s.doc.control_ranges(StoryRef::Body)[0].clone();
            // Old mark carries a tracked deletion and format change, followed by a tracked insertion.
            s.doc
                .format_range(&r.content_start(), &r.end, &|c| {
                    c.del = Some(del_id);
                    c.fmt_change = PropChange::boxed(fmt_id, CharProps::default());
                })
                .unwrap();
            let ins_props = CharProps { ins: Some(ins_id), ..Default::default() };
            s.doc.insert_text(&r.end, "\u{2612}", &ins_props).unwrap();
            s.doc.settings.track_changes = track_changes;
            run(&mut s, "developer.toggleCheckBox", json!({"control": "ok"}));
            let r = s.doc.control_ranges(StoryRef::Body)[0].clone();
            let props = s.doc.para_at(&r.content_start()).unwrap().props_of_char(r.content_start().off).clone();
            assert_eq!(props.del, None, "track_changes={track_changes}: new mark must not inherit del");
            assert_eq!(props.ins, None, "track_changes={track_changes}: new mark must not inherit ins");
            assert_eq!(props.fmt_change, None, "track_changes={track_changes}: new mark must not inherit fmt_change");
            run(&mut s, "review.acceptAll", json!({}));
            assert_eq!(s.doc.control_ranges(StoryRef::Body).len(), 1, "track_changes={track_changes}: control stays");
            assert_eq!(text(&s), "\u{2612}", "track_changes={track_changes}: new mark survives Accept All");
        }
    }

    #[test]
    fn inserting_a_block_control_drops_tracked_revisions_from_end_markers() {
        use wordcraft_doc::props::{CharProps, PropChange};
        use wordcraft_doc::{Revision, RevisionKind};

        // Block rich text control over a tracked insertion: Reject All keeps both markers balanced.
        let mut s = Session::new(wordcraft_doc::Document::from_text("hello"));
        let ins_id = s.doc.revisions.len() as u32;
        s.doc.revisions.push(Revision::new(RevisionKind::Insert, "Ada", "2026-12-01T00:00:00Z"));
        let fmt_id = s.doc.revisions.len() as u32;
        s.doc.revisions.push(Revision::new(RevisionKind::Format, "Ada", "2026-12-01T00:00:00Z"));
        let p = s.doc.para_mut(StoryRef::Body, &wordcraft_doc::Path::top(0)).unwrap();
        let len = p.len();
        p.format(0, len, &|c| {
            c.ins = Some(ins_id);
            c.fmt_change = PropChange::boxed(fmt_id, CharProps::default());
        })
        .unwrap();
        s.sel = crate::Selection { anchor: wordcraft_doc::Pos::body(0, 0), focus: wordcraft_doc::Pos::body(0, len) };
        run(&mut s, "developer.richText", json!({"tag": "block"}));
        let r = s.doc.control_ranges(StoryRef::Body)[0].clone();
        let end_props = s.doc.para_at(&r.end).unwrap().props_of_char(r.end.off).clone();
        assert_eq!((end_props.ins, end_props.del, end_props.fmt_change), (None, None, None));
        run(&mut s, "review.rejectAll", json!({}));
        assert_eq!(s.doc.control_ranges(StoryRef::Body).len(), 1);
        assert!(!s.doc.has_unbalanced_controls());

        // Repeating section over a tracked deletion: Accept All keeps both control pairs balanced.
        let mut s = Session::new(wordcraft_doc::Document::from_text("item"));
        let del_id = s.doc.revisions.len() as u32;
        s.doc.revisions.push(Revision::new(RevisionKind::Delete, "Ada", "2026-12-01T00:00:00Z"));
        let p = s.doc.para_mut(StoryRef::Body, &wordcraft_doc::Path::top(0)).unwrap();
        let len = p.len();
        p.format(0, len, &|c| c.del = Some(del_id)).unwrap();
        s.sel = crate::Selection { anchor: wordcraft_doc::Pos::body(0, 0), focus: wordcraft_doc::Pos::body(0, len) };
        run(&mut s, "developer.repeatingSection", json!({"tag": "rep"}));
        let ranges = s.doc.control_ranges(StoryRef::Body);
        assert_eq!(ranges.len(), 2);
        for r in &ranges {
            let end_props = s.doc.para_at(&r.end).unwrap().props_of_char(r.end.off).clone();
            assert_eq!((end_props.ins, end_props.del, end_props.fmt_change), (None, None, None));
        }
        run(&mut s, "review.acceptAll", json!({}));
        assert_eq!(s.doc.control_ranges(StoryRef::Body).len(), 2);
        assert!(!s.doc.has_unbalanced_controls());
    }

    const CLICK: &str = "Click the check box";

    /// `Agree `, a ticked check box, `now`: the control starts at 6, its mark at 9, its end is at
    /// 12 and the text behind it at 15.
    fn agree() -> Session {
        let mut s = Session::new(wordcraft_doc::Document::from_text("Agree now"));
        run(&mut s, "caret.set", json!({"pos": Pos::body(0, 6)}));
        run(&mut s, "developer.checkBox", json!({"tag": "ok", "checked": true}));
        s
    }

    fn select(s: &mut Session, a: usize, b: usize) {
        run(s, "select.range", json!({"anchor": Pos::body(0, a), "focus": Pos::body(0, b)}));
    }

    fn boxes(s: &Session) -> usize {
        s.doc.control_ranges(StoryRef::Body).len()
    }

    /// The command is refused, the status bar says `why`, and there is nothing new to undo.
    fn refused(s: &mut Session, id: &str, v: serde_json::Value, why: &str) {
        let (before, depth) = (s.doc.clone(), s.undo_depth());
        assert!(s.run(id, &v).is_err(), "{id} is refused");
        assert!(s.status.contains(why), "{id} says: {}", s.status);
        assert_eq!(s.doc, before, "{id}");
        assert_eq!(s.undo_depth(), depth, "{id}");
    }

    /// Without its mark a check box is an empty control that nobody sees (#11897).
    #[test]
    fn delete_and_backspace_leave_a_check_box_its_mark() {
        let settings = [
            ("review.trackChanges", json!({"value": false})),
            ("review.trackChanges", json!({"value": true})),
            ("review.restrict", json!({"mode": "forms"})),
        ];
        for (setting, value) in settings {
            for checked in [false, true] {
                for (id, caret) in [("text.delete", 9), ("text.backspace", 12)] {
                    let mut s = agree();
                    run(&mut s, "developer.toggleCheckBox", json!({"control": "ok", "value": checked}));
                    run(&mut s, setting, value.clone());
                    select(&mut s, caret, caret);
                    refused(&mut s, id, json!({}), CLICK);
                }
            }
        }
    }

    #[test]
    fn a_selection_that_starts_at_a_check_box_mark_is_refused_as_for_typing() {
        for b in [12, 15, 18] {
            for (id, v) in [("text.insert", json!({"text": "x"})), ("text.delete", json!({})), ("edit.cut", json!({}))] {
                let mut s = agree();
                select(&mut s, 9, b);
                refused(&mut s, id, v, CLICK);
            }
        }
        // A guide over the mark would put an object in its place.
        let mut s = agree();
        select(&mut s, 9, 12);
        refused(&mut s, "format.phonetic", json!({"ruby": "x"}), CLICK);
        // Under Track Changes a sentence is cut in a way of its own, so that it can be moved.
        let mut s = Session::new(wordcraft_doc::Document::from_text("Yes to all of this."));
        run(&mut s, "caret.set", json!({"pos": Pos::body(0, 0)}));
        run(&mut s, "developer.checkBox", json!({}));
        run(&mut s, "review.trackChanges", json!({"value": true}));
        let end = s.doc.end_of(StoryRef::Body).off;
        select(&mut s, 3, end);
        refused(&mut s, "edit.cut", json!({}), CLICK);
    }

    /// Up to behind the mark looks like the whole box, whose end is one more step.
    #[test]
    fn a_check_box_selected_from_in_front_goes_whole_in_one_undo_step() {
        for (a, left) in [(0, "now"), (6, "Agree now")] {
            for (id, v, typed) in [("text.delete", json!({}), ""), ("edit.cut", json!({}), ""), ("text.insert", json!({"text": "x"}), "x")] {
                let mut s = agree();
                select(&mut s, a, 12);
                let before = s.doc.clone();
                run(&mut s, id, v);
                assert_eq!(text(&s), left.replace("now", &format!("{typed}now")), "{id}");
                assert_eq!(boxes(&s), 0, "{id} leaves no empty control");
                run(&mut s, "edit.undo", json!({}));
                assert_eq!(s.doc, before, "{id}");
            }
        }
    }

    /// A protected form keeps its fields: a selection that takes the box whole, or up to behind
    /// its mark, is refused there, and ticking the box still works.
    #[test]
    fn a_form_keeps_its_check_boxes_when_a_selection_takes_them() {
        // The text beside the box is no help to the check of the form: with the box last in its
        // line, nothing but the box itself goes.
        for (a, b) in [(6, 12), (6, 15), (9, 12)] {
            for id in ["text.delete", "edit.cut"] {
                let mut s = Session::new(wordcraft_doc::Document::from_text("Agree "));
                run(&mut s, "caret.set", json!({"pos": Pos::body(0, 6)}));
                run(&mut s, "developer.checkBox", json!({"tag": "ok", "checked": true}));
                run(&mut s, "review.restrict", json!({"mode": "forms"}));
                select(&mut s, a, b);
                let (before, depth) = (s.doc.clone(), s.undo_depth());
                assert!(s.run(id, &json!({})).is_err(), "{id} {a}..{b}");
                assert_eq!(s.doc, before, "{id} {a}..{b}");
                assert_eq!(s.undo_depth(), depth, "{id} {a}..{b}");
            }
        }
        let mut s = agree();
        run(&mut s, "review.restrict", json!({"mode": "forms"}));
        run(&mut s, "developer.toggleCheckBox", json!({"control": "ok", "value": false}));
        assert_eq!(boxes(&s), 1);
    }

    /// A field of a form stays the field that it is: another one can't be pasted over it, also when it looks the same.
    #[test]
    fn a_form_refuses_another_field_in_place_of_a_check_box() {
        for other in ["a date", "another box without a name", "a choice of another group"] {
            // `Agree `, a box, `now`, the other field: only its number or its group tells the last two from the box.
            let mut s = Session::new(wordcraft_doc::Document::from_text("Agree now"));
            select(&mut s, 6, 6);
            run(&mut s, "developer.checkBox", json!({}));
            run(&mut s, "caret.docEnd", json!({}));
            let command = if other == "a date" { "developer.datePicker" } else { "developer.checkBox" };
            run(&mut s, command, json!({}));
            if other == "a choice of another group" {
                let line = s.doc.para_mut(StoryRef::Body, &wordcraft_doc::Path::top(0)).unwrap();
                let controls = line.objects.iter_mut().filter_map(|object| match object {
                    wordcraft_doc::InlineObject::ControlStart { control } => Some(control),
                    _ => None,
                });
                for (control, group) in controls.zip(["yes", "no"]) {
                    control.id = None;
                    control.radio = Some(wordcraft_doc::control::RadioState { group: group.into(), ..Default::default() });
                }
            }
            let ranges = s.doc.control_ranges(StoryRef::Body);
            assert_eq!(ranges.len(), 2, "{other}");
            select(&mut s, ranges[1].start.off, ranges[1].end.off + 3);
            run(&mut s, "edit.copy", json!({}));
            run(&mut s, "review.restrict", json!({"mode": "forms"}));
            select(&mut s, 6, 15);
            let before = s.doc.clone();
            assert!(s.run("edit.paste", &json!({})).is_err(), "{other} in place of the box");
            assert_eq!(s.doc, before, "{other}");
        }
    }

    /// Filling in a form changes what its fields hold and not which fields they are.
    #[test]
    fn a_form_takes_what_is_filled_in() {
        let mut s = agree();
        run(&mut s, "caret.docEnd", json!({}));
        run(&mut s, "developer.dropDown", json!({"tag": "size", "items": ["Small", "Large"]}));
        run(&mut s, "caret.docEnd", json!({}));
        run(&mut s, "developer.datePicker", json!({"tag": "when", "format": "yyyy-MM-dd"}));
        run(&mut s, "caret.docEnd", json!({}));
        run(&mut s, "developer.plainText", json!({"tag": "name"}));
        run(&mut s, "review.restrict", json!({"mode": "forms"}));
        run(&mut s, "developer.toggleCheckBox", json!({"control": "ok", "value": false}));
        run(&mut s, "developer.chooseItem", json!({"control": "size", "value": "Large"}));
        run(&mut s, "developer.setDate", json!({"control": "when", "date": "2026-10-12"}));
        let name = s.doc.control_ranges(StoryRef::Body).into_iter().find(|r| r.control.tag == "name").unwrap();
        s.sel = crate::Selection::caret(Pos { off: name.start.off + 3, ..name.start });
        run(&mut s, "text.insert", json!({"text": "Ada"}));
        assert_eq!(text(&s), "Agree \u{2610}nowLarge2026-10-12Ada");
        for _ in 0..3 {
            run(&mut s, "text.backspace", json!({}));
        }
        let name = s.doc.control_ranges(StoryRef::Body).into_iter().find(|r| r.control.tag == "name").unwrap();
        assert!(name.control.showing_placeholder, "the emptied field shows its placeholder again");
    }

    #[test]
    fn a_check_box_cut_from_in_front_comes_back_as_a_check_box() {
        for (cut, back) in [("edit.cut", "edit.paste"), ("edit.spike", "edit.insertSpike")] {
            let mut s = agree();
            select(&mut s, 0, 12);
            run(&mut s, cut, json!({}));
            run(&mut s, back, json!({}));
            run(&mut s, "developer.toggleCheckBox", json!({"control": "ok"}));
            // The Spike gives back what it collected as paragraphs.
            assert_eq!(text(&s).replace('\n', ""), "Agree \u{2610}now", "{cut}");
        }
        // A box that was put in right behind the mark of another one ends together with it.
        let mut s = agree();
        select(&mut s, 12, 12);
        run(&mut s, "developer.checkBox", json!({}));
        select(&mut s, 0, 18);
        run(&mut s, "edit.cut", json!({}));
        assert_eq!((text(&s).as_str(), boxes(&s)), ("now", 0));
        run(&mut s, "edit.paste", json!({}));
        assert_eq!((text(&s).as_str(), boxes(&s)), ("Agree \u{2612}\u{2610}now", 2));
        // The rows of a block selection.
        let (mut s, marks) = two_rows();
        run(&mut s, "select.column", marks);
        run(&mut s, "edit.cut", json!({}));
        run(&mut s, "edit.paste", json!({}));
        for tag in ["first", "second"] {
            run(&mut s, "developer.toggleCheckBox", json!({"control": tag}));
        }
        assert_eq!(text(&s), "Agree \u{2612}\n\u{2612}now\nAgree now");
    }

    #[test]
    fn a_locked_check_box_selected_from_in_front_stays() {
        for (lock, why) in [("lockEdit", "can't be edited"), ("lockDelete", "can't be deleted")] {
            let mut s = agree();
            run(&mut s, "developer.properties", json!({"control": "ok", lock: true}));
            select(&mut s, 0, 12);
            refused(&mut s, "text.delete", json!({}), why);
        }
    }

    #[test]
    fn replace_all_leaves_check_boxes_their_marks() {
        for track_changes in [false, true] {
            let mut s = agree();
            s.doc.settings.track_changes = track_changes;
            refused(&mut s, "edit.replaceAll", json!({"text": "\u{2612}", "with": "x"}), CLICK);
        }
    }

    /// Two lines of `Agree `, a check box and `now`, and the params of a block selection of the
    /// two marks.
    fn two_rows() -> (Session, serde_json::Value) {
        let mut s = Session::new(wordcraft_doc::Document::from_text("Agree now\nAgree now"));
        for (row, tag) in [(0, "first"), (1, "second")] {
            run(&mut s, "caret.set", json!({"pos": Pos::body(row, 6)}));
            run(&mut s, "developer.checkBox", json!({"tag": tag}));
        }
        (s, json!({"anchor": Pos::body(0, 9), "focus": Pos::body(1, 12)}))
    }

    /// A block selection is deleted row by row, the last one first, and each row asks as any
    /// selection does. With the lock in the first row the other box is gone when the refusal
    /// comes, and has to be back.
    #[test]
    fn a_block_selection_takes_check_boxes_whole_and_heeds_their_locks() {
        let (mut s, marks) = two_rows();
        for locked in ["second", "first"] {
            run(&mut s, "developer.properties", json!({"control": locked, "lockEdit": true}));
            run(&mut s, "select.column", marks.clone());
            refused(&mut s, "text.delete", json!({}), "can't be edited");
            run(&mut s, "developer.properties", json!({"control": locked, "lockEdit": false}));
        }
        run(&mut s, "select.column", marks);
        run(&mut s, "text.delete", json!({}));
        assert_eq!(text(&s), "Agree now\nAgree now");
        assert_eq!(boxes(&s), 0);
    }

    /// The keyboard's block selection is still on after a refusal: the arrow keys go on moving its corner.
    #[test]
    fn a_refused_deletion_leaves_the_column_mode_on() {
        let (mut s, _) = two_rows();
        run(&mut s, "developer.properties", json!({"control": "first", "lockDelete": true}));
        run(&mut s, "caret.set", json!({"pos": Pos::body(0, 0)}));
        run(&mut s, "select.column", json!({"on": true}));
        run(&mut s, "caret.end", json!({}));
        for (key, rows) in [("caret.down", 2), ("caret.up", 1)] {
            let block = run(&mut s, key, json!({}));
            assert_eq!((block["columnMode"].as_bool(), block["rows"].as_array().map(Vec::len)), (Some(true), Some(rows)), "{key}: {block}");
            refused(&mut s, "text.delete", json!({}), "can't be deleted");
        }
    }

    #[test]
    fn the_keys_step_over_a_check_box_that_is_marked_as_deleted() {
        let mut s = agree();
        run(&mut s, "review.trackChanges", json!({"value": true}));
        select(&mut s, 6, 15);
        run(&mut s, "text.delete", json!({}));
        for (id, from, to) in [("text.delete", 6, 15), ("text.backspace", 15, 6)] {
            select(&mut s, from, from);
            for _ in 0..3 {
                run(&mut s, id, json!({}));
            }
            assert_eq!(s.sel, crate::Selection::caret(Pos::body(0, to)), "{id}");
        }
        // With Track Changes off they would take the mark for good.
        run(&mut s, "review.trackChanges", json!({"value": false}));
        select(&mut s, 9, 9);
        refused(&mut s, "text.delete", json!({}), CLICK);
    }

    /// The box's own symbol is its mark, also when it is marked as deleted and other text beside it is not.
    #[test]
    fn text_beside_a_check_box_mark_that_is_marked_as_deleted_can_be_deleted() {
        let mut s = agree();
        run(&mut s, "review.trackChanges", json!({"value": true}));
        select(&mut s, 6, 15);
        run(&mut s, "text.delete", json!({}));
        run(&mut s, "review.trackChanges", json!({"value": false}));
        let line = s.doc.para_mut(StoryRef::Body, &wordcraft_doc::Path::top(0)).unwrap();
        line.insert_text(12, "Yes", &wordcraft_doc::CharProps::default()).unwrap();
        select(&mut s, 9, 12);
        refused(&mut s, "text.delete", json!({}), CLICK);
        select(&mut s, 12, 15);
        run(&mut s, "text.delete", json!({}));
        assert_eq!(text(&s), "Agree \u{2612}now");
    }

    /// Text can stand in the control in front of the mark: a link that is put in right after
    /// Developer › Check Box, what a control left there when it was removed, or, from another
    /// program, the old mark, marked as deleted. None of it is the mark.
    #[test]
    fn the_text_in_front_of_a_check_box_mark_can_be_deleted_and_the_mark_stays() {
        fn link(s: &mut Session) {
            run(s, "insert.link", json!({"url": "https://example.com", "text": "terms"}));
        }
        let in_front: [fn(&mut Session); 4] = [
            link,
            |s| {
                run(s, "developer.plainText", json!({"tag": "name"}));
                run(s, "text.insert", json!({"text": "Ada"}));
                run(s, "developer.removeControl", json!({"control": "name"}));
            },
            |s| {
                s.doc.revisions.push(crate::cmd::made_revision(wordcraft_doc::RevisionKind::Delete, "Ada".into(), crate::cmd::now_iso()));
                let deleted = wordcraft_doc::props::CharProps { del: Some(0), ..Default::default() };
                s.doc.insert_text(&Pos::body(0, 9), "\u{2612}", &deleted).unwrap();
            },
            // The mark in a symbol font, which the control names by the font's code (00FE) and the
            // text holds as F0FE, as `w:sym` writes it.
            |s| {
                run(s, "developer.properties", json!({"control": "ok", "checkedSymbol": "\u{FE}"}));
                s.doc.delete_range(&Pos::body(0, 9), &Pos::body(0, 11)).unwrap();
                s.doc.insert_text(&Pos::body(0, 9), "\u{F0FE}", &Default::default()).unwrap();
                select(s, 9, 9);
                link(s);
            },
        ];
        for track_changes in [false, true] {
            for put_in in in_front {
                let mut s = agree();
                put_in(&mut s);
                s.doc.settings.track_changes = track_changes;
                let content = |s: &Session| {
                    let r = &s.doc.control_ranges(StoryRef::Body)[0];
                    (r.content_start().off, r.end.off)
                };
                let (start, end) = content(&s);
                for (id, caret) in [("text.delete", end - 3), ("text.backspace", end)] {
                    select(&mut s, caret, caret);
                    refused(&mut s, id, json!({}), CLICK);
                }
                select(&mut s, start, end - 3);
                run(&mut s, "text.delete", json!({}));
                run(&mut s, "review.acceptAll", json!({}));
                assert_eq!(content(&s), (start, start + 3), "only the mark is left");
            }
        }
        // A file can show a symbol that its control doesn't name.
        let mut s = agree();
        s.doc.delete_range(&Pos::body(0, 9), &Pos::body(0, 12)).unwrap();
        s.doc.insert_text(&Pos::body(0, 9), "\u{2713}", &Default::default()).unwrap();
        select(&mut s, 9, 9);
        refused(&mut s, "text.delete", json!({}), CLICK);
    }

    /// After Developer › Check Box the caret is still in the control, so what is put in next
    /// stands beside the mark.
    #[test]
    fn what_stands_beside_a_check_box_mark_can_be_deleted_and_the_mark_stays() {
        let picture = json!({"data": crate::cmd::insert::base64_encode(&crate::tests::tiny_png()), "width": 20});
        for (id, v) in [("insert.picture", picture.clone()), ("developer.plainText", json!({})), ("insert.table", json!({"rows": 1, "cols": 1}))] {
            let mut s = agree();
            select(&mut s, 9, 9);
            run(&mut s, id, v);
            let find = |s: &Session| {
                let mut paths = s.doc.para_paths(StoryRef::Body).into_iter();
                paths.find_map(|path| {
                    let off = s.doc.para(StoryRef::Body, &path)?.text.find('\u{2612}')?;
                    Some(Pos { story: StoryRef::Body, path, off })
                })
            };
            s.sel = crate::Selection::caret(find(&s).unwrap());
            refused(&mut s, "text.delete", json!({}), CLICK);
        }
        // The picture goes again.
        let mut s = agree();
        select(&mut s, 9, 9);
        run(&mut s, "insert.picture", picture);
        select(&mut s, 9, 12);
        run(&mut s, "text.delete", json!({}));
        let line = |s: &Session| s.doc.para(StoryRef::Body, &wordcraft_doc::Path::top(0)).map(|p| p.text.clone());
        assert_eq!(line(&s), line(&agree()));
        // The text in the other control can be typed and corrected.
        select(&mut s, 9, 9);
        run(&mut s, "developer.plainText", json!({}));
        run(&mut s, "text.insert", json!({"text": "Ada"}));
        run(&mut s, "text.backspace", json!({}));
        assert_eq!(text(&s), "Agree Ad\u{2612}now");
    }

    #[test]
    fn what_does_not_take_a_check_box_mark_is_deleted_as_before() {
        // The text in front, up to the mark: the box stays.
        let mut s = agree();
        select(&mut s, 0, 9);
        run(&mut s, "text.delete", json!({}));
        assert_eq!((text(&s).as_str(), boxes(&s)), ("\u{2612}now", 1));
        // The text of another control, from in front of it: that control stays.
        let mut s = replacement_control();
        select(&mut s, 0, 6);
        run(&mut s, "text.delete", json!({}));
        assert_eq!((text(&s).as_str(), boxes(&s)), (" cat", 1));
        // A box that an earlier version left empty: Delete in front of it doesn't take it away.
        let mut s = agree();
        s.doc.delete_range(&Pos::body(0, 9), &Pos::body(0, 12)).unwrap();
        select(&mut s, 6, 6);
        run(&mut s, "text.delete", json!({}));
        assert_eq!((text(&s).as_str(), boxes(&s)), ("Agree now", 1));
        // Only a caret behind the mark: what is put in there marks nothing of the box as deleted.
        let mut s = agree();
        run(&mut s, "review.trackChanges", json!({"value": true}));
        select(&mut s, 12, 12);
        run(&mut s, "insert.table", json!({"rows": 1, "cols": 1}));
        run(&mut s, "review.acceptAll", json!({}));
        assert_eq!(boxes(&s), 1);
    }

    fn replacement_control() -> Session {
        let mut s = Session::new(wordcraft_doc::Document::from_text("cat cat"));
        run(&mut s, "edit.find", json!({"text": "cat"}));
        run(&mut s, "developer.richText", json!({"tag": "protected"}));
        assert_eq!(text(&s), "cat cat");
        s
    }

    #[test]
    fn a_picture_is_refused_in_content_locked_against_editing_with_a_collapsed_caret_too() {
        let png = crate::cmd::insert::base64_encode(&crate::tests::tiny_png());
        for paste_special in [false, true] {
            let mut s = replacement_control();
            run(&mut s, "developer.properties", json!({"control": "protected", "lockEdit": true}));
            let r = s.doc.control_ranges(StoryRef::Body)[0].clone();
            let inside = wordcraft_doc::Pos { off: r.content_start().off + 1, ..r.content_start() };
            let media_before = s.doc.media.len();
            for caret in [inside, r.content_start(), r.end.clone()] {
                s.sel = crate::Selection::caret(caret);
                let before = s.doc.clone();
                let undo_depth = s.undo_depth();
                let result = if paste_special {
                    s.run("edit.pasteSpecial", &json!({"as": "picture", "picture": png}))
                } else {
                    s.run("insert.picture", &json!({"data": png}))
                };
                assert!(result.is_err(), "paste_special {paste_special}");
                assert!(s.status.contains("can't be edited"), "{}", s.status);
                assert_eq!(s.doc, before);
                assert_eq!(s.doc.media.len(), media_before, "the refused picture's bytes are not kept");
                assert_eq!(s.undo_depth(), undo_depth);
            }
            // Unlocked, the same caret takes it.
            run(&mut s, "developer.properties", json!({"control": "protected", "lockEdit": false}));
            s.sel = crate::Selection::caret(wordcraft_doc::Pos { off: r.content_start().off + 1, ..r.content_start() });
            let result = if paste_special {
                s.run("edit.pasteSpecial", &json!({"as": "picture", "picture": png}))
            } else {
                s.run("insert.picture", &json!({"data": png}))
            };
            assert!(result.is_ok(), "{result:?}");
        }
    }

    #[test]
    fn replace_all_refuses_locked_content_without_partial_edits() {
        for track_changes in [false, true] {
            let mut s = replacement_control();
            run(&mut s, "developer.properties", json!({"control": "protected", "lockEdit": true}));
            s.doc.settings.track_changes = track_changes;
            let before = s.doc.clone();
            let selection = s.sel.clone();
            let undo_depth = s.undo_depth();
            // The later, unlocked match would be replaced before the locked one.
            assert!(s.run("edit.replaceAll", &json!({"text": "cat", "with": "fox"})).is_err());
            assert!(s.status.contains("can't be edited"));
            assert_eq!(s.doc, before);
            assert_eq!(s.sel, selection);
            assert_eq!(s.undo_depth(), undo_depth);
        }
    }

    #[test]
    fn replace_all_respects_control_delete_locks_but_allows_content_edits() {
        let mut s = replacement_control();
        run(&mut s, "developer.properties", json!({"control": "protected", "lockDelete": true}));
        let before = s.doc.clone();
        // Matching both control markers would delete the control itself.
        assert!(s.run("edit.replaceAll", &json!({"text": "^gcat^g", "with": "fox"})).is_err());
        assert!(s.status.contains("can't be deleted"));
        assert_eq!(s.doc, before);
        // A deletion lock still permits editing the text inside the control.
        assert_eq!(run(&mut s, "edit.replaceAll", json!({"text": "cat", "with": "fox"}))["replaced"], 2);
        assert_eq!(text(&s), "fox fox");
        assert_eq!(s.doc.control_ranges(StoryRef::Body).len(), 1);
        run(&mut s, "edit.undo", json!({}));
        assert_eq!(s.doc, before);
    }

    #[test]
    fn lists_dates_and_blocks() {
        let mut s = Session::new(wordcraft_doc::Document::new());
        run(&mut s, "developer.dropDown", json!({"tag": "size", "items": ["Small", {"display": "Large", "value": "L"}]}));
        run(&mut s, "developer.chooseItem", json!({"control": "size", "value": "L"}));
        run(&mut s, "text.insert", json!({"text": " on "}));
        run(&mut s, "developer.datePicker", json!({"tag": "when", "format": "yyyy-MM-dd"}));
        run(&mut s, "developer.setDate", json!({"control": "when", "date": "2026-10-11"}));
        assert_eq!(text(&s), "Large on 2026-10-11");
        assert!(s.run("developer.setDate", &json!({"control": "when", "date": "2026-02-30"})).is_err());
        // A block control around two paragraphs, and a repeating section.
        run(&mut s, "text.newParagraph", json!({}));
        run(&mut s, "text.insert", json!({"text": "Item"}));
        run(&mut s, "select.all", json!({}));
        run(&mut s, "developer.richText", json!({"title": "All"}));
        run(&mut s, "developer.repeatingSection", json!({}));
        let doc = wordcraft_docx::read(&wordcraft_docx::write(&s.doc).unwrap()).unwrap();
        let kinds: Vec<_> = doc.control_ranges(StoryRef::Body).iter().map(|r| (r.control.kind.name(), r.control.block)).collect();
        for k in [("dropDown", false), ("date", false), ("richText", true), ("repeatingSection", true), ("repeatingSectionItem", true)] {
            assert!(kinds.contains(&k), "{k:?} in {kinds:?}");
        }
        assert_eq!(doc.plain_text(StoryRef::Body), s.doc.plain_text(StoryRef::Body));
    }

    /// `Name: ` and a plain text control that shows its placeholder; returns the placeholder too.
    fn name_field() -> (Session, String) {
        let mut s = Session::new(wordcraft_doc::Document::new());
        run(&mut s, "text.insert", json!({"text": "Name: "}));
        run(&mut s, "developer.plainText", json!({"tag": "name"}));
        let placeholder = info(&mut s)["placeholder"].as_str().unwrap().to_string();
        (s, placeholder)
    }

    /// Type `!` at the end of the only control.
    fn type_at_its_end(s: &mut Session) {
        let r = s.doc.control_ranges(StoryRef::Body).remove(0);
        s.sel = crate::Selection::caret(r.end);
        run(s, "text.insert", json!({"text": "!"}));
    }

    /// Replace All in a placeholder leaves content (#12658): typing adds to it, where it took the
    /// placeholder's place before. That holds for all of the placeholder and for a part of it.
    #[test]
    fn text_that_replace_all_puts_in_a_placeholder_is_content() {
        let placeholder = name_field().1;
        let word = placeholder.split(' ').next_back().unwrap();
        for (find, left) in [(placeholder.as_str(), "NEW".to_string()), (word, placeholder.replace(word, "NEW"))] {
            let (mut s, _) = name_field();
            let before = s.doc.clone();
            assert_eq!(run(&mut s, "edit.replaceAll", json!({"text": find, "with": "NEW"}))["replaced"], 1, "{find}");
            let r = s.doc.control_ranges(StoryRef::Body).remove(0);
            assert!(!r.control.showing_placeholder, "{find}");
            let para = s.doc.para_at(&r.start).unwrap();
            let styles =
                |para: &wordcraft_doc::Paragraph| (r.content_start().off..r.end.off).filter_map(|off| para.props_of_char(off).style.clone()).count();
            assert_eq!(styles(para), 0, "{find}: none of it looks like a placeholder");
            type_at_its_end(&mut s);
            assert_eq!(text(&s), format!("Name: {left}!"), "{find}");
            // Undo brings the placeholder back as one.
            run(&mut s, "edit.undo", json!({}));
            run(&mut s, "edit.undo", json!({}));
            assert_eq!(s.doc, before, "{find}");
        }
    }

    /// Replace All with nothing is deleting: the control it empties shows its placeholder, whether
    /// it was the placeholder or content that went.
    #[test]
    fn a_control_that_replace_all_empties_shows_its_placeholder() {
        let placeholder = name_field().1;
        for content in [None, Some("cat")] {
            let (mut s, _) = name_field();
            if content.is_some() {
                run(&mut s, "text.insert", json!({"text": "cat"}));
            }
            let find = content.unwrap_or(&placeholder);
            run(&mut s, "edit.replaceAll", json!({"text": find, "with": ""}));
            let r = s.doc.control_ranges(StoryRef::Body).remove(0);
            assert!(r.control.showing_placeholder, "{find}");
            assert_eq!(text(&s), format!("Name: {placeholder}"), "{find}");
            type_at_its_end(&mut s);
            assert_eq!(text(&s), "Name: !", "{find}");
        }
    }

    /// Replace, one match at a time, comes to an end when it replaces a word of a placeholder with
    /// nothing: the placeholder must not come back to be found again.
    #[test]
    fn replace_with_nothing_in_a_placeholder_runs_out_of_matches() {
        let (mut s, placeholder) = name_field();
        let word = placeholder.split(' ').next_back().unwrap();
        run(&mut s, "caret.set", json!({"pos": Pos::body(0, 0)}));
        let mut remaining = serde_json::Value::Null;
        for _ in 0..3 {
            remaining = run(&mut s, "edit.replace", json!({"text": word, "with": ""}))["remaining"].clone();
        }
        assert_eq!(remaining, 0);
    }

    /// What Replace All leaves in place of a placeholder is formatted as text typed there is: in the
    /// control's own run properties, else without the placeholder's style, also one that a producer
    /// gave its own id and name.
    #[test]
    fn replace_all_over_a_localized_placeholder_takes_the_controls_formatting() {
        use wordcraft_doc::props::CharProps;
        use wordcraft_doc::styles::{Style, StyleKind};
        let eingabe = CharProps { style: Some("Eingabe".into()), ..Default::default() };
        for run_props in [None, Some(eingabe)] {
            let (mut s, placeholder) = name_field();
            for id in ["Platzhaltertext", "Eingabe"] {
                let style = Style { id: id.into(), name: id.into(), kind: StyleKind::Character, ..Default::default() };
                Arc::make_mut(&mut s.doc.styles).styles.push(style);
            }
            let r = s.doc.control_ranges(StoryRef::Body).remove(0);
            s.doc.format_range(&r.content_start(), &r.end, &|c| c.style = Some("Platzhaltertext".into())).unwrap();
            s.doc.control_mut(&r.start).unwrap().run_props = run_props.clone();
            run(&mut s, "edit.replaceAll", json!({"text": placeholder, "with": "NEW"}));
            let style = s.doc.para_at(&r.start).unwrap().props_of_char(r.content_start().off).style.clone();
            assert_eq!(style, run_props.and_then(|p| p.style));
        }
    }

    /// What Replace All leaves of a placeholder becomes content in new formatting, and no more than
    /// its formatting changes: a word that is marked as deleted stays so, and a link stays a link.
    #[test]
    fn replace_all_in_a_placeholder_keeps_revision_marks_and_links() {
        let (mut s, placeholder) = name_field();
        let (first, last) = (placeholder.split(' ').next().unwrap(), placeholder.split(' ').next_back().unwrap());
        let r = s.doc.control_ranges(StoryRef::Body).remove(0);
        let cs = r.content_start();
        let word = Pos { off: cs.off + first.len(), ..cs.clone() };
        s.doc.settings.track_changes = true;
        s.sel = crate::Selection { anchor: cs.clone(), focus: word.clone() };
        run(&mut s, "text.delete", json!({}));
        s.doc.settings.track_changes = false;
        s.doc.format_range(&word, &Pos { off: word.off + 1, ..word.clone() }, &|c| c.link = Some("https://example.org".into())).unwrap();
        let marks = |s: &Session| {
            let para = s.doc.para_at(&cs).unwrap();
            (para.props_of_char(cs.off).del.is_some(), para.props_of_char(word.off).link.is_some())
        };
        assert_eq!(marks(&s), (true, true), "deleted and linked to begin with");
        run(&mut s, "edit.replaceAll", json!({"text": last, "with": "NEW"}));
        assert!(!s.doc.control_ranges(StoryRef::Body)[0].control.showing_placeholder);
        assert_eq!(marks(&s), (true, true));
    }

    /// A match that begins or ends outside a control can take all that is in it and leave the
    /// control: it shows its placeholder then, as does every control that one match empties.
    #[test]
    fn every_control_that_a_match_from_outside_empties_shows_its_placeholder() {
        let placeholder = name_field().1;
        let shown = |s: &Session| {
            let all = s.doc.control_ranges(StoryRef::Body);
            all.iter().filter(|r| r.control.showing_placeholder && s.doc.control_text(r) == placeholder).count()
        };
        for content in [placeholder.as_str(), "cat"] {
            let (mut s, _) = name_field();
            if content == "cat" {
                run(&mut s, "text.insert", json!({"text": "cat"}));
            }
            run(&mut s, "caret.docEnd", json!({}));
            run(&mut s, "text.insert", json!({"text": " end"}));
            let found = run(&mut s, "edit.replaceAll", json!({"text": format!(": ?{content}"), "with": "X", "wildcards": true}));
            assert_eq!(found["replaced"], 1, "{content}");
            assert_eq!(text(&s), format!("NameX{placeholder} end"), "{content}");
            assert_eq!(shown(&s), 1, "{content}");
        }
        // Two controls side by side, and a match from the first one's content to the second one's.
        let (mut s, _) = name_field();
        run(&mut s, "text.insert", json!({"text": "cat"}));
        run(&mut s, "caret.docEnd", json!({}));
        run(&mut s, "developer.plainText", json!({"tag": "pet"}));
        run(&mut s, "text.insert", json!({"text": "dog"}));
        assert_eq!(text(&s), "Name: catdog");
        assert_eq!(run(&mut s, "edit.replaceAll", json!({"text": "cat??dog", "with": "", "wildcards": true}))["replaced"], 1);
        assert_eq!(text(&s), format!("Name: {placeholder}{placeholder}"));
        assert_eq!(shown(&s), 2);
    }

    /// A match that takes a control's marker and none of its words leaves the marker and the
    /// placeholder as they are: the next text typed there still takes the placeholder's place.
    #[test]
    fn a_match_of_a_controls_marker_alone_leaves_its_placeholder() {
        for (find, replaced) in [("^g", 2), ("^g end", 1)] {
            let (mut s, placeholder) = name_field();
            run(&mut s, "caret.docEnd", json!({}));
            run(&mut s, "text.insert", json!({"text": " end"}));
            assert_eq!(run(&mut s, "edit.replaceAll", json!({"text": find, "with": ""}))["replaced"], replaced, "{find}");
            let r = s.doc.control_ranges(StoryRef::Body).remove(0);
            assert!(r.control.showing_placeholder, "{find}");
            assert_eq!(s.doc.control_text(&r), placeholder, "{find}");
            type_at_its_end(&mut s);
            assert_eq!(s.doc.control_text(&s.doc.control_ranges(StoryRef::Body)[0]), "!", "{find}");
        }
    }

    /// A control in the placeholder of another one: a match of nothing but their markers takes no
    /// word of either, so both go on showing their placeholders.
    #[test]
    fn a_match_of_a_nested_controls_marker_leaves_both_placeholders() {
        let mut s = Session::new(wordcraft_doc::Document::new());
        run(&mut s, "developer.richText", json!({"tag": "outer"}));
        run(&mut s, "developer.plainText", json!({"tag": "inner"}));
        let showing = |s: &Session| s.doc.control_ranges(StoryRef::Body).iter().filter(|r| r.control.showing_placeholder).count();
        assert_eq!(showing(&s), 2, "one placeholder in the other");
        let before = text(&s);
        assert_eq!(run(&mut s, "edit.replaceAll", json!({"text": "^g", "with": ""}))["replaced"], 4);
        assert_eq!((text(&s), showing(&s)), (before, 2));
    }

    /// The end of a control that begins at a table is kept as any marker whose partner a match
    /// leaves: the control behind it, emptied by the same match, shows its placeholder.
    #[test]
    fn a_control_emptied_along_with_the_end_of_one_around_a_table_shows_its_placeholder() {
        use wordcraft_doc::{Block, InlineObject, Table};
        let mut doc = wordcraft_doc::Document::from_text("x\n");
        doc.insert_object(&Pos::body(0, 1), InlineObject::ControlEnd, &Default::default()).unwrap();
        let mut table = Table::new(1, 1, 100.0);
        table.controls.open = vec![Default::default()];
        doc.body.insert(0, Arc::new(Block::Table(table)));
        let mut s = Session::new(doc);
        run(&mut s, "caret.docEnd", json!({}));
        run(&mut s, "developer.plainText", json!({"tag": "name"}));
        let placeholder = info(&mut s)["placeholder"].as_str().unwrap().to_string();
        run(&mut s, "text.insert", json!({"text": "cat"}));
        assert_eq!(run(&mut s, "edit.replaceAll", json!({"text": "^g^p^gcat", "with": ""}))["replaced"], 1);
        let r = s.doc.control_ranges(StoryRef::Body).into_iter().find(|r| r.control.tag == "name").unwrap();
        assert_eq!((r.control.showing_placeholder, s.doc.control_text(&r)), (true, placeholder));
        assert!(!s.doc.has_unbalanced_controls(), "the control around the table still ends");
    }

    /// New text in the placeholder of a control inside another one is formatted for the inner
    /// control, whether it is typed there or Replace All puts it there.
    #[test]
    fn replace_all_in_a_nested_placeholder_formats_as_typing_there_does() {
        use wordcraft_doc::props::CharProps;
        let bold = CharProps { bold: Some(true), ..Default::default() };
        let italic = CharProps { italic: Some(true), ..Default::default() };
        for inner in [Some(italic), None] {
            let new_text = |replace: bool| {
                let mut s = Session::new(wordcraft_doc::Document::new());
                run(&mut s, "developer.richText", json!({"tag": "outer"}));
                run(&mut s, "developer.plainText", json!({"tag": "inner"}));
                run(&mut s, "developer.properties", json!({"control": "inner", "placeholder": "Inner words"}));
                for r in s.doc.control_ranges(StoryRef::Body) {
                    let own = if r.control.tag == "inner" { inner.clone() } else { Some(bold.clone()) };
                    s.doc.control_mut(&r.start).unwrap().run_props = own;
                }
                let r = s.doc.control_ranges(StoryRef::Body).into_iter().find(|r| r.control.tag == "inner").unwrap();
                assert!(r.control.showing_placeholder);
                if replace {
                    run(&mut s, "edit.replaceAll", json!({"text": "Inner words", "with": "NEW"}));
                } else {
                    s.sel = crate::Selection::caret(r.content_start());
                    run(&mut s, "text.insert", json!({"text": "NEW"}));
                }
                assert!(text(&s).contains("NEW") && !text(&s).contains("Inner"));
                let props = s.doc.para_at(&r.start).unwrap().props_of_char(r.content_start().off).clone();
                (props.bold, props.italic, props.style)
            };
            assert_eq!(new_text(true), new_text(false), "inner run properties: {}", inner.is_some());
        }
    }
}
