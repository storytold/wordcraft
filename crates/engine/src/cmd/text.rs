//! Typing and deleting.

use serde_json::Value;
use wordcraft_doc::para::{COLUMN_BREAK, NB_HYPHEN, NBSP, OBJ, PAGE_BREAK, SOFT_HYPHEN};
use wordcraft_doc::props::{Border, BorderStyle, NumRef};
use wordcraft_doc::{Block, ListKind, Path, Pos, StoryRef, Table};

use super::{delete_selection, delete_selection_effect, non_mac, sel_result, split_para, type_text, type_text_effect};
use crate::{CmdError, CmdResult, CommandSpec, Selection, Session, p};

mod autoformat;
mod delete;
mod enter_tab;
mod unicode;

use autoformat::insert;
pub(crate) use autoformat::smart_quote;
use delete::{backspace, delete, delete_sentence_back, delete_word_back, delete_word_fwd};
pub use enter_tab::MAX_TYPED_PARAGRAPHS;
use enter_tab::{back_tab, new_paragraph, tab};
use unicode::{ins_char, insert_break, insert_code, toggle_unicode};
pub use unicode::{oem_code_page, system_code_pages, system_oem_code_page};

// Refuse before column dispatch gets a chance to delete the rectangular selection.
fn position_disabled(s: &Session) -> Option<&'static str> {
    (s.column.is_some() || s.cell_range().is_some() || s.member.is_some() || !s.also_selected.is_empty() || s.math.is_some())
        .then_some("Finish the active object or multi-selection first")
}
fn insert_at_position(s: &mut Session, v: &Value) -> CmdResult {
    let at = v.get("at").and_then(super::parse_pos).ok_or_else(|| CmdError::Params("Expected an exact document position".into()))?;
    if s.doc.clamp(&at) != at {
        return Err(CmdError::Params("Position is outside editable text".into()));
    }
    let end = match v.get("end") {
        None => at.clone(),
        Some(value) => super::parse_pos(value)
            .filter(|p| p.story == at.story && s.doc.clamp(p) == *p)
            .ok_or_else(|| CmdError::Params("Invalid end position".into()))?,
    };
    s.set_selection(Selection { anchor: at, focus: end });
    s.pending = None;
    super::protect::check_before(s, "text.insert", v)?;
    autoformat::insert_at_target(s, v)
}

