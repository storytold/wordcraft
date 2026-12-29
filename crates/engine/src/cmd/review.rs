//! Review tab: comments, track changes, word count, spelling (via the proofing hook).

use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Value, json};
use wordcraft_doc::para::InlineObject;
use wordcraft_doc::{Comment, Document, Paragraph, PartKind, Pos, StoryRef, para_block};

use super::{fmt_revisions, now_iso, pos_json, sel_result};
use crate::{CmdError, CmdResult, CommandSpec, Selection, Session, p};

mod changes;
mod comments;
pub(crate) mod correct;
pub use correct::{CorrectionMode, Corrections, Suggestion, has_marks, poll, suggestions_waiting, without_marks};
mod proofing;
pub use proofing::thesaurus_word;

pub(crate) use changes::ReviewTarget;
pub use changes::{
    DELETION_TEXT_CHARS, DeletionBalloon, deletion_balloons, format_changes, has_deletions, has_format_changes, move_changes, tracking_json,
};
use changes::{list_changes, nav_change, resolve_all_then, resolve_sel_then, tracking_options};
pub use comments::{comment_list, comment_range_at_caret, discussion_root, resolve_comment_target};
use comments::{comments_change, delete_comment, edit_comment, list_comments, nav_comment, new_comment, reply, resolve_comment};
use proofing::{all_issues, issue_at, next_issue, suggestions, thesaurus, word_count};

