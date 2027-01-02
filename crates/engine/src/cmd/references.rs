//! References tab: table of contents, footnotes/endnotes, captions; field updates.

use serde_json::{Value, json};
use wordcraft_doc::numbering::{Counters, LevelSuffix};
use wordcraft_doc::para::{InlineObject, NoteKind, OBJ};
use wordcraft_doc::props::{Align, CharProps, TabAlign, TabLeader, TabStop};
use wordcraft_doc::section::NumFormat;
use wordcraft_doc::{Block, Blocks, Document, NoteSeparators, Paragraph, PartKind, Path, Pos, StoryRef, para_block};
use wordcraft_layout::ViewMode;

use super::{delete_selection, sel_result};
use crate::view::{NoteSeparatorSlot, NotesPaneView};
use crate::{CmdError, CmdResult, CommandSpec, Selection, Session, p};

mod fields;
mod notes;
mod numbers;
mod properties;
mod toc;

use fields::caption;
#[cfg(test)]
use fields::output_fields_with;
pub use fields::{
    CHAPTER_SEPARATORS, REFERENCE_NOT_FOUND, caption_preview, output_fields, refresh_date_fields, seq_format, update_fields, update_fields_in,
    update_seq,
};
pub(crate) use fields::{page_at, page_formats, page_label, page_text, refresh_template_fields};
pub(super) use notes::note_options;
use notes::{note, note_refs};
pub(super) use numbers::in_merged_cell;
pub(crate) use properties::bookmark_holds_equation;
pub use properties::{bookmark_text, date_picture};
#[cfg(test)]
use toc::cached_toc_tabs;
pub use toc::{caret_in_toc, leader, level_range, toc_instr, update_toc};
pub(crate) use toc::{headings, toc_bookmark};
use toc::{insert_toc, remove_toc, toc_range};

// Captions can split a picture paragraph and change its formatting. A revision on just
// the caption text could not restore that paragraph or remove the inserted block.
fn can_insert_caption(s: &Session) -> Option<&'static str> {
    let settings = &s.doc.settings;
    (settings.track_changes || settings.protection.as_deref() == Some("trackedChanges"))
        .then_some("Inserting a caption is unavailable while Track Changes is on")
}

