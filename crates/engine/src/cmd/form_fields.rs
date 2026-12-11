//! Filling in legacy form fields (`FORMTEXT`, `FORMCHECKBOX`, `FORMDROPDOWN`; Developer › Legacy
//! Tools), the fields older Word forms are built from (#3603). Each is one
//! [`InlineObject::Field`]: its `w:ffData` (`form`) defines it and holds a check box's state and a
//! drop-down's choice, its `result` holds a text field's text. Filling one in changes only those,
//! so it works while Restrict Editing's Filling in forms is enforced
//! ([`crate::cmd::protect`] treats an enabled legacy field like a fillable content control).
//!
//! Observed in Word: in a protected form, typing replaces a text field's text, clicking or Space
//! ticks or clears a check box, and a drop-down offers its entries. A text field takes at most its
//! `w:maxLength` characters; one cleared of its text shows five en spaces, as an unfilled field
//! does. A field whose `w:enabled` is off can't be filled in, nor can one Word computes (a
//! calculated, current date or current time text field), nor one inside a content control that
//! locks its contents. Filling a field in isn't tracked, so it's refused while Track Changes is on.
//! A text field with no result at all isn't filled in either: Word writes at least the five en
//! spaces, and the reader leaves the result empty when it held a paragraph mark, keeping the old
//! text after the field as ordinary text, which filling the field in wouldn't replace.

use serde_json::{Value, json};
use wordcraft_doc::legacy_form::{self, LegacyForm};
use wordcraft_doc::para::{InlineObject, OBJ};
use wordcraft_doc::{ControlsIndex, Document, Path, Pos, StoryRef};

use super::{fields, parse_pos, pos_json};
use crate::{CmdError, CmdResult, CommandSpec, Session, p};

const LOC: &str = "Developer › Controls";

/// What an unfilled text field shows: five en spaces.
pub const BLANK: &str = "\u{2002}\u{2002}\u{2002}\u{2002}\u{2002}";

/// Longest text a field takes when its `w:maxLength` sets no limit (Word's own cap is 255 for
/// some types; this only bounds what a command can write).
const MAX_TEXT: usize = 32_767;

