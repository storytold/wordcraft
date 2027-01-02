//! Every field [`Session::take_back`] restores, for every way a command can fail (#3721), except
//! the Markdown Source text and the file's own text (`md_source`, `md_file`), which the tests in
//! `cmd/md_source.rs` cover. The requests for the front end are not a field of `take_back`'s:
//! `tests/run_guard.rs` covers them.

use std::sync::Arc;

use serde_json::{Value, json};
use wordcraft_doc::{Document, Pos};

use super::super::doc_state::{ColumnBlock, MathEdit, Selection, TypedWord, Widened};
use super::super::ime_state::ImeCaretState;
use super::{CharProps, Fragment, PANIC_AFTER_COMMAND, PANIC_SETTLING_ELSEWHERE, Session};
use crate::{CmdError, CmdResult, CommandSpec, Registry};

/// When a field is put back.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Back {
    /// Whenever the document is as it was.
    Always,
    /// Also needs the command to be an edit, or to have done its work.
    Navigation,
    /// Only after an edit.
    Edit,
    /// Only after an edit by the one command that can change it.
    Only(&'static str),
}
use Back::{Always, Edit, Navigation, Only};

const REPLACES: &str = "review.compare";
const SPIKE: &str = "edit.insertSpike";

/// A field: its name, when it is put back, how it reads, and a change a command may make to it.
type Field = (&'static str, Back, fn(&Session) -> String, fn(&mut Session));

const FIELDS: &[Field] = &[
    ("pending", Always, |s| format!("{:?}", s.pending), |s| s.pending = None),
    ("pending_at", Always, |s| format!("{:?}", s.pending_at), |s| s.pending_at = None),
    ("pending_move", Always, |s| format!("{:?}", s.pending_move), |s| s.pending_move = None),
    ("pending_ime_application_change", Always, |s| format!("{:?}", s.pending_ime_application_change), |s| s.pending_ime_application_change = true),
    ("default_language", Always, |s| format!("{:?}", s.prefs.default_language), |s| s.prefs.default_language = None),
    // The equation open in `full_session`, and the caret in it, come back after any failure.
    ("sel", Always, |s| format!("{:?}", s.sel), |s| s.sel = Selection::caret(Pos::body(0, 0))),
    ("column", Navigation, |s| format!("{:?}", s.column), |s| s.column = None),
    ("column_mode", Navigation, |s| format!("{:?}", s.column_mode), |s| s.column_mode = false),
    ("widened", Navigation, |s| format!("{:?}", s.widened), |s| s.widened = None),
    ("math", Always, |s| format!("{:?}", s.math), |s| s.math = None),
    ("math_left", Always, |s| format!("{:?}", s.math_left), |s| s.math_left = true),
    ("goal_x", Navigation, |s| format!("{:?}", s.goal_x), |s| s.goal_x = None),
    ("page_hint", Navigation, |s| format!("{:?}", s.page_hint), |s| s.page_hint = 0),
    ("also_selected", Navigation, |s| format!("{:?}", s.also_selected), |s| s.also_selected.clear()),
    ("member", Navigation, |s| format!("{:?}", s.member), |s| s.member = None),
    ("hide_leading", Navigation, |s| format!("{:?}", s.view.outline.hide_leading), |s| s.view.outline.hide_leading = false),
    ("collapsed", Navigation, |s| format!("{:?}", s.view.outline.collapsed), |s| s.view.outline.collapsed.clear()),
    ("lasso", Navigation, |s| format!("{:?}", s.view.draw.lasso), |s| s.view.draw.lasso = None),
    ("typing", Navigation, |s| format!("{:?}", s.typing), |s| s.typing = None),
    ("typing_open", Navigation, |s| format!("{:?}", s.typing_open), |s| s.typing_open = false),
    ("edit_marks", Navigation, |s| format!("{:?}", s.edit_marks), |s| s.edit_marks.clear()),
    ("go_back_step", Navigation, |s| format!("{:?}", s.go_back_step), |s| s.go_back_step = 0),
    ("hf_return", Navigation, |s| format!("{:?}", s.hf_return), |s| s.hf_return = None),
    ("hf_section", Navigation, |s| format!("{:?}", s.hf_section), |s| s.hf_section = None),
    ("new_header_parts", Navigation, |s| format!("{:?}", s.new_header_parts), |s| s.new_header_parts.clear()),
    ("review_target", Navigation, |s| format!("{:?}", s.review_target), |s| s.review_target = None),
    ("painter", Navigation, |s| format!("{:?}", s.painter), |s| s.painter = None),
    ("ime_state_seen", Navigation, |s| format!("{:?}", s.ime_state_seen), |s| s.ime_state_seen = None),
    ("ime_state_revision", Navigation, |s| format!("{:?}", s.ime_state_revision), |s| s.ime_state_revision = None),
    ("ime_body_epoch", Navigation, |s| format!("{:?}", s.ime_body_epoch), |s| s.ime_body_epoch += 1),
    // Before `rev`: findings made mid-edit carry the revision from before it.
    ("findings", Edit, |s| format!("{:?}", s.findings), |s| s.findings = Some(((s.document_id, s.rev), Vec::new()))),
    ("rev", Edit, |s| format!("{:?}", s.rev), |s| s.rev += 1),
    ("dirty", Edit, |s| format!("{:?}", s.dirty), |s| s.dirty = true),
    ("doc", Edit, |s| format!("{:?}", s.doc), |s| s.doc = Document::from_text("Changed")),
    ("history", Edit, |s| format!("{:?}", s.undo_labels()), |s| s.history.clear()),
    ("redo", Edit, |s| format!("{:?}", s.redo.len()), |s| s.redo.clear()),
    ("undo_evicted", Edit, |s| format!("{:?}", s.undo_evicted), |s| s.undo_evicted = 0),
    ("bib_style", Edit, |s| format!("{:?}", s.bib_style), |s| s.bib_style.clear()),
    ("merge.record", Edit, |s| format!("{:?}", s.merge.record), |s| s.merge.record = 0),
    ("merge.preview", Edit, |s| format!("{:?}", s.merge.preview), |s| s.merge.preview = false),
    ("originals", Edit, |s| format!("{:?}", s.originals), |s| s.originals = Default::default()),
    ("picture_looks", Edit, |s| format!("{:?}", s.picture_looks), |s| s.picture_looks = Default::default()),
    (
        "find",
        Navigation,
        |s| format!("{:?}", (&s.find.results, &s.find.results_selection, s.find.results_gen, s.find.results_revision.is_some())),
        |s| s.find.clear_results(),
    ),
    ("versions", Only(REPLACES), |s| format!("{:?}", s.versions.len()), |s| s.versions.clear()),
    ("path", Only(REPLACES), |s| format!("{:?}", s.path), |s| s.path = None),
    ("file_name", Only(REPLACES), |s| format!("{:?}", s.file_name), |s| s.file_name = None),
    ("password", Only(REPLACES), |s| format!("{:?}", s.password.is_some()), |s| s.password = None),
    ("building_blocks", Only(SPIKE), |s| format!("{:?}", s.building_blocks.len()), |s| s.building_blocks.clear()),
];

fn run(s: &mut Session, id: &str, v: Value) {
    s.run(id, &v).unwrap_or_else(|e| panic!("{id}: {e}"));
}

/// A session with something in every field.
fn full_session() -> Session {
    let mut s = Session::new(Document::from_text("cat\ncat"));
    run(&mut s, "caret.docEnd", json!({}));
    run(&mut s, "insert.equation", json!({"linear": "x+y"}));
    let math: Option<MathEdit> = s.math.clone();
    assert!(math.is_some());
    run(&mut s, "caret.docEnd", json!({}));
    run(&mut s, "text.insert", json!({"text": "undone"}));
    run(&mut s, "edit.undo", json!({}));
    run(&mut s, "select.range", json!({"anchor": Pos::body(0, 0), "focus": Pos::body(0, 3)}));
    run(&mut s, "edit.advancedFind", json!({"text": "cat", "in": "selection"}));

    // A picked canvas member and a navigated style change, as their own commands make them.
    let mut other = Session::new(Document::new());
    run(&mut other, "insert.canvas", json!({}));
    run(&mut other, "insert.shape", json!({"kind": "ellipse", "width": 100, "height": 50}));
    run(&mut other, "select.member", json!({"index": 0}));
    s.member = other.member.clone();
    let mut other = Session::new(Document::from_text("Text"));
    run(&mut other, "review.trackChanges", json!({"value": true}));
    run(&mut other, "styles.modify", json!({"style": "Normal", "chr": {"bold": true}}));
    run(&mut other, "review.nextChange", json!({}));
    s.review_target = other.review_target.clone();
    // A tracked cut of a sentence, which the paste right after it makes a move.
    let mut other = Session::new(Document::from_text("One sentence here.\nTwo"));
    run(&mut other, "review.trackChanges", json!({"value": true}));
    run(&mut other, "select.range", json!({"anchor": Pos::body(0, 0), "focus": Pos::body(0, 18)}));
    run(&mut other, "edit.cut", json!({}));
    let pending_move = other.pending_move.clone();
    assert!(pending_move.is_some());

    let (caret, range) = (Selection::caret(Pos::body(0, 2)), Selection { anchor: Pos::body(0, 0), focus: Pos::body(0, 2) });
    let bold = CharProps { bold: Some(true), ..Default::default() };
    s.math = math;
    s.sel = caret.clone();
    s.pending = Some(bold.clone());
    s.pending_at = Some(caret.focus.clone());
    s.pending_move = pending_move.clone();
    s.prefs.default_language = Some("de-CH".into());
    // Not the live selection, so no command acts on the block.
    s.column = Some(ColumnBlock { sel: range.clone(), anchor_x: 1.0, focus_x: 2.0, segments: Vec::new(), cells: None });
    s.column_mode = true;
    s.widened = Some(Widened { sel: range.clone(), ends: caret.clone() });
    s.goal_x = Some(7.0);
    s.page_hint = 3;
    s.also_selected = vec![Pos::body(1, 0)];
    s.view.outline.hide_leading = true;
    s.view.outline.collapsed = vec![(0, 1)];
    s.view.draw.lasso = Some(Default::default());
    s.typing = Some(TypedWord { at: caret.focus.clone(), start: 0, end: 2 });
    s.typing_open = true;
    s.edit_marks = vec![Pos::body(1, 1)];
    s.go_back_step = 2;
    s.hf_return = Some(caret.clone());
    s.hf_section = Some(1);
    s.new_header_parts = vec![9];
    s.painter = Some((bold, None, true));
    s.ime_state_seen = Some(ImeCaretState::Body(range));
    s.ime_state_revision = Some(5);
    s.pending_ime_application_change = false;
    s.undo_evicted = 3;
    s.bib_style = "MLA".into();
    Arc::make_mut(&mut s.originals).insert("drawn".into(), "original".into());
    Arc::make_mut(&mut s.picture_looks).insert("drawn".into(), Default::default());
    s.versions.push(("saved".into(), String::new(), Document::new()));
    s.path = Some("file.docx".into());
    s.file_name = Some("name".into());
    s.password = Some(crate::io::Password::new("secret"));
    s.merge.record = 2;
    s.merge.preview = true;
    s.building_blocks.insert("Spike".into(), Fragment::default());
    s.dirty = false;
    s
}

#[derive(Clone, Copy, Debug)]
enum Failure {
    Handler,
    HandlerElsewhere,
    Hook,
    Settling,
}

/// Whether command `id` changes a field and has it put back. A command that is no edit keeps
/// where it moved to when its own work fails.
fn changes(back: Back, id: &str, edit: bool, succeeds: bool) -> bool {
    match back {
        Always => true,
        Navigation => edit || succeeds,
        Edit => edit,
        Only(only) => edit && only == id,
    }
}

/// Changes every field the command may change, then succeeds, fails or opens another document.
fn scramble(s: &mut Session, v: &Value) -> CmdResult {
    let fails = v["fail"] == json!(true);
    for (_, back, _, change) in FIELDS {
        if changes(*back, v["id"].as_str().unwrap(), v["edit"] == json!(true), !fails) {
            change(s);
        }
    }
    if v["elsewhere"] == json!(true) {
        s.add_document(Document::from_text("Other"));
    }
    if fails { Err(CmdError::Failed("refused".into())) } else { Ok(json!({})) }
}

/// What can be large, a queued Paste Special request holding the clipboard, is not copied for
/// every command: its own requests are kept apart, so the ones waiting before it stay as they were
/// when it fails in its hooks, and a newer Paste Special request replaces the one before it when it
/// succeeds.
#[test]
fn the_copies_kept_for_every_command_share_what_can_be_large() {
    let mut s = Session::new(Document::from_text("Text"));
    run(&mut s, "edit.pasteSpecial", json!({"text": "first"}));
    let waiting = s.ui_requests.clone();
    assert_eq!(waiting.len(), 1);
    PANIC_AFTER_COMMAND.with(|f| f.set(true));
    assert!(s.run("edit.pasteSpecial", &json!({"text": "second"})).is_err());
    assert_eq!(s.ui_requests, waiting);
    run(&mut s, "edit.pasteSpecial", json!({"text": "third"}));
    assert_eq!(s.ui_requests.len(), 1);
    assert_eq!(s.ui_requests[0]["text"], "third");
}

#[test]
fn a_failed_command_puts_back_every_field() {
    // Each field starts with something its change takes away, so none passes by accident.
    let mut changed = full_session();
    let mut wrong: Vec<String> = Vec::new();
    for (name, _, read, change) in FIELDS {
        let was = read(&changed);
        change(&mut changed);
        if was == read(&changed) {
            wrong.push(format!("{name}: its change changes nothing"));
        }
    }
    for (id, edit) in [(REPLACES, true), (SPIKE, true), ("test.pure", false)] {
        for failure in [Failure::Handler, Failure::HandlerElsewhere, Failure::Hook, Failure::Settling] {
            let mut s = full_session();
            let spec = CommandSpec::new(id, id, "Test", scramble);
            let mut specs = s.registry.all().to_vec();
            specs.retain(|x| x.id != id);
            specs.push(if edit { spec } else { spec.pure() });
            s.registry = Arc::new(Registry::new(specs));
            let before: Vec<String> = FIELDS.iter().map(|(_, _, read, _)| read(&s)).collect();
            match failure {
                Failure::Hook => PANIC_AFTER_COMMAND.with(|f| f.set(true)),
                Failure::Settling => PANIC_SETTLING_ELSEWHERE.with(|f| f.set(true)),
                _ => {}
            }
            let succeeds = matches!(failure, Failure::Hook | Failure::Settling);
            let elsewhere = matches!(failure, Failure::HandlerElsewhere | Failure::Settling);
            let e = s.run(id, &json!({"id": id, "edit": edit, "fail": !succeeds, "elsewhere": elsewhere})).unwrap_err().to_string();
            assert!(e.contains(if succeeds { "injected" } else { "refused" }), "{id} {failure:?}: {e}");
            assert_eq!(s.documents().len(), 1, "{id} {failure:?}");
            // The step it pushed is gone, so the next joined command has none to merge into.
            if edit && s.join_anchor {
                wrong.push(format!("{id} {failure:?}: join_anchor is still set"));
            }
            for ((name, back, read, _), before) in FIELDS.iter().zip(&before) {
                if changes(*back, id, edit, succeeds) && read(&s) != *before {
                    wrong.push(format!("{id} {failure:?}: {name} is {} and was {before}", read(&s)));
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}
