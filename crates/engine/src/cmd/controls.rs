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
use wordcraft_doc::legacy_form::LegacyForm;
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
            ControlKind::CheckBox { .. } => "Click the check box (or use Toggle Check Box) to change it.",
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

/// Before a deletion of `a..b`: refuse deleting a control that can't be deleted, or editing
/// content that can't be edited.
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
        }
    }
    Ok(())
}

/// Before an edit that rewrites the text of `a..b` in place (Change Case, unlinking a field):
/// refuse when it touches the content of a control that can't be edited. Unlike a deletion,
/// the control itself stays, so a control locked only against deletion takes the edit.
pub fn check_edit(s: &mut Session, a: &Pos, b: &Pos) -> Result<(), CmdError> {
    if locked_over(s, a, b) { Err(locked(s, CANT_EDIT)) } else { Ok(()) }
}

/// Whether a control locked against edits overlaps `a..b` (see [`check_edit`]).
fn locked_over(s: &Session, a: &Pos, b: &Pos) -> bool {
    a.story == b.story && overlaps_lock(&edit_locks(s, a.story), a, b)
}

/// The content of every control in `story` locked against edits.
fn edit_locks(s: &Session, story: StoryRef) -> Vec<(Pos, Pos)> {
    s.doc.control_ranges(story).into_iter().filter(|r| !r.control.lock.can_edit()).map(|r| (r.content_start(), r.end)).collect()
}

fn overlaps_lock(locks: &[(Pos, Pos)], a: &Pos, b: &Pos) -> bool {
    locks.iter().any(|(cs, end)| (&a.path, a.off) < (&end.path, end.off) && (&b.path, b.off) > (&cs.path, cs.off))
}

/// Whether changes are tracked for the next command: on, or enforced by Restrict Editing (which
/// turns tracking on before a command runs).
fn tracks_changes(s: &Session) -> bool {
    s.doc.settings.track_changes || s.doc.settings.protection.as_deref() == Some("trackedChanges")
}

/// What `developer.toggleCheckBox` refuses in one story, gathered once so the page can ask about
/// every check box it shows ([`CheckBoxEdits::allows`]). The page reports it in the access tree;
/// the command itself still decides.
pub struct CheckBoxEdits {
    refused: bool,
    tracked: bool,
    editable: Option<Vec<(Pos, Pos)>>,
    locks: Vec<(Pos, Pos)>,
}

impl CheckBoxEdits {
    pub fn of(s: &Session, story: StoryRef) -> CheckBoxEdits {
        CheckBoxEdits {
            refused: s.why_disabled("developer.toggleCheckBox").is_some(),
            tracked: tracks_changes(s),
            editable: super::protect::editable_ranges(s),
            locks: edit_locks(s, story),
        }
    }

    /// Whether the check box spanning `a..b` may change: Restrict Editing (outside the ranges it
    /// leaves this author), a control locked against edits over it and, for a legacy check box
    /// (`legacy`), changes being tracked.
    pub fn allows(&self, a: &Pos, b: &Pos, legacy: bool) -> bool {
        if self.refused || (legacy && self.tracked) {
            return false;
        }
        if let Some(ranges) = &self.editable {
            let within =
                |p: &Pos, lo: &Pos, hi: &Pos| p.story == lo.story && (&lo.path, lo.off) <= (&p.path, p.off) && (&p.path, p.off) <= (&hi.path, hi.off);
            if !ranges.iter().any(|(lo, hi)| within(a, lo, hi) && within(b, lo, hi)) {
                return false;
            }
        }
        !overlaps_lock(&self.locks, a, b)
    }
}

