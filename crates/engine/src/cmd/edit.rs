//! Undo, clipboard, find & replace, Go To, Format Painter.

use std::sync::Arc;

use serde_json::{Value, json};
use wordcraft_doc::edit::Fragment;
use wordcraft_doc::styles::StyleSheet;
use wordcraft_doc::{Numbering, Path, Pos, StoryRef};

use super::{delete_selection, find_pattern, pos_json, sel_result};
use crate::{CmdError, CmdResult, CommandSpec, Selection, Session, p};

/// Ribbon location of the linked Cut, Copy and Paste commands.
pub const LINKED_CLIPBOARD_LOCATION: &str = "Home › Clipboard";

/// Browsers reserve Mod+Shift+C for their inspector. Keep the desktop binding, but
/// advertise a web alternative through the same registry/keymap as every other command.
/// Mod+Alt+C already inserts copyright, and Mod+Alt+Shift+V is Keep Text Only.
fn copy_format_shortcut(web: bool) -> &'static str {
    if web { "Mod+Alt+Shift+C / Mod+Shift+C" } else { "Mod+Shift+C" }
}

/// Undo several steps at once: the Undo button's list (#701). `count` is validated here and
/// clamped to the undo depth, so hostile numbers never reach the stack.
fn undo_to(s: &mut Session, v: &Value) -> CmdResult {
    let n = p::u64(v, "count").ok_or_else(|| CmdError::Params("`count` (whole number, 1 or more) is required".into()))?;
    if n == 0 {
        return Err(CmdError::Params("`count` must be 1 or more".into()));
    }
    let n = usize::try_from(n).unwrap_or(usize::MAX).min(s.undo_depth());
    if s.step_lifts_protection(false) {
        return Err(CmdError::Disabled("edit.undoTo: use Stop Protection to lift the document's protection".into()));
    }
    let undone = s.undo_steps(n);
    let mut r = sel_result(s)?;
    if let Some(m) = r.as_object_mut() {
        m.insert("undone".into(), json!(undone));
        m.insert("depth".into(), json!(s.undo_depth()));
    }
    Ok(r)
}

/// Something the Spike can collect: text (it doesn't take empty cells).
fn has_text_sel(s: &Session) -> Option<&'static str> {
    if s.sel.is_collapsed() { Some("nothing is selected") } else { None }
}

/// Something to cut: text, an object, whole table cells (an empty cell's selection has no length,
/// #1744), or a disjoint instance selection whose anchor happens to sit on an empty paragraph.
/// `styles.selectAll` leaves `sel` on the first instance; for `"\nBody"` that first paragraph is
/// empty while the column still holds `Body`, so Copy/Cut must stay enabled.
fn has_sel(s: &Session) -> Option<&'static str> {
    if s.sel.is_collapsed() && s.cell_range().is_none() {
        let column_has_text = s.column_segments().is_some_and(|segs| {
            segs.iter().any(|(a, b)| {
                a.story == b.story
                    && a.path == b.path
                    && s.doc.para(a.story, &a.path).is_some_and(|p| p.clamp(a.off) < p.clamp(b.off))
            })
        });
        // Styles › Select All Instances can produce a collapsed 0..1 paragraph-mark segment on
        // an empty paragraph. Both offsets clamp to 0, so it has no text length, but the mark is
        // explicitly selected and the column copier must still see it (#10123 review).
        let mark_instance = crate::cmd::para::styles::is_style_column(s)
            && s.column_segments().is_some_and(|segs| {
                segs.iter().any(|(a, _)| {
                    s.doc.para(a.story, &a.path).is_some_and(|p| p.is_empty())
                })
            });
        if !column_has_text && !mark_instance {
            return Some("nothing is selected");
        }
    }
    None
}

/// Cut must not claim success when the only thing selected is a paragraph mark that column
/// dispatch cannot delete (both endpoints clamp to the same offset, so its segment is skipped).
/// Copy of that mark stays available: it is a real, copyable instance. Refuse Cut only in this
/// narrow state — a disjoint selection with any deletable text still cuts normally (#10123
/// post-push review).
/// Whether a style-column selection includes a paragraph mark that column deletion cannot
/// remove (both endpoints clamp to the same offset). Shared by Cut's guard and by Delete,
/// Backspace and replacement commands, which use the same deletion helper (#10123 round-7
/// review, styles.rs:676).
pub(crate) fn style_column_has_mark(s: &Session) -> bool {
    crate::cmd::para::styles::is_style_column(s)
        && s.column_segments().is_some_and(|segs| {
            // A mixed column (an empty mark plus deletable text elsewhere) must also refuse:
            // column deletion skips the mark, so it would otherwise delete only part of the
            // reported selection. Text-only columns have no such segment and stay deletable.
            segs.iter().any(|(a, b)| {
                if a.story != b.story || a.path != b.path {
                    return false;
                }
                // `to = len + 1` marks a selected paragraph mark. Inspect the original endpoint
                // before clamping: a nonempty instance with its mark selected is just as
                // undeletable by column delete as an empty one (#10123 round-2 review).
                s.doc.para(a.story, &a.path).is_some_and(|p| b.off > p.len())
                    || s.doc.clamp(a) == s.doc.clamp(b)
            })
        })
}

fn has_cuttable(s: &Session) -> Option<&'static str> {
    if let Some(why) = has_sel(s) {
        return Some(why);
    }
    if style_column_has_mark(s) {
        return Some("the selected mark cannot be cut; copy is still available");
    }
    None
}