pub fn specs() -> Vec<CommandSpec> {
    vec![
        CommandSpec::new("references.toc", "Table of Contents", "References › Table of Contents", insert_toc).params(
            r#"{"levels"?: 1-9, "title"?: string (at most 1024 characters), "pageNumbers"?: bool, "rightAlign"?: bool, "tabLeader"?: "dot|hyphen|underscore|none", "hyperlinks"?: bool, "headingStyles"?: bool, "outlineLevels"?: bool, "tcFields"?: bool, "styleLevels"?: {style name: 1-9}} (replaces an existing table; {} updates it; while Track Changes is on only updates are available)"#,
        ),
        CommandSpec::new("references.updateToc", "Update Table", "References › Table of Contents", |s, _| {
            update_toc(s)?;
            sel_result(s)
        }),
        CommandSpec::new("references.removeToc", "Remove Table of Contents", "References › Table of Contents", |s, _| {
            if let Some((start, end)) = toc_range(s) {
                remove_toc(s, start, end)?;
                s.clamp_selection();
            }
            sel_result(s)
        }),
        CommandSpec::new("references.addText", "Add Text", "References › Table of Contents", |s, v| {
            let level = p::u64(v, "level").unwrap_or(0).min(9) as u8;
            super::para::fmt(s, &|pp| pp.outline_level = if level == 0 { Some(9) } else { Some(level - 1) })
        })
        .params(r#"{"level": 0 (do not show) | 1-9}"#),
        CommandSpec::new("references.footnote", "Insert Footnote", "References › Footnotes", |s, v| note(s, v, NoteKind::Footnote))
            .key("Mod+Alt+F")
            .params(r#"{"text"?: string, "mark"?: string (a custom mark instead of the number)}"#),
        CommandSpec::new("references.endnote", "Insert Endnote", "References › Footnotes", |s, v| note(s, v, NoteKind::Endnote))
            // macOS takes ⌘⌥D to show and hide the Dock; Word for Mac uses ⌘⌥E.
            .key(super::mac_or("Mod+Alt+E", "Mod+Alt+D"))
            .params(r#"{"text"?: string, "mark"?: string (a custom mark instead of the number)}"#),
        CommandSpec::new("references.convertNotes", "Convert Notes", "References › Footnotes", |s, v| {
            let (foot, end) = match p::req_str(v, "to")? {
                "endnote" | "endnotes" => (true, false),
                "footnote" | "footnotes" => (false, true),
                "swap" => (true, true),
                t => return Err(CmdError::Params(format!("unknown `to` {t:?}; use endnote, footnote or swap"))),
            };
            let n = s.doc.convert_notes(foot, end);
            Ok(json!({"converted": n}))
        })
        .params(r#"{"to": "endnote" (footnotes become endnotes) | "footnote" (endnotes become footnotes) | "swap"}"#),
        CommandSpec::new("references.nextFootnote", "Next Footnote", "References › Footnotes", |s, _| {
            let caret = s.sel.focus.clone();
            let refs = note_refs(s, Some(NoteKind::Footnote));
            if let Some(p) = refs.iter().find(|p| **p > caret).or(refs.first()) {
                s.sel = Selection::caret(p.clone());
            }
            sel_result(s)
        })
        .key(super::non_mac("Alt+Shift+> / Alt+Shift+."))
        .pure(),
        CommandSpec::new("references.notes", "Show Notes", "References › Footnotes", show_notes)
            .params(r#"{"open"?: bool, "view"?: "allFootnotes|footnoteSeparator|footnoteContinuationSeparator|footnoteContinuationNotice|allEndnotes|endnoteSeparator|endnoteContinuationSeparator|endnoteContinuationNotice"}"#)
            .pure(),
        CommandSpec::new("references.noteSeparator", "Note Separator", "References › Footnotes", edit_note_separator)
            .params(r#"{"kind"?: "footnote|endnote", "slot"?: "separator|continuationSeparator|continuationNotice", "align"?: "left|center|right", "rtl"?: bool, "reset"?: bool}"#),
        CommandSpec::new("references.caption", "Insert Caption", "References › Captions", caption)
            .when(can_insert_caption)
            .params(r#"{"label"?: "Figure|Table|Equation|any label", "text"?: string, "position"?: "below|above", "excludeLabel"?: bool, "format"?: "ARABIC|alphabetic|ALPHABETIC|roman|ROMAN", "chapter"?: heading level 1-9, "separator"?: "-|.|:|—|–"}"#),
        // F9: update fields; the selected ones that showed their code show their result again.
        CommandSpec::new("references.updateFields", "Update Field", "References", |s, v| {
            update_fields_in(s, v.get("all").and_then(Value::as_bool).unwrap_or(false))?;
            super::fields::show_results(s)?;
            sel_result(s)
        })
        .params(r#"{"all"?: bool (the body and every header, footer, note and text box, wherever the caret is; default: the story the caret is in)}"#)
        .key("F9"),
    ]
}

fn show_notes(s: &mut Session, v: &Value) -> CmdResult {
    let mut out = Vec::new();
    let mut has_foot = false;
    let mut has_end = false;
    for (id, part) in &s.doc.parts {
        if matches!(part.kind, PartKind::Footnote | PartKind::Endnote) {
            has_foot |= part.kind == PartKind::Footnote;
            has_end |= part.kind == PartKind::Endnote;
            out.push(json!({"id": id, "kind": part.kind, "text": s.doc.plain_text(StoryRef::Part(*id))}));
        }
    }
    let explicit_open = p::bool(v, "open");
    let explicit_view = p::str(v, "view");
    let draft_or_outline = !s.view.read_mode && matches!(s.view.mode, ViewMode::Draft | ViewMode::Outline);
    if !draft_or_outline && explicit_open.is_none() && explicit_view.is_none() {
        return Ok(Value::Array(out));
    }
    if let Some(name) = explicit_view {
        let Some(view) = NotesPaneView::parse(name) else {
            return Err(CmdError::Params(format!("unknown notes pane view `{name}`")));
        };
        s.view.notes_pane_view = view;
    }
    let was_open = s.view.notes_pane;
    s.view.notes_pane = match (explicit_open, explicit_view) {
        (Some(open), _) => open,
        (None, Some(_)) => true,
        (None, None) => !was_open,
    };
    if s.view.notes_pane && !was_open && explicit_view.is_none() && !has_foot && has_end {
        s.view.notes_pane_view = NotesPaneView::AllEndnotes;
    }
    Ok(json!({
        "open": s.view.notes_pane,
        "view": s.view.notes_pane_view.name(),
        "notes": out,
    }))
}

fn separator_group_mut(doc: &mut Document, endnote: bool) -> &mut NoteSeparators {
    if endnote { &mut doc.endnote_separators } else { &mut doc.footnote_separators }
}

fn separator_slot_ref(seps: &NoteSeparators, slot: NoteSeparatorSlot) -> Option<&Blocks> {
    match slot {
        NoteSeparatorSlot::Separator => seps.separator.as_ref(),
        NoteSeparatorSlot::ContinuationSeparator => seps.continuation_separator.as_ref(),
        NoteSeparatorSlot::ContinuationNotice => seps.continuation_notice.as_ref(),
    }
}

fn separator_slot_mut(seps: &mut NoteSeparators, slot: NoteSeparatorSlot) -> &mut Option<Blocks> {
    match slot {
        NoteSeparatorSlot::Separator => &mut seps.separator,
        NoteSeparatorSlot::ContinuationSeparator => &mut seps.continuation_separator,
        NoteSeparatorSlot::ContinuationNotice => &mut seps.continuation_notice,
    }
}

fn default_separator_blocks(slot: NoteSeparatorSlot) -> Blocks {
    let mut para = Paragraph::new();
    para.props.space_after = Some(0.0);
    match slot {
        NoteSeparatorSlot::Separator => {
            let _ = para.insert_object(0, InlineObject::note_separator(false), &CharProps::default());
        }
        NoteSeparatorSlot::ContinuationSeparator => {
            let _ = para.insert_object(0, InlineObject::note_separator(true), &CharProps::default());
        }
        NoteSeparatorSlot::ContinuationNotice => {}
    }
    vec![para_block(para)]
}

/// Current `(is_custom, align, rtl)` of a note separator or continuation notice.
pub fn note_separator_state(doc: &Document, endnote: bool, slot: NoteSeparatorSlot) -> (bool, Option<Align>, bool) {
    let seps = if endnote { &doc.endnote_separators } else { &doc.footnote_separators };
    let Some(blocks) = separator_slot_ref(seps, slot) else {
        return (false, None, false);
    };
    let Some(para) = blocks.first().and_then(|b| b.as_para()) else {
        return (true, None, false);
    };
    (true, para.props.align, para.props.bidi.unwrap_or(false))
}

fn edit_note_separator(s: &mut Session, v: &Value) -> CmdResult {
    let endnote = match p::str(v, "kind").unwrap_or("footnote") {
        "footnote" => false,
        "endnote" => true,
        other => return Err(CmdError::Params(format!("unknown note kind `{other}`"))),
    };
    let slot_name = p::str(v, "slot").unwrap_or("separator");
    let Some(slot) = NoteSeparatorSlot::parse(slot_name) else {
        return Err(CmdError::Params(format!("unknown note separator slot `{slot_name}`")));
    };
    if endnote && matches!(slot, NoteSeparatorSlot::ContinuationSeparator | NoteSeparatorSlot::ContinuationNotice) {
        return Err(CmdError::Disabled("endnote continuation separator and notice rendering is not yet supported".to_string()));
    }
    if p::bool(v, "reset").unwrap_or(false) {
        *separator_slot_mut(separator_group_mut(&mut s.doc, endnote), slot) = None;
        s.relayout();
        return Ok(json!({
            "kind": if endnote { "endnote" } else { "footnote" },
            "slot": slot.name(),
            "custom": false,
        }));
    }
    let align = match p::str(v, "align") {
        None => None,
        Some("left") => Some(Align::Left),
        Some("center") => Some(Align::Center),
        Some("right") => Some(Align::Right),
        Some(other) => return Err(CmdError::Params(format!("unknown alignment `{other}`"))),
    };
    let rtl = p::bool(v, "rtl");
    let existing = separator_slot_ref(if endnote { &s.doc.endnote_separators } else { &s.doc.footnote_separators }, slot);
    if existing.is_some_and(|b| b.first().is_some_and(|first| first.as_para().is_none())) {
        return Err(CmdError::Failed(format!(
            "cannot align {} {}: first block is not a paragraph",
            if endnote { "endnote" } else { "footnote" },
            slot.name()
        )));
    }
    let blocks = separator_slot_mut(separator_group_mut(&mut s.doc, endnote), slot).get_or_insert_with(|| default_separator_blocks(slot));
    if blocks.is_empty() {
        *blocks = default_separator_blocks(slot);
    }
    if let Some(Block::Para(para)) = blocks.first_mut().map(std::sync::Arc::make_mut) {
        if let Some(is_rtl) = rtl {
            para.props.bidi = Some(is_rtl);
            if matches!(para.props.align, Some(Align::Left | Align::Right)) {
                para.props.align = None;
            }
        }
        if let Some(a) = align {
            para.props.align = Some(a);
        }
    }
    s.relayout();
    let (custom, cur_align, cur_rtl) = note_separator_state(&s.doc, endnote, slot);
    Ok(json!({
        "kind": if endnote { "endnote" } else { "footnote" },
        "slot": slot.name(),
        "custom": custom,
        "align": cur_align,
        "rtl": cur_rtl,
    }))
}

#[cfg(test)]
mod note_separator_tests {
    use super::*;
    use wordcraft_doc::Document;
    use wordcraft_layout::Placed;

    fn separator_rule_x(s: &mut Session) -> (f32, f32) {
        let layout = s.layout();
        for pg in &layout.pages {
            for item in &pg.items {
                if let Placed::Rule { x0, x1, .. } = item {
                    return (*x0, *x1);
                }
            }
        }
        panic!("expected footnote separator rule on page");
    }

    #[test]
    fn draft_show_notes_moves_footnote_separator_left_and_right_in_print_layout() {
        let mut s = Session::new(Document::from_text("Body text."));
        s.run("references.footnote", &json!({"text": "Footnote one."})).unwrap();

        // Print layout baseline: default separator sits on the left.
        let (left_x0, left_x1) = separator_rule_x(&mut s);
        assert!(left_x0 < 200.0 && left_x1 > left_x0);

        // Step 1-2: Draft mode -> Show Notes opens the Notes pane.
        s.run("view.draft", &json!({})).unwrap();
        let opened = s.run("references.notes", &json!({})).unwrap();
        assert_eq!(opened["open"], true);
        assert!(s.view.notes_pane);

        // Step 3-4: Select footnote separator and move right (Ctrl+Shift+Right -> rtl: true).
        s.run("references.notes", &json!({"view": "footnoteSeparator"})).unwrap();
        assert_eq!(s.view.notes_pane_view, NotesPaneView::FootnoteSeparator);
        s.run("references.noteSeparator", &json!({"kind": "footnote", "slot": "separator", "rtl": true})).unwrap();

        // Step 5: Back to Print Layout -> separator is now on the right side of the column.
        s.run("view.printLayout", &json!({})).unwrap();
        assert!(!s.view.notes_pane);
        let (right_x0, right_x1) = separator_rule_x(&mut s);
        assert!(right_x0 > left_x1, "expected separator on the right ({right_x0}..{right_x1}) vs left ({left_x0}..{left_x1})");

        // Move back to the left (Ctrl+Shift+Left -> rtl: false).
        s.run("references.noteSeparator", &json!({"kind": "footnote", "slot": "separator", "rtl": false})).unwrap();
        let (back_x0, back_x1) = separator_rule_x(&mut s);
        assert!(
            (back_x0 - left_x0).abs() < 1.0 && (back_x1 - left_x1).abs() < 1.0,
            "expected separator back on left ({left_x0}..{left_x1}), got ({back_x0}..{back_x1})"
        );
    }

    #[test]
    fn show_notes_is_pure_and_table_separator_returns_error() {
        let specs = specs();
        let notes_spec = specs.iter().find(|s| s.id == "references.notes").unwrap();
        let sep_spec = specs.iter().find(|s| s.id == "references.noteSeparator").unwrap();
        assert!(!notes_spec.mutates, "references.notes should be pure");
        assert!(sep_spec.mutates, "references.noteSeparator should remain mutating");

        let mut doc = Document::from_text("Body.");
        let table = wordcraft_doc::Table::new(1, 1, 100.0);
        doc.footnote_separators.separator = Some(vec![std::sync::Arc::new(Block::Table(table))]);
        let mut s = Session::new(doc);
        let err = s.run("references.noteSeparator", &json!({"kind": "footnote", "slot": "separator", "align": "center"})).unwrap_err();
        assert!(err.to_string().contains("not a paragraph"), "unexpected error: {err}");
        assert!(
            matches!(s.doc.footnote_separators.separator.as_deref(), Some([b]) if b.as_table().is_some()),
            "table-first separator should not be replaced"
        );
    }

    #[test]
    fn endnote_continuation_slots_report_unsupported_while_main_separator_works() {
        let mut s = Session::new(Document::from_text("Body."));
        s.run("references.endnote", &json!({"text": "Endnote one."})).unwrap();

        for slot in ["continuationSeparator", "continuationNotice"] {
            let err = s.run("references.noteSeparator", &json!({"kind": "endnote", "slot": slot, "align": "center"})).unwrap_err();
            assert!(matches!(err, CmdError::Disabled(_)), "expected Disabled for {slot}, got {err:?}");
        }

        let res = s.run("references.noteSeparator", &json!({"kind": "endnote", "slot": "separator", "align": "right", "rtl": true})).unwrap();
        assert_eq!(res["custom"], true);
        assert_eq!(res["rtl"], true);
    }
}

/// A field instruction split into its name, positional arguments and switches (ECMA-376
/// §17.16.1): `TOC \o "1-3" \h` → name `TOC`, switches `o` = `1-3` and `h`. Quoted text stays
/// whole (without the quotes; a backslash inside it makes the next character literal, as in Word:
/// `\"` is a quote, `\\` a backslash, `\*` an asterisk). A switch takes the word after it as its
/// argument unless that word is another switch.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FieldCode {
    pub name: String,
    pub args: Vec<String>,
    /// Switch letter (lower-cased; `*`, `@`, `#` for the general switches) and argument.
    pub switches: Vec<(char, Option<String>)>,
}

/// A field instruction's words, each with whether it was quoted (see [`FieldCode`]).
pub fn field_words(instr: &str) -> Vec<(String, bool)> {
    field_words_with_offsets(instr).map(|word| (word.text, word.quoted)).collect()
}

pub(super) struct FieldWord {
    pub(super) text: String,
    pub(super) quoted: bool,
    /// Byte offset of the word in the instruction, including the opening quote, if any.
    pub(super) start: usize,
}

pub(super) fn field_words_with_offsets(instr: &str) -> impl Iterator<Item = FieldWord> + '_ {
    let mut chars = instr.char_indices().peekable();
    std::iter::from_fn(move || {
        let (start, first) = chars.find(|(_, c)| !c.is_whitespace())?;
        let quoted = first == '"';
        let mut text = String::new();
        if quoted {
            while let Some((_, c)) = chars.next() {
                match c {
                    '"' => break,
                    '\\' if chars.peek().is_some() => text.extend(chars.next().map(|(_, c)| c)),
                    c => text.push(c),
                }
            }
        } else {
            text.push(first);
            while let Some(&(_, c)) = chars.peek() {
                if c.is_whitespace() || c == '"' {
                    break;
                }
                text.push(c);
                chars.next();
            }
        }
        Some(FieldWord { text, quoted, start })
    })
}

/// `s` as quoted field-code text, which [`field_words`] reads back as it was.
pub fn quoted(s: &str) -> String {
    let mut o = String::with_capacity(s.len() + 2);
    o.push('"');
    for c in s.chars() {
        if matches!(c, '"' | '\\') {
            o.push('\\');
        }
        o.push(c);
    }
    o.push('"');
    o
}

/// `s` as one field-code argument: as it is when it's a single plain word, else [`quoted`].
pub fn field_arg(s: &str) -> String {
    if s.is_empty() || s.contains(|c: char| c.is_whitespace() || matches!(c, '"' | '\\')) { quoted(s) } else { s.to_string() }
}

impl FieldCode {
    pub fn parse(instr: &str) -> FieldCode {
        let mut words = field_words(instr).into_iter().peekable();
        let mut f =
            FieldCode { name: words.next().map(|(w, _)| w.trim_start_matches('=').to_ascii_uppercase()).unwrap_or_default(), ..Default::default() };
        while let Some((w, quoted)) = words.next() {
            let sw = if quoted { None } else { w.strip_prefix('\\').and_then(|r| r.chars().next()) };
            match sw {
                Some(c) => {
                    let arg = match words.peek() {
                        Some((n, q)) if *q || !n.starts_with('\\') => words.next().map(|(n, _)| n),
                        _ => None,
                    };
                    f.switches.push((c.to_ascii_lowercase(), arg));
                }
                None => f.args.push(w),
            }
        }
        f
    }

    pub fn has(&self, c: char) -> bool {
        self.switches.iter().any(|(k, _)| *k == c)
    }

    /// A table of figures (`TOC \c` or `TOC \a`, ECMA-376 §17.16.5.68), not a table of contents.
    pub fn is_table_of_figures(&self) -> bool {
        self.name == "TOC" && (self.has('c') || self.has('a'))
    }

    /// The argument of switch `c`, if the switch is there with one.
    pub fn arg(&self, c: char) -> Option<&str> {
        self.switches.iter().find(|(k, _)| *k == c).and_then(|(_, a)| a.as_deref())
    }
}

#[cfg(test)]
mod tests;
