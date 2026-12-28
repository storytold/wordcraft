//! Column (block) selection: Alt+drag, or Ctrl+Shift+F8 then the arrow keys, selects the same
//! horizontal range on a run of lines. Copy and Cut take one line per block row, Delete /
//! Backspace remove just the block, character formatting applies to each row's piece, paragraph
//! formatting to the paragraphs it touches. Typing or pasting first deletes the block; any other
//! edit collapses it to its top-left corner. Any ordinary caret move or selection drops it.
//! Whole table cells that aren't one run of the text (part of a column, `CellRange`) are a block
//! of their paragraphs: edits and formatting go cell by cell; table commands take the cells.
//! Extending the selection from one cell into another (Shift+arrows, Shift+click, a drag) makes
//! such cells, as in Word (`table::extend_selection`).

use serde_json::{Value, json};
use wordcraft_doc::edit::Fragment;
use wordcraft_doc::props::CharProps;
use wordcraft_doc::{Block, Paragraph, Pos};
use wordcraft_layout::hit::ColumnSelection;

use super::{parse_pos, pos_json};
use crate::{CmdError, CmdResult, ColumnBlock, CommandSpec, Selection, Session, p};

/// Most lines a block covers (hostile params: a block over a huge document).
const MAX_LINES: usize = 100_000;

pub fn specs() -> Vec<CommandSpec> {
    vec![
        CommandSpec::new("select.column", "Column Selection", "Editing › Selection", select_column)
            .key("Mod+Shift+F8")
            .params(
                r#"{"anchor": Pos, "focus": Pos} | {"from": {"page": n, "x": pt, "y": pt}, "to": {"page": n, "x": pt, "y": pt}, "story"?: StoryRef} | {"on"?: bool} (no corners: toggle column selection mode, where the arrow keys extend the block)"#,
            )
            .pure(),
    ]
}

/// Result: the corners, each block row's text and whether column mode is on.
fn result(s: &Session) -> CmdResult {
    let rows: Vec<String> = s.column_segments().map(|segs| segs.iter().map(|(a, b)| row_text(s, a, b)).collect()).unwrap_or_default();
    Ok(json!({"anchor": pos_json(&s.sel.anchor), "focus": pos_json(&s.sel.focus), "rows": rows, "columnMode": s.column_mode}))
}

fn row_text(s: &Session, a: &Pos, b: &Pos) -> String {
    let (a, b) = (s.doc.clamp(a), s.doc.clamp(b));
    if a.path != b.path || a.story != b.story {
        return String::new();
    }
    s.doc.para_at(&a).and_then(|p| p.text.get(a.off.min(b.off)..b.off.max(a.off))).map(str::to_string).unwrap_or_default()
}

/// `{"page": n, "x": pt, "y": pt}`.
fn point(v: &Value, name: &str) -> Result<(usize, f32, f32), CmdError> {
    match (p::u64(v, "page"), p::f32(v, "x"), p::f32(v, "y")) {
        (Some(pg), Some(x), Some(y)) => Ok((usize::try_from(pg).unwrap_or(usize::MAX), x, y)),
        _ => Err(CmdError::Params(format!("`{name}` needs `page`, `x` and `y`"))),
    }
}