pub fn specs() -> Vec<CommandSpec> {
    vec![
        CommandSpec::new("edit.undo", "Undo", "Quick Access Toolbar", |s, _| {
            if s.step_lifts_protection(false) {
                return Err(CmdError::Disabled("edit.undo: use Stop Protection to lift the document's protection".into()));
            }
            s.undo();
            sel_result(s)
        })
        .key("Mod+Z")
        .pure(),
        CommandSpec::new("edit.undoTo", "Undo Actions", "Quick Access Toolbar", undo_to)
            .params(r#"{"count": n (1 = the newest step, like edit.undo; n undoes the newest n steps at once; at most the undo depth)}"#)
            .when(|s| if s.can_undo() { None } else { Some("there is nothing to undo") })
            .pure(),
        CommandSpec::new("edit.undoHistory", "Undo History", "Quick Access Toolbar", |s, _| {
            Ok(json!({"undo": s.undo_history(), "depth": s.undo_depth(), "redo": s.redo_label()}))
        })
        .pure(),
        CommandSpec::new("edit.redo", "Redo", "Quick Access Toolbar", |s, _| {
            if s.step_lifts_protection(true) {
                return Err(CmdError::Disabled("edit.redo: use Stop Protection to lift the document's protection".into()));
            }
            s.redo();
            sel_result(s)
        })
        .key("Mod+Y / Mod+Shift+Z")
        .pure(),
        CommandSpec::new("edit.cut", "Cut", LINKED_CLIPBOARD_LOCATION, cut).key("Mod+X").when(has_cuttable),
        CommandSpec::new("edit.copy", "Copy", LINKED_CLIPBOARD_LOCATION, copy)
            .key("Mod+C / Mod+Insert")
            .params(r#"{"keepEmptyEndpoint"?: bool (keep a real empty last paragraph selected at offset 0, as nav.copy does)}"#)
            .pure()
            .when(has_sel),
        // Word's Spike (Ctrl+F3, Ctrl+Shift+F3; ⌘ on the Mac): the AutoText entry "Spike", so Quick
        // Parts and AutoText insert it without emptying it, as in Word.
        CommandSpec::new("edit.spike", "Spike", "Editing", spike).key("Mod+F3").when(has_text_sel),
        CommandSpec::new("edit.insertSpike", "Insert Spike", "Editing", insert_spike).key("Mod+Shift+F3").when(|s| {
            if s.math.is_some() {
                Some("leave the equation first")
            } else if s.building_blocks.contains_key(SPIKE) {
                None
            } else {
                Some("the Spike is empty")
            }
        }),
        CommandSpec::new("edit.paste", "Paste", LINKED_CLIPBOARD_LOCATION, paste)
            .key("Mod+V / Shift+Insert")
            .params(r#"{"text"?: string, "html"?: string, "rtf"?: string, "privateClipboard"?: bool}"#),
        CommandSpec::new("edit.pasteNestedTable", "Paste as Nested Table", "Home › Clipboard › Paste", paste_nested)
            .params(r#"{"text"?: string, "html"?: string, "rtf"?: string, "privateClipboard"?: bool} (a copied table with the caret in a table cell nests in that cell; Paste instead inserts its rows or overwrites the cells from the caret's)"#),
        CommandSpec::new("edit.pasteText", "Paste: Keep Text Only", "Home › Clipboard › Paste", paste_text)
            .params(r#"{"text"?: string}"#)
            .key("Mod+Shift+Alt+V"),
        CommandSpec::new("edit.pasteMerge", "Paste: Merge Formatting", "Home › Clipboard › Paste", paste_merge)
            .params(r#"{"text"?: string, "html"?: string, "rtf"?: string, "privateClipboard"?: bool}"#),
        CommandSpec::new("edit.clipboardPane", "Clipboard Pane", "Home › Clipboard", |s, v| {
            let on = p::bool(v, "value").unwrap_or(!s.view.clipboard_pane);
            s.view.clipboard_pane = on;
            Ok(json!({"value": on, "count": s.clip_history.len()}))
        })
        .params(r#"{"value"?: bool}"#)
        .pure(),
        CommandSpec::new("edit.clipboardItems", "Clipboard Items", "Home › Clipboard › Clipboard Pane", |s, _| Ok(s.clip_history.describe())).pure(),
        CommandSpec::new("edit.pasteClipboardItem", "Paste Clipboard Item", "Home › Clipboard › Clipboard Pane", paste_clip_item)
            .params(r#"{"index": n (0 = newest)}"#)
            .when(has_clips),
        CommandSpec::new("edit.pasteAllClipboard", "Paste All", "Home › Clipboard › Clipboard Pane", paste_all_clips).when(has_clips),
        CommandSpec::new("edit.deleteClipboardItem", "Delete Clipboard Item", "Home › Clipboard › Clipboard Pane", |s, v| {
            let i = clip_index(s, v)?;
            s.clip_history.items.remove(i);
            Ok(s.clip_history.describe())
        })
        .params(r#"{"index": n (0 = newest)}"#)
        .when(has_clips)
        .pure(),
        CommandSpec::new("edit.clearClipboard", "Clear All", "Home › Clipboard › Clipboard Pane", |s, _| {
            s.clip_history.items.clear();
            Ok(s.clip_history.describe())
        })
        .pure(),
        CommandSpec::new("edit.find", "Find", "Home › Editing", find)
            .key("Mod+F")
            .params(r#"{"text": string, "matchCase"?: bool, "wholeWord"?: bool, "matchPrefix"?: bool, "matchSuffix"?: bool, "ignorePunct"?: bool, "ignoreSpace"?: bool, "wildcards"?: bool, "special"?: bool (^p ^t ^# … codes, default true), "regex"?: bool}"#)
            .pure(),
        CommandSpec::new("edit.advancedFind", "Advanced Find", "Home › Editing › Find", advanced_find)
            .params(r#"{"text"?: string, …options of edit.find, "in"?: "main|selection", "highlight"?: bool}"#)
            .pure(),
        CommandSpec::new("edit.findNext", "Find Next", "Home › Editing › Find", |s, v| {
            read_opts(s, v);
            step(s, 1)
        })
        .key("Mod+G / F3 / Shift+F4 / Mod+PageDown")
        .params(r#"{"text"?: string, "matchCase"?: bool, "wholeWord"?: bool, "regex"?: bool}"#)
        .pure(),
        CommandSpec::new("edit.findPrevious", "Find Previous", "Home › Editing › Find", |s, v| {
            read_opts(s, v);
            step(s, -1)
        })
        // Elsewhere Ctrl+Shift+G is Word Count; Ctrl+Page Up/Down browse the find results.
        .key(super::mac_or("Mod+Shift+G / Mod+PageUp", "Mod+PageUp"))
        .params(r#"{"text"?: string, "matchCase"?: bool, "wholeWord"?: bool, "regex"?: bool}"#)
        .pure(),
        CommandSpec::new("edit.replace", "Replace", "Home › Editing", replace).params(
            r#"{"text": string, "with": string, …options of edit.replaceAll} — Word's Replace button: replaces the match only when it is already selected, then selects the next one. The first call on a caret replaces nothing; call again to replace the selected match, or use edit.replaceAll for every match. Returns {"replaced": 0 | 1, "remaining": n, "selected": {start, end} | null}"#,
        ),
        // Ctrl+H, Home › Replace: the Find and Replace dialog on its Replace tab (#712). Opening
        // it changes nothing, so it is its own command and never marks the document edited.
        CommandSpec::new("edit.findReplace", "Find and Replace", "Home › Editing", |s, v| {
            let tab = match p::str(v, "tab").unwrap_or("replace") {
                t @ ("find" | "replace" | "goto") => t,
                other => return Err(CmdError::Params(format!("`tab` is find, replace or goto, not `{other}`"))),
            };
            s.push_ui_request(json!({"open": tab}));
            Ok(json!({"open": tab}))
        })
        // Word for Mac's own key is ⌃H.
        .key(super::mac_or("Mod+H / Ctrl+H", "Mod+H"))
        .params(r#"{"tab"?: "find|replace|goto" (default replace)}"#)
        .pure(),
        CommandSpec::new("edit.replaceAll", "Replace All", "Home › Editing › Replace", replace_all)
            .params(r#"{"text": string, "with": string (^p ^t ^& ^c …; \\1 with wildcards; with regex also $1 ${n} ${name} $0 $$ \\1 \\n (paragraph mark) \\t), …options of edit.find} (with AutoFormat's smart quotes on, a " or ' typed in `with` goes in curly by the character before it, as typing does, except with regex or special: false (taken as written); ^034 and ^039 stay straight; a match that already reads so, curled the same kind, is left and not counted); replaces in the main text, headers, footers, footnotes, endnotes and text boxes, wherever the caret is"#),
        CommandSpec::new("edit.goto", "Go To", "Home › Editing › Find", goto)
            .key("Mod+Alt+G / F5")
            .params(r#"{"page"?: n, "pageBy"?: int (pages forward, negative back, from the caret's page), "bookmark"?: string (selects its text), "paragraph"?: n}; none opens Find and Replace on its Go To tab"#)
            .pure(),
        CommandSpec::new("edit.goBack", "Go Back", "Navigation", |s, _| {
            let p = s.go_back().ok_or_else(|| CmdError::Failed("no edits to go back to yet".into()))?;
            s.sel = Selection::caret(p);
            s.goal_x = None;
            sel_result(s)
        })
        .key("Shift+F5 / Mod+Alt+Z")
        .pure(),
        CommandSpec::new("edit.formatPainter", "Format Painter", "Home › Clipboard", painter).params(r#"{"sticky"?: bool}"#).pure(),
        CommandSpec::new("edit.copyFormat", "Copy Formatting", "Home › Clipboard", |s, _| {
            // One format buffer, as in Word: Copy Formatting replaces an armed Format Painter.
            s.painter = None;
            s.copied_format = Some(picked_format(s));
            sel_result(s)
        })
        .key(copy_format_shortcut(cfg!(target_arch = "wasm32")))
        .pure(),
        CommandSpec::new("edit.pasteFormat", "Paste Formatting", "Home › Clipboard", paste_format).key("Mod+Shift+V"),
    ]
}

/// Copy the selected text, object, or table cells to the clipboard.
fn copy(s: &mut Session, v: &Value) -> CmdResult {
    let whole = super::table::selected_table(s);
    copy_with(s, whole.as_ref(), p::bool(v, "keepEmptyEndpoint").unwrap_or(false))
}

/// Copy, `whole` being the table the selection covers whole, if it does.
fn copy_with(s: &mut Session, whole: Option<&Path>, keep_empty_endpoint: bool) -> CmdResult {
    let (a, b) = s.sel.ordered();
    // Whole table cells selected copy as a table, even empty ones (their selection has no
    // length): the whole table, or a table of just the selected rows or cells (#1744).
    let table = match (whole, s.cell_range()) {
        (Some(tp), _) => s.doc.copy_block(a.story, tp),
        (None, Some(r)) => s.doc.copy_table_cells(r.story, &r.table, r.rows, r.cols),
        (None, None) => None,
    };
    let f = match table {
        Some(f) => f,
        None if a == b => return Ok(json!({"text": ""})),
        None if keep_empty_endpoint => s.doc.copy_range_keeping_endpoint(&a, &b),
        None => s.doc.copy_range(&a, &b),
    };
    let text = f.clipboard_text();
    copy_result_with_history(s, f, text)
}

/// Export a copy to the clipboard and record it in the Clipboard pane history. Both the ordinary
/// Copy/Cut path and the style-column path call `copy_result`; share the history write here so a
/// column copy is retrievable from the pane after a later copy replaces the clipboard
/// (#10123 round-3 review). The item is added only after `copy_result` exported successfully.
pub(crate) fn copy_result_with_history(s: &mut Session, f: Fragment, text: String) -> CmdResult {
    let r = copy_result(s, f, text)?;
    if let Some(f) = &s.clipboard {
        let styles = s.clipboard_styles.clone().unwrap_or_else(|| s.doc.styles.clone());
        let numbering = s.clipboard_numbering.clone().unwrap_or_else(|| s.doc.numbering.clone());
        let revisions = s.clipboard_revisions.clone().unwrap_or_else(|| Arc::new(s.doc.revisions.clone()));
        s.clip_history.push(f, &s.clipboard_text, styles, numbering, revisions);
    }
    Ok(r)
}

/// What Copy and Cut return: the clipboard's text, and the copy as HTML (equations as MathML,
/// #816) and as RTF for the host to put on the system clipboard too, so other programs keep the
/// formatting; and for a copy of one equation alone, its MathML (#1297).
///
/// The copy goes on the clipboard whole or not at all: a copy whose HTML or RTF cannot be made
/// is refused, and the clipboard keeps what it held.
pub(crate) fn copy_result(s: &mut Session, mut f: Fragment, text: String) -> CmdResult {
    // Pasted back into this document, a cut text box keeps its link (#10051).
    f.source = Some(s.document_id());
    let mut d = f.to_document();
    d.styles = s.doc.styles.clone();
    // The copy's list paragraphs point at the document's list definitions; without them the HTML
    // and RTF writers see no lists, and other programs get plain paragraphs (#10296).
    d.numbering = s.doc.numbering.clone();
    // The fragment holds numbering *references*; their definitions live in the source document's
    // numbering table. Carry both snapshots so history paste can import the referenced lists
    // (#10123 round-8 review, edit.rs:440).
    d.numbering = s.doc.numbering.clone();
    if d.media.is_empty() {
        d.media = s.doc.media.clone();
    }
    let html = wordcraft_formats::html::export_fragment(&d).map_err(|e| CmdError::Failed(format!("the copy cannot be exported as HTML: {e}")))?;
    let rtf = wordcraft_formats::rtf::export(&d).map_err(|e| CmdError::Failed(format!("the copy cannot be exported as RTF: {e}")))?;
    let mut r = json!({"text": text});
    for (k, v) in [("html", &html), ("rtf", &rtf)] {
        if !v.is_empty() {
            r[k] = json!(v);
        }
    }
    // A copy of one equation alone, as MathML for the clipboard formats equation editors read
    // ("MathML" on Windows, `public.mathml.presentation` on macOS; #1297). Word looks for them
    // before anything else when it pastes; a copy with text around the equation doesn't offer
    // them, so pasting it keeps the text.
    if let Some((linear, display)) = f.sole_equation() {
        r["mathml"] = json!(wordcraft_formats::mathml::linear_to_mathml(linear, display));
    }
    // The copy is on the clipboard now: its text, its fragment and its HTML and RTF flavours,
    // all at once.
    s.clipboard_text = text;
    s.clipboard = Some(f);
    s.clipboard_styles = Some(d.styles);
    s.clipboard_numbering = Some(s.doc.numbering.clone());
    s.clipboard_revisions = Some(Arc::new(s.doc.revisions.clone()));
    s.clipboard_html = html;
    s.clipboard_rtf = rtf;
    Ok(r)
}

/// Cut the selection, selected object, or whole table cells to the clipboard and remove it from the document.
fn cut(s: &mut Session, _: &Value) -> CmdResult {
    let whole = super::table::selected_table(s);
    let r = copy_with(s, whole.as_ref(), false)?;
    // A whole table selected: Cut removes the table, as Delete Table does (#1744). With Track
    // Changes on, the cut below marks its text deleted (a tracked cut may become a move).
    if !s.doc.settings.track_changes
        && let Some(tp) = &whole
    {
        super::table::delete_table_at(s, tp)?;
        super::controls::restore_placeholder(s)?;
        return Ok(r);
    }
    // Whole rows or some cells: their text goes, the rows and cells stay, as in Word.
    if whole.is_none()
        && let Some(range) = s.cell_range().cloned()
    {
        super::table::clear_range_cells(s, &range)?;
        super::controls::restore_placeholder(s)?;
        return Ok(r);
    }
    // A tracked cut of a paragraph or sentence may become a move when pasted.
    if !super::moves::cut_tracked(s)? {
        delete_selection(s)?;
    }
    super::controls::restore_placeholder(s)?;
    Ok(r)
}

/// The AutoText entry the Spike collects into.
const SPIKE: &str = "Spike";

/// Ctrl+F3: cut the selection to the end of the Spike. The clipboard is left alone.
fn spike(s: &mut Session, _: &Value) -> CmdResult {
    let (a, b) = s.sel.ordered();
    // Column selection collapses the selection before the command runs.
    if a == b {
        return Err(CmdError::Disabled("edit.spike: nothing is selected".into()));
    }
    let piece = s.doc.copy_range(&a, &b);
    if piece.blocks.is_empty() {
        return Err(CmdError::Disabled("edit.spike: this selection can't be collected".into()));
    }
    delete_selection(s)?;
    super::controls::restore_placeholder(s)?;
    s.building_blocks.entry(SPIKE.to_string()).or_default().append_piece(piece);
    sel_result(s)
}

/// Ctrl+Shift+F3: insert everything the Spike collected, in order, and empty it.
fn insert_spike(s: &mut Session, _: &Value) -> CmdResult {
    let frag = s.building_blocks.get(SPIKE).cloned().ok_or_else(|| CmdError::Disabled("edit.insertSpike: the Spike is empty".into()))?;
    super::paste::insert(s, frag)?;
    s.building_blocks.remove(SPIKE);
    sel_result(s)
}

/// Paste keeps the source formatting: our own copy while the system clipboard still holds it,
/// else another program's HTML or RTF (#687). The system clipboard's text has none, so it pastes
/// as Keep Text Only does.
fn paste(s: &mut Session, v: &Value) -> CmdResult {
    let (pasted, source_styles, source_numbering, source_revisions) = super::paste::paste_content_with_styles(s, v)?;
    match pasted {
        super::paste::Pasted::Fragment(mut frag) => {
            super::paste::adopt_fragment_styles(s, &mut frag, &source_styles, &source_numbering, &Some(source_revisions));
            if super::paste_cells::paste_over_selection(s, &frag)? {
                return sel_result(s);
            }
            super::column::delete_cell_segments(s)?;
            super::paste::insert_spaced(s, frag)?;
        }
        super::paste::Pasted::Text(text) => {
            super::column::delete_cell_segments(s)?;
            super::paste::insert_text(s, &text)?;
        }
    }
    sel_result(s)
}

/// Paste as Nested Table: like Paste, but a copied table goes inside the cell the caret is in
/// instead of laying its rows or cells over the table (#6739).
fn paste_nested(s: &mut Session, v: &Value) -> CmdResult {
    match super::paste::paste_content_with_styles(s, v)? {
        (super::paste::Pasted::Fragment(mut frag), source_styles, source_numbering, source_revisions) => {
            super::paste::adopt_fragment_styles(s, &mut frag, &source_styles, &source_numbering, &Some(source_revisions));
            super::paste::insert_as_is_spaced(s, frag)?;
        }
        (super::paste::Pasted::Text(text), _, _, _) => super::paste::insert_text(s, &text)?,
    }
    sel_result(s)
}

/// Merge Formatting: the pasted text takes the destination's formatting, keeping its emphasis.
fn paste_merge(s: &mut Session, v: &Value) -> CmdResult {
    let frag = super::paste::merge_fragment(s, v)?;
    if !super::paste_cells::paste_cells_merging_formatting(s, &frag)? {
        super::paste::insert_as_is_spaced(s, frag)?;
    }
    sel_result(s)
}

/// Most items the Clipboard pane keeps.
pub const CLIP_MAX_ITEMS: usize = 24;
/// A copy bigger than this (estimated) is not collected (it still reaches the clipboard).
const CLIP_ITEM_BYTES: usize = 4 << 20;
/// All collected items together stay under this; the oldest go first.
const CLIP_TOTAL_BYTES: usize = 24 << 20;
/// Characters of preview per item.
const CLIP_PREVIEW_CHARS: usize = 120;

/// One item collected by Copy or Cut.
#[derive(Clone, Debug)]
pub struct ClipItem {
    pub fragment: Fragment,
    /// The styles and list definitions the fragment referenced when it was copied. Keeping them
    /// with the item stops a later copy in another document from changing its formatting.
    pub styles: Arc<StyleSheet>,
    pub numbering: Arc<Numbering>,
    /// The revision table referenced by tracked changes in `styles`.
    pub revisions: Arc<Vec<wordcraft_doc::Revision>>,
    /// Its plain text.
    pub text: String,
    /// Rough memory use of the fragment content (text, paragraph overhead, media).
    bytes: usize,
    /// Rough memory use of the retained stylesheet snapshot. Each item keeps a full sheet, so
    /// this must count toward the history budgets; a sheet shared by several items is counted
    /// once at the total check (#10123 round-8 review, edit.rs:506).
    sheet_bytes: usize,
    /// Rough memory use of the retained numbering table, counted like `sheet_bytes`.
    numbering_bytes: usize,
    /// Rough memory use of the retained revision table, counted like `sheet_bytes`.
    /// Each item keeps a full snapshot, so it must count toward the total budget (#10123 review).
    revision_bytes: usize,
}

/// Rough size of a retained revision table: per-revision cost plus the move-name characters.
/// Rough size of a retained stylesheet: a fixed per-style cost plus the id/name characters, and
/// a base for the defaults/latent tables. Kept cheap because Copy is on the typing hot path.
fn stylesheet_bytes(sheet: &wordcraft_doc::styles::StyleSheet) -> usize {
    let styles = sheet.styles.iter().map(|s| {
        512_usize.saturating_add(s.id.len()).saturating_add(s.name.len())
            .saturating_add(s.para.tabs.as_ref().map_or(0, |t| t.len()).saturating_mul(48))
    }).fold(1024_usize, usize::saturating_add);
    // The history item retains the whole sheet, including `w:latentStyles` XML; a large
    // latent table must count toward the budget or a short copy can smuggle in MiB of data
    // (#10123 round-9 local review, edit.rs:467).
    styles.saturating_add(sheet.latent_styles.as_ref().map_or(0, |s| s.len()))
}

/// Rough size of a retained numbering table: per-abstract/per-num overhead plus level data and
/// label templates. Kept cheap, like `stylesheet_bytes` (#10123 round-9 local review, edit.rs:547).
fn numbering_bytes(table: &wordcraft_doc::numbering::Numbering) -> usize {
    let abstracts = table.abstracts.iter().map(|a| {
        256_usize.saturating_add(a.name.as_ref().map_or(0, |n| n.len()))
            .saturating_add(a.levels.len().saturating_mul(128))
            .saturating_add(a.levels.iter().map(|l| {
                l.text.len().saturating_add(l.style.as_ref().map_or(0, |s| s.len()))
            }).sum::<usize>())
    }).fold(512_usize, usize::saturating_add);
    let nums = table.nums.iter().map(|n| {
        64_usize.saturating_add(n.start_overrides.len().saturating_mul(8))
            .saturating_add(n.level_overrides.iter().map(|(_, l)| {
                128_usize.saturating_add(l.text.len())
                    .saturating_add(l.style.as_ref().map_or(0, |s| s.len()))
            }).sum::<usize>())
    }).fold(256_usize, usize::saturating_add);
    abstracts.saturating_add(nums)
}

/// Rough size of a retained revision table: per-revision overhead plus the move-name characters.
fn revision_bytes(table: &[wordcraft_doc::Revision]) -> usize {
    table.iter().map(|r| {
        128_usize.saturating_add(r.author.len())
            .saturating_add(r.move_name.as_ref().map_or(0, |n| n.len()))
    }).fold(256_usize, usize::saturating_add)
}

impl ClipItem {
    /// One line of the item's text for a list: whitespace runs become one space, objects drop out.
    pub fn preview(&self) -> String {
        let words = self.text.split(|c: char| c.is_whitespace() || c == wordcraft_doc::para::OBJ).filter(|w| !w.is_empty());
        let mut out = String::new();
        let mut n = 0;
        for w in words {
            if !out.is_empty() {
                out.push(' ');
                n += 1;
            }
            for c in w.chars() {
                if n >= CLIP_PREVIEW_CHARS {
                    out.push('…');
                    return out;
                }
                out.push(c);
                n += 1;
            }
        }
        out
    }
}

/// Items collected by Copy and Cut during the session, newest first: the Clipboard pane
/// (Home › Clipboard). At most [`CLIP_MAX_ITEMS`]; oversized copies are skipped.
#[derive(Clone, Debug, Default)]
pub struct ClipHistory {
    items: Vec<ClipItem>,
}

impl ClipHistory {
    pub fn items(&self) -> &[ClipItem] {
        &self.items
    }
    pub fn len(&self) -> usize {
        self.items.len()
    }
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// Drop history items beyond `len`, restoring a previous state after a rejected operation
    /// (#10131 review, finding 4841100656).
    pub(crate) fn truncate(&mut self, len: usize) {
        self.items.truncate(len);
    }

    pub(crate) fn push(&mut self, f: &Fragment, text: &str, styles: Arc<StyleSheet>, numbering: Arc<Numbering>, revisions: Arc<Vec<wordcraft_doc::Revision>>) {
        // Text plus per-paragraph overhead, plus the picture bytes the fragment keeps alive.
        let paras = text.matches('\n').count().saturating_add(f.blocks.len()).saturating_add(f.parts.len()).saturating_add(1);
        let media = f.media.values().map(|m| m.len()).fold(0, usize::saturating_add);
        let bytes = text.len().saturating_mul(2).saturating_add(paras.saturating_mul(256)).saturating_add(media);
        let sheet_bytes = stylesheet_bytes(&styles);
        let num_bytes = numbering_bytes(&numbering);
        // #10131 review 4904552710: a tiny copy from a document with a huge revision table could
        // otherwise retain hundreds of MiB without ever crossing the budget. Count the serialized
        // revision snapshot in admission too.
        let rev_bytes = serde_json::to_string(&*revisions).map(|s| s.len()).unwrap_or(0);
        if bytes.saturating_add(sheet_bytes).saturating_add(num_bytes).saturating_add(rev_bytes) > CLIP_ITEM_BYTES
            || f.blocks.is_empty()
        {
            return;
        }
        // Copying the same thing again doesn't add a second item. But a re-copy after the style
        // definition changed has the same fragment+text and must refresh the retained snapshot:
        // otherwise the newest item resolves its style ids against the older sheet (#10123
        // round-5 review, edit.rs:489 duplicate handling). Suppress only a truly identical copy.
        let same_content = |i: &ClipItem| i.text == text && i.fragment == *f;
        if let Some(first) = self.items.first_mut().filter(|i| same_content(i)) {
            let mut changed = false;
            if *first.styles != *styles {
                first.styles = styles.clone();
                first.sheet_bytes = sheet_bytes;
                changed = true;
            }
            if *first.numbering != *numbering {
                first.numbering_bytes = num_bytes;
                first.numbering = numbering.clone();
                changed = true;
            }
            if *first.revisions != *revisions {
                first.revisions = revisions.clone();
                changed = true;
            }
            // A refreshed duplicate can grow the retained snapshots past the total budget even
            // though its own bytes fit; fall through to the shared eviction check instead of an
            // early return. An unchanged duplicate stays a no-op (#10123 round-9 local review,
            // edit.rs:533).
            if !changed { return; }
        } else {
            let rev_bytes = revision_bytes(&revisions);
            self.items.insert(0, ClipItem { fragment: f.clone(), text: text.to_string(), styles, numbering, revisions, bytes, sheet_bytes, numbering_bytes: num_bytes, revision_bytes: rev_bytes });
            self.items.truncate(CLIP_MAX_ITEMS);
        }
        // Content bytes always count; a retained stylesheet/numbering counts once per distinct
        // snapshot, even when several items share the same Arc (#10123 round-8 review edit.rs:506,
        // round-9 local review edit.rs:547).
        let total = |items: &[ClipItem]| {
            let content: usize = items.iter().map(|i| i.bytes).sum();
            let mut shared: Vec<&Arc<StyleSheet>> = Vec::new();
            let sheets: usize = items.iter().filter(|i| {
                if shared.iter().any(|s| Arc::ptr_eq(s, &i.styles)) { return false; }
                shared.push(&i.styles);
                true
            }).map(|i| i.sheet_bytes).sum();
            let mut shared_num: Vec<&Arc<Numbering>> = Vec::new();
            let numbers: usize = items.iter().filter(|i| {
                if shared_num.iter().any(|s| Arc::ptr_eq(s, &i.numbering)) { return false; }
                shared_num.push(&i.numbering);
                true
            }).map(|i| i.numbering_bytes).sum();
            let mut shared_rev: Vec<&Arc<Vec<wordcraft_doc::Revision>>> = Vec::new();
            let revs: usize = items.iter().filter(|i| {
                if shared_rev.iter().any(|s| Arc::ptr_eq(s, &i.revisions)) { return false; }
                shared_rev.push(&i.revisions);
                true
            }).map(|i| i.revision_bytes).sum();
            // #10123 review: revision snapshots count toward the total budget; a shared
            // snapshot counts once, like sheets and numbering.
            content.saturating_add(sheets).saturating_add(numbers).saturating_add(revs)
        };
        while self.items.len() > 1 && total(&self.items) > CLIP_TOTAL_BYTES {
            self.items.pop();
        }
    }

    /// The items for agents and the pane, newest first.
    fn describe(&self) -> Value {
        Value::Array(
            self.items
                .iter()
                .enumerate()
                .map(|(i, it)| {
                    json!({
                        "index": i,
                        "preview": it.preview(),
                        "chars": it.text.chars().count(),
                        "objects": it.text.matches(wordcraft_doc::para::OBJ).count(),
                    })
                })
                .collect(),
        )
    }
}

fn has_clips(s: &Session) -> Option<&'static str> {
    if s.clip_history.is_empty() { Some("the Clipboard pane is empty") } else { None }
}

fn clip_index(s: &Session, v: &Value) -> Result<usize, CmdError> {
    let i = p::u64(v, "index").ok_or_else(|| CmdError::Params("`index` (number, 0 = newest) is required".into()))?;
    usize::try_from(i)
        .ok()
        .filter(|i| *i < s.clip_history.len())
        .ok_or_else(|| CmdError::Params(format!("no clipboard item {i} (there are {})", s.clip_history.len())))
}

/// Paste a collected item through the normal paste path. The clipboard itself stays as it was.
fn paste_clip(s: &mut Session, item: &ClipItem) -> CmdResult {
    // An inline word selection (one paragraph, no tracked changes) keeps only its runs: insert the
    // adopted fragment directly, so the destination paragraph props — including its list — stay and
    // no list definition is imported just to be discarded (#10123 R11 review).
    // A whole-paragraph History item (its fragment includes the paragraph mark) pastes as a
    // standalone heading and must keep its own numbering; only a pure runs selection takes the
    // style-only shortcut (#10131 review).
    if clip_takes_only_runs(&item.fragment)
        && !item.fragment.includes_paragraph_boundary
        && item.revisions.is_empty()
    {
        let adopted = s.doc.adopt_fragment_with_styles_keeping_changes(&item.fragment, &item.styles);
        super::paste::insert_as_is_spaced(s, adopted)?;
        return sel_result(s);
    }
    // Re-adopt the item against the stylesheet and numbering it was copied with, before inserting.
    // Swapping `clipboard_styles` alone is not enough: insertion resolves style ids against the
    // destination document's sheet, so a copied style edited since then would use the new
    // definition. A one-paragraph item (an inline word selection) takes only its source runs; the
    // destination paragraph props are restored, so importing its list would leave an unused
    // definition behind on every inline paste (#10123 round-5 review, R11 review).
    // An inline word paste takes only the source runs, so the outer paragraph's list is dropped
    // with the props the insertion restores; a list pasted around those runs would go unused.
    // A whole-paragraph item's own numbering travels with the fragment, so it is included
    // even though the fragment is a single block (#10131 review).
    let include_outer = !clip_takes_only_runs(&item.fragment) || item.fragment.includes_paragraph_boundary;
    let (adopted, _) = s.doc
        .adopt_fragment_full_with_numbering_keeping_changes(&item.fragment, &item.styles, &item.numbering, include_outer);
    let saved_clip = s.clipboard.replace(adopted);
    // The item is already adopted: point the paste at the destination's own sheet and tables so
    // the generic paste path does not adopt a second time (which would import the same lists
    // twice and remap the fresh ids again). Only the revision table still needs carrying over.
    let saved_styles = s.clipboard_styles.replace(s.doc.styles.clone());
    let saved_numbering = s.clipboard_numbering.replace(s.doc.numbering.clone());
    let saved_revisions = s.clipboard_revisions.replace(item.revisions.clone());
    let r = paste(s, &json!({}));
    s.clipboard = saved_clip;
    s.clipboard_styles = saved_styles;
    s.clipboard_numbering = saved_numbering;
    s.clipboard_revisions = saved_revisions;
    r
}

fn paste_clip_item(s: &mut Session, v: &Value) -> CmdResult {
    let i = clip_index(s, v)?;
    let item = s.clip_history.items.get(i).cloned().ok_or_else(|| CmdError::Params("no such clipboard item".into()))?;
    paste_clip(s, &item)
}

/// Every collected item, in the order they were copied (one undo step).
fn paste_all_clips(s: &mut Session, _: &Value) -> CmdResult {
    let all: Vec<ClipItem> = s.clip_history.items.iter().rev().cloned().collect();
    let multiple = all.len() > 1;
    for (i, item) in all.iter().enumerate() {
        if multiple {
            // Insert each item at the end of the last one. Cell paste can overwrite a
            // previous item or insert rows ahead of it. The item still brings its own styles,
            // numbering and revision ids, just like a single-item paste. Only the first item
            // meets the text already there (and gets the space it may need).
            let mut frag = item.fragment.clone();
            let source_revisions = Some(item.revisions.clone());
            super::paste::adopt_fragment_styles(s, &mut frag, &item.styles, &item.numbering, &source_revisions);
            if i == 0 {
                super::paste::insert_as_is_spaced(s, frag)?;
            } else {
                super::paste::insert_as_is(s, frag)?;
            }
        } else {
            return paste_clip(s, item);
        }
    }
    sel_result(s)
}

fn paste_text(s: &mut Session, v: &Value) -> CmdResult {
    let text = match p::str(v, "text") {
        Some(t) => t.to_string(),
        None => s.clipboard.as_ref().map(Fragment::plain_text).unwrap_or_default(),
    };
    if text.is_empty() {
        return Err(CmdError::Failed("the clipboard is empty".into()));
    }
    super::paste_text_spaced(s, &text.replace("\r\n", "\r").replace('\n', "\r"))?;
    sel_result(s)
}

/// One match: its range and, when asked for, the Replace with text filled in for it.
pub(crate) struct Found {
    pub a: Pos,
    pub b: Pos,
    pub rep: Option<String>,
    /// With smart quotes on, the match already is its replacement with the quotes curled the
    /// same kind (a curly apostrophe a typed `'` found): Replace leaves it and doesn't count it.
    pub keep: bool,
}

/// A stretch of searched text: `len` bytes from `hay` are paragraph `para`'s bytes from `raw`.
/// A paragraph mark is a one-byte stretch at the paragraph's end (`mark`).
struct Seg {
    hay: usize,
    para: usize,
    raw: usize,
    len: usize,
    mark: bool,
}

/// Restore paragraph separators in a regex capture; real newlines in the text stay soft breaks.
fn regex_capture<'a>(hay: &'a str, segs: &[Seg], range: std::ops::Range<usize>) -> std::borrow::Cow<'a, str> {
    use std::borrow::Cow;
    let text = hay.get(range.clone()).unwrap_or("");
    if !text.contains('\n') {
        return Cow::Borrowed(text);
    }
    let first = segs.partition_point(|seg| seg.hay < range.start);
    let mut marks = segs[first..].iter().take_while(|seg| seg.hay < range.end).filter(|seg| seg.mark).peekable();
    if marks.peek().is_none() {
        return Cow::Borrowed(text);
    }
    let mut out = String::with_capacity(text.len());
    let mut start = range.start;
    for mark in marks {
        out.push_str(&hay[start..mark.hay]);
        out.push('\r');
        start = mark.hay + 1;
    }
    out.push_str(&hay[start..range.end]);
    Cow::Owned(out)
}

/// All matches of the find state in the current story. Text marked deleted by
/// Track Changes is no longer part of the document, so the search reads each
/// paragraph without it: a match lies within one stretch of live text, and word
/// boundaries and anchors see the neighbouring live text, not the deleted text.
/// Otherwise Replace would find its own deleted text again.
pub(crate) fn search(s: &Session, story: StoryRef) -> Result<Vec<(Pos, Pos)>, CmdError> {
    Ok(search_full(s, story, false)?.into_iter().map(|f| (f.a, f.b)).collect())
}

fn find_opts(f: &crate::session::FindState) -> find_pattern::Opts {
    find_pattern::Opts {
        match_case: f.match_case,
        whole_word: f.whole_word,
        prefix: f.match_prefix,
        suffix: f.match_suffix,
        ignore_punct: f.ignore_punct,
        ignore_space: f.ignore_space,
        wildcards: f.wildcards,
        regex: f.regex,
        literal: f.literal,
    }
}

/// [`search`], with the Replace with text of each match when `with_rep` (special codes, `^&`,
/// wildcard groups). A pattern that can match a paragraph mark (`^p`) reads runs of sibling
/// paragraphs as one text with a mark between them; otherwise each paragraph is read alone.
pub(crate) fn search_full(s: &Session, story: StoryRef, with_rep: bool) -> Result<Vec<Found>, CmdError> {
    search_matches(s, story, with_rep, false)
}

/// [`search_full`]. With `chain` (Replace All, which replaces every match), a quote typed in
/// Replace with curls by the previous match's replacement when the two touch; without it, by the
/// text as it is, since Replace changes only the selected match (#7307).
fn search_matches(s: &Session, story: StoryRef, with_rep: bool, chain: bool) -> Result<Vec<Found>, CmdError> {
    use regex_automata::{Input, meta, util::syntax};
    let f = &s.find;
    if f.query.is_empty() {
        return Ok(Vec::new());
    }
    let opts = find_opts(f);
    let c = find_pattern::compile(&f.query, &opts).map_err(CmdError::Params)?;
    let re = meta::Regex::builder()
        .syntax(syntax::Config::new().case_insensitive(c.case_insensitive).multi_line(opts.regex))
        .configure(meta::Config::new().nfa_size_limit(Some(1 << 20)))
        .build(&c.pattern)
        .map_err(|e| CmdError::Params(format!("bad pattern: {e}")))?;
    let pieces = with_rep.then(|| {
        let index = |name: &str| re.group_info().to_index(regex_automata::PatternID::ZERO, name);
        find_pattern::resolve_names(find_pattern::parse_replace(&f.replace, &opts), &index)
    });
    // "Straight quotes with smart quotes" curls a quote typed in Replace with (#7307).
    let ac = &s.prefs.autocorrect;
    let smart = ac.enabled && ac.smart_quotes && pieces.as_deref().is_some_and(find_pattern::has_typed_quote);
    let paths = s.doc.para_paths(story);
    // Paragraphs read as one text: consecutive siblings when the pattern spans paragraphs.
    let mut chunks: Vec<std::ops::Range<usize>> = Vec::new();
    for i in 0..paths.len() {
        let joins = c.spans_paras
            && i > 0
            && paths.get(i - 1).zip(paths.get(i)).is_some_and(|(x, y)| {
                x.parent() == y.parent()
                    && x.last() + 1 == y.last()
                    && (!opts.regex || s.doc.para(story, x).is_some_and(|p| p.section.is_none() && p.mark.del.is_none()))
            });
        match chunks.last_mut() {
            Some(r) if joins => r.end = i + 1,
            _ => chunks.push(i..i + 1),
        }
    }
    let mut out = Vec::new();
    let mut caps = re.create_captures();
    for chunk in chunks {
        let mut hay = String::new();
        let mut segs: Vec<Seg> = Vec::new();
        // Where the live text breaks (tracked-deleted text, or a paragraph edge when not spanning).
        let mut cuts: Vec<usize> = Vec::new();
        let last = chunk.end.saturating_sub(1);
        for i in chunk {
            let Some(p) = paths.get(i).and_then(|path| s.doc.para(story, path)) else {
                cuts.push(hay.len());
                continue;
            };
            let mut expect = 0;
            for (r, ch) in p.run_ranges() {
                let Some(t) = p.text.get(r.clone()).filter(|_| ch.del.is_none()) else { continue };
                if t.is_empty() {
                    continue;
                }
                if r.start != expect {
                    cuts.push(hay.len());
                }
                match segs.last_mut() {
                    Some(sg) if !sg.mark && sg.para == i && sg.raw + sg.len == r.start => sg.len += t.len(),
                    _ => segs.push(Seg { hay: hay.len(), para: i, raw: r.start, len: t.len(), mark: false }),
                }
                hay.push_str(t);
                expect = r.end;
            }
            if i < last {
                if expect != p.text.len() {
                    cuts.push(hay.len());
                }
                segs.push(Seg { hay: hay.len(), para: i, raw: p.text.len(), len: 1, mark: true });
                hay.push(if opts.regex {
                    '\n'
                } else if p.section.is_some() {
                    find_pattern::SECT_MARK
                } else {
                    find_pattern::PARA_MARK
                });
            }
        }
        let pos_of = |x: usize, end: bool| -> Option<Pos> {
            let k = segs.partition_point(|sg| if end { sg.hay + sg.len < x } else { sg.hay + sg.len <= x });
            let sg = segs.get(k)?;
            if (end && sg.hay >= x) || (!end && sg.hay > x) {
                return None;
            }
            if sg.mark && x > sg.hay {
                let path = paths.get(sg.para)?;
                return Some(Pos { story, path: path.with_last(path.last() + 1), off: 0 });
            }
            Some(Pos { story, path: paths.get(sg.para)?.clone(), off: sg.raw + (x - sg.hay) })
        };
        cuts.push(hay.len());
        let mut from = 0;
        // Where the last match ends and the character that stands there once it is replaced.
        let mut last: Option<(usize, Option<char>)> = None;
        for cut in cuts {
            if cut <= from {
                continue;
            }
            let mut input = Input::new(&hay).range(from..cut);
            from = cut;
            loop {
                re.search_captures(&input, &mut caps);
                let Some(m) = caps.get_match() else { break };
                // Step past an empty match so the search moves on.
                let next = if m.is_empty() {
                    hay.get(m.end()..).and_then(|t| t.chars().next()).map_or(m.end() + 1, |c| m.end() + c.len_utf8())
                } else {
                    m.end()
                };
                if next > input.end() {
                    break;
                }
                input.set_start(next);
                if m.is_empty() {
                    continue;
                }
                let (Some(a), Some(b)) = (pos_of(m.start(), false), pos_of(m.end(), true)) else { continue };
                let found = hay.get(m.range()).unwrap_or("");
                // A quote curls by the character in front of the match as it will read: with
                // `chain`, the previous match's replacement when the two touch. A section mark
                // starts a paragraph.
                let before = match last {
                    Some((end, c)) if chain && end == m.start() => c,
                    _ => hay.get(..m.start()).and_then(|t| t.chars().next_back()),
                }
                .filter(|c| *c != find_pattern::SECT_MARK);
                let quotes = if smart { find_pattern::Quotes::Smart { before } } else { find_pattern::Quotes::Straight };
                let rep = pieces.as_ref().map(|pc| {
                    let captured = |range| {
                        if opts.regex { regex_capture(&hay, &segs, range) } else { std::borrow::Cow::Borrowed(hay.get(range).unwrap_or("")) }
                    };
                    let group = |n: usize| caps.get_group(n).map(|g| captured(g.range()).into_owned());
                    find_pattern::expand(pc, &captured(m.range()), &group, &s.clipboard_text, quotes)
                });
                let keep = smart && rep.as_deref().is_some_and(|r| find_pattern::already_curled(found, r));
                let stays = if keep { found } else { rep.as_deref().unwrap_or(found) };
                last = Some((m.end(), stays.chars().next_back().or(before)));
                out.push(Found { a, b, rep, keep });
                if out.len() >= 100_000 {
                    return Ok(out);
                }
            }
        }
    }
    Ok(out)
}

fn read_opts(s: &mut Session, v: &Value) {
    // A new search changes what Reading Highlight marks.
    s.find.highlights = None;
    let stale = s.rev().wrapping_sub(1);
    if let Some((rev, _)) = &mut s.find.results_revision {
        *rev = stale;
    }
    if let Some(t) = p::str(v, "text") {
        s.find.query = t.to_string();
    }
    if let Some(b) = p::bool(v, "matchCase") {
        s.find.match_case = b;
    }
    if let Some(b) = p::bool(v, "wholeWord") {
        s.find.whole_word = b;
    }
    if let Some(b) = p::bool(v, "regex") {
        s.find.regex = b;
    }
    if let Some(b) = p::bool(v, "wildcards") {
        s.find.wildcards = b;
    }
    if let Some(b) = p::bool(v, "special") {
        s.find.literal = !b;
    }
    if let Some(b) = p::bool(v, "matchPrefix") {
        s.find.match_prefix = b;
    }
    if let Some(b) = p::bool(v, "matchSuffix") {
        s.find.match_suffix = b;
    }
    if let Some(b) = p::bool(v, "ignorePunct") {
        s.find.ignore_punct = b;
    }
    if let Some(b) = p::bool(v, "ignoreSpace") {
        s.find.ignore_space = b;
    }
    if let Some(t) = p::str(v, "with") {
        s.find.replace = t.to_string();
    }
}

fn find(s: &mut Session, v: &Value) -> CmdResult {
    read_opts(s, v);
    if p::str(v, "text").is_none() {
        // Word's Ctrl+F: the Navigation pane with its search box ready to type in (#712); the
        // Find and Replace dialog is Advanced Find.
        s.view.nav_pane = true;
        s.push_ui_request(json!({"focus": "navSearch"}));
        return Ok(json!({"count": s.find.results.len()}));
    }
    let story = s.sel.focus.story;
    s.find.set_results(search(s, story)?, story, false);
    s.find.results_revision = Some((s.rev(), story));
    s.find.results_selection = None;
    // Select the first match after the caret.
    let caret = s.sel.focus.clone();
    let idx = s.find.results.iter().position(|(a, _)| *a >= caret).unwrap_or(0);
    s.find.current = idx;
    if let Some((a, b)) = s.find.results.get(idx).cloned() {
        s.sel = Selection { anchor: a, focus: b };
    }
    Ok(json!({
        "count": s.find.results.len(),
        "matches": s.find.results.iter().take(200).map(|(a, b)| json!({"start": pos_json(a), "end": pos_json(b)})).collect::<Vec<_>>(),
    }))
}

/// Find in the classic dialog: every match in the body or the selection, optionally highlighted while you read.
fn advanced_find(s: &mut Session, v: &Value) -> CmdResult {
    if p::str(v, "text").is_none() && v.get("highlight").is_none() {
        s.push_ui_request(json!({"open": "find"}));
        return Ok(json!({"count": s.find.results.len()}));
    }
    read_opts(s, v);
    let within = match p::str(v, "in").unwrap_or("main") {
        "main" => None,
        "selection" if !s.sel.is_collapsed() => Some(s.sel.ordered()),
        "selection" => return Err(CmdError::Params("`in: selection` needs a selection".into())),
        other => return Err(CmdError::Params(format!("`in` is main or selection, not `{other}`"))),
    };
    let story = within.as_ref().map(|(a, _)| a.story).unwrap_or(StoryRef::Body);
    let mut found = search(s, story)?;
    if let Some((a, b)) = &within {
        found.retain(|(x, y)| x >= a && y <= b);
    }
    if let Some(h) = p::bool(v, "highlight") {
        s.find.highlight = h;
        s.find.highlights = None;
    }
    let n = found.len();
    let matches: Vec<Value> = found.iter().take(200).map(|(a, b)| json!({"start": pos_json(a), "end": pos_json(b)})).collect();
    s.find.current = 0;
    s.find.set_results(found, story, within.is_some());
    s.find.results_revision = Some((s.rev(), story));
    s.find.results_selection = within;
    Ok(json!({"count": n, "matches": matches, "highlight": s.find.highlight}))
}

fn step(s: &mut Session, dir: i64) -> CmdResult {
    let story = s.sel.focus.story;
    s.find.set_results(search(s, story)?, story, false);
    s.find.results_revision = Some((s.rev(), story));
    s.find.results_selection = None;
    let n = s.find.results.len();
    if n == 0 {
        return Err(CmdError::Failed("no matches".into()));
    }
    let caret = if dir > 0 { s.sel.ordered().1 } else { s.sel.ordered().0 };
    let idx = if dir > 0 {
        s.find.results.iter().position(|(a, _)| *a >= caret).unwrap_or(0)
    } else {
        s.find.results.iter().rposition(|(_, b)| *b <= caret).unwrap_or(n - 1)
    };
    s.find.current = idx;
    if let Some((a, b)) = s.find.results.get(idx).cloned() {
        s.sel = Selection { anchor: a, focus: b };
    }
    Ok(json!({"index": idx, "count": n}))
}

/// Replace needs something to look for: the `text` given, or the last search's (Find then Replace
/// with just a `with`). Neither is a call that would silently replace nothing (a misspelt `text`).
fn need_query(s: &Session, v: &Value) -> Result<(), CmdError> {
    if p::str(v, "text").is_none() && s.find.query.is_empty() {
        return Err(CmdError::Params("`text` (string) is required".into()));
    }
    Ok(())
}

/// Replace the selected match and advance through the story without changing Navigation
/// search scope. An unmatched selection only advances; the count covers the whole story.
fn replace(s: &mut Session, v: &Value) -> CmdResult {
    need_query(s, v)?;
    read_opts(s, v);
    let story = s.sel.focus.story;
    let results = search_full(s, story, true)?;
    let (a, b) = s.sel.ordered();
    // Replace the current match if selected, then move to the next. The result says which
    // happened (#6877): a first call that only selects a match reads as `replaced: 0`.
    let mut replaced = 0;
    // A match already curled as the replacement would curl it is left as it is (#7307).
    if let Some(f) = results.into_iter().find(|f| f.a == a && f.b == b && !f.keep) {
        super::paste_text(s, &f.rep.unwrap_or_default())?;
        s.edit_after = Some(crate::Selection { anchor: f.a, focus: s.sel.focus.clone() });
        replaced = 1;
    }
    // Replacement moves through whole-story matches, but Navigation retains its own search
    // scope or cleared state. Its saved revision is already stale.
    let navigation = s.find.stash_results();
    let selected = match step(s, 1) {
        Ok(_) => {
            let (start, end) = s.sel.ordered();
            json!({"start": pos_json(&start), "end": pos_json(&end)})
        }
        Err(_) => Value::Null,
    };
    s.find.restore_results(navigation);
    Ok(json!({"replaced": replaced, "remaining": search(s, story)?.len(), "selected": selected}))
}

/// The stories Replace All covers, as in Word: the main text, then the headers, footers,
/// footnotes, endnotes and text boxes the document shows. Hidden stories (a removed header, a
/// deleted note's text) and comments keep their words.
fn replace_stories(s: &Session) -> Vec<StoryRef> {
    s.doc.shown_stories()
}

/// Every match in every story replaced (wherever the caret is), last first so earlier positions
/// stay valid (one undo step). A `\r` in the replacement (`^p`) splits the paragraph. Locked
/// content in any story stops it before anything changes.
fn replace_all(s: &mut Session, v: &Value) -> CmdResult {
    need_query(s, v)?;
    if let Some(key) = v.as_object().and_then(|params| {
        let known =
            ["text", "with", "matchCase", "wholeWord", "regex", "wildcards", "special", "matchPrefix", "matchSuffix", "ignorePunct", "ignoreSpace"];
        params.keys().find(|key| !known.contains(&key.as_str()))
    }) {
        return Err(CmdError::Params(format!("unknown parameter `{key}`")));
    }
    read_opts(s, v);
    let mut found = Vec::new();
    // A protected document only lets the editable regions change: matches elsewhere (in a header,
    // say) stay as they are, so they don't make the whole command fail.
    let editable = super::protect::editable_ranges(s);
    for story in replace_stories(s) {
        // Matches already curled as the replacement would curl them are left and not counted (#7307).
        let mut results: Vec<Found> = search_matches(s, story, true, true)?.into_iter().filter(|f| !f.keep).collect();
        if let Some(ranges) = &editable {
            results.retain(|f| ranges.iter().any(|(from, to)| f.a.story == from.story && f.a >= *from && f.b <= *to));
        }
        if results.is_empty() {
            continue;
        }
        super::controls::check_deletions(s, story, results.iter().map(|f| (&f.a, &f.b)))?;
        found.push(results);
    }
    let n: usize = found.iter().map(Vec::len).sum();
    let saved_sel = s.sel.clone();
    let orig_story = saved_sel.focus.story;
    let mut orig_story_sel = None;
    // The main text comes last, so under Track Changes keep the selection from the caret's own
    // story (or restore the saved selection if that story had no match, #9063 / #9186).
    for results in found.into_iter().rev() {
        let is_orig = results[0].a.story == orig_story;
        replace_found(s, results)?;
        if s.doc.settings.track_changes && is_orig {
            orig_story_sel = Some(s.sel.clone());
        }
    }
    if s.doc.settings.track_changes {
        s.sel = orig_story_sel.unwrap_or(saved_sel);
    }
    s.status = format!("All done. We made {n} replacements.");
    Ok(json!({"replaced": n}))
}

/// Replace the matches of one story, last first.
fn replace_found(s: &mut Session, results: Vec<Found>) -> Result<(), CmdError> {
    for Found { a, b, rep, .. } in results.into_iter().rev() {
        let with = rep.unwrap_or_default();
        if s.doc.settings.track_changes {
            // Same path as a single replace, so the change is a reviewable revision.
            s.sel = Selection { anchor: a, focus: b };
            super::paste_text(s, &with)?;
            continue;
        }
        // Replacing a symbol gives the new text the symbol's formatting, not its own font.
        let props = s.doc.para_at(&a).map(|p| p.props_of_char(a.off).clone().without_symbol()).unwrap_or_default();
        let mut at = s.doc.delete_range(&a, &b)?;
        for (k, part) in with.split(['\r', '\u{2029}']).enumerate() {
            if k > 0 {
                at = s.doc.split_paragraph(&at)?;
            }
            if !part.is_empty() {
                at = s.doc.insert_text(&at, part, &props)?;
            }
        }
    }
    Ok(())
}

fn goto(s: &mut Session, v: &Value) -> CmdResult {
    // Relative pages, Go To's "+2" / "-1": from the page the caret is on.
    let by = v.get("pageBy").and_then(Value::as_i64);
    let rel = by.map(|by| {
        let here = s.layout().caret_on(&s.sel.focus, s.page_hint).map_or(0, |c| c.page) as i64;
        (here + 1).saturating_add(by).max(1) as u64
    });
    if let Some(pg) = rel.or_else(|| p::u64(v, "page")) {
        let l = s.layout();
        let idx = crate::p::page_index(pg).min(l.pages.len().saturating_sub(1));
        let target = l.pages.get(idx).and_then(|page| {
            page.items.iter().find_map(|it| match it {
                wordcraft_layout::Placed::Lines { story, path, para, l0, .. } if *story == StoryRef::Body => {
                    para.lines.get(*l0).map(|ln| Pos { story: *story, path: path.clone(), off: ln.start })
                }
                _ => None,
            })
        });
        if let Some(t) = target {
            s.sel = Selection::caret(t);
            s.page_hint = idx;
        }
        s.push_ui_request(json!({"scrollTo": "caret"}));
        return sel_result(s);
    }
    if let Some(name) = p::str(v, "bookmark") {
        // Word's built-in bookmark: the top of the document.
        if name == "_top" {
            s.sel = Selection::caret(Pos::body(0, 0));
            return sel_result(s);
        }
        // As in Word, the bookmark's text is selected (a caret for an empty bookmark).
        let (from, to) = super::insert::bookmark_range(&s.doc, name).ok_or_else(|| CmdError::Failed(format!("no bookmark `{name}`")))?;
        s.sel = Selection { anchor: from, focus: to };
        return sel_result(s);
    }
    if let Some(n) = p::u64(v, "paragraph") {
        let paths = s.doc.para_paths(StoryRef::Body);
        if let Some(path) = paths.get((n.max(1) - 1) as usize) {
            s.sel = Selection::caret(Pos { story: StoryRef::Body, path: path.clone(), off: 0 });
        }
        return sel_result(s);
    }
    s.push_ui_request(json!({"open": "goto"}));
    sel_result(s)
}

/// A caret, whole paragraph, or cross-paragraph selection qualifies for paragraph formatting.
/// Word for Mac 16.114.4 leaves paragraph properties alone when only part is selected (#5964).
fn paragraph_format_selection(s: &Session) -> bool {
    let (a, b) = s.sel.ordered();
    a == b || a.path != b.path || (a.off == 0 && s.doc.para_at(&b).is_some_and(|p| b.off == p.len()))
}

/// The character formatting and any paragraph formatting at the start of the selection.
fn picked_format(s: &Session) -> (wordcraft_doc::props::CharProps, Option<wordcraft_doc::props::ParaProps>) {
    let f = s.sel.ordered().0;
    // A symbol's own font isn't formatting to paint onto text.
    // Formatting only: not the source's hyperlink or revision marks (#5616).
    let chr = s.doc.para_at(&f).map(|p| p.props_of_char(f.off).clone().without_symbol().formatting()).unwrap_or_default();
    let para = paragraph_format_selection(s).then(|| s.doc.para_at(&f).map(|p| p.props.formatting()).unwrap_or_default());
    (chr, para)
}

fn painter_pick(s: &mut Session) {
    let (chr, para) = picked_format(s);
    // One format buffer, as in Word: the pick is also what the next Paste Formatting applies,
    // and stays after the brush is used up or cancelled.
    s.copied_format = Some((chr.clone(), para.clone()));
    s.painter = Some((chr, para, false));
}

fn painter(s: &mut Session, v: &Value) -> CmdResult {
    if s.painter.is_some() {
        s.painter = None;
        return Ok(json!({"active": false}));
    }
    painter_pick(s);
    if let Some((_, _, sticky)) = s.painter.as_mut() {
        *sticky = p::bool(v, "sticky").unwrap_or(false);
    }
    Ok(json!({"active": true}))
}

/// Apply the format painter's formatting to the selection, or else what Copy Formatting picked
/// up (which stays for the next Paste Formatting).
fn paste_format(s: &mut Session, _: &Value) -> CmdResult {
    let brush = s.painter.is_some();
    let (chr, para, sticky) = match (s.painter.clone(), s.copied_format.clone()) {
        (Some(brush), _) => brush,
        (None, Some((chr, para))) => (chr, para, true),
        (None, None) => return Err(CmdError::Failed("no formatting copied".into())),
    };
    let (a, b) = s.sel.ordered();
    if a == b {
        // At a caret, character formatting applies to the word.
        let f = s.sel.focus.clone();
        if let Some(pp) = s.doc.para_at(&f) {
            let (x, y) = pp.word_at(f.off);
            // Word selection includes trailing spaces; a painter click formats just the word,
            // matching the ordinary collapsed-caret formatting target.
            let word_end = pp.text.get(x..y).map(|word| x + word.trim_end().len()).unwrap_or(y);
            s.doc.format_range(&Pos { off: x, ..f.clone() }, &Pos { off: word_end, ..f.clone() }, &|c| *c = c.cleared().overlaid(&chr))?;
        }
    } else {
        s.doc.format_range(&a, &b, &|c| *c = c.cleared().overlaid(&chr))?;
    }
    // The armed brush paints captured paragraph properties even onto a partial selection.
    if let Some(para) = para.filter(|_| brush || paragraph_format_selection(s)) {
        s.doc.format_paragraphs(&a, &b, &|p| *p = para.clone())?;
    }
    if !sticky {
        s.painter = None;
    }
    sel_result(s)
}

#[cfg(test)]
mod shortcut_tests {
    use super::*;
    use crate::Registry;

    #[test]
    fn copy_format_web_alias_is_unique_and_keeps_existing_shortcuts() {
        for web in [false, true] {
            let mut commands = super::super::registry().all().to_vec();
            let copy = commands.iter_mut().find(|c| c.id == "edit.copyFormat").unwrap();
            copy.shortcut = copy_format_shortcut(web);
            let registry = Registry::new(commands);
            let mut seen = std::collections::BTreeSet::new();
            for command in registry.all() {
                for key in command.shortcut.split(" / ").filter_map(|k| craft_keymap::Chord::parse(k).ok()) {
                    assert!(seen.insert(key), "duplicate binding: {key:?}");
                }
            }
        }
    }

    #[test]
    fn copy_format_web_alias_respects_user_removal_and_reassignment() {
        use craft_keymap::{Binding, Chord, CommandRef, Overrides, Policy};

        let mut commands = super::super::registry().all().to_vec();
        commands.iter_mut().find(|c| c.id == "edit.copyFormat").unwrap().shortcut = copy_format_shortcut(true);
        let registry = Registry::new(commands);

        let mut keymap = crate::keymap::registry_keymap(&registry, &Overrides::default());
        let copy_cmd = CommandRef::new("edit.copyFormat");
        let bold_cmd = CommandRef::new("format.bold");
        let chord = Chord::parse("Mod+Alt+Shift+C").unwrap();
        let binding = Binding::parse("Mod+Alt+Shift+C").unwrap();

        assert!(keymap.bindings(&copy_cmd).iter().any(|b| b.trigger.chord == chord));
        assert!(keymap.remove(&copy_cmd, &binding));
        assert_eq!(keymap.holder(&chord), None);

        keymap.assign(&bold_cmd, binding, Policy::Steal).unwrap();
        assert_eq!(keymap.holder(&chord).as_ref().map(|c| c.id.as_str()), Some("format.bold"));
        assert_eq!(keymap.holder(&Chord::parse("Mod+Shift+C").unwrap()).as_ref().map(|c| c.id.as_str()), Some("edit.copyFormat"));

        let overrides = keymap.overrides().clone();
        let restored = crate::keymap::registry_keymap(&registry, &overrides);
        assert_eq!(restored.holder(&chord).as_ref().map(|c| c.id.as_str()), Some("format.bold"));
        assert_eq!(restored.holder(&Chord::parse("Mod+Shift+C").unwrap()).as_ref().map(|c| c.id.as_str()), Some("edit.copyFormat"));
    }


    /// Local review (edit.rs:547): a retained numbering table must count toward the history
    /// budgets. Admission must reject a copy whose numbering snapshot alone exceeds the item
    /// budget, and a duplicate re-copy with a larger table must refresh the numbered byte count.
    #[test]
    fn clip_history_counts_numbering_in_item_and_duplicate_budgets() {
        use wordcraft_doc::numbering::{AbstractNum, Level, Num, Numbering};
        use wordcraft_doc::para::Paragraph;
        use wordcraft_doc::props::CharProps;
        use wordcraft_doc::Block;
        use wordcraft_doc::edit::Fragment;
        use std::sync::Arc;

        let frag = || Fragment::new(
            vec![Block::Para(Paragraph::with_text("x", CharProps::default()))],
            Default::default(), Default::default());
        let small = || {
            let mut n = Numbering::default();
            n.abstracts.push(AbstractNum { id: 1, levels: vec![Level::default()], ..Default::default() });
            n.nums.push(Num { id: 1, abstract_id: 1, ..Default::default() });
            Arc::new(n)
        };
        // Admission: a numbering table whose text templates alone top the budget is skipped.
        let mut huge = Numbering::default();
        // Round-2: a large template inside a level override must be charged too, not just the
        // abstract level's text.
        huge.abstracts.push(AbstractNum { id: 1, levels: vec![Level::default()], ..Default::default() });
        huge.nums.push(Num {
            id: 1, abstract_id: 1,
            level_overrides: vec![(0, Level { text: "x".repeat(CLIP_ITEM_BYTES + 8), ..Default::default() })],
            ..Default::default()
        });
        let mut h = ClipHistory::default();
        h.push(&frag(), "x", Arc::new(wordcraft_doc::styles::StyleSheet::empty()), Arc::new(huge), Arc::new(Vec::new()));
        assert!(h.is_empty(), "an oversized numbering snapshot (incl. override text) is not collected");

        // Duplicate refresh: re-copying the same text/fragment with a *larger* table must grow
        // the retained item's numbering byte estimate.
        h.push(&frag(), "x", Arc::new(wordcraft_doc::styles::StyleSheet::empty()), small(), Arc::new(Vec::new()));
        assert_eq!(h.len(), 1);
        let before = h.items()[0].numbering_bytes;
        let mut bigger = small().as_ref().clone();
        bigger.abstracts[0].levels = vec![Level { text: "y".repeat(64), ..Default::default() }; 64];
        h.push(&frag(), "x", Arc::new(wordcraft_doc::styles::StyleSheet::empty()), Arc::new(bigger), Arc::new(Vec::new()));
        assert_eq!(h.len(), 1, "a re-copy stays one item");
        assert!(h.items()[0].numbering_bytes > before,
            "the duplicate refresh recomputes the numbering byte count");

        // Round-3: a long level style id alone must be charged enough to reject the item;
        // counting only label text would let this snapshot through.
        let mut style_only = ClipHistory::default();
        let mut styled = small().as_ref().clone();
        styled.abstracts[0].levels = vec![Level {
            style: Some("z".repeat(CLIP_ITEM_BYTES + 8)), ..Default::default()
        }];
        style_only.push(&frag(), "x", Arc::new(wordcraft_doc::styles::StyleSheet::empty()), Arc::new(styled), Arc::new(Vec::new()));
        assert!(style_only.is_empty(),
            "a snapshot whose size is entirely a level style id is not collected");

        // Round-4: retained `latentStyles` XML alone must breach the item budget; counting only
        // style ids/names would let a short copy smuggle in megabytes of stylesheet data.
        let mut latent_h = ClipHistory::default();
        let mut latent = wordcraft_doc::styles::StyleSheet::empty();
        latent.latent_styles = Some("q".repeat(CLIP_ITEM_BYTES + 8));
        latent_h.push(&frag(), "x", Arc::new(latent), small(), Arc::new(Vec::new()));
        assert!(latent_h.is_empty(), "an oversized latentStyles table is not collected");
    }

}


#[cfg(test)]
mod clip_history_tests {
    use super::*;

    #[test]
    fn history_keeps_same_text_with_different_source_definitions() {
        let mut h = ClipHistory::default();
        let frag = Fragment::new(
            vec![wordcraft_doc::Block::Para(wordcraft_doc::Paragraph::new())],
            Default::default(),
            Default::default(),
        );
        let styles = Arc::new(StyleSheet::default());
        let a = Arc::new(Numbering::default());
        let mut alt = Numbering::default();
        alt.nums.push(wordcraft_doc::numbering::Num { id: 7, abstract_id: 1, ..Default::default() });
        let b = Arc::new(alt);

        h.push(&frag, "Same", styles.clone(), a, Arc::new(Vec::new()));
        assert_eq!(h.len(), 1);
        h.push(&frag, "Same", styles.clone(), b.clone(), Arc::new(Vec::new()));
        assert_eq!(h.len(), 1, "a re-copy of the same text refreshes the retained numbering snapshot");
        assert_eq!(h.items()[0].numbering.nums.len(), 1, "the refreshed item carries the new numbering");
        h.push(&frag, "Same", styles.clone(), b.clone(), Arc::new(Vec::new()));
        assert_eq!(h.len(), 1, "an identical copy is still deduplicated");

        // #10131 review 4903570776: two copies with equal fragments/styles/numbering but
        // different revision authors are different formatting choices. History paste installs
        // the copy's own revision table, so deduplicating them would install the wrong author.
        let revs_alice = Arc::new(vec![wordcraft_doc::Revision::new(
            wordcraft_doc::RevisionKind::Format, "Alice", "2026-01-01T00:00:00Z")]);
        let revs_bob = Arc::new(vec![wordcraft_doc::Revision::new(
            wordcraft_doc::RevisionKind::Format, "Bob", "2026-02-02T00:00:00Z")]);
        h.push(&frag, "Same", styles.clone(), b.clone(), revs_alice);
        assert_eq!(h.len(), 1, "a re-copy refreshes the retained revision table");
        h.push(&frag, "Same", styles.clone(), b.clone(), revs_bob.clone());
        assert_eq!(h.len(), 1, "the newer revision table replaces the older one");
        h.push(&frag, "Same", styles, b, revs_bob);
        assert_eq!(h.len(), 1, "an identical copy is still deduplicated after revisions");
}
    }

/// Paste a collected item through the normal paste path. The clipboard itself stays as it was.
/// Re-adopt the item against the stylesheet it was copied with before inserting. Swapping
/// `clipboard_styles` alone was not enough: insertion resolves style ids against the destination
/// document's sheet, so a copied style edited since then would use the new definition. Adopting
/// with `keep_styles` imports the copy-time definitions under fresh ids and remaps the fragment's
/// references, so the paste keeps its original formatting (#10123 round-5 review, edit.rs:537).
/// A one-paragraph Clipboard item inserted by `insert_fragment` takes only the source runs: the
/// destination paragraph props are restored. Importing that paragraph's list would leave an
/// unused definition behind on every inline paste (#10123 R11 review, edit.rs:2276).

fn clip_takes_only_runs(f: &Fragment) -> bool {
    matches!(f.blocks.as_slice(), [wordcraft_doc::Block::Para(_)])
}