/// After the user deleted something: a control left empty shows its placeholder again.
pub fn restore_placeholder(s: &mut Session) -> Result<(), CmdError> {
    let at = s.sel.focus.clone();
    let Some(r) = s.doc.control_at(&at) else { return Ok(()) };
    if !r.is_empty() || r.control.showing_placeholder {
        return Ok(());
    }
    let text = r.control.placeholder_shown().to_string();
    if text.is_empty() {
        return Ok(());
    }
    let base = content_base(s, &r);
    let props = placeholder_props(s, &base);
    s.doc.insert_text(&r.content_start(), &text, &props)?;
    if let Some(c) = s.doc.control_mut(&r.start) {
        c.showing_placeholder = true;
    }
    s.sel = Selection::caret(r.content_start());
    Ok(())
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

/// The legacy form check box (a `FORMCHECKBOX` field) at byte `off` of `at`'s paragraph: its
/// position and whether it is ticked.
fn legacy_check_box_at(s: &Session, at: &Pos, off: usize) -> Option<(Pos, bool)> {
    match s.doc.para_at(at)?.object_at(off)? {
        InlineObject::Field { form, .. } => match LegacyForm::parse(form)? {
            LegacyForm::CheckBox { checked, .. } => Some((Pos { off, ..at.clone() }, checked)),
            _ => None,
        },
        _ => None,
    }
}

/// The legacy check box `developer.toggleCheckBox` acts on at `at`, if any: the one at `at` (where
/// a click names it), even inside a control that isn't a check box; else, when no check box
/// control is at or beside `at`, the one just before it, as the caret stands after a box.
fn legacy_check_box_target(s: &Session, at: &Pos) -> Option<(Pos, bool)> {
    let is_box = |r: &ControlRange| matches!(r.control.kind, ControlKind::CheckBox { .. });
    if !s.doc.control_at(at).is_some_and(|r| is_box(&r))
        && let Some(found) = legacy_check_box_at(s, at, at.off)
    {
        return Some(found);
    }
    if control_near(s, at).is_some_and(|r| is_box(&r)) {
        return None;
    }
    legacy_check_box_at(s, at, at.off.checked_sub(OBJ.len_utf8())?)
}

/// What a legacy check box says while changes are tracked: its state is in the field's form data,
/// which a tracked change doesn't record, so it isn't changed rather than changed out of review.
const TRACKED_LEGACY: &str = "A legacy form check box can't be changed while changes are tracked.";

/// Tick or clear the legacy check box at `at`: only its `w:ffData` changes (see
/// [`LegacyForm::with_check_box_state`]); the field's code, result and bookmark stay.
fn set_legacy_check_box(s: &mut Session, at: &Pos, now: bool) -> CmdResult {
    let para = s.doc.para_mut(at.story, &at.path)?;
    let Some(InlineObject::Field { form, .. }) = para.object_at_mut(at.off) else {
        return Err(CmdError::Disabled("the selection isn't in a check box".into()));
    };
    *form = LegacyForm::with_check_box_state(form, now).ok_or_else(|| CmdError::Disabled("the selection isn't in a check box".into()))?;
    // A new revision, so the paragraph is laid out (and the box drawn) again.
    para.touch();
    Ok(json!({"checked": now}))
}

fn toggle_check_box(s: &mut Session, v: &Value) -> CmdResult {
    if p::str(v, "control").is_none() {
        let at = v.get("at").and_then(super::parse_pos).unwrap_or_else(|| s.sel.focus.clone());
        if let Some((pos, checked)) = legacy_check_box_target(s, &at) {
            if tracks_changes(s) {
                return Err(locked(s, TRACKED_LEGACY));
            }
            // A control around it that can't be edited keeps the box as it is. The field's whole
            // span is checked, so a box first in a locked control is inside it too.
            check_edit(s, &pos, &Pos { off: pos.off + OBJ.len_utf8(), ..pos.clone() })?;
            return set_legacy_check_box(s, &pos, p::bool(v, "value").unwrap_or(!checked));
        }
    }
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
    // A control around it locked against edits keeps it as it is too.
    check_edit(s, &r.content_start(), &r.end)?;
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
    use wordcraft_doc::StoryRef;
    use wordcraft_doc::control::ControlKind;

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

    /// A paragraph "Agree" with a legacy check box before it, and where the box is.
    fn with_legacy_box() -> (Session, wordcraft_doc::Pos) {
        let mut s = Session::new(wordcraft_doc::Document::from_text("Agree"));
        let form = r#"<w:ffData><w:name w:val="Box1"/><w:checkBox><w:sizeAuto/><w:default w:val="0"/></w:checkBox></w:ffData>"#.to_string();
        let field = wordcraft_doc::InlineObject::Field {
            instr: " FORMCHECKBOX ".into(),
            result: String::new(),
            locked: false,
            dirty: false,
            code: false,
            form,
        };
        s.doc.para_mut(StoryRef::Body, &wordcraft_doc::Path::top(0)).unwrap().insert_object(0, field, &Default::default()).unwrap();
        (s, wordcraft_doc::Pos::body(0, 0))
    }

    /// Whether the legacy check box in paragraph 0 is ticked.
    fn legacy_ticked(s: &Session) -> bool {
        use wordcraft_doc::legacy_form::LegacyForm;
        let p = s.doc.para(StoryRef::Body, &wordcraft_doc::Path::top(0)).unwrap();
        p.objects_with_offsets().any(|(_, o)| match o {
            wordcraft_doc::InlineObject::Field { form, .. } => matches!(LegacyForm::parse(form), Some(LegacyForm::CheckBox { checked: true, .. })),
            _ => false,
        })
    }

    /// Which box `developer.toggleCheckBox` takes when a legacy check box stands beside or
    /// inside a content control: a check box control named by its start still ticks itself, not
    /// the legacy box before it; a legacy box inside a rich text control ticks itself rather than
    /// being refused as "not a check box", unless the control is locked against edits; and with
    /// changes tracked, a legacy box is refused and
    /// left as it was, since the change would not be recorded for review.
    #[test]
    fn a_legacy_check_box_beside_or_inside_a_control_toggles_the_right_box() {
        let w = wordcraft_doc::para::OBJ.len_utf8();
        let (mut s, _) = with_legacy_box();
        run(&mut s, "caret.set", json!({"pos": wordcraft_doc::Pos::body(0, w)}));
        run(&mut s, "developer.checkBox", json!({"tag": "cc"}));
        let start = s.doc.control_ranges(StoryRef::Body)[0].start.clone();
        assert_eq!(run(&mut s, "developer.toggleCheckBox", json!({"at": start}))["checked"], true);
        assert!(matches!(s.doc.control_ranges(StoryRef::Body)[0].control.kind, ControlKind::CheckBox { checked: true, .. }));
        assert!(!legacy_ticked(&s), "the legacy box before the control is left alone");

        let (mut s, at) = with_legacy_box();
        s.sel = crate::Selection { anchor: at.clone(), focus: wordcraft_doc::Pos::body(0, w) };
        run(&mut s, "developer.richText", json!({"tag": "rt"}));
        let field = s
            .doc
            .para(StoryRef::Body, &wordcraft_doc::Path::top(0))
            .unwrap()
            .objects_with_offsets()
            .find(|(_, o)| matches!(o, wordcraft_doc::InlineObject::Field { .. }))
            .map(|(off, _)| wordcraft_doc::Pos::body(0, off))
            .unwrap();
        assert!(s.doc.control_at(&field).is_some(), "the box is inside the rich text control");
        assert_eq!(run(&mut s, "developer.toggleCheckBox", json!({"at": field}))["checked"], true);
        assert!(legacy_ticked(&s));

        // The same box in a rich text control locked against edits is refused and kept.
        run(&mut s, "developer.properties", json!({"control": "rt", "lockEdit": true}));
        assert!(s.run("developer.toggleCheckBox", &json!({"at": field})).is_err());
        assert!(legacy_ticked(&s), "the locked control keeps the box as it was");

        let (mut s, at) = with_legacy_box();
        s.doc.settings.track_changes = true;
        assert!(s.run("developer.toggleCheckBox", &json!({"at": at})).is_err());
        assert!(!legacy_ticked(&s));
        assert!(!s.status.is_empty(), "the refusal is told");
    }

    /// A check box control inside a rich text control locked against edits stays as it is, as a
    /// legacy box there does, and [`CheckBoxEdits`] says so; a legacy box in a document that
    /// enforces tracked changes is refused, and reported so too. Both were let through.
    #[test]
    fn a_check_box_under_a_lock_or_enforced_tracking_is_refused_and_reported() {
        let mut s = Session::new(wordcraft_doc::Document::from_text("Agree"));
        run(&mut s, "select.all", json!({}));
        run(&mut s, "developer.richText", json!({"tag": "outer"}));
        let inside = s.doc.control_ranges(StoryRef::Body)[0].content_start();
        run(&mut s, "caret.set", json!({"pos": inside}));
        run(&mut s, "developer.checkBox", json!({"tag": "inner"}));
        let inner = || s.doc.control_ranges(StoryRef::Body).into_iter().find(|r| r.control.tag == "inner").unwrap();
        let (a, b) = (inner().content_start(), inner().end);
        assert!(super::CheckBoxEdits::of(&s, StoryRef::Body).allows(&a, &b, false));
        run(&mut s, "developer.properties", json!({"control": "outer", "lockEdit": true}));
        assert!(!super::CheckBoxEdits::of(&s, StoryRef::Body).allows(&a, &b, false));
        assert!(s.run("developer.toggleCheckBox", &json!({"control": "inner"})).is_err());
        let inner = s.doc.control_ranges(StoryRef::Body).into_iter().find(|r| r.control.tag == "inner").unwrap();
        assert!(matches!(inner.control.kind, ControlKind::CheckBox { checked: false, .. }), "the locked control keeps it as it was");

        let (mut s, at) = with_legacy_box();
        let end = wordcraft_doc::Pos { off: at.off + wordcraft_doc::para::OBJ.len_utf8(), ..at.clone() };
        run(&mut s, "review.restrict", json!({"mode": "trackedChanges"}));
        // As a document opened with that protection but tracking off: tracking comes on when a
        // command runs.
        s.doc.settings.track_changes = false;
        assert!(!super::CheckBoxEdits::of(&s, StoryRef::Body).allows(&at, &end, true));
        assert!(s.run("developer.toggleCheckBox", &json!({"at": at})).is_err());
        assert!(!legacy_ticked(&s));
    }

    /// A legacy form check box (`FORMCHECKBOX`) in a table cell, as a form generator writes
    /// it (`w:default` before `w:sizeAuto`), ticks and clears through `developer.toggleCheckBox`
    /// by its position or with the caret just after it. Saved, only `w:checkBox` changes, its
    /// state last in schema order; the field's runs and bookmark are as they were. It did nothing.
    #[test]
    fn a_legacy_form_check_box_toggles_and_saves_its_state() {
        use wordcraft_doc::InlineObject;
        use wordcraft_doc::legacy_form::LegacyForm;
        const W: &str = r#"xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main""#;
        const RELS: &str = r#"xmlns="http://schemas.openxmlformats.org/package/2006/relationships""#;
        const OFFICE: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument";
        let ff = r#"<w:ffData><w:name w:val="Check1"/><w:enabled w:val="true"/><w:calcOnExit w:val="false"/><w:checkBox><w:default w:val="false"/><w:sizeAuto w:val="true"/></w:checkBox></w:ffData>"#;
        let field = format!(
            r#"<w:r><w:fldChar w:fldCharType="begin">{ff}</w:fldChar></w:r><w:bookmarkStart w:id="0" w:name="Check1"/><w:r><w:instrText xml:space="preserve"> FORMCHECKBOX </w:instrText></w:r><w:r><w:fldChar w:fldCharType="separate"/></w:r><w:r><w:fldChar w:fldCharType="end"/></w:r><w:bookmarkEnd w:id="0"/>"#
        );
        let body = format!(r#"<w:tbl><w:tr><w:tc><w:p>{field}<w:r><w:t xml:space="preserve"> Agree</w:t></w:r></w:p></w:tc></w:tr></w:tbl><w:p/>"#);
        let mut zip = craft_zip::Writer::new();
        for (name, value) in [
            ("word/document.xml", format!(r#"<w:document {W}><w:body>{body}</w:body></w:document>"#)),
            ("_rels/.rels", format!(r#"<Relationships {RELS}><Relationship Id="main" Type="{OFFICE}" Target="word/document.xml"/></Relationships>"#)),
        ] {
            zip.add(name, value.as_bytes(), craft_zip::Compression::Deflated).unwrap();
        }
        let mut s = Session::new(wordcraft_docx::read(&zip.finish().unwrap()).unwrap());
        let mut at = None;
        for path in s.doc.para_paths(StoryRef::Body) {
            let para = s.doc.para(StoryRef::Body, &path).unwrap();
            if let Some((off, _)) = para.objects_with_offsets().find(|(_, o)| matches!(o, InlineObject::Field { .. })) {
                at = Some(wordcraft_doc::Pos::new(StoryRef::Body, path.clone(), off));
            }
        }
        let at = at.expect("the check box is read");
        let ticked = |s: &Session| match s.doc.para_at(&at).and_then(|p| p.object_at(at.off)) {
            Some(InlineObject::Field { form, .. }) => matches!(LegacyForm::parse(form), Some(LegacyForm::CheckBox { checked: true, .. })),
            _ => panic!("the field is gone"),
        };
        let saved = |s: &Session| {
            let bytes = wordcraft_docx::write(&s.doc).unwrap();
            let mut z = craft_zip::Archive::open(&bytes, craft_zip::Limits { max_entries: 100, max_total_bytes: 16 << 20 }).unwrap();
            String::from_utf8(z.read("word/document.xml", 16 << 20).unwrap().unwrap()).unwrap()
        };
        let before = saved(&s);
        let rev = |s: &Session| s.doc.para_at(&at).map(|p| p.rev);
        let rev_before = rev(&s);
        assert_eq!(run(&mut s, "developer.toggleCheckBox", json!({"at": at}))["checked"], true);
        assert!(ticked(&s));
        assert_ne!(rev(&s), rev_before, "the paragraph is laid out again, so the box is drawn ticked");
        let xml = saved(&s);
        let checkbox = |xml: &str| xml.split("<w:checkBox>").nth(1).and_then(|r| r.split("</w:checkBox>").next()).map(str::to_string);
        assert_eq!(checkbox(&xml).as_deref(), Some(r#"<w:sizeAuto w:val="true"/><w:default w:val="false"/><w:checked w:val="1"/>"#), "{xml}");
        // Everything outside `w:checkBox` is saved as it was.
        let outside = |xml: &str| xml.split("<w:checkBox>").next().unwrap().to_string() + xml.split("</w:checkBox>").nth(1).unwrap();
        assert_eq!(outside(&xml), outside(&before));
        for kept in ["FORMCHECKBOX", r#"w:fldCharType="separate""#, r#"w:fldCharType="end""#, r#"w:name="Check1""#, "<w:bookmarkEnd"] {
            assert!(xml.contains(kept), "{kept}: {xml}");
        }
        // With the caret just after the box (where a click leaves it), it clears again; undo ticks it.
        let after = wordcraft_doc::Pos { off: at.off + wordcraft_doc::para::OBJ.len_utf8(), ..at.clone() };
        s.sel = crate::Selection { anchor: after.clone(), focus: after };
        assert_eq!(run(&mut s, "developer.toggleCheckBox", json!({}))["checked"], false);
        assert!(!ticked(&s));
        assert!(checkbox(&saved(&s)).is_some_and(|c| c.ends_with(r#"<w:checked w:val="0"/>"#)));
        run(&mut s, "edit.undo", json!({}));
        assert!(ticked(&s));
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

    fn replacement_control() -> Session {
        let mut s = Session::new(wordcraft_doc::Document::from_text("cat cat"));
        run(&mut s, "edit.find", json!({"text": "cat"}));
        run(&mut s, "developer.richText", json!({"tag": "protected"}));
        assert_eq!(text(&s), "cat cat");
        s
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
}