fn select_column(s: &mut Session, v: &Value) -> CmdResult {
    if let (Some(av), Some(fv)) = (v.get("anchor"), v.get("focus")) {
        let a = parse_pos(av).ok_or_else(|| CmdError::Params("bad `anchor`".into()))?;
        let b = parse_pos(fv).ok_or_else(|| CmdError::Params("bad `focus`".into()))?;
        let (a, b) = (s.doc.clamp(&a), s.doc.clamp(&b));
        if a.story != b.story {
            return Err(CmdError::Params("`anchor` and `focus` must be in the same story".into()));
        }
        let l = s.layout();
        let xa = l.caret_on(&a, s.page_hint).map(|c| c.x).ok_or_else(|| CmdError::Failed("`anchor` isn't laid out".into()))?;
        let xb = l.caret_on(&b, s.page_hint).map(|c| c.x).ok_or_else(|| CmdError::Failed("`focus` isn't laid out".into()))?;
        make(s, a, b, xa, xb);
        return result(s);
    }
    if let (Some(fv), Some(tv)) = (v.get("from"), v.get("to")) {
        let (fp, fx, fy) = point(fv, "from")?;
        let (tp, tx, ty) = point(tv, "to")?;
        let story = super::story_param(s, v);
        let l = s.layout();
        let a = l.hit(fp, fx, fy, story).ok_or_else(|| CmdError::Params("no text at `from`".into()))?;
        let b = l.hit(tp, tx, ty, story).ok_or_else(|| CmdError::Params("no text at `to`".into()))?;
        s.page_hint = tp;
        make(s, a, b, fx, tx);
        return result(s);
    }
    // Ctrl+Shift+F8: toggle the mode; the block starts at the caret.
    let on = p::bool(v, "on").unwrap_or(!s.column_mode);
    s.column_mode = on;
    if on {
        let f = s.sel.focus.clone();
        let x = s.layout().caret_on(&f, s.page_hint).map(|c| c.x).unwrap_or(0.0);
        make(s, f.clone(), f, x, x);
        s.status = "Column selection: the arrow keys extend the block, Esc ends it".into();
    } else {
        s.status.clear();
    }
    result(s)
}

/// Make the block between corners `a` and `b` whose page x are `xa` and `xb`.
fn make(s: &mut Session, a: Pos, b: Pos, xa: f32, xb: f32) {
    let (xa, xb) = (if xa.is_finite() { xa } else { 0.0 }, if xb.is_finite() { xb } else { 0.0 });
    let (left, right) = (xa.min(xb), xa.max(xb));
    let l = s.layout();
    let segments = l.column_segments(&s.doc, ColumnSelection { start: &a, end: &b, left, right, page_hint: s.page_hint, max_lines: MAX_LINES });
    s.sel = Selection { anchor: a, focus: b };
    s.column = Some(ColumnBlock { sel: s.sel.clone(), anchor_x: xa, focus_x: xb, segments, cells: None, table_paragraphs: false });
    s.pending = None;
}

/// Column mode: the caret moved to `to`; grow the block to it (keeping the goal column on
/// Up/Down).
fn extend_to(s: &mut Session, to: Pos) {
    let Some(block) = s.column.clone() else { return };
    let x = match s.goal_x {
        Some(gx) => gx,
        None => s.layout().caret_on(&to, s.page_hint).map(|c| c.x).unwrap_or(block.focus_x),
    };
    make(s, block.sel.anchor, to, block.anchor_x, x);
}