/// The text-entry commands: typing, Enter, breaks, Tab, deleting and typed symbols.
pub fn specs() -> Vec<CommandSpec> {
    vec![
        CommandSpec::new("text.insert", "Type Text", "Editing", insert).params(r#"{"text": string, "raw"?: bool, "paragraphs"?: bool} (paragraphs: each line a paragraph, one undo step, at most 10000 lines)"#),
        CommandSpec::new("text.insertAtPosition", "Insert at Position", "Editing", insert_at_position).when(position_disabled).params(r#"{"at": Pos, "end"?: Pos, "text": string, "raw"?: bool, "paragraphs"?: bool}"#),
        CommandSpec::new("text.newParagraph", "New Paragraph", "Editing", new_paragraph).key("Enter"),
        CommandSpec::new("text.lineBreak", "Line Break", "Editing", |s, _| insert_break(s, '\n')).key("Shift+Enter"),
        CommandSpec::new("text.pageBreak", "Page Break", "Insert › Pages", |s, _| insert_break(s, PAGE_BREAK)).key("Mod+Enter"),
        CommandSpec::new("text.columnBreak", "Column Break", "Layout › Breaks", |s, _| insert_break(s, COLUMN_BREAK)).key("Mod+Shift+Enter"),
        CommandSpec::new("text.tab", "Tab", "Editing", tab).key("Tab"),
        CommandSpec::new("text.backTab", "Shift+Tab", "Editing", back_tab).key("Shift+Tab"),
        // A tab character even in a table cell, where Tab moves to the next cell (#3137); ⌥Tab on macOS.
        CommandSpec::new("text.insertTab", "Tab Character", "Editing", |s, _| ins_char(s, '\t'))
            .key(if cfg!(target_os = "macos") { "Alt+Tab" } else { "Mod+Tab" }),
        CommandSpec::new("text.backspace", "Backspace", "Editing", backspace).key("Backspace"),
        CommandSpec::new("text.delete", "Delete", "Editing", delete).key("Delete"),
        CommandSpec::new("text.deleteWordBack", "Delete Previous Word", "Editing", delete_word_back).key("Mod+Backspace / Alt+Backspace"),
        CommandSpec::new("text.deleteSentenceBack", "Delete Previous Sentence", "Editing", delete_sentence_back).key("Mod+Shift+Backspace"),
        CommandSpec::new("text.deleteWordForward", "Delete Next Word", "Editing", delete_word_fwd).key("Mod+Delete / Alt+Delete"),
        CommandSpec::new("text.nbsp", "Nonbreaking Space", "Insert › Symbols", |s, _| ins_char(s, NBSP)).key("Mod+Shift+Space"),
        CommandSpec::new("text.nbHyphen", "Nonbreaking Hyphen", "Insert › Symbols", |s, _| ins_char(s, NB_HYPHEN)).key("Mod+Shift+-"),
        CommandSpec::new("text.optionalHyphen", "Optional Hyphen", "Insert › Symbols", |s, _| ins_char(s, SOFT_HYPHEN)).key("Mod+-"),
        // Alt+X on Windows and Linux; macOS has no default (Option+X types a character there).
        CommandSpec::new("text.toggleUnicode", "Toggle Unicode Character", "Editing", toggle_unicode).key(if cfg!(target_os = "macos") {
            ""
        } else {
            "Alt+X"
        }),
        // Alt+numpad codes: the shell collects the keypad digits while Alt is held (#961).
        CommandSpec::new("text.typeCode", "Type Character Code", "Editing", insert_code)
            .params(r#"{"code": string (decimal digits as typed on the keypad, e.g. "0233"), "ansi"?: 874 | 1250–1258 (the leading-0 code page, default 1252), "oem"?: 437 | 737 | 850 | 852 | 857 | 866 (default from the locale)}"#),
        CommandSpec::new("text.emDash", "Em Dash", "Insert › Symbols", |s, _| ins_char(s, '—')).key("Mod+Alt+-"),
        // On macOS Option+G / R / 2 / ; type these directly, so Word for Mac has no Cmd shortcut.
        CommandSpec::new("text.copyright", "Copyright Sign", "Insert › Symbols", |s, _| ins_char(s, '©')).key(non_mac("Mod+Alt+C")),
        CommandSpec::new("text.registered", "Registered Sign", "Insert › Symbols", |s, _| ins_char(s, '®')).key(non_mac("Mod+Alt+R")),
        CommandSpec::new("text.trademark", "Trademark Sign", "Insert › Symbols", |s, _| ins_char(s, '™')).key(non_mac("Mod+Alt+T")),
        CommandSpec::new("text.ellipsis", "Ellipsis", "Insert › Symbols", |s, _| ins_char(s, '…')).key(non_mac("Mod+Alt+.")),
    ]
}
#[cfg(test)]
mod positioned_tests {
    use super::*;
    #[test]
    fn bad_offsets_never_replace_text_at_zero() -> Result<(), CmdError> {
        use serde_json::json;
        let mut s = Session::new(wordcraft_doc::Document::new());
        s.run("text.insert", &json!({"text":"alpha"}))?;
        for bad in [json!(-1), json!(0.25), json!("0"), Value::Null] {
            for key in ["at", "end"] {
                let mut args = json!({"at":{"block":0,"off":1},"text":"X"});
                args[key] = json!({"block":0,"off":bad});
                assert!(s.run("text.insertAtPosition", &args).is_err());
            }
        }
        assert_eq!(s.doc.plain_text(StoryRef::Body), "alpha");
        s.run("text.insertAtPosition", &json!({"at":{"block":0},"end":Pos::body(0,0),"text":"X"}))?;
        assert_eq!(s.doc.plain_text(StoryRef::Body), "Xalpha");
        Ok(())
    }

    #[test]
    fn positioned_raw_paragraph_breaks_do_not_execute_or_rewrite_text() -> Result<(), CmdError> {
        let mut s = Session::new(wordcraft_doc::Document::new());
        s.run("text.insert", &serde_json::json!({"text":"left\rreplace\rteh","raw":true}))?;
        let replace = serde_json::json!({"at":Pos::body(1,0),"end":Pos::body(1,7),"text":"=rand()\r\n---\nright","raw":true,"paragraphs":true});
        s.run("text.insertAtPosition", &replace)?;
        assert_eq!(s.doc.plain_text(StoryRef::Body), "left\n=rand()\n---\nright\nteh");
        let append = serde_json::json!({"at":Pos::body(4,3),"text":"\nnext","raw":true,"paragraphs":true});
        s.run("text.insertAtPosition", &append)?;
        assert_eq!(s.doc.plain_text(StoryRef::Body), "left\n=rand()\n---\nright\nteh\nnext");
        Ok(())
    }

    #[test]
    fn exact_edits_use_the_given_range_and_leave_typing_preferences_alone() -> Result<(), CmdError> {
        for paragraphs in [false, true] {
            let mut s = Session::new(wordcraft_doc::Document::new());
            s.run("text.insert", &serde_json::json!({"text":"the keep","raw":true}))?;
            s.prefs.typing_replaces_selection = false;
            s.prefs.overtype = true;
            let replace = serde_json::json!({"at":Pos::body(0,0),"end":Pos::body(0,3),"text":"a","raw":true,"paragraphs":paragraphs});
            s.run("text.insertAtPosition", &replace)?;
            assert_eq!(s.doc.plain_text(StoryRef::Body), "a keep");
            let insert = serde_json::json!({"at":Pos::body(0,1),"text":"b","raw":true,"paragraphs":paragraphs});
            s.run("text.insertAtPosition", &insert)?;
            assert_eq!(s.doc.plain_text(StoryRef::Body), "ab keep");
            let delete = serde_json::json!({"at":Pos::body(0,0),"end":Pos::body(0,2),"text":"","raw":true,"paragraphs":paragraphs});
            s.run("text.insertAtPosition", &delete)?;
            assert_eq!(s.doc.plain_text(StoryRef::Body), " keep");
            assert!(s.prefs.overtype && !s.prefs.typing_replaces_selection);
        }
        Ok(())
    }
    #[test]
    fn rectangular_selection_is_never_consumed_by_a_positioned_insert() -> Result<(), CmdError> {
        let mut session = Session::new(wordcraft_doc::Document::new());
        session.run("text.insert", &serde_json::json!({"text":"the keep","raw":true}))?;
        let (a, b) = (Pos::body(0, 4), Pos::body(0, 8));
        let selected = Selection { anchor: a.clone(), focus: b.clone() };
        session.sel = selected.clone();
        let block = crate::ColumnBlock { sel: selected.clone(), anchor_x: 0.0, focus_x: 12.0, segments: vec![(a, b)], cells: None };
        session.column = Some(block.clone());
        assert!(session.run("text.insertAtPosition", &serde_json::json!({"at":Pos::body(0,3),"text":"new"})).is_err());
        assert_eq!(session.doc.plain_text(StoryRef::Body), "the keep");
        assert_eq!(session.sel, selected);
        assert_eq!(session.column, Some(block));
        Ok(())
    }
}