pub fn specs() -> Vec<CommandSpec> {
    vec![
        CommandSpec::new("review.newComment", "New Comment", "Review › Comments", new_comment).key(super::mac_or("Mod+Alt+A / Mod+Alt+M", "Mod+Alt+M")).params(r#"{"text": string}"#),
        CommandSpec::new("review.reply", "Reply", "Review › Comments", reply)
            .params(r#"{"id": non-negative 32-bit JSON integer, "text": string}"#)
            .when(comments_change),
        CommandSpec::new("review.editComment", "Edit Comment", "Review › Comments", edit_comment)
            .params(r#"{"id": non-negative 32-bit JSON integer, "text": string (at most 10,000 paragraphs)}"#)
            .when(comments_change),
        CommandSpec::new("review.deleteComment", "Delete", "Review › Comments", delete_comment).params(
            r#"{"id"?: non-negative 32-bit JSON integer (omit to use the caret), "all"?: bool (every comment), "resolved"?: bool (every resolved comment, with its replies; wins over all)}"#,
        ),
        CommandSpec::new("review.resolveComment", "Resolve", "Review › Comments", resolve_comment)
            .params(r#"{"id"?: non-negative 32-bit JSON integer (a comment or reply; omit to use the caret), "value"?: bool (omit to toggle the whole thread)}"#),
        CommandSpec::new("review.nextComment", "Next", "Review › Comments", |s, _| nav_comment(s, 1)).pure(),
        CommandSpec::new("review.previousComment", "Previous", "Review › Comments", |s, _| nav_comment(s, -1)).pure(),
        CommandSpec::new("review.comments", "Show Comments", "Review › Comments", list_comments).pure(),
        CommandSpec::new("review.trackChanges", "Track Changes", "Review › Tracking", |s, v| {
            s.doc.settings.track_changes = p::bool(v, "value").unwrap_or(!s.doc.settings.track_changes);
            Ok(json!({"value": s.doc.settings.track_changes}))
        })
        .params(r#"{"value"?: bool (omit to toggle)}"#)
        .key("Mod+Shift+E"),
        CommandSpec::new("review.acceptAll", "Accept All Changes", "Review › Changes", |s, v| resolve_all_then(s, v, true))
            .params(r#"{"stopTracking"?: bool (also turn Track Changes off)}"#),
        CommandSpec::new("review.rejectAll", "Reject All Changes", "Review › Changes", |s, v| resolve_all_then(s, v, false))
            .params(r#"{"stopTracking"?: bool (also turn Track Changes off)}"#),
        CommandSpec::new("review.accept", "Accept", "Review › Changes", |s, v| resolve_sel_then(s, v, true))
            .params(r#"{"next"?: bool (then select the next change)}"#),
        CommandSpec::new("review.reject", "Reject", "Review › Changes", |s, v| resolve_sel_then(s, v, false))
            .params(r#"{"next"?: bool (then select the next change)}"#),
        CommandSpec::new("review.acceptAndNext", "Accept and Move to Next", "Review › Changes", |s, _| {
            resolve_sel_then(s, &json!({"next": true}), true)
        }),
        CommandSpec::new("review.rejectAndNext", "Reject and Move to Next", "Review › Changes", |s, _| {
            resolve_sel_then(s, &json!({"next": true}), false)
        }),
        CommandSpec::new("review.nextChange", "Next Change", "Review › Changes", |s, _| nav_change(s, 1)).pure(),
        CommandSpec::new("review.previousChange", "Previous Change", "Review › Changes", |s, _| nav_change(s, -1)).pure(),
        CommandSpec::new("review.markup", "Display for Review", "Review › Tracking", |s, v| {
            s.view.show_markup = p::str(v, "value").map(|m| m != "noMarkup" && m != "original").unwrap_or(!s.view.show_markup);
            // Without markup, deletions leave the layout.
            s.relayout();
            Ok(json!({"showMarkup": s.view.show_markup}))
        })
        .pure(),
        CommandSpec::new("review.trackingOptions", "Track Changes Options", "Review › Tracking", tracking_options)
            .params(
                r#"{"comments"?: bool, "ink"?: bool, "insertionsDeletions"?: bool, "formatting"?: bool, "balloons"?: "revisions|inline|commentsAndFormatting", "commentDisplay"?: "margin|selected", "insertMark"?: "underline|doubleUnderline|bold|italic|strikethrough|colorOnly|none", "insertColor"?: "byAuthor" | "RRGGBB", "deleteMark"?: "strikethrough|doubleStrikethrough|hidden|caret|hash|underline|doubleUnderline|bold|italic|colorOnly|none", "deleteColor"?: "byAuthor" | "RRGGBB", "changedLines"?: "outside|left|right|none", "changedLinesColor"?: "auto" | "RRGGBB", "trackFormatting"?: bool, "moveFromMark"?: (as deleteMark; none = plain text, no colour), "moveFromColor"?: "byAuthor" | "RRGGBB", "moveToMark"?: (as insertMark; none = plain text, no colour), "moveToColor"?: "byAuthor" | "RRGGBB", "trackMoves"?: bool (the document's setting; off = a cut and paste is a deletion and an insertion, not a move)} → the options (omit all to read them)"#,
            )
            .pure(),
        CommandSpec::new("review.wordCount", "Word Count", "Review › Proofing", word_count)
            .params(r#"{"includeTextBoxes"?: bool}"#)
            // ⌘⇧G is Find Previous on macOS.
            .key(super::non_mac("Mod+Shift+G"))
            .pure(),
        CommandSpec::new("review.changes", "Reviewing Pane", "Review › Tracking", list_changes).pure(),
        CommandSpec::new("review.spelling", "Spelling & Grammar", "Review › Proofing", next_issue)
            .key(super::mac_or("F7 / Alt+F7 / Mod+Alt+L", "F7 / Alt+F7"))
            .params(r#"{"wrap"?: bool (default true; false stops at the end of the current story)}"#)
            .pure(),
        CommandSpec::new("review.correctAll", "Correct Automatically", "Review › Proofing", correct::correct_all)
            .key("Mod+Alt+F7")
            .params(r#"{"scope"?: "document" (default) | "selection" (its paragraphs; of a rectangle of cells, those in the selected cells), "background"?: bool (in a window, answer {"started": true} at once and put the corrections in once found)} → {"corrected": n, "corrections": [{"from", "to"}] (at most 200), "remaining": n (issues left for the person), "missingDictionaries": ["fr" | "en"]}: corrects spelling and grammar, showing on screen what went in (green) and what came out (red, struck through); a saved, exported, printed or copied document has the corrections without the marks. With Track Changes on, the corrections are tracked changes instead"#),
        CommandSpec::new("review.finishCorrections", "Finish Corrections", "Review › Proofing", correct::finish_corrections)
            .params("puts in the corrections found so far in the background; the window does it by itself"),
        CommandSpec::new("review.suggestCorrections", "Suggest Corrections", "Review › Proofing", correct::suggest_corrections)
            .params(r#"{"scope"?: "document" (default) | "selection" (its paragraphs; of a rectangle of cells, those in the selected cells), "background"?: bool (in a window, answer {"started": true} at once)} → {"suggestions": [{"id", "from", "to", "text": the paragraph}] (at most 200), "missingDictionaries": [...]}: finds what review.correctAll would correct and lists it without changing the text; review.takeCorrection makes one of them"#)
            .pure(),
        CommandSpec::new("review.takeCorrection", "Take Correction", "Review › Proofing", correct::take_correction)
            .params(r#"{"id"?: n (of review.suggestCorrections; omit for all of them)} → as review.correctAll. The others keep their ids"#),
        CommandSpec::new("review.leaveCorrection", "Leave Correction", "Review › Proofing", correct::leave_correction)
            .params(r#"{"id"?: n (of review.suggestCorrections; omit for all of them)} → {"left": n}: takes it off the list, the text stays as it is"#)
            .pure(),
        CommandSpec::new("review.correctionMode", "Correction Mode", "Review › Proofing", correct::correction_mode)
            .params(r#"{"mode"?: "automatic" (Enter corrects the paragraph it ends) | "suggest" (its corrections wait to be taken or left) | "onDemand" (nothing until review.correctAll); omit to read it}"#)
            .pure(),
        CommandSpec::new("review.clearCorrectionMarks", "Clear Correction Marks", "Review › Proofing", correct::clear_correction_marks),
        CommandSpec::new("review.showCorrections", "Show Corrections", "Review › Proofing", |s, v| {
            let value = p::bool(v, "value").unwrap_or(s.prefs.markup.hide_corrections);
            s.prefs.markup.hide_corrections = !value;
            s.view.show_markup |= value;
            s.relayout();
            Ok(json!({"value": value}))
        })
        .params(r#"{"value"?: bool (omit to toggle)}: false shows automatically corrected text clean, as it is saved; true shows again what went in (green) and what came out (red, struck through)"#)
        .pure(),
        CommandSpec::new("review.correctAsYouType", "Correct as You Type", "Review › Proofing", |s, v| {
            let value = p::bool(v, "value").unwrap_or(!s.prefs.correct_as_you_type);
            s.prefs.correct_as_you_type = value;
            Ok(json!({"value": value}))
        })
        .params(r#"{"value"?: bool (omit to toggle)}: Enter corrects the paragraph it ends, as review.correctAll does"#)
        .pure(),
        CommandSpec::new("review.issues", "Proofing Issues", "Review › Proofing", all_issues).pure(),
        CommandSpec::new("review.suggestions", "Spelling Suggestions", "Review › Proofing", suggestions).params(r#"{"pos"?: Pos}"#).pure(),
        CommandSpec::new("review.addToDictionary", "Add to Dictionary", "Review › Proofing", |s, v| {
            let w = match p::str(v, "word") {
                Some(w) => w.to_string(),
                None => issue_at(s, &s.sel.focus.clone())
                    .map(|(a, b, _)| s.doc.para_at(&a).and_then(|p| p.text.get(a.off..b.off).map(str::to_string)).unwrap_or_default())
                    .unwrap_or_default(),
            };
            if w.is_empty() {
                return Err(CmdError::Params("no word".into()));
            }
            // The same rule as loading the dictionary file, so a word added is never dropped later.
            if wordcraft_proof::custom_word(&w).is_none() {
                let max = wordcraft_proof::MAX_CUSTOM_WORD_CHARS;
                return Err(CmdError::Params(format!("{w:?} isn't a single word of at most {max} characters")));
            }
            wordcraft_proof::add_word(w.trim());
            s.persist_user_dictionary(&[]);
            s.relayout();
            Ok(json!({"added": w}))
        })
        .params(r#"{"word"?: string}"#)
        .pure(),
        CommandSpec::new("review.ignoreAll", "Ignore All", "Review › Proofing", |s, v| {
            let w = match p::str(v, "word") {
                Some(w) => w.to_string(),
                None => issue_at(s, &s.sel.focus.clone())
                    .map(|(a, b, _)| s.doc.para_at(&a).and_then(|p| p.text.get(a.off..b.off).map(str::to_string)).unwrap_or_default())
                    .unwrap_or_default(),
            };
            // For this session only, as in Word: not added to (or saved with) the dictionary.
            if !w.trim().is_empty() {
                wordcraft_proof::ignore_word(w.trim());
            }
            s.relayout();
            Ok(json!({"ignored": w}))
        })
        .pure(),
        CommandSpec::new("review.applySuggestion", "Change", "Review › Proofing", |s, v| {
            let text = p::req_str(v, "text")?.to_string();
            let at = s.sel.focus.clone();
            if let Some((a, b, _)) = issue_at(s, &at) {
                s.sel = Selection { anchor: a, focus: b };
            }
            super::type_text(s, &text)?;
            sel_result(s)
        })
        .params(r#"{"text": string}"#),
        CommandSpec::new("review.proofing", "Check Spelling as You Type", "File › Options › Proofing", |s, v| {
            s.view.proofing = p::bool(v, "value").unwrap_or(!s.view.proofing);
            s.prefs.check_spelling = s.view.proofing;
            Ok(json!({"value": s.view.proofing}))
        })
        .pure(),
        CommandSpec::new("review.thesaurus", "Thesaurus", "Review › Proofing", thesaurus).key("Shift+F7").pure(),
    ]
}

#[cfg(test)]
mod tests;