/// Run a command with the column block in mind (called by `Session::run` for every command).
pub(crate) fn dispatch(s: &mut Session, id: &str, mutates: bool, run: fn(&mut Session, &Value) -> CmdResult, v: &Value) -> CmdResult {
    // A block the selection has moved away from is gone.
    if s.column.as_ref().is_some_and(|c| c.sel != s.sel) {
        s.column = None;
        s.column_mode = false;
    }
    // Placing the caret ends a block even where its corners are (a selected empty cell's are
    // the same place).
    if matches!(id, "caret.set" | "select.collapse") {
        s.column = None;
    }
    if s.column_mode && id.starts_with("caret.") && id != "caret.set" {
        let mut params = v.clone();
        match params.as_object_mut() {
            Some(o) => {
                o.insert("extend".into(), Value::Bool(true));
            }
            None => params = json!({"extend": true}),
        }
        run(s, &params)?;
        let to = s.sel.focus.clone();
        extend_to(s, to);
        return result(s);
    }
    if matches!(id, "caret.set" | "select.collapse") || (mutates && !id.starts_with("format.") && !id.starts_with("para.")) {
        s.column_mode = false;
    }
    // Extending the selection (Shift+arrows, Shift+click, a drag) goes on from where it really
    // runs, then takes whole cells or rows the way Word does around tables.
    if id.starts_with("caret.") && p::bool(v, "extend") == Some(true) {
        let shown = s.sel.clone();
        let cells = s.cell_range().cloned();
        s.sel = s.sel_ends().clone();
        let ends = s.sel.clone();
        if let Err(e) = run(s, v) {
            s.sel = shown;
            return Err(e);
        }
        let to = s.sel.focus.clone();
        // Shift+Right out of a cell takes the cell alone first.
        if !(matches!(id, "caret.right" | "caret.left") && super::table::select_cell_first(s, &ends, &to, cells.as_ref())) {
            super::table::extend_selection(s, to);
        }
        return super::sel_result(s);
    }
    // Backspace over whole rows, whole columns or the whole table deletes them, as in Word
    // (Delete only clears them, as for any other cells).
    if id == "text.backspace"
        && let Some(r) = super::table::backspace_cells(s)
    {
        return r;
    }
    // Delete (and Backspace that doesn't delete them) empties whole cells to one paragraph each,
    // as in Word (#2802).
    if matches!(id, "text.delete" | "text.backspace" | "text.deleteWordBack" | "text.deleteWordForward")
        && let Some(r) = super::table::clear_cells(s)
    {
        return r;
    }
    let Some(segs) = s.column_segments().map(<[(Pos, Pos)]>::to_vec) else { return run(s, v) };
    let cells = s.cell_range().is_some();
    match id {
        // Whole cells: table commands take the rectangle between the corners, and Tab moves on
        // from it without clearing it, as in Word.
        _ if cells && (id.starts_with("table.") || matches!(id, "text.tab" | "text.backTab")) => run(s, v),
        // Copy and Cut of whole cells take a table of them (#1744).
        "edit.copy" | "edit.cut" if cells => run(s, v),
        // Paste can lay a copied table over the selected cells. Let it inspect the selection
        // before the ordinary column replacement deletes it.
        "edit.paste" if cells => run(s, v),
        "edit.copy" => copy(s, &segs),
        "edit.cut" => {
            let r = copy(s, &segs)?;
            delete(s, &segs)?;
            Ok(r)
        }
        "text.delete" | "text.backspace" | "text.deleteWordBack" | "text.deleteWordForward" => {
            // Column deletion cannot remove a selected paragraph mark: deleting the text would
            // leave the marks and clear the selection. Refuse just as Cut does, until column
            // deletion supports marks (#10123 round-7 review).
            if super::edit::style_column_has_mark(s) {
                return Err(CmdError::Disabled("the selected mark cannot be deleted; copy is still available".into()));
            }
            delete(s, &segs)?;
            super::sel_result(s)
        }
        "format.changeCase" => per_row(s, run, v, &segs, EmptyCellFormat::Skip),
        "format.clear" => per_row(s, run, v, &segs, EmptyCellFormat::Clear),
        "format.resetChar" => per_row(s, run, v, &segs, EmptyCellFormat::Reset),
        // These ribbon delegates call a `para.*` command with `run_joined`, so they depend on the
        // full table-paragraph selection and column state surviving into that delegate. The
        // generic mutating fallback below would collapse to one segment and clear column, changing
        // only the first cell. Keep the pass-through for them; unrelated mutating commands still
        // collapse (#10127 review, outside-diff).
        _ if id.starts_with("format.") || id.starts_with("para.") || id == "select.column"
            || matches!(id, "outline.promote" | "outline.demote") => run(s, v),
        // Pasting formatting (the format painter) leaves the text alone.
        _ if mutates && (id.starts_with("text.") || (id.starts_with("edit.paste") && id != "edit.pasteFormat")) => {
            // A paste that replaces a block of words keeps what is around them, as it does for
            // an ordinary selection (#6931): the text is gone once deleted, so decide first.
            let replaces_word = id.starts_with("edit.paste") && super::paste::block_starts_with_word(s, &segs);
            // A replacement first deletes the column; the same mark limitation applies.
            if super::edit::style_column_has_mark(s) {
                return Err(CmdError::Disabled("the selected mark cannot be replaced; copy is still available".into()));
            }
            delete(s, &segs)?;
            let adjusts = s.prefs.paste_adjusts_spacing;
            s.prefs.paste_adjusts_spacing = adjusts && !replaces_word;
            let r = run(s, v);
            s.prefs.paste_adjusts_spacing = adjusts;
            r
        }
        _ if mutates => {
            let at = segs.first().map(|(a, _)| s.doc.clamp(a)).unwrap_or_else(|| s.sel.focus.clone());
            s.sel = Selection::caret(at);
            s.column = None;
            run(s, v)
        }
        _ => run(s, v),
    }
}