pub fn specs() -> Vec<CommandSpec> {
    vec![
        CommandSpec::new("developer.formFields", "Legacy Form Fields", LOC, list)
            .params(r#"{} → [{"pos", "kind": "text|checkBox|dropDown", "name", "value", "entries"?, "maxLength"?, "fillable": bool (enabled, not one Word computes, and not locked where it sits)}] (every legacy form field, in document order)"#)
            .pure(),
        CommandSpec::new("developer.fillFormField", "Fill In Legacy Form Field", LOC, fill).params(
            r#"{"field"?: name (w:name), "at"?: pos (else the field at the selection), "text"?: string (a text field), "checked"?: bool (a check box; omitted, it toggles), "index"?: int | "entry"?: string (a drop-down)} → the field"#,
        ),
    ]
}

/// A legacy form field in a story.
struct FormField {
    at: Pos,
    form: LegacyForm,
    ff_data: String,
    result: String,
}

impl FormField {
    fn spilled(&self) -> bool {
        spilled(&self.form, &self.result)
    }

    /// Can it be filled in, with `index` the controls of its story ([`fillable_at`])?
    fn fillable(&self, index: &ControlsIndex) -> bool {
        !self.spilled() && fillable_at(index, &self.at, &self.ff_data)
    }

    fn json(&self, fillable: bool) -> Value {
        let mut v = json!({
            "pos": pos_json(&self.at),
            "name": self.form.name(),
            "fillable": fillable,
        });
        match &self.form {
            LegacyForm::Text { max_len, .. } => {
                v["kind"] = json!("text");
                v["value"] = json!(if self.result == BLANK { "" } else { self.result.as_str() });
                if let Some(n) = max_len {
                    v["maxLength"] = json!(n);
                }
            }
            LegacyForm::CheckBox { checked, .. } => {
                v["kind"] = json!("checkBox");
                v["value"] = json!(checked);
            }
            LegacyForm::DropDown { entries, .. } => {
                v["kind"] = json!("dropDown");
                v["value"] = json!(self.form.shown_text().unwrap_or(""));
                v["entries"] = json!(entries);
            }
        }
        v
    }
}

/// Every legacy form field of a story, in document order.
fn story_fields(doc: &Document, story: StoryRef) -> Vec<FormField> {
    let mut out = Vec::new();
    for path in doc.para_paths(story) {
        let Some(para) = doc.para(story, &path) else { continue };
        if !para.objects.iter().any(|o| matches!(o, InlineObject::Field { form, .. } if !form.is_empty())) {
            continue;
        }
        for off in para.object_offsets() {
            let Some(o @ InlineObject::Field { form: ff_data, result, .. }) = para.object_at(off) else { continue };
            if let Some(form) = o.legacy_form() {
                out.push(FormField { at: Pos::new(story, path.clone(), off), form, ff_data: ff_data.clone(), result: result.clone() });
            }
        }
    }
    out
}

/// A text field with no result: its old result ran past a paragraph mark, so the reader kept
/// that text after the field as ordinary text (see the module notes).
fn spilled(form: &LegacyForm, result: &str) -> bool {
    matches!(form, LegacyForm::Text { .. }) && result.is_empty()
}

/// Does `o`'s own definition let it be filled in: a legacy form field, enabled, not one Word
/// computes, and not a text field whose result the reader couldn't keep in it (no result)? Where
/// it sits matters too (`fillable_at`, `open_to_filling`).
pub fn fillable_field(o: &InlineObject) -> bool {
    let InlineObject::Field { form, result, .. } = o else { return false };
    legacy_form::fillable(form) && o.legacy_form().is_some_and(|f| !spilled(&f, result))
}

/// Can the legacy form field at `at` be filled in: its definition allows it, and where it sits
/// lets it ([`open_to_filling`]); `index` holds the controls of its story.
fn fillable_at(index: &ControlsIndex, at: &Pos, ff_data: &str) -> bool {
    legacy_form::fillable(ff_data) && open_to_filling(index, &at.path, at.off)
}

/// Does the content control nearest byte `off` of the paragraph at `path` let its contents be
/// edited (or is there none)? That's the innermost of every control around it, including those
/// kept on a table, row or cell around it, which [`Document::control_at`] doesn't see; `index`
/// holds the controls of the paragraph's story.
pub(crate) fn open_to_filling(index: &ControlsIndex, path: &Path, off: usize) -> bool {
    index.innermost(path, off).is_none_or(|(c, _)| c.lock.can_edit())
}

/// Does the document hold a legacy form field that can be filled in? Stops at the first; a
/// story's controls are looked up only once it has a field that could be.
pub fn any_fillable(doc: &Document) -> bool {
    doc.control_stories().into_iter().any(|st| {
        let mut index = None;
        doc.para_paths(st).into_iter().any(|path| {
            let Some(p) = doc.para(st, &path) else { return false };
            if !p.objects.iter().any(fillable_field) {
                return false;
            }
            p.object_offsets().into_iter().any(|off| {
                p.object_at(off).is_some_and(fillable_field) && open_to_filling(index.get_or_insert_with(|| doc.controls_index(st)), &path, off)
            })
        })
    })
}

/// The legacy form fields that can be filled in, as spans (the field object), in story order:
/// what forms protection counts and what Find Next Region and Tab step through.
pub fn fillable_spans(doc: &Document) -> Vec<(Pos, Pos)> {
    doc.control_stories()
        .into_iter()
        .flat_map(|st| {
            let fields = story_fields(doc, st);
            if fields.is_empty() {
                return Vec::new();
            }
            let index = doc.controls_index(st);
            fields.into_iter().filter(|f| f.fillable(&index)).collect()
        })
        .map(|f| {
            let mut end = f.at.clone();
            end.off += OBJ.len_utf8();
            (f.at, end)
        })
        .collect()
}

/// The legacy form field a command names: by `field` (its `w:name`, the selection's story first),
/// by `at`, or the one at the selection.
fn target(s: &Session, v: &Value) -> Result<FormField, CmdError> {
    if let Some(name) = p::str(v, "field") {
        // An unnamed field has no name to give; it is named by `at` or the selection.
        if name.is_empty() {
            return Err(CmdError::Params("`field` is a form field's name; an unnamed field is found by `at` or the selection".into()));
        }
        let story = s.sel.focus.story;
        let order = std::iter::once(story).chain(s.doc.control_stories().into_iter().filter(|st| *st != story));
        for st in order {
            if let Some(f) = story_fields(&s.doc, st).into_iter().find(|f| f.form.name() == name) {
                return Ok(f);
            }
        }
        return Err(CmdError::Failed(format!("no legacy form field is called {name:?}")));
    }
    let at = match v.get("at") {
        Some(a) => Some(parse_pos(a).ok_or_else(|| CmdError::Params("`at` is a position".into()))?),
        None => None,
    };
    let wanted: Vec<Pos> = match at {
        Some(a) => vec![a],
        // The first legacy form field the selection holds (it may hold other fields too).
        None => fields::selected(s).into_iter().filter(|f| f.end.is_none()).map(|f| f.at).collect(),
    };
    let story = wanted.first().map_or(s.sel.focus.story, |a| a.story);
    story_fields(&s.doc, story).into_iter().find(|f| wanted.contains(&f.at)).ok_or_else(not_on_field)
}

fn not_on_field() -> CmdError {
    CmdError::Disabled("the selection isn't on a legacy form field".into())
}

fn list(s: &mut Session, _: &Value) -> CmdResult {
    let doc = &s.doc;
    Ok(Value::Array(
        doc.control_stories()
            .into_iter()
            .flat_map(|st| {
                let fields = story_fields(doc, st);
                if fields.is_empty() {
                    return Vec::new();
                }
                let index = doc.controls_index(st);
                fields.iter().map(|f| f.json(f.fillable(&index))).collect()
            })
            .collect(),
    ))
}

/// The text a text field takes: one line (line and paragraph breaks become spaces), no control
/// characters or object placeholders, at most `max_len` characters; empty shows as unfilled.
fn field_text(text: &str, max_len: Option<u32>) -> String {
    let limit = max_len.map_or(MAX_TEXT, |n| usize::try_from(n).unwrap_or(MAX_TEXT).min(MAX_TEXT));
    let clean: String = text
        .chars()
        .map(|c| if matches!(c, '\n' | '\r' | '\u{000B}' | '\u{2028}' | '\u{2029}') { ' ' } else { c })
        .filter(|c| (!c.is_control() || *c == '\t') && *c != OBJ)
        .take(limit)
        .collect();
    if clean.is_empty() { BLANK.to_string() } else { clean }
}

fn fill(s: &mut Session, v: &Value) -> CmdResult {
    let f = target(s, v)?;
    let name = f.form.name();
    if !legacy_form::enabled(&f.ff_data) {
        return Err(CmdError::Disabled(format!("the form field {name:?} can't be filled in (it isn't enabled)")));
    }
    if legacy_form::computed(&f.ff_data) {
        return Err(CmdError::Disabled(format!("the form field {name:?} is calculated or dated by Word, not typed")));
    }
    if f.spilled() {
        return Err(CmdError::Disabled(format!(
            "the form field {name:?} can't be filled in: its old text runs past the end of a paragraph, and filling it in would leave that text beside the new"
        )));
    }
    if !open_to_filling(&s.doc.controls_index(f.at.story), &f.at.path, f.at.off) {
        return Err(CmdError::Disabled(format!("the form field {name:?} is in a content control whose contents are locked")));
    }
    if s.doc.settings.track_changes {
        // Under protection Track Changes can't be turned off, so say what will unlock it.
        let first =
            if s.doc.settings.protection.is_some() { "stop protection and turn off Track Changes first" } else { "turn off Track Changes first" };
        return Err(CmdError::Disabled(format!("filling in a legacy form field isn't tracked yet: {first}")));
    }
    let (ff_data, result) = match &f.form {
        LegacyForm::Text { max_len, .. } => {
            let Some(text) = p::str(v, "text") else { return Err(CmdError::Params("a text field takes `text`".into())) };
            (f.ff_data.clone(), field_text(text, *max_len))
        }
        LegacyForm::CheckBox { checked, .. } => {
            let now = p::bool(v, "checked").unwrap_or(!checked);
            (
                legacy_form::with_checked(&f.ff_data, now).ok_or_else(|| CmdError::Failed("the check box's definition can't be read".into()))?,
                f.result.clone(),
            )
        }
        LegacyForm::DropDown { entries, .. } => {
            let index = if let Some(i) = p::u64(v, "index") {
                usize::try_from(i).ok().filter(|i| *i < entries.len())
            } else if let Some(e) = p::str(v, "entry") {
                entries.iter().position(|x| x == e)
            } else {
                return Err(CmdError::Params("a drop-down takes `index` or `entry`".into()));
            };
            let Some(index) = index else { return Err(CmdError::Params(format!("no such entry; the list has {}", entries.len()))) };
            let picked = entries.get(index).cloned().unwrap_or_default();
            let Some(ff_data) = legacy_form::with_selected(&f.ff_data, index) else {
                return Err(CmdError::Failed(format!(
                    "the drop-down {name:?} has an entry whose text can't be read, so the entry it would show can't be told; it isn't changed"
                )));
            };
            (ff_data, picked)
        }
    };
    let para = s.doc.para_mut(f.at.story, &f.at.path)?;
    if let Some(InlineObject::Field { form, result: r, dirty, .. }) = para.object_at_mut(f.at.off) {
        *form = ff_data;
        *r = result;
        *dirty = false;
    }
    para.touch();
    let index = s.doc.controls_index(f.at.story);
    story_fields(&s.doc, f.at.story)
        .into_iter()
        .find(|x| x.at == f.at)
        .map(|x| x.json(x.fillable(&index)))
        .ok_or_else(|| CmdError::Failed("the field went missing".into()))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::collections::BTreeSet;
    use wordcraft_doc::props::CharProps;

    pub(crate) const TEXT: &str =
        r#"<w:ffData><w:name w:val="Name"/><w:enabled/><w:calcOnExit w:val="0"/><w:textInput><w:maxLength w:val="10"/></w:textInput></w:ffData>"#;
    pub(crate) const BOX: &str = r#"<w:ffData><w:name w:val="Agree"/><w:enabled/><w:calcOnExit w:val="0"/><w:checkBox><w:sizeAuto/><w:default w:val="0"/></w:checkBox></w:ffData>"#;
    pub(crate) const LIST: &str = r#"<w:ffData><w:name w:val="Court"/><w:enabled/><w:calcOnExit w:val="0"/><w:ddList><w:listEntry w:val="Sydney"/><w:listEntry w:val="Adelaide"/></w:ddList></w:ffData>"#;

    fn field(instr: &str, form: &str, result: &str) -> InlineObject {
        InlineObject::Field { instr: instr.into(), result: result.into(), locked: false, dirty: false, code: false, form: form.into() }
    }

    /// "Name: ⌂ Agree: ⌂ Court: ⌂" with a text field, a check box and a drop-down.
    pub(crate) fn form_session() -> Session {
        let mut s = Session::new(Document::from_text("Name: \nAgree: \nCourt: \nLocked end."));
        let props = CharProps::default();
        let paths = s.doc.para_paths(StoryRef::Body);
        for (path, (instr, form, result)) in paths.iter().zip([("FORMTEXT", TEXT, BLANK), ("FORMCHECKBOX", BOX, ""), ("FORMDROPDOWN", LIST, "")]) {
            let end = s.doc.para(StoryRef::Body, path).unwrap().text.len();
            s.doc.insert_object(&Pos::new(StoryRef::Body, path.clone(), end), field(instr, form, result), &props).unwrap();
        }
        s
    }

    #[test]
    fn lists_and_fills_each_kind() {
        let mut s = form_session();
        let all = s.run("developer.formFields", &json!({})).unwrap();
        assert_eq!(all.as_array().map(Vec::len), Some(3));
        assert_eq!(all[0]["kind"], "text");
        assert_eq!(all[0]["value"], "", "an unfilled field reads as empty");
        assert_eq!(all[0]["maxLength"], 10);
        assert_eq!(all[1]["value"], false);
        assert_eq!(all[2]["entries"], json!(["Sydney", "Adelaide"]));

        // Text, cut to its maximum length, one line.
        let r = s.run("developer.fillFormField", &json!({"field": "Name", "text": "Ada\nLovelace-Byron"})).unwrap();
        assert_eq!(r["value"], "Ada Lovela");
        assert!(s.doc.shown_text(StoryRef::Body).contains("Name: Ada Lovela"));
        // Cleared, it shows as unfilled again.
        s.run("developer.fillFormField", &json!({"field": "Name", "text": ""})).unwrap();
        assert!(s.doc.shown_text(StoryRef::Body).contains(&format!("Name: {BLANK}")));

        // A check box toggles, or takes a value.
        assert_eq!(s.run("developer.fillFormField", &json!({"field": "Agree"})).unwrap()["value"], true);
        assert_eq!(s.run("developer.fillFormField", &json!({"field": "Agree"})).unwrap()["value"], false);
        assert_eq!(s.run("developer.fillFormField", &json!({"field": "Agree", "checked": true})).unwrap()["value"], true);

        // A drop-down, by entry or index; an entry it hasn't is refused.
        assert_eq!(s.run("developer.fillFormField", &json!({"field": "Court", "entry": "Adelaide"})).unwrap()["value"], "Adelaide");
        assert_eq!(s.run("developer.fillFormField", &json!({"field": "Court", "index": 0})).unwrap()["value"], "Sydney");
        assert!(s.run("developer.fillFormField", &json!({"field": "Court", "index": 2})).is_err());
        assert!(s.run("developer.fillFormField", &json!({"field": "Court", "entry": "Perth"})).is_err());
        assert!(s.run("developer.fillFormField", &json!({"field": "Court"})).is_err());

        // Wrong value for the kind, or no such field.
        assert!(s.run("developer.fillFormField", &json!({"field": "Name"})).is_err());
        assert!(s.run("developer.fillFormField", &json!({"field": "Nobody", "text": "x"})).is_err());
    }

    #[test]
    fn the_list_gives_the_keys_its_params_document() {
        let spec = specs().into_iter().find(|c| c.id == "developer.formFields").unwrap();
        let (_, out) = spec.params.split_once('→').unwrap();
        // The quoted words after the arrow, less the `"text|checkBox|dropDown"` value.
        let documented: BTreeSet<&str> = out.split('"').skip(1).step_by(2).filter(|k| !k.contains('|')).collect();
        let all = form_session().run("developer.formFields", &json!({})).unwrap();
        let given: BTreeSet<&str> = all.as_array().unwrap().iter().flat_map(|f| f.as_object().unwrap().keys().map(String::as_str)).collect();
        assert_eq!(documented, given);
    }

    #[test]
    fn the_field_at_the_selection_or_a_position() {
        let mut s = form_session();
        let fields = story_fields(&s.doc, StoryRef::Body);
        // The caret just before the check box.
        s.sel = crate::Selection::caret(fields[1].at.clone());
        assert_eq!(s.run("developer.fillFormField", &json!({})).unwrap()["name"], "Agree");
        let at = pos_json(&fields[0].at);
        assert_eq!(s.run("developer.fillFormField", &json!({"at": at, "text": "Bo"})).unwrap()["value"], "Bo");
        // Away from any field: refused.
        s.sel = crate::Selection::caret(s.doc.start_of(StoryRef::Body));
        assert!(s.run("developer.fillFormField", &json!({"checked": true})).is_err());
    }

    #[test]
    fn a_disabled_field_is_not_filled_in() {
        let mut s = form_session();
        let f = story_fields(&s.doc, StoryRef::Body).remove(1);
        let para = s.doc.para_mut(StoryRef::Body, &f.at.path).unwrap();
        if let Some(InlineObject::Field { form, .. }) = para.object_at_mut(f.at.off) {
            *form = form.replace("<w:enabled/>", r#"<w:enabled w:val="0"/>"#);
        }
        assert!(s.run("developer.fillFormField", &json!({"field": "Agree"})).is_err());
        assert_eq!(fillable_spans(&s.doc).len(), 2);
        assert_eq!(s.run("developer.formFields", &json!({})).unwrap()[1]["fillable"], false);
    }

    /// Word computes a calculated, current date or current time text field; nobody types it.
    #[test]
    fn a_computed_field_is_not_filled_in() {
        let mut s = form_session();
        let f = story_fields(&s.doc, StoryRef::Body).remove(0);
        let para = s.doc.para_mut(StoryRef::Body, &f.at.path).unwrap();
        if let Some(InlineObject::Field { form, .. }) = para.object_at_mut(f.at.off) {
            *form = form.replace("<w:textInput>", r#"<w:textInput><w:type w:val="calculated"/>"#);
        }
        let e = s.run("developer.fillFormField", &json!({"field": "Name", "text": "999"})).unwrap_err().to_string();
        assert!(e.contains("calculated"), "{e}");
        assert_eq!(fillable_spans(&s.doc).len(), 2);
    }

    /// Filling a field in isn't a tracked change yet, so it isn't done behind the reviewer's back.
    #[test]
    fn track_changes_refuses_filling_in() {
        let mut s = form_session();
        s.doc.settings.track_changes = true;
        assert!(s.run("developer.fillFormField", &json!({"field": "Agree"})).is_err());
        s.doc.settings.track_changes = false;
        assert!(s.run("developer.fillFormField", &json!({"field": "Agree"})).is_ok());
    }

    /// A selection holding another field first still finds the form field after it.
    #[test]
    fn the_selection_s_form_field_not_its_first_field() {
        let mut s = form_session();
        let f = story_fields(&s.doc, StoryRef::Body).remove(0);
        let date =
            InlineObject::Field { instr: "DATE".into(), result: "1/1/2026".into(), locked: false, dirty: false, code: false, form: String::new() };
        let start = Pos::new(StoryRef::Body, f.at.path.clone(), 0);
        s.doc.insert_object(&start, date, &CharProps::default()).unwrap();
        let mut end = f.at.clone();
        end.off += 2 * OBJ.len_utf8();
        s.sel = crate::Selection { anchor: start, focus: end };
        assert_eq!(s.run("developer.fillFormField", &json!({"text": "Ada"})).unwrap()["name"], "Name");
    }

    /// Filled-in values are saved where Word keeps them and read back the same; the rest of each
    /// field's `w:ffData` is kept as it was, and so is forms protection.
    #[test]
    fn filled_fields_survive_save() {
        let mut s = form_session();
        s.run("review.restrict", &json!({"mode": "forms"})).unwrap();
        s.run("developer.fillFormField", &json!({"field": "Name", "text": "Ada & Bo"})).unwrap();
        s.run("developer.fillFormField", &json!({"field": "Agree", "checked": true})).unwrap();
        s.run("developer.fillFormField", &json!({"field": "Court", "index": 1})).unwrap();
        let bytes = crate::io::save_bytes("f.docx", &s.doc).unwrap();
        let mut t = Session::new(crate::io::open_bytes("f.docx", &bytes).unwrap());
        assert_eq!(t.doc.settings.protection.as_deref(), Some("forms"));
        let all = t.run("developer.formFields", &json!({})).unwrap();
        assert_eq!((all[0]["value"].clone(), all[1]["value"].clone(), all[2]["value"].clone()), (json!("Ada & Bo"), json!(true), json!("Adelaide")));
        let fields = story_fields(&t.doc, StoryRef::Body);
        assert_eq!(legacy_form::definition(&fields[1].ff_data), BOX);
        assert_eq!(legacy_form::definition(&fields[2].ff_data), LIST);
        assert_eq!(fields[0].ff_data, TEXT);
        // And it can be filled in again after reopening.
        t.run("developer.fillFormField", &json!({"field": "Agree"})).unwrap();
        assert_eq!(t.run("developer.formFields", &json!({})).unwrap()[1]["value"], false);
    }

    /// A DOCX package whose body is `body`.
    fn docx(body: &str) -> Vec<u8> {
        const W: &str = r#"xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main""#;
        const RELS: &str = r#"xmlns="http://schemas.openxmlformats.org/package/2006/relationships""#;
        let mut zip = craft_zip::Writer::new();
        for (name, value) in [
            ("word/document.xml", format!(r#"<w:document {W}><w:body>{body}</w:body></w:document>"#)),
            (
                "_rels/.rels",
                format!(
                    r#"<Relationships {RELS}><Relationship Id="main" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/></Relationships>"#
                ),
            ),
        ] {
            zip.add(name, value.as_bytes(), craft_zip::Compression::Deflated).unwrap();
        }
        zip.finish().unwrap()
    }

    /// A text field whose old result holds a paragraph mark: the reader keeps the field with no
    /// result and the old text after it as ordinary text. Filling it in would leave that text
    /// beside the new, protected under forms protection, so it is refused and not counted, and
    /// giving it a result behind the command's back is still a change to protected content.
    #[test]
    fn a_text_field_whose_old_result_spans_a_paragraph_is_not_filled_in() {
        let field = |name: &str, result: &str| {
            format!(
                r#"<w:r><w:fldChar w:fldCharType="begin"><w:ffData><w:name w:val="{name}"/><w:enabled/><w:calcOnExit w:val="0"/><w:textInput/></w:ffData></w:fldChar></w:r><w:r><w:instrText xml:space="preserve"> FORMTEXT </w:instrText></w:r><w:r><w:fldChar w:fldCharType="separate"/></w:r>{result}"#
            )
        };
        let end = r#"<w:r><w:fldChar w:fldCharType="end"/></w:r>"#;
        let body = format!(
            r#"<w:p><w:r><w:t xml:space="preserve">Name: </w:t></w:r>{}</w:p><w:p><w:r><w:t>Second old line</w:t></w:r>{end}</w:p><w:p><w:r><w:t xml:space="preserve">Other: </w:t></w:r>{}{end}</w:p>"#,
            field("Name", "<w:r><w:t>First old line</w:t></w:r>"),
            field("Other", "<w:r><w:t>Old</w:t></w:r>"),
        );
        let mut s = Session::new(crate::io::open_bytes("f.docx", &docx(&body)).unwrap());
        let all = s.run("developer.formFields", &json!({})).unwrap();
        assert_eq!((all[0]["name"].clone(), all[0]["fillable"].clone()), (json!("Name"), json!(false)));
        assert_eq!((all[1]["name"].clone(), all[1]["fillable"].clone()), (json!("Other"), json!(true)));
        let before = s.doc.clone();
        let e = s.run("developer.fillFormField", &json!({"field": "Name", "text": "Ada"})).unwrap_err().to_string();
        assert!(e.contains("paragraph"), "{e}");
        assert_eq!(s.doc, before);
        assert!(s.doc.shown_text(StoryRef::Body).contains("First old line\nSecond old line"));
        s.run("developer.fillFormField", &json!({"field": "Other", "text": "Bo"})).unwrap();

        s.run("review.restrict", &json!({"mode": "forms"})).unwrap();
        assert_eq!(fillable_spans(&s.doc).len(), 1, "only Other");
        assert!(s.run("developer.fillFormField", &json!({"field": "Name", "text": "Ada"})).is_err());
        let at = story_fields(&s.doc, StoryRef::Body).remove(0).at;
        let mut after = s.doc.clone();
        if let Some(InlineObject::Field { result, .. }) = after.para_mut(at.story, &at.path).unwrap().object_at_mut(at.off) {
            *result = "Ada".into();
        }
        assert!(!crate::cmd::protect::outside_unchanged(&s.doc, &after, ""));
    }

    /// An unnamed field (`w:name` empty or absent) is found by `at` or the selection; an empty
    /// `field` names none of them.
    #[test]
    fn an_empty_name_names_no_field() {
        let mut s = form_session();
        let f = story_fields(&s.doc, StoryRef::Body).remove(0);
        if let Some(InlineObject::Field { form, .. }) = s.doc.para_mut(StoryRef::Body, &f.at.path).unwrap().object_at_mut(f.at.off) {
            *form = form.replace(r#"<w:name w:val="Name"/>"#, "");
        }
        let before = s.doc.clone();
        assert!(s.run("developer.fillFormField", &json!({"field": "", "text": "Ada"})).is_err());
        assert_eq!(s.doc, before);
        assert_eq!(s.run("developer.fillFormField", &json!({"at": pos_json(&f.at), "text": "Ada"})).unwrap()["value"], "Ada");
    }

    #[test]
    fn field_text_is_one_clean_line() {
        assert_eq!(field_text("a\r\nb\u{0}c\u{FFFC}d", None), "a  bcd");
        assert_eq!(field_text("abcdef", Some(3)), "abc");
        assert_eq!(field_text("", Some(3)), BLANK);
        assert_eq!(field_text("ééé", Some(2)), "éé", "characters, not bytes");
    }
}
