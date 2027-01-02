//! Undo, clipboard, find & replace, Go To, Format Painter.

use serde_json::{Value, json};
use wordcraft_doc::edit::Fragment;
use wordcraft_doc::para::OBJ;
use wordcraft_doc::{Path, Pos, StoryRef};

use super::{find_pattern, pos_json, sel_result};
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

/// Something to cut: text, an object, or whole table cells (an empty cell's selection has no length, #1744).
fn has_sel(s: &Session) -> Option<&'static str> {
    if s.sel.is_collapsed() && s.cell_range().is_none() { Some("nothing is selected") } else { None }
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
        CommandSpec::new("edit.cut", "Cut", LINKED_CLIPBOARD_LOCATION, cut).key("Mod+X").when(has_sel),
        CommandSpec::new("edit.copy", "Copy", LINKED_CLIPBOARD_LOCATION, copy).key("Mod+C / Mod+Insert").pure().when(has_sel),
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
            .params(r#"{"text"?: string (omit to open Navigation), "matchCase"?: bool, "wholeWord"?: bool, "matchPrefix"?: bool, "matchSuffix"?: bool, "ignorePunct"?: bool, "ignoreSpace"?: bool, "wildcards"?: bool, "special"?: bool (^p ^t ^# … codes, default true), "regex"?: bool}"#)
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
        CommandSpec::new("edit.replaceAll", "Replace All", "Home › Editing › Replace", |s, v| replace_all(s, v, MAX_MATCHES))
            .params(r#"{"text": string, "with": string (^p ^t ^& ^c …; \\1 with wildcards; with regex also $1 ${n} ${name} $0 $$ \\1 \\n (paragraph mark) \\t), …options of edit.find} (with AutoFormat's smart quotes on, a " or ' typed in `with` goes in curly by the character before it, as typing does, except with regex or special: false (taken as written); ^034 and ^039 stay straight; a match that already reads so, curled the same kind, is left and not counted); replaces in the main text, headers, footers, footnotes, endnotes and text boxes, wherever the caret is. If any one story needs more than 100,000 replacements, nothing is changed."#),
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
fn copy(s: &mut Session, _: &Value) -> CmdResult {
    let whole = super::table::selected_table(s);
    copy_with(s, whole.as_ref())
}

/// Copy, `whole` being the table the selection covers whole, if it does.
fn copy_with(s: &mut Session, whole: Option<&Path>) -> CmdResult {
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
        None => s.doc.copy_range(&a, &b),
    };
    let text = f.clipboard_text();
    let r = copy_result(s, f, text)?;
    if let Some(f) = &s.clipboard {
        s.clip_history.push(f, &s.clipboard_text);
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
    f.record_radio_origin(s.document_id());
    s.clipboard_text = text;
    s.clipboard = Some(f);
    s.clipboard_styles = Some(d.styles);
    s.clipboard_html = html;
    s.clipboard_rtf = rtf;
    Ok(r)
}

/// Cut the selection, selected object, or whole table cells to the clipboard and remove it from the document.
fn cut(s: &mut Session, _: &Value) -> CmdResult {
    // What the deletion takes goes to the clipboard too.
    super::controls::take_whole_check_box(s);
    let whole = super::table::selected_table(s);
    let r = copy_with(s, whole.as_ref())?;
    // A whole table selected: Cut removes the table, as Delete Table does (#1744). With Track
    // Changes on, the cut below marks its text deleted (a tracked cut may become a move).
    if !s.doc.settings.track_changes
        && let Some(tp) = &whole
    {
        // A column through a merged cell can reach both ends of the text without selecting
        // every cell. We copied the whole table, so clear all its cells but keep the grid.
        if let Some(range) = s.cell_range()
            && let Some(t) = s.doc.table(range.story, tp)
            && (range.table != *tp || range.cells(t).len() != t.rows.iter().map(|row| row.cells.len()).sum::<usize>())
        {
            let all = crate::CellRange {
                story: range.story,
                table: tp.clone(),
                rows: (0, t.rows.len().saturating_sub(1)),
                cols: (0, t.cols().saturating_sub(1)),
                stream: true,
            };
            super::table::clear_range_cells(s, &all)?;
        } else {
            super::table::delete_table_at(s, tp)?;
        }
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
        super::delete_selection_effect(s)?;
    }
    super::controls::restore_placeholder(s)?;
    Ok(r)
}

/// The AutoText entry the Spike collects into.
const SPIKE: &str = "Spike";

/// Ctrl+F3: cut the selection to the end of the Spike. The clipboard is left alone.
fn spike(s: &mut Session, _: &Value) -> CmdResult {
    super::controls::take_whole_check_box(s);
    let (a, b) = s.sel.ordered();
    // Column selection collapses the selection before the command runs.
    if a == b {
        return Err(CmdError::Disabled("edit.spike: nothing is selected".into()));
    }
    let piece = s.doc.copy_range(&a, &b);
    if piece.blocks.is_empty() {
        return Err(CmdError::Disabled("edit.spike: this selection can't be collected".into()));
    }
    super::delete_selection_effect(s)?;
    super::controls::restore_placeholder(s)?;
    let document_id = s.document_id();
    s.building_blocks.entry(SPIKE.to_string()).or_default().append_spike_piece(piece, document_id)?;
    sel_result(s)
}

/// Ctrl+Shift+F3: insert everything the Spike collected, in order, and empty it.
fn insert_spike(s: &mut Session, _: &Value) -> CmdResult {
    let mut frag = s.building_blocks.get(SPIKE).cloned().ok_or_else(|| CmdError::Disabled("edit.insertSpike: the Spike is empty".into()))?;
    s.remap_pasted_radio_forms(&mut frag)?;
    super::paste::insert(s, frag)?;
    s.building_blocks.remove(SPIKE);
    sel_result(s)
}

/// Paste keeps the source formatting: our own copy while the system clipboard still holds it,
/// else another program's HTML or RTF (#687). The system clipboard's text has none, so it pastes
/// as Keep Text Only does.
fn paste(s: &mut Session, v: &Value) -> CmdResult {
    let (pasted, external) = super::paste::paste_content_with_source(s, v)?;
    insert_pasted(s, pasted, external)
}

fn insert_pasted(s: &mut Session, pasted: super::paste::Pasted, external: bool) -> CmdResult {
    if let super::paste::Pasted::Fragment(frag) = &pasted
        && super::paste_cells::paste_over_selection(s, frag, external)?
    {
        return sel_result(s);
    }
    super::column::delete_cell_segments(s)?;
    match pasted {
        super::paste::Pasted::Fragment(frag) => super::paste::insert_with(s, frag, true, external)?,
        super::paste::Pasted::Text(text) => super::paste::insert_text(s, &text)?,
    }
    sel_result(s)
}

/// Paste as Nested Table: like Paste, but a copied table goes inside the cell the caret is in
/// instead of laying its rows or cells over the table (#6739).
fn paste_nested(s: &mut Session, v: &Value) -> CmdResult {
    let (pasted, external) = super::paste::paste_content_with_source(s, v)?;
    match pasted {
        super::paste::Pasted::Fragment(frag) => super::paste::insert_fragment(s, frag, true, external)?,
        super::paste::Pasted::Text(text) => super::paste::insert_text(s, &text)?,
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
    /// Its plain text.
    pub text: String,
    /// Rough memory use.
    bytes: usize,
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

    pub(crate) fn push(&mut self, f: &Fragment, text: &str) {
        // Text plus per-paragraph overhead, plus the picture bytes the fragment keeps alive.
        let paras = text.matches('\n').count().saturating_add(f.blocks.len()).saturating_add(f.parts.len()).saturating_add(1);
        let media = f.media.values().map(|m| m.len()).fold(0, usize::saturating_add);
        let bytes = text.len().saturating_mul(2).saturating_add(paras.saturating_mul(256)).saturating_add(media);
        if bytes > CLIP_ITEM_BYTES || f.blocks.is_empty() {
            return;
        }
        // Copying the same thing again doesn't add a second item.
        if self.items.first().is_some_and(|i| i.text == text && i.fragment == *f) {
            return;
        }
        self.items.insert(0, ClipItem { fragment: f.clone(), text: text.to_string(), bytes });
        self.items.truncate(CLIP_MAX_ITEMS);
        while self.items.len() > 1 && self.items.iter().map(|i| i.bytes).sum::<usize>() > CLIP_TOTAL_BYTES {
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
fn paste_clip(s: &mut Session, mut f: Fragment) -> CmdResult {
    s.remap_pasted_radio_forms(&mut f)?;
    s.forget_carried();
    insert_pasted(s, super::paste::Pasted::Fragment(f), false)
}

fn paste_clip_item(s: &mut Session, v: &Value) -> CmdResult {
    let i = clip_index(s, v)?;
    let f = s.clip_history.items.get(i).map(|x| x.fragment.clone()).ok_or_else(|| CmdError::Params("no such clipboard item".into()))?;
    paste_clip(s, f)
}

/// Every collected item, in the order they were copied (one undo step).
fn paste_all_clips(s: &mut Session, _: &Value) -> CmdResult {
    let all: Vec<Fragment> = s.clip_history.items.iter().rev().map(|x| x.fragment.clone()).collect();
    let multiple = all.len() > 1;
    for (i, mut f) in all.into_iter().enumerate() {
        if multiple {
            s.remap_pasted_radio_forms(&mut f)?;
            // Insert each item at the end of the last one. Cell paste can overwrite a
            // previous item or insert rows ahead of it. Only the first item meets the text
            // already there (and gets the space it may need); the rest follow each other as copied.
            if i == 0 {
                super::paste::insert_as_is_spaced(s, f)?;
            } else {
                super::paste::insert_as_is(s, f)?;
            }
        } else {
            return paste_clip(s, f);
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
    /// Replacement byte offsets and the source of each captured inline object.
    objects: Vec<(usize, Pos)>,
    identity: bool,
    /// With smart quotes on, the match already is its replacement with the quotes curled the
    /// same kind (a curly apostrophe a typed `'` found): Replace leaves it and doesn't count it.
    pub keep: bool,
    /// The marker sequence the replacement would emit strands or duplicates a control
    /// boundary (or keeps standing a control that can't be edited whose start the match
    /// captured): the match is never applied and never counts toward the limit.
    blocked: bool,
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
    search_matches(s, story, if with_rep { SearchMode::Replace } else { SearchMode::Find })
}

const MAX_MATCHES: usize = 100_000;

enum SearchMode<'a> {
    Find,
    Replace,
    ReplaceAll { editable: Option<&'a [(Pos, Pos)]>, limit: usize },
}

/// Matches advance in document order. Once a region ends too early, it cannot contain
/// any later match. Of the remaining regions, the first starts earliest, even with nesting.
fn in_editable_region(ranges: &mut std::iter::Peekable<std::slice::Iter<'_, (Pos, Pos)>>, a: &Pos, b: &Pos) -> bool {
    while ranges.next_if(|(_, end)| end < b).is_some() {}
    ranges.peek().is_some_and(|(start, _)| start <= a)
}

/// Replace All curls a typed quote by the previous replacement when two matches touch.
/// Single Replace uses the text as it is, since it changes only the selected match (#7307).
fn search_matches(s: &Session, story: StoryRef, mode: SearchMode<'_>) -> Result<Vec<Found>, CmdError> {
    use regex_automata::{Input, meta, util::syntax};
    let with_rep = !matches!(mode, SearchMode::Find);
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
    let mut out: Vec<Found> = Vec::new();
    // The replacements accepted so far in this story, for the Replace All limit: a
    // running count, where the limit check used to recount the matches collected so far.
    let mut accepted = 0usize;
    let mut caps = re.create_captures();
    let mut regions = match mode {
        SearchMode::ReplaceAll { editable, .. } => editable.map(|ranges| ranges.iter().peekable()),
        _ => None,
    };
    // The document cannot change while matches are collected, so the marker sets the
    // blocked judgment reads are gathered once per search, not once per match: gathering
    // them walks the whole story (the permission walk scans every character of every
    // paragraph for object marks), and a search with as many matches as paragraphs
    // would otherwise pay that walk per match.
    let control_ranges = s.doc.control_ranges(story);
    let perm_marks = perm_marks(s, story);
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
                // A protected match neither uses a replacement slot nor changes the text
                // that determines the curl of the next quote.
                if regions.as_mut().is_some_and(|ranges| !in_editable_region(ranges, &a, &b)) {
                    continue;
                }
                let found = hay.get(m.range()).unwrap_or("");
                // A quote curls by the character in front of the match as it will read.
                // A section mark starts a paragraph.
                let before = match last {
                    Some((end, c)) if end == m.start() => c,
                    _ => hay.get(..m.start()).and_then(|t| t.chars().next_back()),
                }
                .filter(|c| *c != find_pattern::SECT_MARK);
                let quotes = if smart { find_pattern::Quotes::Smart { before } } else { find_pattern::Quotes::Straight };
                let mut objects = Vec::new();
                let mut in_place = true;
                let captured = |range| {
                    if opts.regex { regex_capture(&hay, &segs, range) } else { std::borrow::Cow::Borrowed(hay.get(range).unwrap_or("")) }
                };
                let rep = pieces.as_ref().map(|pc| {
                    let group = |n: usize, offset: usize| {
                        let range = caps.get_group(n)?.range();
                        let text = captured(range.clone());
                        for (i, _) in text.match_indices(OBJ) {
                            let source = range.start + i;
                            in_place &= source - m.start() == offset + i;
                            // If `pos_of` ever failed here, the `?` would silently drop this
                            // capture group from the replacement expansion; today it cannot fail.
                            objects.push((offset + i, pos_of(source, false)?));
                        }
                        Some(text.into_owned())
                    };
                    find_pattern::expand(pc, &captured(m.range()), group, &s.clipboard_text, quotes)
                });
                // Equal strings alone cannot tell a swap of two object markers from an identity.
                let same_objects = in_place && rep.is_some() && objects.len() == found.matches(OBJ).count();
                let identity = !objects.is_empty() && same_objects && rep.as_ref() == Some(&find_pattern::as_inserted(&captured(m.range())));
                // Judge the marker sequence the replacement would emit, not the capture
                // alone: a sequence that strands or duplicates a control boundary blocks
                // the match, while a removal taking a whole control is allowed through.
                // Blocked matches are skipped before counting or curling later quotes.
                let blocked = !identity
                    && (control_sequence_blocked(&control_ranges, &a, &b, &objects) || perm_sequence_blocked(&perm_marks, &a, &b, &objects));
                let keep = smart && same_objects && rep.as_deref().is_some_and(|r| find_pattern::already_curled(found, r));
                if let SearchMode::ReplaceAll { limit, .. } = mode {
                    if keep {
                        continue;
                    }
                    if !blocked {
                        // Reject only the first excess edit. Every story is checked before any edits.
                        if accepted >= limit {
                            return Err(CmdError::Failed(format!("Replace All exceeded {limit} replacements per story. No text was changed.")));
                        }
                        last = Some((m.end(), rep.as_deref().and_then(|r| r.chars().next_back()).or(before)));
                    }
                }
                out.push(Found { a, b, rep, keep, objects, identity, blocked });
                accepted += usize::from(!blocked);
                if !matches!(mode, SearchMode::ReplaceAll { .. }) && out.len() >= MAX_MATCHES {
                    return Ok(out);
                }
            }
        }
    }
    Ok(out)
}

/// Whether the marker sequence a match's replacement would produce strands or duplicates
/// a content control boundary, or keeps standing a control that can't be edited whose start
/// the match captured. The sequence judged is the one that lands: the controls open at the
/// match, the fragment's own markers once balanced (only complete pairs survive), the
/// markers the deletion preserves from controls straddling the match, and the closings of
/// the controls still open afterwards. A removal that takes a whole control — neither of
/// its markers lands — is permitted.
fn control_sequence_blocked(ranges: &[wordcraft_doc::ControlRange], a: &Pos, b: &Pos, objects: &[(usize, Pos)]) -> bool {
    if ranges.is_empty() {
        return false;
    }
    // The ranges the match overlaps: a marker of theirs inside it, or the control open across it.
    let involved: Vec<usize> = (0..ranges.len()).filter(|&i| ranges[i].start < *b && ranges[i].end >= *a).collect();
    if involved.is_empty() {
        return false;
    }
    let marker: std::collections::HashMap<Pos, (usize, bool)> =
        involved.iter().flat_map(|&i| [(ranges[i].start.clone(), (i, true)), (ranges[i].end.clone(), (i, false))]).collect();
    let captured: std::collections::HashSet<Pos> = objects.iter().map(|(_, pos)| pos.clone()).collect();
    // The fragment's markers, deduplicated by source as the fragment builder does, then
    // balanced within the fragment: only markers forming complete pairs land.
    let mut emitted: Vec<(usize, bool)> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for (_, pos) in objects {
        if seen.insert(pos.clone())
            && let Some(&m) = marker.get(pos)
        {
            emitted.push(m);
        }
    }
    let mut stack: Vec<usize> = Vec::new();
    let mut paired = vec![false; emitted.len()];
    for (i, &(_, is_start)) in emitted.iter().enumerate() {
        if is_start {
            stack.push(i);
        } else if let Some(j) = stack.pop() {
            paired[i] = true;
            paired[j] = true;
        }
    }
    let emitted: Vec<(usize, bool)> = emitted.into_iter().zip(paired).filter(|(_, p)| *p).map(|(e, _)| e).collect();
    let mut seq: Vec<(usize, bool)> = Vec::new();
    // Controls open at the match come first, outermost first (ranges are in document order).
    for &i in &involved {
        if ranges[i].start < *a {
            seq.push((i, true));
        }
    }
    seq.extend(emitted);
    // Markers the deletion preserves from controls straddling the match land after the
    // inserted fragment, in document order.
    let mut preserved: Vec<(Pos, usize, bool)> = Vec::new();
    for &i in &involved {
        let r = &ranges[i];
        if r.start < *a && r.end >= *a && r.end < *b {
            preserved.push((r.end.clone(), i, false));
        }
        if r.start >= *a && r.start < *b && r.end >= *b {
            preserved.push((r.start.clone(), i, true));
        }
    }
    preserved.sort();
    seq.extend(preserved.iter().map(|&(_, i, is_start)| (i, is_start)));
    // The closings of the controls whose start landed and whose end stands after the match.
    let mut tails: Vec<(Pos, usize)> = Vec::new();
    for &i in &involved {
        let r = &ranges[i];
        if r.end >= *b && seq.iter().any(|&(j, is_start)| j == i && is_start) && !seq.iter().any(|&(j, is_start)| j == i && !is_start) {
            tails.push((r.end.clone(), i));
        }
    }
    tails.sort();
    seq.extend(tails.iter().map(|&(_, i)| (i, false)));
    // Walk the landed sequence as one stack: an end that doesn't close the innermost open
    // start strands a boundary, a start landed twice duplicates one, and a start left open
    // at the end is stranded.
    let mut open: Vec<usize> = Vec::new();
    let mut landed_start = vec![false; ranges.len()];
    let mut landed_end = vec![false; ranges.len()];
    for (i, is_start) in seq {
        if is_start {
            if landed_start[i] {
                return true;
            }
            landed_start[i] = true;
            open.push(i);
        } else {
            landed_end[i] = true;
            if open.last() != Some(&i) {
                return true;
            }
            open.pop();
        }
    }
    if !open.is_empty() {
        return true;
    }
    // A control that can't be edited whose start the match captured stays blocked while
    // the replacement leaves the control standing; taking it whole is permitted.
    involved.iter().any(|&i| {
        let r = &ranges[i];
        !r.control.lock.can_edit() && captured.contains(&r.start) && landed_start[i] && landed_end[i]
    })
}

/// The permission markers of the story, in document order: (position, id, is_start).
fn perm_marks(s: &Session, story: StoryRef) -> Vec<(Pos, u32, bool)> {
    use wordcraft_doc::InlineObject;
    let mut marks: Vec<(Pos, u32, bool)> = Vec::new();
    for path in s.doc.para_paths(story) {
        let Some(p) = s.doc.para(story, &path) else { continue };
        for (off, o) in p.objects_with_offsets() {
            match o {
                InlineObject::PermStart { id, .. } => marks.push((Pos { story, path: path.clone(), off }, *id, true)),
                InlineObject::PermEnd { id } => marks.push((Pos { story, path: path.clone(), off }, *id, false)),
                _ => {}
            }
        }
    }
    marks
}

/// Whether the marker sequence a match's replacement would land strands a range-permission
/// (Restrict Editing exception) start that stands outside the match. Fragment balancing
/// judges permission markers within the fragment alone: an end captured without its start
/// is dropped there, which is right for the copy — but when the end's own start stands
/// before the match and survives it, dropping the end leaves that start open, and an open
/// start runs to the end of the story, widening the exception it was captured from. Judge
/// the landed sequence in document context, as for controls: the match is blocked when a
/// start that was closed before it would land unclosed, or closed only by a later end.
fn perm_sequence_blocked(marks: &[(Pos, u32, bool)], a: &Pos, b: &Pos, objects: &[(usize, Pos)]) -> bool {
    if marks.is_empty() {
        return false;
    }
    // Pair a marker sequence (indices into `marks`) the way Document::perm_ranges does —
    // an end closes the latest open start of its id — returning, per slot holding a start,
    // the slot of its end.
    let pair = |seq: &[usize]| -> Vec<Option<usize>> {
        let mut open: std::collections::HashMap<u32, Vec<usize>> = std::collections::HashMap::new();
        let mut ends: Vec<Option<usize>> = vec![None; seq.len()];
        for (slot, &mi) in seq.iter().enumerate() {
            let (_, id, is_start) = marks[mi];
            if is_start {
                open.entry(id).or_default().push(slot);
            } else if let Some(start_slot) = open.get_mut(&id).and_then(Vec::pop) {
                ends[start_slot] = Some(slot);
            }
        }
        ends
    };
    let all: Vec<usize> = (0..marks.len()).collect();
    let orig_ends = pair(&all);
    // The fragment's permission markers, balanced within the fragment the way
    // balance_perm_markers leaves them: only markers forming complete pairs land.
    let captured: Vec<usize> = objects.iter().filter_map(|(_, pos)| marks.iter().position(|(p, _, _)| p == pos)).collect();
    let cap_ends = pair(&captured);
    let mut paired = vec![false; captured.len()];
    for (slot, end) in cap_ends.iter().enumerate() {
        if let Some(e) = end {
            paired[slot] = true;
            paired[*e] = true;
        }
    }
    let survivors: Vec<usize> = captured.iter().zip(&paired).filter(|(_, p)| **p).map(|(mi, _)| *mi).collect();
    // The landed sequence: markers before the match, the fragment's survivors, markers
    // from the match's end on. Markers the match takes and the fragment does not land
    // are gone.
    let mut landed: Vec<usize> = Vec::new();
    landed.extend((0..marks.len()).filter(|&mi| marks[mi].0 < *a));
    landed.extend(survivors);
    landed.extend((0..marks.len()).filter(|&mi| marks[mi].0 >= *b));
    let landed_ends = pair(&landed);
    // A start that was closed before the match and still stands is harmed when it lands
    // unclosed, or closed by an end that stood later than its own.
    for (mi, orig_end) in orig_ends.iter().enumerate() {
        let Some(orig_end) = orig_end else { continue };
        if !marks[mi].2 {
            continue;
        }
        let Some(slot) = landed.iter().position(|&m| m == mi) else { continue };
        match landed_ends[slot] {
            None => return true,
            Some(e) if landed[e] > *orig_end => return true,
            _ => {}
        }
    }
    false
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
    validate_search_params(s, v, false)?;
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
        s.pending = None;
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
        s.pending = None;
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
    validate_search_params(s, v, true)?;
    read_opts(s, v);
    let story = s.sel.focus.story;
    let results = search_full(s, story, true)?;
    let (a, b) = s.sel.ordered();
    // Replace the current match if selected, then move to the next. The result says which
    // happened (#6877): a first call that only selects a match reads as `replaced: 0`.
    let mut replaced = 0;
    // A match already curled as the replacement would curl it is left as it is (#7307).
    if let Some(f) = results.into_iter().find(|f| f.a == a && f.b == b && !f.keep && !f.blocked) {
        let rep = f.rep.as_deref().unwrap_or_default();
        let spanned = if !s.doc.settings.track_changes { capture_spanned_para_state(&s.doc, &f.a, &f.b) } else { Vec::new() };
        let parts_count = rep.split(['\r', '\u{2029}']).count();
        paste_replacement(s, &f)?;
        restore_spanned_para_state(&mut s.doc, &f.a, parts_count, &spanned);
        if parts_count > 1 && spanned.len() > 1 {
            direct_new_paras(s, &f.a);
        }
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

const SEARCH_STR_PARAMS: &[&str] = &["text", "with"];
const SEARCH_BOOL_PARAMS: &[&str] =
    &["matchCase", "wholeWord", "regex", "wildcards", "special", "matchPrefix", "matchSuffix", "ignorePunct", "ignoreSpace"];

/// Validate search options before mutating retained search state or the document. `null`
/// parameters or values count as absent, matching `p::props` and `read_opts`.
fn validate_search_params(s: &Session, v: &Value, requires_query: bool) -> Result<(), CmdError> {
    let empty = serde_json::Map::new();
    let params = if v.is_null() { &empty } else { v.as_object().ok_or_else(|| CmdError::Params("parameters must be an object".into()))? };
    for (key, value) in params {
        if value.is_null() {
            continue;
        }
        if SEARCH_STR_PARAMS.contains(&key.as_str()) {
            if !value.is_string() {
                return Err(CmdError::Params(format!("`{key}` must be a string")));
            }
        } else if SEARCH_BOOL_PARAMS.contains(&key.as_str()) && !value.is_boolean() {
            return Err(CmdError::Params(format!("`{key}` must be a boolean")));
        }
    }
    // Both replacement commands need a query (given or retained). Keep the established error
    // for a missing query even when the caller supplied a misspelled field instead.
    if requires_query {
        need_query(s, v)?;
    }
    if let Some(key) = params.keys().find(|key| {
        let k = key.as_str();
        !SEARCH_STR_PARAMS.contains(&k) && !SEARCH_BOOL_PARAMS.contains(&k)
    }) {
        return Err(CmdError::Params(format!("unknown parameter `{key}`")));
    }
    Ok(())
}

/// Every match in every story replaced (wherever the caret is), last first so earlier positions
/// stay valid (one undo step). A `\r` in the replacement (`^p`) splits the paragraph. Locked
/// content in any story stops it before anything changes.
fn replace_all(s: &mut Session, v: &Value, limit: usize) -> CmdResult {
    validate_search_params(s, v, true)?;
    read_opts(s, v);
    let mut found = Vec::new();
    // A protected document only lets the editable regions change: matches elsewhere (in a header,
    // say) stay as they are, so they don't make the whole command fail.
    let mut editable = super::protect::editable_ranges(s);
    if let Some(ranges) = &mut editable {
        // Form controls arrive in closing order. Check each region once, in opening order.
        ranges.sort_unstable();
    }
    for story in replace_stories(s) {
        let regions = editable.as_deref().map(|ranges| &ranges[ranges.partition_point(|(start, _)| start.story < story)..]);
        let results = search_matches(s, story, SearchMode::ReplaceAll { editable: regions, limit })?;
        if results.is_empty() {
            continue;
        }
        super::controls::check_deletions(s, story, results.iter().filter(|f| !f.identity).map(|f| (&f.a, &f.b)))?;
        found.push(results);
    }
    let n: usize = found.iter().flat_map(|v| v.iter()).filter(|f| !f.blocked).count();
    let saved_sel = s.sel.clone();
    // Formatting that waits at the caret is for typing there: the replacements go in without it.
    let waiting = (s.pending.take(), s.pending_at.take());
    let orig_story = saved_sel.focus.story;
    let mut orig_story_sel = None;
    // The main text comes last, so under Track Changes keep the selection from the caret's own
    // story (or restore the saved selection if that story had no match, #9063 / #9186).
    for results in found.into_iter().rev() {
        let is_orig = results[0].a.story == orig_story;
        let changed = results.iter().any(|f| !f.identity && !f.blocked);
        replace_found(s, results)?;
        if s.doc.settings.track_changes && is_orig && changed {
            orig_story_sel = Some(s.sel.clone());
        }
    }
    // It waits on unless the caret has gone to a replacement, even one that ends at its old offset.
    if orig_story_sel.is_none() {
        (s.pending, s.pending_at) = waiting;
    }
    if s.doc.settings.track_changes {
        s.sel = orig_story_sel.unwrap_or(saved_sel);
    } else {
        // The selection has gone along with its text (`keep_place`), and what belongs to it follows:
        // whole cells that are selected, and formatting that Backspace carried over to the caret.
        if let Some(crate::ColumnBlock { sel, cells: Some(cells), .. }) = &mut s.column {
            *sel = s.sel.clone();
            // The table may have moved down or up. The path of its first selected cell starts with its own.
            cells.table.0.iter_mut().zip(&sel.anchor.path.0).for_each(|(i, now)| *i = *now);
        }
        if s.pending_at.is_some() {
            s.pending_at = Some(s.sel.focus.clone());
        }
    }
    s.status = format!("All done. We made {n} replacements.");
    Ok(json!({"replaced": n}))
}

/// Only markers contributed by captures have a source. Literal markers and clipboard
/// text still pass through Paragraph::insert_text, which discards bare markers.
fn replacement_fragment(s: &Session, f: &Found, props: &wordcraft_doc::CharProps) -> Result<Fragment, CmdError> {
    use wordcraft_doc::{Block, InlineObject, Paragraph};

    // Keep the copied media and linked stories while assembling the replacement blocks.
    let mut fragment = s.doc.copy_range(&f.a, &f.b);
    fragment.source = Some(s.document_id());
    fragment.blocks.clear();
    let destination = s.doc.para_at(&f.a);
    let mut sources = std::collections::HashMap::new();
    let mut seen = std::collections::HashSet::new();
    let mut objects = f.objects.iter().peekable();
    let text = f.rep.as_deref().unwrap_or_default();
    let mut start = 0;
    // Whether content already stands before the replacement paragraphs — the
    // destination text before the match, or an earlier replacement paragraph: the drop cap
    // follows the split position, not the paragraph index (see split_paragraph, which
    // clears the tail's cap only when the split is past offset zero).
    let mut content_before = destination.is_some() && f.a.off > 0;
    for (index, (end, separator)) in text.match_indices(['\r', '\u{2029}']).chain(std::iter::once((text.len(), ""))).enumerate() {
        let part = &text[start..end];
        let mut p = Paragraph::new();
        if let Some(dest) = destination {
            p.props.clone_from(&dest.props);
            p.mark.clone_from(&dest.mark);
        }
        if index > 0 && content_before {
            // A split past offset zero clears the drop cap from every paragraph that
            // follows, and a later empty paragraph does not bring it back. The first
            // fragment paragraph keeps the destination properties: the paste path
            // copies them onto the paragraph holding the text before the match, and
            // that paragraph is the one the drop cap belongs to.
            p.props.drop_cap = None;
            p.props.drop_cap_margin = None;
            p.props.drop_cap_distance = None;
            p.props.drop_cap_font = None;
        }
        let mut from = 0;
        while let Some((offset, pos)) = objects.next_if(|(off, _)| *off < end) {
            let off = offset - start;
            p.insert_text(p.len(), &part[from..off], props)?;
            from = off + OBJ.len_utf8();
            let Some(src) = s.doc.para_at(pos) else { continue };
            let by_offset = sources.entry(&pos.path).or_insert_with(|| src.objects_with_offsets().collect::<std::collections::HashMap<_, _>>());
            let Some(&obj) = by_offset.get(&pos.off) else { continue };
            if matches!(
                obj,
                InlineObject::NoteRef { .. }
                    | InlineObject::BookmarkStart { .. }
                    | InlineObject::BookmarkEnd { .. }
                    | InlineObject::CommentStart { .. }
                    | InlineObject::CommentEnd { .. }
                    | InlineObject::ControlStart { .. }
                    | InlineObject::ControlEnd
            ) && !seen.insert(pos)
            {
                continue;
            }
            p.insert_object(p.len(), obj.clone(), src.props_of_char(pos.off))?;
        }
        p.insert_text(p.len(), &part[from..], props)?;
        if !p.text.is_empty() || !p.objects.is_empty() {
            content_before = true;
        }
        start = end + separator.len();
        fragment.blocks.push(Block::Para(p));
    }
    wordcraft_doc::control::balance_blocks(&mut fragment.blocks);
    balance_perm_markers(&mut fragment);
    Ok(fragment)
}

/// Range-permission (Restrict Editing exception) markers in a replacement fragment are
/// balanced across the fragment, the way Document pairs them: a PermEnd closes the latest
/// open PermStart of its id, an end with nothing open is dropped, and a start left open is
/// dropped — a pair is emitted whole and in order, or not at all. Left alone, an unmatched
/// start runs to the end of the story and widens the exception it was captured from, and a
/// reordered end before its start does the same.
fn balance_perm_markers(fragment: &mut Fragment) {
    use wordcraft_doc::{Block, InlineObject};
    let mut open: std::collections::HashMap<u32, Vec<(usize, usize)>> = std::collections::HashMap::new();
    let mut drop: Vec<(usize, usize)> = Vec::new();
    for (bi, block) in fragment.blocks.iter().enumerate() {
        let Block::Para(p) = block else { continue };
        for (off, obj) in p.objects_with_offsets() {
            match obj {
                InlineObject::PermStart { id, .. } => open.entry(*id).or_default().push((bi, off)),
                InlineObject::PermEnd { id } if open.get_mut(id).and_then(Vec::pop).is_none() => drop.push((bi, off)),
                InlineObject::PermEnd { .. } => {}
                _ => {}
            }
        }
    }
    drop.extend(open.into_values().flatten());
    // Delete from the end of the fragment backwards so earlier offsets stay valid.
    drop.sort_unstable_by(|x, y| y.cmp(x));
    for (bi, off) in drop {
        if let Some(Block::Para(p)) = fragment.blocks.get_mut(bi) {
            let _ = p.delete(off, off + OBJ.len_utf8());
        }
    }
}

fn paste_replacement(s: &mut Session, f: &Found) -> Result<(), CmdError> {
    if f.identity {
        s.sel = Selection::caret(f.b.clone());
        return Ok(());
    }
    if f.objects.is_empty() {
        return super::paste_text(s, f.rep.as_deref().unwrap_or_default());
    }
    let mut props = s.typing_props().without_symbol();
    props.ins = None;
    props.del = None;
    props.fmt_change = None;
    let fragment = replacement_fragment(s, f, &props)?;
    super::paste::insert_as_is(s, fragment)
}

/// Captures `(props, mark)` for every paragraph in the same container from `a` through `b`
/// when `a` and `b` span multiple paragraphs.
fn capture_spanned_para_state(doc: &wordcraft_doc::Document, a: &Pos, b: &Pos) -> Vec<(wordcraft_doc::ParaProps, wordcraft_doc::CharProps)> {
    if a.story != b.story || a.path == b.path || a.path.0.len() != b.path.0.len() {
        return Vec::new();
    }
    let Some((&i0, prefix_a)) = a.path.0.split_last() else { return Vec::new() };
    let Some((&im, prefix_b)) = b.path.0.split_last() else { return Vec::new() };
    if prefix_a != prefix_b || im <= i0 {
        return Vec::new();
    }
    (i0..=im)
        .filter_map(|idx| {
            let mut path = prefix_a.to_vec();
            path.push(idx);
            let p = doc.para_at(&Pos { story: a.story, path: wordcraft_doc::Path(path), off: 0 })?;
            Some((p.props.clone(), p.mark.clone()))
        })
        .collect()
}

/// Reapplies captured `(props, mark)` from `spanned` to the `parts_count` paragraphs created
/// starting at `start` when a cross-paragraph match is replaced with `parts_count > 1` parts.
fn restore_spanned_para_state(
    doc: &mut wordcraft_doc::Document,
    start: &Pos,
    parts_count: usize,
    spanned: &[(wordcraft_doc::ParaProps, wordcraft_doc::CharProps)],
) {
    if parts_count <= 1 || spanned.len() <= 1 {
        return;
    }
    let Some((&i0, prefix)) = start.path.0.split_last() else { return };
    for k in 0..parts_count {
        let src = if k == parts_count - 1 { &spanned[spanned.len() - 1] } else { spanned.get(k).unwrap_or(&spanned[spanned.len() - 1]) };
        let mut path = prefix.to_vec();
        path.push(i0.saturating_add(k as u32));
        if let Ok(p) = doc.para_mut(start.story, &wordcraft_doc::Path(path)) {
            p.props = src.0.clone();
            p.mark = src.1.clone();
            p.touch();
        }
    }
}

/// The properties put back over a replacement from `start` to the caret also undo the direction
/// [`super::paste_text`] took from its letters (#12279). Give it again to the paragraphs that have
/// no other letters and no direction of their own.
fn direct_new_paras(s: &mut Session, start: &Pos) {
    let end = s.sel.focus.clone();
    let letters = |text: Option<&str>| text.is_some_and(|t| t.chars().any(char::is_alphabetic));
    for i in start.path.last()..=end.path.last() {
        let path = start.path.with_last(i);
        let Some(p) = s.doc.para(start.story, &path) else { continue };
        let kept = (path == start.path && letters(p.text.get(..start.off))) || (path == end.path && letters(p.text.get(end.off..)));
        if !kept
            && super::no_direction_set(s, p)
            && wordcraft_doc::bidi::first_strong_is_rtl(&p.text)
            && let Ok(p) = s.doc.para_mut(start.story, &path)
        {
            p.props.bidi = Some(true);
            p.touch();
        }
    }
}

/// Replace the matches of one story, last first.
fn replace_found(s: &mut Session, results: Vec<Found>) -> Result<(), CmdError> {
    for f in results.into_iter().rev() {
        if f.identity || f.blocked {
            continue;
        }
        if s.doc.settings.track_changes {
            // Same path as a single replace, so the change is a reviewable revision.
            s.sel = Selection { anchor: f.a.clone(), focus: f.b.clone() };
            paste_replacement(s, &f)?;
            continue;
        }
        let (a, b) = (&f.a, &f.b);
        // Replacing a symbol gives the new text the symbol's formatting, not its own font.
        // The generated text is new: it also drops the matched character's revision marks and
        // tracked format change, as a single replace does in paste_replacement.
        let mut props = s.doc.para_at(a).map(|p| p.props_of_char(a.off).clone().without_symbol()).unwrap_or_default();
        props.ins = None;
        props.del = None;
        props.fmt_change = None;
        let len = s.doc.para_at(b).map_or(0, |p| p.len());
        if !f.objects.is_empty() {
            // The fragment's paragraphs all start from the match-start paragraph's
            // props, so a cross-paragraph match takes the same spanned-paragraph
            // capture/restore as the plain path below (and single Replace): the
            // last paragraph the fragment creates is the following paragraph,
            // with its own props and mark.
            let fragment = replacement_fragment(s, &f, &props)?;
            let spanned = capture_spanned_para_state(&s.doc, a, b);
            let parts_count = fragment.blocks.iter().filter(|block| matches!(block, wordcraft_doc::Block::Para(_))).count();
            let at = s.doc.delete_range(a, b)?;
            let end = s.doc.insert_fragment_linked(&at, &fragment)?;
            restore_spanned_para_state(&mut s.doc, a, parts_count, &spanned);
            keep_place(s, a, b, len, &end);
            continue;
        }
        let spanned = capture_spanned_para_state(&s.doc, a, b);
        let with = f.rep.unwrap_or_default();
        let mut at = s.doc.delete_range(a, b)?;
        let parts: Vec<&str> = with.split(['\r', '\u{2029}']).collect();
        let parts_count = parts.len();
        for (k, part) in parts.into_iter().enumerate() {
            if k > 0 {
                at = s.doc.split_paragraph(&at)?;
            }
            if !part.is_empty() {
                at = s.doc.insert_text(&at, part, &props)?;
            }
        }
        restore_spanned_para_state(&mut s.doc, a, parts_count, &spanned);
        keep_place(s, a, b, len, &at);
    }
    Ok(())
}

/// Keep the caret and the other end of a selection at their text (#11901), now that the text from `a` to
/// `b` has given way to new text that ends at `at`. An end that was inside it goes behind the new text.
/// One that was behind it stays as far from the end of its paragraph, which was `len` long: counted from
/// `at`, it would miss the marks of a content control that can remain there.
fn keep_place(s: &mut Session, a: &Pos, b: &Pos, len: usize, at: &Pos) {
    let new_len = s.doc.para_at(at).map_or(0, |p| p.len());
    let container = b.path.parent();
    for end in [&mut s.sel.anchor, &mut s.sel.focus] {
        if end.story != a.story || *end <= *a {
            continue;
        }
        if *end < *b {
            *end = at.clone();
        } else if end.path == b.path {
            *end = Pos { off: (end.off + new_len).saturating_sub(len), ..at.clone() };
        } else if end.path.0.starts_with(container)
            && let Some(block) = end.path.0.get_mut(container.len())
        {
            // In a later block: the new text can have more or fewer paragraphs than the old.
            *block = (*block as usize + at.path.last()).saturating_sub(b.path.last()) as u32;
        }
    }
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
mod replace_all_tests {
    use super::*;
    use wordcraft_doc::Document;

    #[test]
    fn skipped_matches_do_not_curl_the_next_replacement() {
        let mut s = Session::new(Document::from_text("xxxx"));
        s.find.query = "x".into();
        s.find.replace = "'".into();
        let regions = [(Pos::body(0, 1), Pos::body(0, 2)), (Pos::body(0, 3), Pos::body(0, 4))];
        let mode = SearchMode::ReplaceAll { editable: Some(&regions), limit: 2 };
        let matches = search_matches(&s, StoryRef::Body, mode).unwrap();
        assert_eq!(matches.len(), 2);
        // Each editable x follows an unchanged x, so both apostrophes close.
        assert!(matches.iter().all(|m| m.rep.as_deref() == Some("’")));
    }

    #[test]
    fn replace_all_accepts_the_limit_per_story_and_skips_already_curled_matches() {
        let mut s = Session::new(Document::from_text("it’s don't"));
        let header = s.run("insert.header", &json!({"text": "can't"})).unwrap()["story"].as_u64().unwrap() as u32;
        let result = replace_all(&mut s, &json!({"text": "'", "with": "'"}), 1).unwrap();
        assert_eq!(result["replaced"], 2);
        assert_eq!(s.doc.plain_text(StoryRef::Body), "it’s don’t");
        assert_eq!(s.doc.plain_text(StoryRef::Part(header)), "can’t");
    }

    #[test]
    fn replace_all_refuses_an_excess_match_in_a_later_story_before_editing() {
        let mut s = Session::new(Document::from_text("x"));
        s.run("insert.header", &json!({"text": "xxx"})).unwrap();
        let before = s.doc.clone();
        let selection = s.sel.clone();
        // Call the command directly so session rollback cannot hide a partial edit.
        let err = replace_all(&mut s, &json!({"text": "x", "with": "y"}), 2).unwrap_err();
        assert!(err.to_string().contains("per story"), "{err}");
        assert_eq!(s.doc, before);
        assert_eq!(s.sel, selection);
    }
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
}