/// Delete the pieces of a selected cell rectangle for an ordinary Paste replacement.
pub(super) fn delete_cell_segments(s: &mut Session) -> Result<(), CmdError> {
    if s.cell_range().is_some()
        && let Some(segments) = s.column_segments().map(<[(Pos, Pos)]>::to_vec)
    {
        delete(s, &segments)?;
    }
    Ok(())
}

/// Copy: one paragraph per block row (formatting kept); the plain text is the fragment's clipboard
/// text ([`Fragment::clipboard_text`]), a line per row.
fn copy(s: &mut Session, segs: &[(Pos, Pos)]) -> CmdResult {
    let mut blocks = Vec::new();
    let mut parts = std::collections::BTreeMap::new();
    for (a, b) in segs {
        let (a, b) = (s.doc.clamp(a), s.doc.clamp(b));
        let frag = if a.path == b.path && a.story == b.story && a != b { s.doc.copy_range(&a, &b) } else { Fragment::default() };
        // Text boxes in a row keep their stories (keyed by this document's part ids).
        parts.extend(frag.parts);
        let mut para = frag
            .blocks
            .into_iter()
            .find_map(|bl| match bl {
                Block::Para(p) => Some(p),
                Block::Table(_) => None,
            })
            .unwrap_or_else(|| Paragraph::with_text("", CharProps::default()));
        para.section = None;
        blocks.push(Block::Para(para));
    }
    let media = s.doc.media_of_blocks(&blocks);
    // The boxes the rows' boxes link to are marked, so a cut box pasted back keeps its link (#10051).
    let f = s.doc.with_link_marks(Fragment::new(blocks, parts, media));
    // The plain text is the fragment's own, so a paste that hands it back matches the saved
    // fragment and keeps its formatting and links.
    let text = f.clipboard_text();
    // A style-column copy is a real copy: record it in the Clipboard pane history just like
    // ordinary Copy, so it can still be retrieved after a later copy replaces the clipboard
    // (#10123 round-3 review).
    super::edit::copy_result_with_history(s, f, text)
}

/// Delete each row's piece (bottom up, so earlier positions stay valid) and leave the caret at
/// the block's top-left corner.
fn delete(s: &mut Session, segs: &[(Pos, Pos)]) -> Result<(), CmdError> {
    for (a, b) in segs.iter().rev() {
        let (a, b) = (s.doc.clamp(a), s.doc.clamp(b));
        if a == b || a.path != b.path || a.story != b.story {
            continue;
        }
        if s.doc.settings.track_changes {
            super::track_delete(s, &a, &b)?;
        } else {
            s.doc.delete_range(&a, &b)?;
        }
    }
    let at = segs.first().map(|(a, _)| s.doc.clamp(a)).unwrap_or_else(|| s.sel.focus.clone());
    s.sel = Selection::caret(at);
    s.column = None;
    s.column_mode = false;
    s.goal_x = None;
    s.pending = None;
    Ok(())
}

/// How a per-row formatting command treats a collapsed table-cell paragraph. Its stored
/// `Paragraph.mark` carries the cell's character formatting, which a collapsed selection's
/// `format_range` never reaches, so it has to be handled here (#10127 review).
#[derive(Clone, Copy)]
enum EmptyCellFormat {
    /// Change Case and ordinary column selections skip collapsed segments entirely.
    Skip,
    /// Clear All Formatting reaches the empty paragraph and clears its stored mark to default.
    Clear,
    /// Reset Character Formatting reaches the empty paragraph and clears its mark except for the
    /// character style (mirroring `reset_char`).
    Reset,
}

/// Run a selection command once per row, then restore the block. Only table-paragraph blocks
/// visit collapsed cell segments, and only for Clear/Reset, which clear the stored paragraph mark
/// that a collapsed `format_range` can't reach. The caret formatting waiting in `pending` is saved
/// and restored: the temporary row selections would otherwise leave the last row's pending value
/// behind for the Inspector (#10127 review).
fn per_row(s: &mut Session, run: fn(&mut Session, &Value) -> CmdResult, v: &Value, segs: &[(Pos, Pos)], empty: EmptyCellFormat) -> CmdResult {
    let mut block = s.column.take();
    let table_paragraphs = block.as_ref().is_some_and(|c| c.table_paragraphs);
    let visit_collapsed = !matches!(empty, EmptyCellFormat::Skip) && table_paragraphs;
    // Every per-row route bypasses `apply_to`. Clear/Reset's `format_range` and Change Case's
    // `paths_between` both stop at `PARA_WALK_DEPTH`, so a too-deep target is silently skipped
    // while the command still reports success. Refuse it up front. Change Case keeps skipping
    // collapsed segments (there is no text to convert there); only its noncollapsed targets are
    // validated. Depth-16 behaviour is unchanged (#10127 round-9 + follow-up review).
    for (a, b) in segs {
        if a == b && !visit_collapsed {
            continue;
        }
        for pos in [a, b] {
            let depth = pos.path.0.len().saturating_sub(1) / 3;
            if depth > wordcraft_doc::PARA_WALK_DEPTH {
                return Err(CmdError::Failed(format!(
                    "selection contains a paragraph nested {depth} tables deep (limit {})",
                    wordcraft_doc::PARA_WALK_DEPTH
                )));
            }
        }
    }
    let pending_before = s.pending.clone();
    // Change Case rewrites characters and maps each row's endpoint offsets (`format.rs` maps
    // `s.sel` through the replacement spans), so a cached stale selection would leave trailing
    // characters from a `İ` -> `i` expansion unformatted. Track the mapped endpoints and write
    // them back to both the selection and the block/segments (#10127 full-review finding
    // 4901852864). Clear/Reset keep length, so they restore the original corners instead.
    let track_mapped = matches!(empty, EmptyCellFormat::Skip);
    let mut mapped: Vec<(Pos, Pos)> = segs.to_vec();
    let mut last_mapped_sel: Option<Selection> = None;
    // Build the object-selection guard once with an empty segment vector. Cloning the whole block
    // per row copied every selected segment (quadratic for large selections) only to clear them
    // (#10127 full-review finding 4902428236).
    // Change Case also needs the object-selection guard: with the table-paragraph route it sets
    // track_mapped, but a selected cell holding only a text box must still act on the cell
    // paragraph, not be redirected into the text-box story. The empty-segment guard is independent
    // of endpoint mapping (which is tracked separately below), so apply it to every per-row route
    // (#10127 review).
    let guard_template = if table_paragraphs {
        block.as_ref().map(|c| crate::ColumnBlock {
            sel: c.sel.clone(), anchor_x: c.anchor_x, focus_x: c.focus_x,
            segments: Vec::new(), cells: c.cells.clone(), table_paragraphs: true,
        })
    } else { None };
    for (idx, (a, b)) in segs.iter().enumerate().rev() {
        let (a, b) = (s.doc.clamp(a), s.doc.clamp(b));
        if a.path != b.path || (a == b && !visit_collapsed) {
            continue;
        }
        s.sel = Selection { anchor: a.clone(), focus: b.clone() };
        // Clear/Reset on a cell holding only a text box must act on the cell paragraph, not the
        // text-box text. `object_selection` suppresses the object pick only while a
        // table-paragraph block is active; keep that guard during the inner command. An empty
        // segment list stops `column_rows` from re-applying the command to every row
        // (#10127 full-review finding 4901852860).
        let mut guard = guard_template.clone();
        if let Some(c) = guard.as_mut() {
            // `object_selection` compares the block's corners with the live selection. After
            // Select All Tables the template still holds the full multi-cell selection while
            // this inner call runs on one row, which would disable the guard and let Clear or
            // Change Case edit the text-box story (#10127 round-9 review). Segments stay empty.
            c.sel = s.sel.clone();
        }
        s.column = guard;
        let ran = run(s, v);
        s.column = None;
        if let Err(e) = ran {
            s.pending = pending_before;
            s.column = block;
            return Err(e);
        }
        if track_mapped {
            let (x, y) = s.sel.ordered();
            // #10127 review: rebase earlier segments (j < idx) after this rewrite shifts
            // text. A tracked replacement (e.g. uppercase with Track Changes) changes length,
            // so saved offsets for earlier segments become stale.
            let delta = (y.off as isize - x.off as isize) - (b.off as isize - a.off as isize);
            mapped[idx] = (x.clone(), y.clone());
            if delta != 0 {
                for j in 0..idx {
                    if let Some((ma, mb)) = mapped.get_mut(j) {
                        if mb.off as isize <= a.off as isize {
                            ma.off = (ma.off as isize + delta).max(0) as usize;
                            mb.off = (mb.off as isize + delta).max(0) as usize;
                        }
                    }
                }
            }
            last_mapped_sel = Some(s.sel.clone());
        }
        if a == b && visit_collapsed {
            // #10131 review: an empty cell inside a content-locked control must not be
            // cleared or reset either; the base code skipped empty segments.
            crate::cmd::controls::check_edit(s, &a, &b)?;
            if let Ok(p) = s.doc.para_mut(a.story, &a.path) {
                match empty {
                    EmptyCellFormat::Clear => {
                        let cleared = p.mark.cleared();
                        p.mark = cleared;
                    }
                    EmptyCellFormat::Reset => {
                        let style = p.mark.style.clone();
                        let cleared = p.mark.cleared();
                        p.mark = CharProps { style, ..cleared };
                    }
                    EmptyCellFormat::Skip => {}
                }
                p.touch();
            }
        }
    }
    s.pending = pending_before;
    if track_mapped {
        // Keep the mapped per-row segments, but do NOT replace the whole block's corners with the
        // last row's selection: an ordinary column selection spans several paragraphs, so that
        // would narrow a following `para.indent` to one paragraph (#10127 full-review finding
        // 4902428239). A table-paragraph selection's corners are the single cell range the
        // inner command mapped, so there the mapped selection is the whole block.
        if let Some(c) = block.as_mut() {
            // A no-op per-cell command still collapses each row's live selection. Restore the
            // block's corners from the first and last mapped segments so an unchanged Change Case
            // over all tables does not look like a one-cell edit (#10127 current-head review).
            let full_corners = if table_paragraphs {
                mapped.iter().next().zip(mapped.iter().last())
                    .map(|((a, _), (_, b))| Selection { anchor: a.clone(), focus: b.clone() })
            } else { None };
            c.segments = mapped;
            if let Some(sel) = full_corners {
                c.sel = sel;
            } else if table_paragraphs {
                if let Some(sel) = last_mapped_sel {
                    c.sel = sel;
                }
            }
            s.sel = c.sel.clone();
        }
    } else if let Some(c) = &block {
        s.sel = c.sel.clone();
    }
    s.column = block;
    result(s)
}
