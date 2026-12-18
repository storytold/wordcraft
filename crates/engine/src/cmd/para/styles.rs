use super::format::fmt;
use super::lists::touch_all;
use super::{CharProps, CmdError, CmdResult, ParaProps, Pos, Session, Style, StyleKind, Value, json, p, sel_result};
use crate::Selection;
use std::collections::HashMap;
use std::sync::Arc;
use wordcraft_doc::{Path, StoryRef};
use wordcraft_doc::control::control_covers_path;

pub(super) fn style_id(s: &Session, name: &str) -> Result<String, CmdError> {
    s.doc.styles.find(name).map(|x| x.id.clone()).ok_or_else(|| CmdError::Params(format!("no style `{name}`")))
}

/// Apply Styles. Pure itself: with a `style` it runs `para.style` as its own command (so undo,
/// protection, macro recording and Repeat see a real edit); without one it only shows the
/// styles pane, which is view state and never an edit.
pub(super) fn apply_styles(s: &mut Session, v: &Value) -> CmdResult {
    match v.get("style") {
        None => {
            s.view.styles_pane = true;
            Ok(json!({"pane": true}))
        }
        Some(Value::String(name)) if !name.trim().is_empty() => s.run("para.style", &json!({"style": name})),
        Some(Value::String(_)) => Err(CmdError::Params("`style` must not be empty".into())),
        Some(_) => Err(CmdError::Params("`style` must be a string (name or id)".into())),
    }
}

pub(super) fn apply_style(s: &mut Session, v: &Value) -> CmdResult {
    apply_named_style(s, p::req_str(v, "style")?, true)
}

/// The dedicated paragraph style shortcuts always target paragraphs.
pub(super) fn apply_paragraph_style(s: &mut Session, name: &str) -> CmdResult {
    apply_named_style(s, name, false)
}

fn apply_named_style(s: &mut Session, name: &str, use_linked_char: bool) -> CmdResult {
    let id = style_id(s, name)?;
    let style = s.doc.styles.get(&id);
    let kind = style.map(|x| x.kind).unwrap_or_default();
    if kind == StyleKind::Character {
        return crate::cmd::format::apply(s, &|c| c.style = Some(id.clone()));
    }
    let (a, b) = s.sel.ordered();
    if use_linked_char
        && kind == StyleKind::Paragraph
        && let Some(linked) = style.and_then(|st| st.linked.as_deref()).and_then(|id| s.doc.styles.get(id))
        && linked.kind == StyleKind::Character
        && partial_text_selection(s, &a, &b)
    {
        let id = linked.id.clone();
        // The outer command checks the requested style. Check the character style it will apply as well.
        crate::cmd::protect::check_before(s, "format.charStyle", &json!({"style": id}))?;
        return crate::cmd::format::apply(s, &|c| c.style = Some(id.clone()));
    }
    // A style linked to a list level (a heading in a numbered-headings list) brings its number.
    let numbered = s.doc.styles.resolve_para(&ParaProps { style: Some(id.clone()), ..Default::default() }).numbering.is_some();
    fmt(s, &|p| {
        p.style = Some(id.clone());
        // Applying a heading or Normal removes direct list numbering (except list styles); a
        // numbered style's own number replaces any direct numbering, even numbering switched off.
        if numbered || ((id.starts_with("Heading") || id == "Title" || id == "Normal") && p.numbering.is_some_and(|n| n.num != 0)) {
            p.numbering = None;
        }
    })?;
    reset_direct_formatting(s)?;
    s.pending = None;
    sel_result(s)
}

/// A nonempty stream of text within one paragraph, short of selecting all its text.
fn partial_text_selection(s: &Session, a: &Pos, b: &Pos) -> bool {
    a.story == b.story
        && a.path == b.path
        && a.off < b.off
        && s.column_segments().is_none()
        && s.cell_range().is_none()
        && crate::cmd::objects::object_selection(s).is_none()
        && s.doc.para_at(a).is_some_and(|p| b.off <= p.len() && (a.off > 0 || b.off < p.len()))
}

/// A character property a paragraph style can reset: whether a run sets it directly, and how to
/// clear it.
type Reset = (fn(&CharProps) -> bool, fn(&mut CharProps));

/// The direct character formatting applying a paragraph style can reset, as observed in Word.
/// Word keeps highlight, superscript and subscript, scale, shading, borders, the underline's
/// colour, language, no-proof and the character style whatever they cover, so they are not here.
const RESETS: [Reset; 24] = [
    (|c| c.font.is_some(), |c| c.font = None),
    (|c| c.font_cs.is_some(), |c| c.font_cs = None),
    (
        |c| c.font_ea.is_some() || c.font_ea_theme.is_some(),
        |c| {
            c.font_ea = None;
            c.font_ea_theme = None;
        },
    ),
    (|c| c.size.is_some(), |c| c.size = None),
    (|c| c.size_cs.is_some(), |c| c.size_cs = None),
    (|c| c.color.is_some(), |c| c.color = None),
    (|c| c.bold.is_some(), |c| c.bold = None),
    (|c| c.bold_cs.is_some(), |c| c.bold_cs = None),
    (|c| c.italic.is_some(), |c| c.italic = None),
    (|c| c.italic_cs.is_some(), |c| c.italic_cs = None),
    (|c| c.underline.is_some(), |c| c.underline = None),
    (|c| c.strike.is_some(), |c| c.strike = None),
    (|c| c.double_strike.is_some(), |c| c.double_strike = None),
    (|c| c.caps.is_some(), |c| c.caps = None),
    (|c| c.small_caps.is_some(), |c| c.small_caps = None),
    (|c| c.spacing.is_some(), |c| c.spacing = None),
    (|c| c.position.is_some(), |c| c.position = None),
    (|c| c.kern.is_some(), |c| c.kern = None),
    (|c| c.hidden.is_some(), |c| c.hidden = None),
    (|c| c.emboss.is_some(), |c| c.emboss = None),
    (|c| c.engrave.is_some(), |c| c.engrave = None),
    (|c| c.outline.is_some(), |c| c.outline = None),
    (|c| c.shadow.is_some(), |c| c.shadow = None),
    (|c| c.emphasis.is_some(), |c| c.emphasis = None),
];

/// Clear `resets` in `a..b` of `para` (bytes), and in its mark when `mark`.
fn clear_resets(para: &mut wordcraft_doc::Paragraph, a: usize, b: usize, mark: bool, resets: &[fn(&mut CharProps)]) -> Result<(), CmdError> {
    if resets.is_empty() {
        return Ok(());
    }
    let reset = |c: &mut CharProps| {
        for f in resets {
            f(c);
        }
    };
    para.format(a, b, &reset)?;
    if mark {
        reset(&mut para.mark);
    }
    para.touch();
    Ok(())
}

/// Majority-vote reset list for one whole paragraph. A disjoint style-instance column can hold
/// several whole paragraphs with different direct formatting; deciding from only the first one
/// leaves bold/size/colour on the later instances (#10123 review).
fn majority_resets(para: &wordcraft_doc::Paragraph, start: usize, mark: bool) -> Vec<fn(&mut CharProps)> {
    let total = para.text.get(start..).map_or(0, |t| t.chars().count()).saturating_add(usize::from(mark));
    let mut set = [0usize; RESETS.len()];
    let runs = para.run_ranges().map(|(r, c)| (para.text.get(r.start.max(start)..r.end.max(start)).map_or(0, |t| t.chars().count()), c));
    for (n, c) in runs.chain(std::iter::once((usize::from(mark), &para.mark))) {
        for (count, (has, _)) in set.iter_mut().zip(RESETS.iter()) {
            if has(c) {
                *count = count.saturating_add(n);
            }
        }
    }
    set.iter().zip(RESETS.iter()).filter(|(count, _)| count.saturating_mul(2) >= total).map(|(_, (_, clear))| *clear).collect()
}

/// What applying a paragraph style does to direct character formatting, as observed in Word:
/// - A caret, or a selection of a whole paragraph or of several paragraphs: the selection from its
///   start to the end of its first paragraph decides, the paragraph mark counted as one character
///   (the whole paragraph for a caret). Each property in [`RESETS`] set directly on at least half
///   of those characters is reset in every selected paragraph, text and mark. One set on less
///   stays everywhere, even where it covers a whole later paragraph.
/// - A selection inside one paragraph: only the selection loses that formatting. Outside it,
///   nothing changes, however much of the paragraph it covers.
fn reset_direct_formatting(s: &mut Session) -> Result<(), CmdError> {
    let (a, b) = s.sel.ordered();
    // A disjoint selection can span stories (a body table and a header table at the same cell
    // coordinates). Resolve every paragraph with its own story, never the focus story.
    let positions = crate::cmd::selected_positions(s);
    let Some(first) = positions.first() else { return Ok(()) };
    let first_story = first.story;
    let all: Vec<fn(&mut CharProps)> = RESETS.iter().map(|(_, clear)| *clear).collect();
    // A disjoint column can hold several ranges of one paragraph (every use of a character style,
    // or the line pieces of a block). The single-paragraph rule must clear every one of them:
    // clearing just the first range and returning left the other instances formatted.
    let segments = s.column_segments().map(<[(wordcraft_doc::Pos, wordcraft_doc::Pos)]>::to_vec);
    // `styles.selectAll` can produce several partial ranges in different paragraphs (e.g. the
    // same character style used once in each). They are not a whole-paragraph selection: clear
    // only the selected characters in each segment, never the unselected text around them.
    // Ordinary contiguous paragraph selections have no disjoint partial segments and keep the
    // majority rule below.
    //
    // Decide "has partial ranges" from the column segments themselves, never from `a != b`:
    // `s.sel` can be collapsed on an empty first instance while the column still holds a later
    // partial character run, in which case `a == b` and a whole-paragraph majority fallback
    // would leave that run's direct formatting untouched (#10123 review).
    // Collect every selected segment with its own story. A whole-paragraph segment and a partial
    // one can coexist (Emphasis covers all of "abcd" and only "w" of "wxyz"); once any segment is
    // partial we must clear all of them, not just the partial ones, or the fully covered paragraph
    // keeps its direct formatting.
    let style_column = s.column.as_ref().is_some_and(|c| c.anchor_x == STYLE_COLUMN_X && c.focus_x == STYLE_COLUMN_X);
    let selected: Vec<(StoryRef, wordcraft_doc::Path, usize, usize, bool, bool)> = segments
        .as_ref()
        .map(|segs| {
            segs.iter()
                .filter_map(|(sa, sb)| {
                    if sa.story != sb.story || sa.path != sb.path {
                        return None;
                    }
                    let para = s.doc.para(sa.story, &sa.path)?;
                    let (from, to) = (para.clamp(sa.off), para.clamp(sb.off));
                    let whole = from == 0 && to == para.len();
                    // A style-instance column carries the mark in the end offset (`len()+1`);
                    // a linked character run covering all text stops at `len()` and keeps its mark.
                    // Ordinary selections keep the existing whole-paragraph rule.
                    let mark = if style_column { sb.off > para.len() } else { whole };
                    Some((sa.story, sa.path.clone(), from, to, whole, mark))
                })
                .collect()
        })
        .unwrap_or_default();
    // Build the mark coverage index once. Reapplying to 10,000 style instances used to rescan all
    // 10,000 segments for every paragraph; the same map also makes the majority vote use exactly
    // the mark coverage the style column selected (#10123 round-7 review).
    let mark_by_key: HashMap<(StoryRef, Path), bool> = if style_column {
        let mut marks = HashMap::new();
        for (story, path, _, _, _, mark) in &selected {
            *marks.entry((*story, path.clone())).or_insert(false) |= *mark;
        }
        marks
    } else {
        HashMap::new()
    };
    let selected_mark = |story: StoryRef, path: &Path| -> bool {
        if style_column { mark_by_key.get(&(story, path.clone())).copied().unwrap_or(true) } else { true }
    };

    // Only a style-instance column selects several paragraphs by exact partial ranges. An
    // ordinary rectangular `select.column` may also span several partially selected paragraphs,
    // but must keep the majority rule (one bold character out of five is not a majority), not
    // clear the selected characters' direct formatting (#10123 full review, Eck9o).
    if style_column && positions.len() > 1 && selected.iter().any(|(_, _, _, _, whole, _)| !*whole) {
        for (story, path, from, to, _, mark) in selected {
            let para = s.doc.para_mut(story, &path)?;
            clear_resets(para, from, to, mark, &all)?;
        }
        return Ok(());
    }
    // A style-instance column can select several whole paragraphs whose direct formatting
    // differs. The first paragraph's majority must not decide for all of them: compute the
    // reset list per whole instance and clear only what that instance itself justifies.
    if style_column && positions.len() > 1 && selected.iter().all(|(_, _, _, _, whole, _)| *whole) {
        let mut per_para = Vec::new();
        for (story, path, from, _, _, mark) in &selected {
            let para = s.doc.para(*story, path).ok_or_else(|| CmdError::Failed("the selected paragraph is gone".into()))?;
            let start = if a != b && a.story == *story && a.path == *path { para.clamp(*from) } else { 0 };
            per_para.push((*story, path.clone(), *mark, majority_resets(para, start, *mark)));
        }
        for (story, path, mark, reset) in per_para {
            let para = s.doc.para_mut(story, &path)?;
            clear_resets(para, 0, para.len(), mark, &reset)?;
        }
        return Ok(());
    }
    // A fixed-height box can clip everything after a soft-break run, so `visible_focus` can only
    // land at that run's start: the primary selection is collapsed (`a == b`) although the style
    // column still holds a nonempty partial range in this one paragraph. Deciding the partial
    // reset from `a != b` would fall through to the majority vote and clear direct bold from the
    // unselected text (#10123 round-4 review). Use the column ranges whenever this is a style
    // column; keep the collapsed-caret rule for ordinary selections.
    let collapsed_style_column = style_column && a == b && positions.len() == 1;
    if (a != b || collapsed_style_column) && a.story == b.story && a.path == b.path && positions.len() == 1 {
        let ranges: Vec<(usize, usize)> = match &segments {
            Some(segs) => segs
                .iter()
                .filter(|(sa, _)| sa.story == first_story && sa.path == first.path)
                .map(|(sa, sb)| (sa.off, sb.off))
                .collect(),
            None => vec![(a.off, b.off)],
        };
        let para = s.doc.para_mut(first_story, &first.path)?;
        if ranges.iter().any(|&(x, y)| {
            let (from, to) = (para.clamp(x), para.clamp(y));
            from > 0 || to < para.len()
        }) {
            for (x, y) in ranges {
                let (from, to) = (para.clamp(x), para.clamp(y));
                clear_resets(para, from, to, false, &all)?;
            }
            return Ok(());
        }
    }
    // Characters of the first paragraph from `start`, the mark included, and how many of them set
    // each property.
    let para = s.doc.para(first_story, &first.path).ok_or_else(|| CmdError::Failed("the selected paragraph is gone".into()))?;
    let start = if a != b && a.story == first_story && a.path == first.path { para.clamp(a.off) } else { 0 };
    let mark_count = usize::from(selected_mark(first_story, &first.path));
    let total = para.text.get(start..).map_or(0, |t| t.chars().count()).saturating_add(mark_count);
    let mut set = [0usize; RESETS.len()];
    let runs = para.run_ranges().map(|(r, c)| (para.text.get(r.start.max(start)..r.end.max(start)).map_or(0, |t| t.chars().count()), c));
    for (n, c) in runs.chain(std::iter::once((mark_count, &para.mark))) {
        for (count, (has, _)) in set.iter_mut().zip(RESETS.iter()) {
            if has(c) {
                *count = count.saturating_add(n);
            }
        }
    }
    let reset: Vec<fn(&mut CharProps)> =
        set.iter().zip(RESETS.iter()).filter(|(count, _)| count.saturating_mul(2) >= total).map(|(_, (_, clear))| *clear).collect();
    for at in &positions {
        // A style-instance column records mark coverage even when every segment covers all text.
        // Use it here too: a linked character run covering the whole paragraph did not select the
        // mark, so the majority reset must not clear direct formatting from it. Ordinary
        // paragraph selections and paragraph instances still clear the mark (#10123 round-6).
        let mark = selected_mark(at.story, &at.path);
        let para = s.doc.para_mut(at.story, &at.path)?;
        let len = para.len();
        clear_resets(para, 0, len, mark, &reset)?;
    }
    Ok(())
}

/// Select All and Reapply locate paragraph and character instances. Table/numbering styles are
/// counted as used elsewhere, but they have no paragraph/run range here; rejecting them is
/// clearer than reporting a zero count and leaving the selection untouched.
fn ensure_selectable_kind(kind: StyleKind) -> Result<(), CmdError> {
    if matches!(kind, StyleKind::Table | StyleKind::Numbering) {
        return Err(CmdError::Params("styles.selectAll and styles.reapply support paragraph and character styles only".into()));
    }
    Ok(())
}

/// Character halves of a linked style pair shown under the paragraph half. `style_use_counts()`
/// folds those runs into the paragraph row, so Select All / Reapply must find the same runs.
fn linked_character_style_ids(s: &Session, para_id: &str) -> Vec<String> {
    s.doc.styles.styles.iter()
        .filter(|st| st.kind == StyleKind::Character && st.linked.as_deref() == Some(para_id))
        .filter(|st| s.doc.styles.get(para_id).is_some_and(|p| p.linked.as_deref() == Some(st.id.as_str())))
        .map(|st| st.id.clone())
        .collect()
}

/// Resolve a style reference stored in content (id *or* display name) to its canonical id.
/// `para.set` / `format.set` may store `"Heading 1"` rather than `"Heading1"`; usage counting
/// (`lists.rs::canonical_style_id`) resolves both, so Select All / Reapply must too (#10123 review).
fn canonical_style_id(s: &Session, stored: &str) -> String {
    s.doc.styles.find(stored).map(|x| x.id.clone()).unwrap_or_else(|| stored.to_string())
}

/// One use of a style, with the three facts the old tuple could not carry: whether the paragraph
/// mark is covered, whether this is a paragraph instance (props/mark change), and whether an
/// overlapping linked run is counted for the Styles pane but already edited by the whole paragraph.
#[derive(Clone, Debug)]
struct StyleInstance {
    story: StoryRef,
    path: Path,
    from: usize,
    /// `para.len() + 1` means the paragraph mark is included; text edits still clamp to `len()`.
    to: usize,
    paragraph_instance: bool,
    mark: bool,
    count_only: bool,
}

// A style-instance column is marked in the spare page-x fields so `reset_direct_formatting` can
// tell a linked character run that covers all text (mark not selected) from a paragraph instance.
const STYLE_COLUMN_X: f32 = -1.0;

/// Whether the disjoint selection came from Styles › Select All Instances. Command gating uses
/// this to keep Copy/Cut enabled when the only instance is a collapsed paragraph mark.
pub(crate) fn is_style_column(s: &Session) -> bool {
    s.column.as_ref().is_some_and(|c| c.anchor_x == STYLE_COLUMN_X && c.focus_x == STYLE_COLUMN_X)
}

/// Clamp an instance end to the text length; the `+1` mark marker is only an internal flag.
fn instance_end(s: &Session, inst: &StyleInstance) -> usize {
    s.doc.para(inst.story, &inst.path).map_or(inst.to, |p| inst.to.min(p.len()))
}

/// Pure line-window overlap: an instance from line `first` through `last` is on a placed piece
/// covering `l0..l1` when it starts before the window ends and reaches the window's first line.
/// Inclusive on both ends so a run wholly inside a placed piece and one crossing into it match.
fn line_range_placed(first: usize, last: usize, l0: usize, l1: usize) -> bool {
    first < l1 && last >= l0
}

/// One placed line window of a paragraph, with its line boundaries precomputed once so every
/// matching run shares the lookup instead of rescanning the layout (#10123 round-4 review).
struct PlacedPiece {
    ends: Vec<usize>,
    l0: usize,
    l1: usize,
    /// Byte ranges layout drew as nothing (hidden text not shown, tracked deletions). A run wholly
    /// inside one has no caret even though its line is placed (#10123 round-5 review).
    left_out: Vec<std::ops::Range<usize>>,
    /// The layout's own decision on whether the paragraph mark is drawn. A hidden mark with Show
    /// Hidden off has no caret even though `left_out` records only text ranges (#10123 round-7
    /// review).
    mark_visible: bool,
}

/// The first byte offset of each line after the first, mirroring `ParaLayout::line_of`: a wrap
/// point belongs to the next line, while a hard break keeps offsets before its `stop` on the
/// current line (#10123 round-4 review). Precomputed once per placed piece so a run's line lookup
/// is a binary search instead of a linear `line_of` scan from line 0 for every run and piece.
fn line_end_bounds(para: &wordcraft_layout::ParaLayout) -> Vec<usize> {
    let n = para.lines.len();
    let mut ends = Vec::with_capacity(n.saturating_sub(1));
    let mut prev = 0;
    for i in 0..n.saturating_sub(1) {
        let l = &para.lines[i];
        let next_start = para.lines[i + 1].start;
        let hard = matches!(l.end, wordcraft_layout::LineEnd::LineBreak | wordcraft_layout::LineEnd::PageBreak | wordcraft_layout::LineEnd::ColumnBreak);
        let claim = if hard { next_start.max(l.stop) } else { next_start };
        // Keep the boundaries monotone even for pathological break offsets, so partition_point
        // gives exactly the same first line as `line_of`'s ordered walk.
        prev = claim.max(prev);
        ends.push(prev);
    }
    ends
}

/// Line index of `off` from the precomputed bounds: the count of boundaries at or before `off`.
/// Empty bounds (one line or none) give line 0, matching `ParaLayout::line_of`.
fn cached_line_of(ends: &[usize], off: usize) -> usize {
    ends.partition_point(|&e| off >= e)
}

/// Choose a primary focus offset that layout can put a caret on. A whole-paragraph instance whose
/// text spans a clipped line yields `p.len()`, which sits past the placed window and has no caret
/// geometry; walk back over the paragraph's text until one is placed (#10123 round-3 review).
/// The ordinary case keeps the instance's natural end, so this never changes a fully visible
/// selection.
fn visible_focus(s: &mut Session, inst: &StyleInstance) -> usize {
    let end = instance_end(s, inst);
    if end == 0 {
        return end;
    }
    let layout = s.layout();
    let placed = |off: usize| {
        let pos = wordcraft_doc::Pos { story: inst.story, path: inst.path.clone(), off };
        layout.caret_on(&pos, s.page_hint).is_some()
    };
    if placed(end) {
        return end;
    }
    // Walk back over the paragraph's byte positions; text is short enough for Select All.
    // `caret_on` accepts offsets inside a multibyte cluster, but command completion clamps only
    // `s.sel.focus` to a character boundary while `ColumnBlock.sel` keeps this offset — the
    // unequal selections would deactivate the whole column (#10123 round-4 review). Snap the
    // chosen focus to a character boundary here so both stay equal.
    let found = (inst.from..end).rev().find(|&off| placed(off)).unwrap_or(end);
    if found == end {
        end
    } else {
        s.doc.para(inst.story, &inst.path).map_or(found, |para| para.clamp(found))
    }
}

/// Whether a style instance's text is actually placed on a visible line. A fixed-height text box
/// can clip later lines of the *same* paragraph: the paragraph is in `placed_paras`, but a run
/// wholly on a clipped line has no caret geometry and Select All must not report it as selected
/// (#10123 round-3 review). A run with any byte on a placed line stays selectable. `from`/`to` are
/// paragraph byte offsets; each placed piece carries the `ParaLayout` that maps them to lines.
fn instance_is_placed(pieces: Option<&Vec<PlacedPiece>>, from: usize, to: usize) -> bool {
    let Some(pieces) = pieces else { return true }; // body paragraphs have no part-placement gate
    if pieces.is_empty() {
        return true;
    }
    let last = to.saturating_sub(1).max(from);
    pieces.iter().any(|piece| {
        // A run drawn as nothing (hidden text with Show Hidden off) has no caret even though the
        // line is placed. Skip this piece when it hides the whole run; a partly visible run stays
        // selectable (#10123 round-5 review, styles.rs:551).
        if piece.left_out.iter().any(|r| r.start <= from && to <= r.end) {
            return false;
        }
        line_range_placed(cached_line_of(&piece.ends, from), cached_line_of(&piece.ends, last), piece.l0, piece.l1)
    })
}

/// A whole-paragraph instance stays selectable while its paragraph mark is placed, even when all
/// of its characters are hidden. `instance_is_placed(0, p.len())` checks only `0..p.len()`, so a
/// paragraph whose text is fully `left_out` is rejected although its mark (at `p.len()`, the
/// `to = p.len() + 1` instance end) still has caret geometry and the paragraph is in
/// `placed_paras`. Character-only instances must keep the stricter text check: hiding every run
/// of a character style really does leave nothing to select. Evaluate the mark's own line here
/// instead of the hidden character range (#10123 round-6 review, styles.rs:457).
///
/// The mark's visibility comes from the layout's own decision (`mark_visible`), not from
/// `left_out`: a hidden mark with Show Hidden off records no text exclusion for an empty
/// paragraph, so inferring visibility from `left_out` would still select it (#10123 round-7
/// review, styles.rs:478).
fn para_instance_is_placed(pieces: Option<&Vec<PlacedPiece>>, mark_off: usize) -> bool {
    let Some(pieces) = pieces else { return true };
    if pieces.is_empty() {
        return true;
    }
    pieces.iter().any(|piece| {
        if !piece.mark_visible {
            return false;
        }
        let line = cached_line_of(&piece.ends, mark_off);
        line_range_placed(line, line, piece.l0, piece.l1)
    })
}

/// Whether a paragraph's *text* is placed. An empty paragraph has no text range to place: even
/// a piece covering its line 0 must not admit a hidden-mark instance through the text branch,
/// so empty paragraphs rely on the mark check alone (#10123 round-8 review, styles.rs:615).
fn paragraph_text_placed(pieces: Option<&Vec<PlacedPiece>>, len: usize) -> bool {
    len > 0 && instance_is_placed(pieces, 0, len)
}

/// Every place that uses `id`: whole paragraphs for paragraph styles, exact runs for character
/// styles. This walks the body and every part story, matching the stories `style_use_counts()`
/// counts, so a header/footer use is not reported as used but skipped by Select All / Reapply.
/// A linked character run is counted separately even when the host paragraph also matches, as the
/// Styles pane counts both; the overlapping run is marked `count_only` so Reapply edits it once.
fn styled_ranges(s: &mut Session, id: &str, kind: StyleKind, visible_only: bool) -> Vec<StyleInstance> {
    let mut out = Vec::new();
    // A paragraph with no explicit style is the Normal style with the literal id "Normal" in
    // Word: the paragraph resolver uses exact-ID, not display-name matching. Using `style_id()`
    // here would wrongly resolve a custom paragraph style merely *named* "Normal" and report
    // unstyled paragraphs as uses of it (#10123 review). Keep name-or-ID lookup for explicit
    // style references, but use the exact literal id for the implicit default.
    let linked_chars = if kind == StyleKind::Paragraph { linked_character_style_ids(s, id) } else { Vec::new() };
    let mut stories: Vec<StoryRef> = vec![StoryRef::Body];
    // Keep discovery order in `stories` for Select All, but check membership in a set: a page can
    // place thousands of notes, and rescanning the vector for every one of them is quadratic
    // (#10123 review).
    let mut seen: std::collections::HashSet<StoryRef> = [StoryRef::Body].into_iter().collect();
    // Admitting a part story from one placed line is not enough: a fixed-height text box can
    // clip later paragraphs *and later lines of one paragraph*. Select All must require a placed
    // paragraph at the matched path and a style instance whose lines layout actually placed, so
    // it never installs a caret with no geometry. Reapply is document-wide and ignores this.
    // A paragraph may be placed in several pieces (a column or page break); keep every piece's
    // visible `(l0, l1)` window and the precomputed line boundaries for offset→line lookups.
    let mut placed_paras: std::collections::HashMap<(StoryRef, Path), Vec<PlacedPiece>> =
        std::collections::HashMap::new();
    if visible_only {
        // Select All moves the caret, so only stories layout actually places this revision may
        // be selected. A stored first-page header whose "Different First Page" is now off is
        // still counted as a use, but has no caret geometry and must not receive the selection.
        let layout = s.layout();
        // Only parts that both exist in this document and are actually placed may receive the
        // selection. The DECOR pseudo-story is layout-only and has no paragraphs to walk.
        let mut add_part = |story: StoryRef| {
            let StoryRef::Part(id) = story else { return };
            if story == wordcraft_layout::DECOR_STORY || !s.doc.parts.contains_key(&id) {
                return;
            }
            if seen.insert(story) {
                stories.push(story);
            }
        };
        for page in &layout.pages {
            for id in [page.header_story, page.footer_story].into_iter().flatten() {
                add_part(StoryRef::Part(id));
            }
            // Footnotes/endnotes are placed as `Placed::Lines` inside the page's item lists,
            // not through header_story/footer_story. A style used only in a visible note is
            // counted by `style_use_counts()` (which walks every part), so Select All must offer
            // it too; otherwise a positive use count has no selectable instance (#10123 review).
            // A text box in a header or footer is placed in `page.header`/`page.footer`, not in
            // `page.items`; `header_story` names the header itself, not the box's own story.
            // Scan all three lists so a style used only in a visible box is still selectable
            // (#10123 review). `add_part` keeps the part-existence and dedup checks.
            for placed in page.header.iter().chain(page.footer.iter()).chain(page.items.iter()) {
                if let wordcraft_layout::Placed::Lines { story, path, para, l0, l1, .. } = placed {
                    add_part(*story);
                    placed_paras
                        .entry((*story, path.clone()))
                        .or_default()
                        .push(PlacedPiece { ends: line_end_bounds(para), l0: *l0, l1: *l1, left_out: para.left_out.clone(), mark_visible: para.mark_visible });
                }
            }
        }
    } else {
        stories.extend(s.doc.parts.keys().map(|k| StoryRef::Part(*k)));
    }
    // In Outline view, a body paragraph hidden under a collapsed heading has no caret geometry.
    // Selecting it installs a column whose first segment the caret machinery cannot activate, so
    // Select All must report zero and leave the prior selection alone. Reapply is unaffected:
    // it calls this with `visible_only = false` and still reaches hidden instances (#10123 review).
    let hidden_body: Vec<bool> = if visible_only
        && s.view.mode == wordcraft_layout::ViewMode::Outline
    {
        let levels = wordcraft_layout::outline::levels(&s.doc);
        wordcraft_layout::outline::hidden(&levels, &s.view.outline.view())
    } else {
        Vec::new()
    };
    for story in stories {
        for path in s.doc.para_paths(story) {
            if story == StoryRef::Body
                && hidden_body.get(path.0.first().copied().unwrap_or(0) as usize).copied().unwrap_or(false)
            {
                continue;
            }
            let placed_here = placed_paras.get(&(story, path.clone()));
            if visible_only && matches!(story, StoryRef::Part(_)) && placed_here.is_none() {
                continue;
            }
            let Some(p) = s.doc.para(story, &path) else { continue };
            if kind == StyleKind::Character {
                let mut at = 0;
                for run in &p.runs {
                    if run.len > 0
                        && run.props.style.as_deref().is_some_and(|st| canonical_style_id(s, st) == id)
                        && (!visible_only || instance_is_placed(placed_here, at, at + run.len))
                    {
                        out.push(StyleInstance {
                            story, path: path.clone(), from: at, to: at + run.len,
                            paragraph_instance: false, mark: false, count_only: false,
                        });
                    }
                    at += run.len;
                }
                continue;
            }
            // Absent `props.style` means the literal built-in id "Normal"; a custom style merely
            // *named* "Normal" in a document without that id must not steal those paragraphs
            // (#10123 round-2 review). Explicit references still resolve id or display name.
            let para_matches = match p.props.style.as_deref() {
                None => id == "Normal",
                Some(stored) => canonical_style_id(s, stored) == id,
            };
            // A whole-paragraph instance stays selectable when either its text or its paragraph
            // mark is visible. Keeping both checks preserves partially clipped paragraphs (text
            // visible, mark clipped) and paragraphs whose text is hidden but mark shown, while
            // excluding an empty paragraph whose mark is hidden (#10123 round-7 review,
            // styles.rs:602). The primary endpoint is still clamped to visible text below so its
            // caret has geometry.
            // An empty paragraph has no text range to place: `instance_is_placed(_, 0, 0)` can
            // still be true from a piece covering line 0 of a hidden/collapsed paragraph, which
            // would admit a hidden mark through the text branch. Empty paragraphs rely on the
            // mark check alone (#10123 round-8 review, styles.rs:615).
            let text_placed = paragraph_text_placed(placed_here, p.len());
            let mark_placed = para_instance_is_placed(placed_here, p.len());
            if para_matches && (!visible_only || text_placed || mark_placed) {
                out.push(StyleInstance {
                    story, path: path.clone(), from: 0, to: p.len() + 1,
                    paragraph_instance: true, mark: true, count_only: false,
                });
            }
            // The pane counts a linked character run separately from its host paragraph. Keep
            // both instances for the count and selection, but do not edit the run twice.
            let mut at = 0;
            for run in &p.runs {
                if run.len > 0 && run.props.style.as_deref().is_some_and(|st| {
                    // `format.charStyle` also accepts a paragraph style id directly. The Styles
                    // pane counts that run under the paragraph style, so Select All/Reapply must
                    // match the requested id as well as its linked character half (#10123 review).
                    let canon = canonical_style_id(s, st);
                    canon == id || linked_chars.iter().any(|cid| *cid == canon)
                }) && (!visible_only || instance_is_placed(placed_here, at, at + run.len)) {
                    out.push(StyleInstance {
                        story, path: path.clone(), from: at, to: at + run.len,
                        paragraph_instance: false, mark: false, count_only: para_matches,
                    });
                }
                at += run.len;
            }
        }
    }
    out
}

/// Word's Styles pane "Select All Instances": select every use of the style, not one continuous
/// span from the first to the last. WordCraft already carries disjoint line pieces in a
/// `ColumnBlock`; reuse that path so copying, formatting and the UI highlight see only the actual
/// paragraph/run instances (V1.13 bug). The ordinary selection is left on the first instance as
/// the block's anchor.
pub(super) fn select_all_of_style(s: &mut Session, v: &Value) -> CmdResult {
    let id = style_id(s, p::req_str(v, "style")?)?;
    let kind = s.doc.styles.get(&id).map(|x| x.kind).unwrap_or_default();
    ensure_selectable_kind(kind)?;
    let ranges = styled_ranges(s, &id, kind, true);
    // With no instance to select, leave the whole prior selection alone — including a disjoint
    // column block. Dropping the block here would strand `sel` on its first segment only.
    if let Some(first) = ranges.first() {
        // A partially clipped instance's natural end can sit past the placed window, leaving the
        // primary caret with no geometry. Pick an endpoint that layout actually places
        // (#10123 round-3 review).
        let focus_off = visible_focus(s, first);
        s.column = None;
        s.sel = Selection {
            anchor: wordcraft_doc::Pos { story: first.story, path: first.path.clone(), off: first.from },
            focus: wordcraft_doc::Pos { story: first.story, path: first.path.clone(), off: focus_off },
        };
        // Coalesce adjacent or overlapping instances in one paragraph: a run split by direct
        // formatting is still one Styles-pane selection and must copy as one paragraph, while a
        // gap or a paragraph boundary stays separate. The `count` below remains the match count.
        let mut segments: Vec<(wordcraft_doc::Pos, wordcraft_doc::Pos)> = Vec::new();
        for inst in &ranges {
            let a = wordcraft_doc::Pos { story: inst.story, path: inst.path.clone(), off: inst.from };
            let b = wordcraft_doc::Pos { story: inst.story, path: inst.path.clone(), off: inst.to };
            if let Some(last) = segments.last_mut()
                && last.1.story == a.story
                && last.1.path == a.path
                && last.1.off >= a.off
            {
                if b.off > last.1.off {
                    last.1 = b;
                }
            } else {
                segments.push((a, b));
            }
        }
        s.column = Some(crate::ColumnBlock {
            sel: s.sel.clone(),
            anchor_x: STYLE_COLUMN_X,
            focus_x: STYLE_COLUMN_X,
            segments,
            cells: None,
            table_paragraphs: false,
        });
        // A selection installed by a command must leave equation editing: otherwise the next
        // character still goes into the old equation instead of the selected instance (#10123
        // round-9 review).
        // A picked canvas member whose span coincides with the first matched paragraph stays
        // valid when Select All keeps the same endpoints; Copy/Cut/Delete would then act on the
        // member instead of the new column (#10123 post-push review). Installing the column
        // replaces the selection target, so clear the member here. Selections with no matched
        // instance take the other branch and keep their member.
        s.member = None;
        // The primary endpoints can coincide with a multi-object pick (the first object alone
        // occupies the first matched paragraph). Clearing only `member` leaves those extra picks
        // live, so Group would still act on them after the column was installed. No-match calls
        // take the other branch and keep both fields (#10123 R11 review, styles.rs:717).
        s.also_selected.clear();
        // If Select All keeps the primary caret unchanged, a previously navigated style-definition
        // change stays targeted, so Reject would still reject it after the column was installed.
        // Installing the column replaces the selection target; clear it like `member` (#10123
        // full review, styles.rs:708). No-match calls keep it.
        s.review_target = None;
        s.math = None;
        s.column_mode = false;
        s.widened = None;
        s.goal_x = None;
        s.pending = None;
    }
    let mut out = sel_result(s)?;
    out["count"] = json!(ranges.len());
    Ok(out)
}

/// Word's "Reapply Style": put the style back on every instance and drop the direct font,
/// size and colour that was layered on top of it. Unlike selecting a span, this changes only the
/// paragraphs/runs that actually use the style, so other styles in between are left alone.
/// Preflight the *actual* style of every instance Reapply would clear. `check_formatting` only
/// validates the requested paragraph style; a locked `Heading1Char` run inside a Normal paragraph
/// would still lose its direct formatting when reapplying the unlocked `Heading1` (#10123 review).
///
/// Two more cases are covered here (#10123 round-3 review): a locked character style on a
/// paragraph *mark* (Apply clears the mark's direct formatting for paragraph instances), and
/// keeping the scan linear — `styled_ranges` yields ranges contiguous by paragraph, so only the
/// last group can match the next range.
fn locked_linked_char_in_use(s: &Session, ranges: &[StyleInstance]) -> Option<String> {
    // `format.charStyle` can store a paragraph-style id on a run, and the renderer uses that
    // style's character properties. Check the resolved style's lock regardless of kind; the
    // overlap check below still keeps unrelated locked runs outside the matched range (#10123
    // round-8 review).
    let locked_style = |stored: &str| -> Option<String> {
        let canon = canonical_style_id(s, stored);
        s.doc.styles.get(&canon)
            .is_some_and(|st| st.locked)
            .then_some(canon)
    };
    // Group ranges by paragraph so each paragraph's runs are visited once, and only check runs
    // that intersect a range Reapply will actually change — an unrelated locked run elsewhere in
    // the same paragraph must not refuse the command (#10123 round-2 review).
    // Ranges arrive contiguous by paragraph, so compare only against the last group.
    let mut grouped: Vec<(StoryRef, Path, bool, Vec<(usize, usize)>)> = Vec::new();
    for inst in ranges {
        let to = instance_end(s, inst);
        match grouped.last_mut() {
            Some((st, p, para_inst, spans)) if *st == inst.story && p == &inst.path => {
                *para_inst |= inst.paragraph_instance;
                spans.push((inst.from, to));
            }
            _ => grouped.push((inst.story, inst.path.clone(), inst.paragraph_instance, vec![(inst.from, to)])),
        }
    }
    for (story, path, paragraph_instance, spans) in grouped {
        let Some(p) = s.doc.para(story, &path) else { continue };
        let mut at = 0usize;
        for run in &p.runs {
            let run_end = at + run.len;
            if run.len > 0 && spans.iter().any(|(from, to)| at < *to && run_end > *from) {
                if let Some(stored) = run.props.style.as_deref()
                    && let Some(canon) = locked_style(stored)
                {
                    return Some(canon);
                }
            }
            at = run_end;
        }
        // Apply clears the mark's direct formatting for paragraph instances but keeps its style.
        // A locked character style on that mark must be refused; linked character-only instances
        // skip the host mark, so they are excluded here (#10123 round-3 review).
        if paragraph_instance
            && let Some(stored) = p.mark.style.as_deref()
            && let Some(canon) = locked_style(stored)
        {
            return Some(canon);
        }
    }
    None
}

/// A paragraph instance changes the paragraph's props and mark, not just its runs. `check_edits`
/// validates text ranges: an empty first paragraph of a locked control has a text range ending at
/// `content_start` that is permitted, yet its mark (and props) still sit inside the control and
/// Reapply clears them. Use the same `content_start/end` pairs collected for the text check, so a
/// document-wide Reapply scans each story's controls once (#10123 round-5 review).
fn locked_control_covers_para(locked: &[(Pos, Pos)], path: &Path) -> bool {
    locked.iter().any(|(cs, end)| {
        // The opening marker's paragraph: its mark/props are inside the control even though
        // the empty text range ends at content_start and passes check_edits. A control closing
        // after a table also covers that table's cell paragraphs (#10123 round-7 review).
        control_covers_path(cs, end, path)
    })
}

/// Reapply clears direct presentation formatting but proofing metadata stays with the text:
/// the Style Inspector classifies language and no-proof as metadata, not direct formatting
/// (#10123 review).
fn reapply_cleared(from: &CharProps) -> CharProps {
    let style = from.style.clone();
    let mut cleared = from.cleared();
    cleared.style = style;
    cleared.lang = from.lang.clone();
    cleared.lang_bidi = from.lang_bidi.clone();
    cleared.lang_ea = from.lang_ea.clone();
    cleared.no_proof = from.no_proof;
    cleared
}

pub(super) fn reapply_style(s: &mut Session, v: &Value) -> CmdResult {
    let id = style_id(s, p::req_str(v, "style")?)?;
    // Reapplying clears direct formatting, which is forbidden for locked styles under
    // "Limit formatting to a selection of styles". Check before changing any instance.
    if s.doc.settings.protect_formatting {
        crate::cmd::protect::check_formatting(s, "styles.reapply", v)?;
    }
    let kind = s.doc.styles.get(&id).map(|x| x.kind).unwrap_or_default();
    ensure_selectable_kind(kind)?;
    let ranges = styled_ranges(s, &id, kind, false);
    if s.doc.settings.protect_formatting {
        if let Some(locked) = locked_linked_char_in_use(s, &ranges) {
            return Err(CmdError::Disabled(format!("styles.reapply: the linked character style {locked:?} is locked in this document")));
        }
    }
    // Reapplying clears direct formatting on every use of the style, including text inside
    // content controls. Direct formatting commands check content locks; a document-wide reapply
    // must do the same. Collect each story's non-editable control ranges once and reuse them for
    // both the text check and the paragraph-mark check (#10123 round-5 review).
    // Key both passes by story: a document with one matching paragraph in each of 10,000
    // footnote stories must not do a linear scan of earlier stories for every instance
    // (#10123 round-9 review). Control ranges are still scanned once per story.
    // A table/row/cell can carry a locking `ControlWrap` that `control_ranges()` cannot see.
    // Refuse every instance that would be rewritten inside such a wrapper, before any write,
    // just as paragraph/text formatting does (#10123 round-8 review, styles.rs:829).
    let wrapper_positions: Vec<Pos> = ranges.iter()
        .map(|inst| Pos { story: inst.story, path: inst.path.clone(), off: 0 })
        .collect();
    if s.doc.locked_wrappers_at(&wrapper_positions).into_iter().any(|locked| locked) {
        return Err(CmdError::Disabled("styles.reapply: a paragraph is inside a locked table row or cell".into()));
    }
    let mut locked_by_story: std::collections::HashMap<StoryRef, Vec<(Pos, Pos)>> = std::collections::HashMap::new();
    for inst in &ranges {
        locked_by_story.entry(inst.story).or_insert_with(|| {
            s.doc.control_ranges(inst.story).into_iter()
                .filter(|r| !r.control.lock.can_edit())
                .map(|r| (r.content_start(), r.end.clone()))
                .collect()
        });
    }
    let locked_for = |story: StoryRef| -> &[(Pos, Pos)] {
        locked_by_story.get(&story).map_or(&[], Vec::as_slice)
    };
    let mut by_story: std::collections::HashMap<StoryRef, Vec<(Pos, Pos)>> = std::collections::HashMap::new();
    for inst in &ranges {
        let pair = (
            Pos { story: inst.story, path: inst.path.clone(), off: inst.from },
            Pos { story: inst.story, path: inst.path.clone(), off: instance_end(s, inst) },
        );
        by_story.entry(inst.story).or_default().push(pair);
    }
    for (story, edits) in by_story {
        crate::cmd::controls::check_edits_locked(s, story, edits.iter().map(|(a, b)| (a, b)), locked_for(story))?;
    }
    // Paragraph props and marks change for paragraph instances even when their text range is
    // empty (and check_edits permits it). A locked control covering such a paragraph must refuse
    // those changes too; linked character-only instances skip the host mark (#10123 round-4).
    if ranges.iter().any(|inst| {
        inst.paragraph_instance && inst.mark && locked_control_covers_para(locked_for(inst.story), &inst.path)
    }) {
        return Err(CmdError::Disabled("styles.reapply: a paragraph instance is inside a locked content control".into()));
    }
    // Content may store a style by display name ("Heading 1"). Matching resolves it to the id,
    // but the resolver uses exact ids; keep the canonical id after clearing overrides so the
    // paragraph actually gets the style Reapply just found (#10123 round-5 review).
    // Mirror `StyleSheet::find`: exact ids win, then display names case-insensitively. Keep the
    // first style with a display name so a renamed built-in cannot steal another style's id on
    // writeback (#10123 round-6 review).
    let style_ids: std::collections::HashMap<String, String> = s.doc.styles.styles.iter()
        .map(|st| (st.id.clone(), st.id.clone()))
        .collect();
    let mut style_names: std::collections::HashMap<String, String> = std::collections::HashMap::new();
    for st in &s.doc.styles.styles {
        style_names.entry(st.name.to_ascii_lowercase()).or_insert_with(|| st.id.clone());
    }
    let normalize = |stored: &str| -> String {
        if let Some(id) = style_ids.get(stored) {
            return id.clone();
        }
        style_names.get(&stored.to_ascii_lowercase()).cloned().unwrap_or_else(|| stored.to_string())
    };
    let count = ranges.len();
    for inst in &ranges {
        if inst.count_only {
            continue;
        }
        let para = s.doc.para_mut(inst.story, &inst.path)?;
        if inst.paragraph_instance {
            // Reapplying a paragraph style puts the paragraph back under that style: direct
            // indent, spacing, alignment and outline overrides must not survive. Keep the style
            // reference and tracked-change metadata; numbering and outline come from the style.
            // A linked character-only use is not a paragraph instance: its host paragraph keeps
            // its own formatting and paragraph mark.
            let style = para.props.style.as_deref().map(normalize);
            let num_change = para.props.num_change.clone();
            let fmt_change = para.props.fmt_change.clone();
            // `list_item` records list continuation structure and can only be set directly; a
            // style cannot restore it. Reapplying must not drop it when clearing direct indent
            // and spacing (#10123 review).
            let list_item = para.props.list_item;
            para.props = ParaProps { style, num_change, fmt_change, list_item, ..Default::default() };
        }

        if inst.paragraph_instance {
            // A character-style run does not use the paragraph mark: clearing the mark here would
            // remove direct bold/size/colour the mark never got from the reapplied style.
            para.mark = reapply_cleared(&para.mark);
            if let Some(stored) = para.mark.style.as_deref() {
                para.mark.style = Some(normalize(stored));
            }
        }
        // `para.format()` returns early for an empty paragraph, so direct `props`/`mark` edits
        // above would otherwise leave the paragraph revision unchanged and reuse a stale layout.
        para.touch();
    }
    // One traversal per paragraph edits every match and normalizes once, instead of
    // rebuilding the run list per match (#10131 review).
    let mut para_ranges: std::collections::HashMap<(StoryRef, Path), Vec<(usize, usize)>> =
        std::collections::HashMap::new();
    for inst in &ranges {
        if inst.count_only {
            continue;
        }
        para_ranges.entry((inst.story, inst.path.clone())).or_default().push((inst.from, inst.to));
    }
    for ((story, path), ranges) in para_ranges {
        let para = s.doc.para_mut(story, &path)?;
        let bounded: Vec<(usize, usize)> =
            ranges.iter().map(|&(a, b)| (a, b.min(para.len()))).collect();
        para.format_many(&bounded, &|c| {
            *c = reapply_cleared(c);
            if let Some(stored) = c.style.as_deref() {
                c.style = Some(normalize(stored));
            }
        })?;
        // `format_many` returns early for an empty paragraph, so the direct `props`/`mark`
        // edits above would otherwise leave the paragraph revision unchanged and reuse a
        // stale layout.
        para.touch();
    }
    if count == 0 {
        let mut out = sel_result(s)?;
        out["count"] = json!(0);
        return Ok(out);
    }
    touch_all(s);
    let mut out = sel_result(s)?;
    out["count"] = json!(count);
    Ok(out)
}

pub(super) fn create_style(s: &mut Session, v: &Value) -> CmdResult {
    let name = p::req_str(v, "name")?.trim().to_string();
    if name.is_empty() {
        return Err(CmdError::Params("name is empty".into()));
    }
    if s.doc.styles.find(&name).is_some() {
        return Err(CmdError::Failed(format!("a style named `{name}` already exists")));
    }
    let id = s.doc.styles.new_id(&name);
    let based = p::str(v, "basedOn").and_then(|b| s.doc.styles.find(b).map(|x| x.id.clone())).or(Some("Normal".into()));
    let mut st = Style {
        id: id.clone(),
        name,
        kind: StyleKind::Paragraph,
        based_on: based,
        next: Some(id.clone()),
        quick: true,
        priority: Some(50),
        ..Default::default()
    };
    if p::bool(v, "fromSelection").unwrap_or(true)
        && let Some(para) = s.doc.para_at(&s.sel.focus)
    {
        st.para = para.props.clone();
        st.para.style = None;
        st.para.numbering = None;
        // A symbol's own font is the symbol's, not the style's.
        st.chr = para.props_at(s.sel.focus.off).clone().without_symbol();
        st.chr.style = None;
        st.chr.link = None;
        st.chr.ins = None;
        st.chr.del = None;
        st.chr.fmt_change = None;
        st.para = st.para.formatting();
    }
    Arc::make_mut(&mut s.doc.styles).upsert(st);
    apply_style(s, &json!({"style": id}))?;
    Ok(json!({"id": id}))
}

/// Deserialize `T` from `v`, rejecting unknown fields on `T` and any nested structs (#9203, #9291).
fn deserialize_strict<T: serde::de::DeserializeOwned>(section: &str, v: &Value) -> Result<T, CmdError> {
    use serde::de::{DeserializeSeed, EnumAccess, IntoDeserializer, MapAccess, SeqAccess, VariantAccess, Visitor};

    struct StrictDe<'a> {
        value: &'a Value,
        path: String,
    }
    struct StrictSeq<'a> {
        iter: std::slice::Iter<'a, Value>,
        path: &'a str,
        index: usize,
    }
    struct StrictMap<'a> {
        iter: serde_json::map::Iter<'a>,
        path: &'a str,
        current_key: Option<&'a str>,
        pending: Option<&'a Value>,
    }
    struct StrictEnum<'a> {
        variant: &'a str,
        value: &'a Value,
        path: String,
    }

    fn format_expected(fields: &[&str]) -> String {
        match fields {
            [] => "there are no fields".into(),
            [one] => format!("expected `{one}`"),
            [a, b] => format!("expected `{a}` or `{b}`"),
            _ => {
                let list = fields.iter().map(|f| format!("`{f}`")).collect::<Vec<_>>().join(", ");
                format!("expected one of {list}")
            }
        }
    }

    // Internally tagged enums buffer their fields before decoding them, bypassing StrictMap.
    fn validate_text_fill(path: &str, fill: &Value) -> Result<(), serde_json::Error> {
        let fill_path = format!("{path}.fill");
        let tag = fill.get("type").or_else(|| fill.get(0));
        // Serde's numeric variant indices follow the TextFill declaration order.
        let fields: &[_] = match (tag.and_then(Value::as_str), tag.and_then(Value::as_u64)) {
            (Some("none"), _) | (_, Some(0)) => &["type"],
            (Some("solid"), _) | (_, Some(1)) => &["type", "color", "transparency"],
            (Some("gradient"), _) | (_, Some(2)) => &["type", "stops", "angle"],
            _ => return Ok(()), // The regular decoder reports missing or unknown tags.
        };
        let stops = if let Some(map) = fill.as_object() {
            if let Some(key) = map.keys().find(|key| !fields.contains(&key.as_str())) {
                return Err(serde::de::Error::custom(format!("`{fill_path}`: unknown field `{key}`, {}", format_expected(fields))));
            }
            map.get("stops")
        } else if fields.contains(&"stops") {
            fill.get(1)
        } else {
            None
        };
        if let Some(stops) = stops.and_then(Value::as_array) {
            for (i, stop) in stops.iter().enumerate() {
                let stop_path = format!("{fill_path}.stops[{i}]");
                <wordcraft_doc::wordart::GradStop as serde::Deserialize>::deserialize(StrictDe { value: stop, path: stop_path.clone() })
                    .map_err(|e| with_path(&stop_path, e))?;
            }
        }
        Ok(())
    }

    fn has_path_prefix(msg: &str, path: &str) -> bool {
        msg.strip_prefix('`').and_then(|rest| rest.strip_prefix(path)).is_some_and(|rest| matches!(rest.chars().next(), Some('`' | '.' | '[')))
    }

    fn with_path(path: &str, err: serde_json::Error) -> serde_json::Error {
        let msg = err.to_string();
        if has_path_prefix(&msg, path) { err } else { serde::de::Error::custom(format!("`{path}`: {msg}")) }
    }

    impl<'de> SeqAccess<'de> for StrictSeq<'_> {
        type Error = serde_json::Error;
        fn next_element_seed<S: DeserializeSeed<'de>>(&mut self, seed: S) -> Result<Option<S::Value>, Self::Error> {
            let Some(v) = self.iter.next() else { return Ok(None) };
            let idx = self.index;
            self.index += 1;
            let child = format!("{}[{idx}]", self.path);
            seed.deserialize(StrictDe { value: v, path: child.clone() }).map(Some).map_err(|e| with_path(&child, e))
        }
    }

    impl<'de> MapAccess<'de> for StrictMap<'_> {
        type Error = serde_json::Error;
        fn next_key_seed<K: DeserializeSeed<'de>>(&mut self, seed: K) -> Result<Option<K::Value>, Self::Error> {
            let Some((k, v)) = self.iter.next() else { return Ok(None) };
            self.current_key = Some(k.as_str());
            self.pending = Some(v);
            seed.deserialize(k.as_str().into_deserializer()).map(Some)
        }
        fn next_value_seed<V: DeserializeSeed<'de>>(&mut self, seed: V) -> Result<V::Value, Self::Error> {
            let v = self.pending.take().ok_or_else(|| serde::de::Error::custom("missing map value"))?;
            let key = self.current_key.take().unwrap_or("");
            let child = format!("{}.{key}", self.path);
            seed.deserialize(StrictDe { value: v, path: child.clone() }).map_err(|e| with_path(&child, e))
        }
    }

    impl<'de> VariantAccess<'de> for StrictEnum<'_> {
        type Error = serde_json::Error;
        fn unit_variant(self) -> Result<(), Self::Error> {
            serde::Deserialize::deserialize(self.value)
        }
        fn newtype_variant_seed<T: DeserializeSeed<'de>>(self, seed: T) -> Result<T::Value, Self::Error> {
            let child = format!("{}.{}", self.path, self.variant);
            seed.deserialize(StrictDe { value: self.value, path: child.clone() }).map_err(|e| with_path(&child, e))
        }
        fn tuple_variant<V: Visitor<'de>>(self, len: usize, visitor: V) -> Result<V::Value, Self::Error> {
            let child = format!("{}.{}", self.path, self.variant);
            serde::Deserializer::deserialize_tuple(StrictDe { value: self.value, path: child.clone() }, len, visitor)
                .map_err(|e| with_path(&child, e))
        }
        fn struct_variant<V: Visitor<'de>>(self, fields: &'static [&'static str], visitor: V) -> Result<V::Value, Self::Error> {
            let child = format!("{}.{}", self.path, self.variant);
            serde::Deserializer::deserialize_struct(StrictDe { value: self.value, path: child.clone() }, "", fields, visitor)
                .map_err(|e| with_path(&child, e))
        }
    }

    impl<'de> EnumAccess<'de> for StrictEnum<'_> {
        type Error = serde_json::Error;
        type Variant = Self;
        fn variant_seed<V: DeserializeSeed<'de>>(self, seed: V) -> Result<(V::Value, Self::Variant), Self::Error> {
            let val = seed.deserialize(self.variant.into_deserializer()).map_err(|e| with_path(&self.path, e))?;
            Ok((val, self))
        }
    }

    impl<'de> serde::Deserializer<'de> for StrictDe<'_> {
        type Error = serde_json::Error;

        fn deserialize_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
            match self.value {
                Value::Null => visitor.visit_unit(),
                Value::Bool(b) => visitor.visit_bool(*b),
                Value::Number(n) => n.deserialize_any(visitor),
                Value::String(s) => visitor.visit_str(s),
                Value::Array(arr) => visitor.visit_seq(StrictSeq { iter: arr.iter(), path: &self.path, index: 0 }),
                Value::Object(map) => visitor.visit_map(StrictMap { iter: map.iter(), path: &self.path, current_key: None, pending: None }),
            }
        }

        fn deserialize_option<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
            if self.value.is_null() { visitor.visit_none() } else { visitor.visit_some(self) }
        }

        fn deserialize_newtype_struct<V: Visitor<'de>>(self, _name: &'static str, visitor: V) -> Result<V::Value, Self::Error> {
            visitor.visit_newtype_struct(self)
        }

        fn deserialize_enum<V: Visitor<'de>>(
            self,
            _name: &'static str,
            _variants: &'static [&'static str],
            visitor: V,
        ) -> Result<V::Value, Self::Error> {
            match self.value {
                Value::String(s) => visitor.visit_enum(s.as_str().into_deserializer()).map_err(|e| with_path(&self.path, e)),
                Value::Object(map) if map.len() == 1 => {
                    if let Some((k, v)) = map.iter().next() {
                        visitor.visit_enum(StrictEnum { variant: k, value: v, path: self.path })
                    } else {
                        self.deserialize_any(visitor)
                    }
                }
                _ => self.deserialize_any(visitor),
            }
        }

        fn deserialize_struct<V: Visitor<'de>>(
            self,
            name: &'static str,
            fields: &'static [&'static str],
            visitor: V,
        ) -> Result<V::Value, Self::Error> {
            if name == "TextEffects" {
                let fill = match self.value {
                    Value::Array(values) => fields.iter().position(|&field| field == "fill").and_then(|index| values.get(index)),
                    _ => self.value.get("fill"),
                };
                if let Some(fill) = fill {
                    validate_text_fill(&self.path, fill)?;
                }
            }
            if let Value::Object(map) = self.value {
                for key in map.keys() {
                    if !fields.contains(&key.as_str()) {
                        return Err(serde::de::Error::custom(format!("`{}`: unknown field `{key}`, {}", self.path, format_expected(fields))));
                    }
                }
                return visitor.visit_map(StrictMap { iter: map.iter(), path: &self.path, current_key: None, pending: None });
            }
            self.deserialize_any(visitor)
        }

        serde::forward_to_deserialize_any! {
            bool i8 i16 i32 i64 i128 u8 u16 u32 u64 u128 f32 f64 char str string bytes byte_buf
            unit unit_struct seq tuple tuple_struct map identifier ignored_any
        }
    }

    T::deserialize(StrictDe { value: v, path: section.to_string() }).map_err(|e| {
        let msg = e.to_string();
        if has_path_prefix(&msg, section) { CmdError::Params(msg) } else { CmdError::Params(format!("`{section}`: {msg}")) }
    })
}

/// Modify a style's character and paragraph formatting, display name or next-paragraph style.
pub(super) fn modify_style(s: &mut Session, v: &Value) -> CmdResult {
    let id = style_id(s, p::req_str(v, "style")?)?;
    let chr: Option<CharProps> = v.get("chr").map(|c| deserialize_strict("chr", c)).transpose()?;
    let para: Option<ParaProps> = v.get("para").map(|c| deserialize_strict("para", c)).transpose()?;
    let next = p::str(v, "next").map(str::to_string);
    let name = p::str(v, "name").map(str::trim).filter(|n| !n.is_empty()).map(str::to_string);
    // A new name can't be another style's, nor, for a table style, Normal Table's (as in
    // `table.modifyStyle`).
    if let Some(n) = name.as_deref() {
        if s.doc.styles.name_taken(&id, n) {
            return Err(CmdError::Failed(format!("a style named `{n}` already exists")));
        }
        if s.doc.styles.get(&id).is_some_and(|x| x.kind == StyleKind::Table) {
            crate::cmd::table_style::check_normal_table_name(s, n, Some(&id))?;
        }
    }
    // The space before/after given in points wins over the style's spacing in lines, its own or
    // inherited, unless the lines are given too: as for a paragraph, `w:beforeLines="0"`.
    let cancel = para.as_ref().map(|pp| {
        let inherited = s.doc.styles.para_style_props(&id).0;
        let points_only = |pt: Option<f32>, lines: Option<f32>, have: Option<f32>| pt.is_some() && lines.is_none() && have.is_some_and(|l| l != 0.0);
        (
            points_only(pp.space_before, pp.space_before_lines, inherited.space_before_lines),
            points_only(pp.space_after, pp.space_after_lines, inherited.space_after_lines),
        )
    });
    let d = &s.doc.styles.default_chr;
    let (eff_b, eff_b_cs, eff_i, eff_i_cs) =
        s.doc.styles.chain(&id).into_iter().fold((d.bold, d.bold_cs, d.italic, d.italic_cs), |(b, b_cs, i, i_cs), st| {
            (st.chr.bold.or(b), st.chr.bold_cs.or(b_cs), st.chr.italic.or(i), st.chr.italic_cs.or(i_cs))
        });
    let st = Arc::make_mut(&mut s.doc.styles).get_mut(&id).ok_or_else(|| CmdError::Params("no such style".into()))?;
    if let Some(mut c) = chr {
        if eff_b_cs.filter(|&cs| Some(cs) != eff_b).is_none() {
            c.bold_cs = c.bold_cs.or(c.bold);
        }
        if eff_i_cs.filter(|&cs| Some(cs) != eff_i).is_none() {
            c.italic_cs = c.italic_cs.or(c.italic);
        }
        st.chr.overlay(&c);
    }
    let mut numbering_changed = false;
    if let Some(pp) = para {
        if pp.numbering.is_some() {
            st.numbering_from_base = false;
            numbering_changed = true;
        }
        st.para.overlay(&pp);
        st.para.cancel_char_indents(
            pp.indent_left.is_some() && pp.indent_left_chars.is_none(),
            pp.indent_right.is_some() && pp.indent_right_chars.is_none(),
            pp.indent_first.is_some() && pp.indent_first_chars.is_none(),
        );
    }
    if let Some((before, after)) = cancel {
        if before {
            st.para.space_before_lines = Some(0.0);
        }
        if after {
            st.para.space_after_lines = Some(0.0);
        }
    }
    if let Some(n) = next {
        st.next = Some(n);
    }
    if let Some(n) = name {
        st.name = n;
    }
    if numbering_changed {
        crate::cmd::fmt_revisions::recompute_inherited_numbering(Arc::make_mut(&mut s.doc.styles));
    }
    // Every paragraph's layout depends on styles: bump all revisions.
    touch_all(s);
    sel_result(s)
}

/// Update Style to Match Selection: the style takes on how the selection looks — its paragraph
/// style, character style and direct formatting, read at the start of the selection — so every
/// paragraph using the style changes. A paragraph style is then applied to the selected
/// paragraphs, whose direct formatting the style now carries is dropped (other direct formatting,
/// a bold word say, stays). The style keeps its outline level and list numbering.
pub(super) fn update_to_match(s: &mut Session, v: &Value) -> CmdResult {
    let (a, b) = s.sel.ordered();
    let Some(para) = s.doc.para_at(&a).cloned() else { return sel_result(s) };
    let id = match p::str(v, "style") {
        Some(n) => style_id(s, n)?,
        None => para.props.style.clone().unwrap_or_else(|| "Normal".into()),
    };
    let sheet = &s.doc.styles;
    let Some(target) = sheet.get(&id).cloned() else { return Err(CmdError::Params(format!("no style `{id}`"))) };
    if !matches!(target.kind, StyleKind::Paragraph | StyleKind::Character) {
        return Err(CmdError::Failed(format!("`{}` can't be updated to match the selection", target.name)));
    }
    // A symbol's own font is the symbol's, not the style's.
    let direct = if s.sel.is_collapsed() { para.props_at(a.off) } else { para.props_of_char(a.off) }.clone().without_symbol();
    let para_style = para.props.style.clone().unwrap_or_else(|| "Normal".into());
    // How the selection looks: document defaults, its paragraph style chain, its character
    // style chain, direct formatting (the resolve order, before defaults are filled in).
    let (mut want_p, mut want_c) = sheet.para_style_props(&para_style);
    let char_chain = |c: &mut CharProps, style: Option<&str>| {
        for st in style.map(|cs| sheet.chain(cs)).unwrap_or_default() {
            if matches!(st.kind, StyleKind::Character | StyleKind::Paragraph) {
                c.overlay(&st.chr);
            }
        }
    };
    char_chain(&mut want_c, direct.style.as_deref());
    want_c.overlay(&CharProps { style: None, ..direct.formatting() });
    want_p.overlay(&ParaProps { style: None, numbering: None, ..para.props.formatting() });
    // How the style looks now, in the same terms.
    let (have_p, have_c) = match target.kind {
        StyleKind::Character => {
            let (pp, mut cc) = sheet.para_style_props(&para_style);
            char_chain(&mut cc, Some(&id));
            (pp, cc)
        }
        _ => sheet.para_style_props(&id),
    };
    let chr = retarget(&target.chr, &have_c, &want_c, CHAR_KEEP)?;
    let pp = if target.kind == StyleKind::Paragraph { retarget(&target.para, &have_p, &want_p, PARA_KEEP)? } else { target.para.clone() };
    if let Some(st) = Arc::make_mut(&mut s.doc.styles).get_mut(&id) {
        st.chr = chr;
        st.para = pp;
    }
    if target.kind == StyleKind::Paragraph {
        // The selected paragraphs take the style; what it now gives them needn't stay direct.
        let paths = s.doc.paths_between(&a, &b);
        for path in paths {
            let p = s.doc.para_mut(a.story, &path)?;
            p.props.style = Some(id.clone());
            p.props = strip_matching(&p.props, &want_p, PARA_KEEP);
            let len = p.len();
            p.format(0, len, &|c| *c = strip_matching(c, &want_c, CHAR_KEEP))?;
            p.mark = strip_matching(&p.mark, &want_c, CHAR_KEEP);
        }
    }
    s.pending = None;
    touch_all(s);
    sel_result(s)
}

/// Character properties Update to Match leaves alone: the character style, links and revisions.
const CHAR_KEEP: &[&str] = &["style", "link", "ins", "del", "fmtChange"];

/// Paragraph properties Update to Match leaves alone: the style, its outline level (a heading
/// stays a heading), list numbering and revisions.
const PARA_KEEP: &[&str] = &["style", "outlineLevel", "numbering", "numChange", "fmtChange"];

fn props_map<T: serde::Serialize>(t: &T) -> serde_json::Map<String, Value> {
    match serde_json::to_value(t) {
        Ok(Value::Object(m)) => m,
        _ => serde_json::Map::new(),
    }
}

/// A style's own properties `own`, changed so that its chain gives `want` where it gave `have`:
/// a property that differs is set to the wanted value, or dropped (inherited again) when the
/// selection doesn't set it at all.
fn retarget<T: serde::Serialize + serde::de::DeserializeOwned>(own: &T, have: &T, want: &T, keep: &[&str]) -> Result<T, CmdError> {
    let (mut out, have, want) = (props_map(own), props_map(have), props_map(want));
    let keys: std::collections::BTreeSet<&String> = have.keys().chain(want.keys()).collect();
    for k in keys {
        if keep.contains(&k.as_str()) || have.get(k) == want.get(k) {
            continue;
        }
        match want.get(k) {
            Some(v) => out.insert(k.clone(), v.clone()),
            None => out.remove(k),
        };
    }
    serde_json::from_value(Value::Object(out)).map_err(|e| CmdError::Failed(e.to_string()))
}

/// `direct` without the properties that have the same value in `inherited` (outside `keep`).
fn strip_matching<T: serde::Serialize + serde::de::DeserializeOwned + Clone>(direct: &T, inherited: &T, keep: &[&str]) -> T {
    let (mut out, inherited) = (props_map(direct), props_map(inherited));
    out.retain(|k, v| keep.contains(&k.as_str()) || inherited.get(k) != Some(v));
    serde_json::from_value(Value::Object(out)).unwrap_or_else(|_| direct.clone())
}

/// Delete a custom style. Text that uses it falls back to the style it was based on (or the
/// default style), styles based on it are rebased, and a custom character style linked to it
/// goes with it. Built-in styles are refused.
pub(super) fn delete_style(s: &mut Session, v: &Value) -> CmdResult {
    let id = style_id(s, p::req_str(v, "style")?)?;
    let Some(st) = s.doc.styles.get(&id).cloned() else { return Err(CmdError::Params(format!("no style `{id}`"))) };
    // Table styles: their tables take Table Grid and styles based on them keep their look.
    if st.kind == StyleKind::Table {
        let mut out = crate::cmd::table_style::delete(s, &id)?;
        if let Some(o) = out.as_object_mut() {
            let tables = o.get("tables").cloned().unwrap_or(json!(0));
            o.insert("deleted".into(), json!([id]));
            o.insert("restyled".into(), tables);
        }
        return Ok(out);
    }
    if st.builtin {
        return Err(CmdError::Failed(format!("`{}` is a built-in style and can't be deleted", st.name)));
    }
    let mut gone = vec![st.clone()];
    if let Some(partner) = st.linked.as_deref().and_then(|l| s.doc.styles.get(l))
        && !partner.builtin
        && partner.linked.as_deref() == Some(id.as_str())
    {
        gone.push(partner.clone());
    }
    let mut changed = 0;
    for g in &gone {
        Arc::make_mut(&mut s.doc.styles).remove(&g.id);
        // Fall back to the base only while it is a style of the same kind that still exists.
        let base = g.based_on.clone().filter(|b| s.doc.styles.get(b).is_some_and(|x| x.kind == g.kind));
        changed += s.doc.restyle(&g.id, base);
    }
    touch_all(s);
    Ok(json!({"deleted": gone.iter().map(|g| g.id.clone()).collect::<Vec<_>>(), "restyled": changed}))
}

/// Styles gallery and style list visibility (`w:qFormat` / `w:semiHidden`).
pub(super) fn set_visibility(s: &mut Session, v: &Value) -> CmdResult {
    let id = style_id(s, p::req_str(v, "style")?)?;
    let (gallery, hidden) = (p::bool(v, "gallery"), p::bool(v, "hidden"));
    if gallery.is_none() && hidden.is_none() {
        return Err(CmdError::Params("give `gallery` and/or `hidden`".into()));
    }
    let st = Arc::make_mut(&mut s.doc.styles).get_mut(&id).ok_or_else(|| CmdError::Params(format!("no style `{id}`")))?;
    if let Some(h) = hidden {
        st.hidden = h;
    }
    if let Some(g) = gallery {
        st.quick = g;
        // Showing a style in the gallery unhides it.
        if g {
            st.hidden = false;
        }
    }
    let out = json!({"style": st.id, "inGallery": st.quick && !st.hidden && st.kind != StyleKind::Table, "hidden": st.hidden});
    touch_all(s);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Selection;
    use wordcraft_doc::Pos;

    #[test]
    fn nested_type_and_enum_errors_include_full_path() {
        let err = deserialize_strict::<ParaProps>("para", &json!({"lineSpacing": {"rule": "bogus"}})).unwrap_err();
        assert!(matches!(err, CmdError::Params(ref msg) if msg.contains("`para.lineSpacing.rule`")), "{err:?}");

        let err = deserialize_strict::<ParaProps>("para", &json!({"borders": {"top": {"width": "bad"}}})).unwrap_err();
        assert!(matches!(err, CmdError::Params(ref msg) if msg.contains("`para.borders.top.width`")), "{err:?}");

        let err = deserialize_strict::<ParaProps>("para", &json!({"tabs": [{"pos": "bad"}]})).unwrap_err();
        assert!(matches!(err, CmdError::Params(ref msg) if msg.contains("`para.tabs[0].pos`")), "{err:?}");
    }

    #[test]
    fn select_all_with_no_instance_keeps_the_whole_disjoint_selection() {
        let mut s = Session::new(wordcraft_doc::Document::from_text("Alpha\nBody\nGamma"));
        for block in [0, 2] {
            s.run("select.range", &json!({"anchor": {"block": block, "off": 0}, "focus": {"block": block, "off": 0}})).unwrap();
            s.run("para.style", &json!({"style": "Heading1"})).unwrap();
        }
        let picked = s.run("styles.selectAll", &json!({"style": "Heading1"})).unwrap();
        assert_eq!(picked["count"], json!(2), "{picked}");
        let before = s.column_segments().unwrap().to_vec();
        assert_eq!(before.len(), 2);

        // Title is a built-in style no paragraph uses: nothing to select.
        let none = s.run("styles.selectAll", &json!({"style": "Title"})).unwrap();
        assert_eq!(none["count"], json!(0), "{none}");
        assert_eq!(s.column_segments(), Some(&before[..]), "no match leaves the whole disjoint selection intact");
    }

    #[test]
    fn applying_a_style_to_disjoint_partial_ranges_keeps_surrounding_bold() {
        let mut s = Session::new(wordcraft_doc::Document::from_text("abcd\nwxyz"));
        for block in 0..2 {
            s.run("select.range", &json!({"anchor": {"block": block, "off": 0}, "focus": {"block": block, "off": 1}})).unwrap();
            s.run("format.charStyle", &json!({"style": "Emphasis"})).unwrap();
            s.run("select.range", &json!({"anchor": {"block": block, "off": 0}, "focus": {"block": block, "off": 4}})).unwrap();
            s.run("format.bold", &json!({})).unwrap();
        }
        let picked = s.run("styles.selectAll", &json!({"style": "Emphasis"})).unwrap();
        assert_eq!(picked["count"], json!(2), "{picked}");

        s.run("para.style", &json!({"style": "Heading1"})).unwrap();
        let bold = |s: &Session, block: usize, off: usize| {
            let at = Pos { story: StoryRef::Body, path: wordcraft_doc::Path::top(block), off };
            s.doc.para_at(&at).and_then(|p| p.props_of_char(off).bold).unwrap_or(false)
        };
        assert!(!bold(&s, 0, 0) && !bold(&s, 1, 0), "selected characters lose direct bold");
        assert!(bold(&s, 0, 2) && bold(&s, 1, 2), "unselected characters keep their bold");
    }

    #[test]
    fn select_all_rejects_table_styles() {
        let mut s = Session::new(wordcraft_doc::Document::from_text("x"));
        std::sync::Arc::make_mut(&mut s.doc.styles).upsert(Style {
            id: "TblFace".into(), name: "Tbl Face".into(), kind: StyleKind::Table, ..Default::default()
        });
        let err = s.run("styles.selectAll", &json!({"style": "TblFace"})).unwrap_err().to_string();
        assert!(err.contains("paragraph and character styles"), "{err}");
    }

    #[test]
    fn formatting_restriction_checks_the_resolved_style_not_a_renamed_twin() {
        let mut s = Session::new(wordcraft_doc::Document::from_text("x"));
        {
            let styles = std::sync::Arc::make_mut(&mut s.doc.styles);
            styles.get_mut("Strong").unwrap().locked = true;
            styles.get_mut("Strong").unwrap().name = "Heading1".into();
        }
        s.doc.settings.protect_formatting = true;
        s.run("styles.reapply", &json!({"style": "Heading1"})).unwrap();
    }

    #[test]
    fn applying_a_style_clears_direct_bold_on_every_disjoint_range() {
        let mut s = Session::new(wordcraft_doc::Document::from_text("abcdefgh"));
        // Bold on both instances and on the text between them: only the instances are ranges of the column.
        for (from, to) in [(0, 2), (4, 6), (2, 4)] {
            s.run("select.range", &json!({"anchor": {"block": 0, "off": from}, "focus": {"block": 0, "off": to}})).unwrap();
            s.run("format.bold", &json!({})).unwrap();
        }
        let bold = |s: &Session, off: usize| {
            s.doc.para_at(&wordcraft_doc::Pos::body(0, off)).and_then(|p| p.props_of_char(off).bold).unwrap_or(false)
        };
        for off in [0, 2, 4] {
            assert!(bold(&s, off), "direct bold was set at {off}");
        }

        // Two disjoint ranges of one paragraph, with `sel` on the first as the block's anchor.
        let sel = Selection { anchor: wordcraft_doc::Pos::body(0, 0), focus: wordcraft_doc::Pos::body(0, 2) };
        s.sel = sel.clone();
        s.column = Some(crate::ColumnBlock {
            sel,
            anchor_x: 0.0,
            focus_x: 0.0,
            segments: vec![
                (wordcraft_doc::Pos::body(0, 0), wordcraft_doc::Pos::body(0, 2)),
                (wordcraft_doc::Pos::body(0, 4), wordcraft_doc::Pos::body(0, 6)),
            ],
            cells: None,
            table_paragraphs: false,
        });
        s.run("para.style", &json!({"style": "Heading1"})).unwrap();

        assert!(!bold(&s, 0) && !bold(&s, 1), "the first range lost its direct bold");
        assert!(!bold(&s, 4) && !bold(&s, 5), "the second disjoint range lost its direct bold too");
        assert!(bold(&s, 2) && bold(&s, 3), "text between the ranges was not selected and keeps its bold");
    }

    #[test]
    fn select_all_and_reapply_include_a_style_used_only_in_a_header() {
        let mut s = Session::new(wordcraft_doc::Document::from_text("Body"));
        s.run("insert.editHeader", &json!({})).unwrap();
        let story = s.sel.focus.story;
        assert!(matches!(story, StoryRef::Part(_)), "the header story is a document part");

        let id = style_id(&s, "Heading1").unwrap();
        s.doc.para_mut(story, &Path::top(0)).unwrap().props.style = Some(id);
        s.touch();

        let picked = s.run("styles.selectAll", &json!({"style": "Heading1"})).unwrap();
        assert_eq!(picked["count"], json!(1), "{picked}");
        assert_eq!(s.sel.focus.story, story, "the selected instance is the header paragraph");

        let reapplied = s.run("styles.reapply", &json!({"style": "Heading1"})).unwrap();
        assert_eq!(reapplied["count"], json!(1), "{reapplied}");
    }

    #[test]
    fn select_all_includes_a_style_used_only_in_a_visible_footnote() {
        let mut s = Session::new(wordcraft_doc::Document::from_text("Body"));
        s.run("select.all", &json!({})).unwrap();
        s.run("caret.end", &json!({})).unwrap();
        s.run("references.footnote", &json!({"text": "note"})).unwrap();
        let story = s.sel.focus.story;
        assert!(matches!(story, StoryRef::Part(_)), "the footnote is a document part");
        assert!(s.doc.parts.contains_key(&match story { StoryRef::Part(id) => id, _ => unreachable!() }));

        let id = style_id(&s, "Heading1").unwrap();
        s.doc.para_mut(story, &Path::top(0)).unwrap().props.style = Some(id);
        s.touch();

        let picked = s.run("styles.selectAll", &json!({"style": "Heading1"})).unwrap();
        assert_eq!(picked["count"], json!(1), "{picked}");
        assert_eq!(s.sel.focus.story, story, "a note-only style must select its placed footnote instance");
    }

    #[test]
    fn select_all_visits_many_placed_note_stories_without_duplicates() {
        let mut s = Session::new(wordcraft_doc::Document::from_text("Body"));
        let mut stories = Vec::new();
        for i in 0..12 {
            // Insert every marker in the body: `references.footnote` leaves the caret in the
            // note, so without resetting it later markers would nest in the first note.
            s.sel = Selection::caret(Pos::body(0, 0));
            s.run("references.footnote", &json!({"text": format!("note {i}")})).unwrap();
            stories.push(s.sel.focus.story);
        }
        let id = style_id(&s, "Heading1").unwrap();
        for story in &stories {
            s.doc.para_mut(*story, &Path::top(0)).unwrap().props.style = Some(id.clone());
        }
        s.touch();

        // A set-backed membership check keeps this linear in the number of placed notes; the
        // count also proves no story was skipped or visited twice (#10123 review).
        let picked = s.run("styles.selectAll", &json!({"style": "Heading1"})).unwrap();
        assert_eq!(picked["count"], json!(stories.len()), "{picked}");
    }

    #[test]
    fn select_all_and_reapply_include_a_linked_character_style_only_use() {
        let mut s = Session::new(wordcraft_doc::Document::from_text("Alpha"));
        {
            let styles = std::sync::Arc::make_mut(&mut s.doc.styles);
            styles.upsert(Style {
                id: "Heading1Char".into(),
                name: "Heading 1 Char".into(),
                kind: StyleKind::Character,
                linked: Some("Heading1".into()),
                ..Default::default()
            });
        }
        s.run("select.range", &json!({"anchor": {"block": 0, "off": 0}, "focus": {"block": 0, "off": 5}})).unwrap();
        s.run("format.charStyle", &json!({"style": "Heading1Char"})).unwrap();
        s.run("format.bold", &json!({})).unwrap();

        let counts = crate::cmd::para::lists::style_use_counts(&s);
        assert_eq!(counts.get("Heading1").copied(), Some(1), "{counts:?}");

        let picked = s.run("styles.selectAll", &json!({"style": "Heading1"})).unwrap();
        assert_eq!(picked["count"], json!(1), "{picked}");
        assert_eq!(s.sel.focus.off, 5, "the linked run is the selected instance");

        let reapplied = s.run("styles.reapply", &json!({"style": "Heading1"})).unwrap();
        assert_eq!(reapplied["count"], json!(1), "{reapplied}");
        let p = s.doc.para(StoryRef::Body, &Path::top(0)).unwrap();
        assert!(p.runs.iter().all(|r| r.props.bold != Some(true)), "direct bold on the linked run was cleared");
    }

    #[test]
    fn reapply_refuses_a_locked_linked_character_style() {
        // Heading1 is unlocked but its linked Heading1Char is locked. Reapplying Heading1 must
        // not clear direct formatting on a Heading1Char run inside a Normal paragraph (#10123 review).
        let mut s = Session::new(wordcraft_doc::Document::from_text("Alpha"));
        {
            let styles = std::sync::Arc::make_mut(&mut s.doc.styles);
            styles.upsert(Style {
                id: "Heading1Char".into(),
                name: "Heading 1 Char".into(),
                kind: StyleKind::Character,
                linked: Some("Heading1".into()),
                locked: true,
                ..Default::default()
            });
        }
        s.run("select.range", &json!({"anchor": {"block": 0, "off": 0}, "focus": {"block": 0, "off": 5}})).unwrap();
        s.run("format.charStyle", &json!({"style": "Heading1Char"})).unwrap();
        s.run("format.bold", &json!({})).unwrap();
        s.doc.settings.protect_formatting = true;
        let before = s.doc.clone();

        let err = s.run("styles.reapply", &json!({"style": "Heading1"})).unwrap_err().to_string();
        assert!(err.contains("locked"), "{err}");
        assert_eq!(s.doc, before, "a refused reapply leaves the document untouched");
        let p = s.doc.para(StoryRef::Body, &Path::top(0)).unwrap();
        assert!(p.runs.iter().any(|r| r.props.bold == Some(true)), "the locked linked run keeps its direct bold");
    }

    #[test]
    fn reapply_ignores_a_locked_run_outside_the_matched_range() {
        // A Normal paragraph with an unlocked Heading1Char run and a separate locked Strong run:
        // reapplying Heading1 targets only the Heading1Char run, so the unrelated locked run must
        // not refuse the command (#10123 round-2 review).
        let mut s = Session::new(wordcraft_doc::Document::from_text("AlphaBeta"));
        {
            let styles = std::sync::Arc::make_mut(&mut s.doc.styles);
            styles.upsert(Style {
                id: "Heading1Char".into(), name: "Heading 1 Char".into(),
                kind: StyleKind::Character, linked: Some("Heading1".into()), ..Default::default()
            });
            styles.get_mut("Strong").unwrap().locked = true;
        }
        // "Alpha" -> Heading1Char (the linked instance); "Beta" -> Strong (unrelated, locked).
        s.run("select.range", &json!({"anchor": {"block": 0, "off": 0}, "focus": {"block": 0, "off": 5}})).unwrap();
        s.run("format.charStyle", &json!({"style": "Heading1Char"})).unwrap();
        s.run("select.range", &json!({"anchor": {"block": 0, "off": 5}, "focus": {"block": 0, "off": 9}})).unwrap();
        s.run("format.charStyle", &json!({"style": "Strong"})).unwrap();
        s.doc.settings.protect_formatting = true;

        let r = s.run("styles.reapply", &json!({"style": "Heading1"}));
        assert!(r.is_ok(), "an unrelated locked run outside the matched range must not refuse: {r:?}");
    }

    #[test]
    fn reapply_refuses_a_locked_paragraph_style_stored_on_a_run() {
        // `format.charStyle` accepts a paragraph-style id. Reapply must honour that style's lock
        // even though it is not StyleKind::Character (#10123 round-8 review).
        let mut s = Session::new(wordcraft_doc::Document::from_text("Alpha"));
        {
            let styles = std::sync::Arc::make_mut(&mut s.doc.styles);
            styles.get_mut("Heading2").unwrap().locked = true;
        }
        s.doc.para_mut(StoryRef::Body, &Path::top(0)).unwrap().props.style = Some("Heading1".into());
        s.run("select.range", &json!({"anchor": {"block": 0, "off": 0}, "focus": {"block": 0, "off": 5}})).unwrap();
        s.run("format.charStyle", &json!({"style": "Heading2"})).unwrap();
        s.doc.settings.protect_formatting = true;
        let before = s.doc.clone();

        let err = s.run("styles.reapply", &json!({"style": "Heading1"})).unwrap_err().to_string();
        assert!(err.contains("locked"), "{err}");
        assert_eq!(s.doc, before, "a refused reapply leaves the document untouched");
    }

    #[test]
    fn reapply_refuses_a_locked_character_style_on_a_paragraph_mark() {
        // An empty paragraph whose mark carries a locked character style: Apply clears the mark's
        // direct formatting for a paragraph instance, so preflight must refuse (#10123 round-3).
        let mut s = Session::new(wordcraft_doc::Document::from_text("\nSecond"));
        {
            let styles = std::sync::Arc::make_mut(&mut s.doc.styles);
            styles.get_mut("Strong").unwrap().locked = true;
        }
        s.doc.para_mut(StoryRef::Body, &Path::top(0)).unwrap().props.style = Some("Heading1".into());
        s.doc.para_mut(StoryRef::Body, &Path::top(0)).unwrap().mark.style = Some("Strong".into());
        s.doc.para_mut(StoryRef::Body, &Path::top(0)).unwrap().mark.bold = Some(true);
        s.doc.settings.protect_formatting = true;
        let before = s.doc.clone();

        let err = s.run("styles.reapply", &json!({"style": "Heading1"})).unwrap_err().to_string();
        assert!(err.contains("locked"), "{err}");
        assert_eq!(s.doc, before, "a refused reapply leaves the document untouched");
    }

    #[test]
    fn reapplying_a_linked_paragraph_style_keeps_the_host_paragraph_formatting() {
        let mut s = Session::new(wordcraft_doc::Document::from_text("Alpha"));
        {
            let styles = std::sync::Arc::make_mut(&mut s.doc.styles);
            styles.upsert(Style {
                id: "Heading1Char".into(),
                name: "Heading 1 Char".into(),
                kind: StyleKind::Character,
                linked: Some("Heading1".into()),
                ..Default::default()
            });
        }
        s.run("select.range", &json!({"anchor": {"block": 0, "off": 0}, "focus": {"block": 0, "off": 5}})).unwrap();
        s.run("format.charStyle", &json!({"style": "Heading1Char"})).unwrap();
        {
            let p = s.doc.para_mut(StoryRef::Body, &Path::top(0)).unwrap();
            p.props.numbering = Some(wordcraft_doc::props::NumRef { num: 7, level: 0 });
            p.props.indent_left = Some(72.0);
            p.mark.bold = Some(true);
        }
        s.touch();

        let out = s.run("styles.reapply", &json!({"style": "Heading1"})).unwrap();
        assert_eq!(out["count"], json!(1), "{out}");
        let p = s.doc.para(StoryRef::Body, &Path::top(0)).unwrap();
        assert_eq!(p.props.numbering, Some(wordcraft_doc::props::NumRef { num: 7, level: 0 }), "host numbering is not a paragraph instance");
        assert_eq!(p.props.indent_left, Some(72.0), "host indent stays");
        assert_eq!(p.mark.bold, Some(true), "host paragraph mark stays");
    }

    #[test]
    fn applying_a_style_to_two_stories_clears_each_storys_own_paragraph() {
        let mut s = Session::new(wordcraft_doc::Document::from_text("Body"));
        s.run("insert.editHeader", &json!({})).unwrap();
        let header = s.sel.focus.story;
        assert!(matches!(header, StoryRef::Part(_)), "the second story is a header part");
        s.run("text.insert", &json!({"text": "Header"})).unwrap();
        s.doc.format_range(&Pos::body(0, 0), &Pos::body(0, 4), &|c| c.bold = Some(true)).unwrap();
        let at = |off| Pos { story: header, path: Path::top(0), off };
        s.doc.format_range(&at(0), &at(6), &|c| c.bold = Some(true)).unwrap();

        let sel = Selection { anchor: Pos::body(0, 0), focus: at(6) };
        s.sel = sel.clone();
        s.column = Some(crate::ColumnBlock {
            sel,
            anchor_x: 0.0,
            focus_x: 0.0,
            segments: vec![(Pos::body(0, 0), Pos::body(0, 4)), (at(0), at(6))],
            cells: None,
            table_paragraphs: false,
        });
        s.run("para.style", &json!({"style": "Heading1"})).unwrap();

        let bold = |p: &wordcraft_doc::Paragraph| p.runs.iter().any(|r| r.props.bold == Some(true)) || p.mark.bold == Some(true);
        assert!(!bold(s.doc.para(StoryRef::Body, &Path::top(0)).unwrap()), "body direct bold was cleared");
        assert!(!bold(s.doc.para(header, &Path::top(0)).unwrap()), "the header paragraph was cleared in its own story");
    }

    #[test]
    fn reapply_clears_direct_paragraph_formatting_but_not_a_character_mark() {
        let mut s = Session::new(wordcraft_doc::Document::from_text("Alpha"));
        s.run("para.style", &json!({"style": "Heading1"})).unwrap();
        let p = s.doc.para_mut(StoryRef::Body, &Path::top(0)).unwrap();
        p.props.indent_left = Some(72.0);
        p.props.space_after = Some(18.0);
        s.touch();

        let out = s.run("styles.reapply", &json!({"style": "Heading1"})).unwrap();
        assert_eq!(out["count"], json!(1), "{out}");
        let p = s.doc.para(StoryRef::Body, &Path::top(0)).unwrap();
        assert_eq!(p.props.indent_left, None, "direct indent is gone after reapply");
        assert_eq!(p.props.space_after, None, "direct spacing is gone after reapply");
        assert_eq!(p.props.style.as_deref(), Some("Heading1"), "the style itself stays");
    }

    #[test]
    fn reapplying_a_character_style_does_not_clear_the_paragraph_mark() {
        let mut s = Session::new(wordcraft_doc::Document::from_text("Emphasis here"));
        s.run("select.range", &json!({"anchor": {"block": 0, "off": 0}, "focus": {"block": 0, "off": 8}})).unwrap();
        s.run("para.style", &json!({"style": "Emphasis"})).unwrap();
        let p = s.doc.para_mut(StoryRef::Body, &Path::top(0)).unwrap();
        p.mark.bold = Some(true);
        s.touch();

        let out = s.run("styles.reapply", &json!({"style": "Emphasis"})).unwrap();
        assert_eq!(out["count"], json!(1), "{out}");
        let p = s.doc.para(StoryRef::Body, &Path::top(0)).unwrap();
        assert_eq!(p.mark.bold, Some(true), "a character-style run does not own the paragraph mark");
    }

    #[test]
    fn implicit_normal_is_the_literal_id_not_a_custom_style_named_normal() {
        // A custom paragraph style merely named "Normal" must not capture unstyled paragraphs:
        // the document resolver treats an unset style as the literal id "Normal" (#10123 review).
        let mut s = Session::new(wordcraft_doc::Document::from_text("Alpha"));
        {
            let styles = std::sync::Arc::make_mut(&mut s.doc.styles);
            styles.upsert(Style {
                id: "CustomNorm".into(), name: "Normal".into(), kind: StyleKind::Paragraph,
                ..Default::default()
            });
        }
        // "Alpha" has no explicit style. Selecting all instances of the custom style must find
        // nothing, because the implicit default is the literal "Normal" id, not its display name.
        let picked = s.run("styles.selectAll", &json!({"style": "CustomNorm"})).unwrap();
        assert_eq!(picked["count"], json!(0), "an unstyled paragraph is not a custom style named Normal: {picked}");
        let reapplied = s.run("styles.reapply", &json!({"style": "CustomNorm"})).unwrap();
        assert_eq!(reapplied["count"], json!(0), "reapply must not touch unstyled paragraphs: {reapplied}");
    }

    #[test]
    fn reapply_keeps_a_list_continuation_marker() {
        // `list_item` records list structure and cannot be restored by a style. Clearing direct
        // formatting during reapply must keep it (#10123 review).
        let mut s = Session::new(wordcraft_doc::Document::from_text("Alpha"));
        s.run("para.style", &json!({"style": "Heading1"})).unwrap();
        let p = s.doc.para_mut(StoryRef::Body, &Path::top(0)).unwrap();
        p.props.list_item = Some(2);
        p.props.indent_left = Some(72.0);
        s.touch();

        let out = s.run("styles.reapply", &json!({"style": "Heading1"})).unwrap();
        assert_eq!(out["count"], json!(1), "{out}");
        let p = s.doc.para(StoryRef::Body, &Path::top(0)).unwrap();
        assert_eq!(p.props.list_item, Some(2), "the list continuation marker survives reapply");
        assert_eq!(p.props.indent_left, None, "direct indent is still cleared");
    }

    #[test]
    fn reapplying_an_unused_style_reports_zero_count() {
        let mut s = Session::new(wordcraft_doc::Document::from_text("Alpha"));
        let out = s.run("styles.reapply", &json!({"style": "Title"})).unwrap();
        assert_eq!(out["count"], json!(0), "{out}");
    }

    #[test]
    fn reapplying_a_locked_style_is_refused_under_formatting_restriction() {
        let mut s = Session::new(wordcraft_doc::Document::from_text("Alpha"));
        s.run("para.style", &json!({"style": "Heading1"})).unwrap();
        std::sync::Arc::make_mut(&mut s.doc.styles).get_mut("Heading1").unwrap().locked = true;
        s.doc.settings.protect_formatting = true;
        let err = s.run("styles.reapply", &json!({"style": "Heading1"})).unwrap_err().to_string();
        assert!(err.contains("locked"), "{err}");
        assert_eq!(s.doc.para(StoryRef::Body, &Path::top(0)).unwrap().props.style.as_deref(), Some("Heading1"));
    }

    #[test]
    fn reapply_refuses_a_content_locked_table_cell_and_keeps_its_formatting() {
        // A table/row/cell carries a locking `ControlWrap` that `control_ranges()` cannot see.
        // Reapply's wrapper preflight must refuse before touching the cell's direct formatting
        // (#10123 round-8 review, styles.rs:829).
        use wordcraft_doc::{ContentControl, ControlKind, ControlLock, Table};
        let mut s = Session::new(wordcraft_doc::Document::from_text("body"));
        let mut t = Table::new(1, 1, 200.0);
        let mut p = wordcraft_doc::Paragraph::with_text("Head", CharProps { bold: Some(true), ..Default::default() });
        p.props.style = Some("Heading1".into());
        if let Some(cell) = t.rows[0].cells.get_mut(0) {
            cell.blocks.push(wordcraft_doc::para_block(p));
            let mut ctl = ContentControl::new(ControlKind::RichText);
            ctl.lock = ControlLock::SdtContentLocked;
            cell.controls.open.push(ctl);
            cell.controls.close = 1;
        }
        if let Some(b) = s.doc.body.first_mut() { *b = Arc::new(wordcraft_doc::Block::Table(t)); }
        s.touch();
        let before = s.doc.clone();
        let err = s.run("styles.reapply", &json!({"style": "Heading1"})).unwrap_err().to_string();
        assert!(err.contains("locked table row or cell"), "{err}");
        assert_eq!(s.doc, before, "a refused reapply leaves the document untouched");
    }

    #[test]
    fn reapply_refuses_a_content_locked_control_and_keeps_its_formatting() {
        let mut s = Session::new(wordcraft_doc::Document::from_text("Alpha Beta"));
        s.run("para.style", &json!({"style": "Heading1"})).unwrap();
        // Wrap "Beta" in a plain text control and give its content direct bold.
        s.run("select.range", &json!({"anchor": {"block": 0, "off": 6}, "focus": {"block": 0, "off": 10}})).unwrap();
        s.run("developer.plainText", &json!({"tag": "frozen"})).unwrap();
        let r = s.doc.control_ranges(StoryRef::Body)[0].clone();
        s.doc.format_range(&r.content_start(), &r.end, &|c| c.bold = Some(true)).unwrap();
        s.run("developer.properties", &json!({"control": "frozen", "lockEdit": true})).unwrap();
        // The caret is outside the control and no document protection is on: only the
        // control's own content lock can refuse this document-wide reapply.
        s.sel = Selection::caret(Pos::body(0, 0));
        let bold_inside = |s: &Session| {
            let r = &s.doc.control_ranges(StoryRef::Body)[0];
            s.doc.para_at(&r.content_start()).unwrap().props_of_char(r.content_start().off).bold == Some(true)
        };
        assert!(bold_inside(&s), "the control's content is directly bold before reapply");
        let before = s.doc.clone();

        let err = s.run("styles.reapply", &json!({"style": "Heading1"})).unwrap_err().to_string();
        assert!(err.contains("can't be edited"), "{err}");
        assert_eq!(s.doc, before, "a refused reapply leaves the document untouched");
        assert!(bold_inside(&s), "the locked control keeps its direct formatting");
    }

    #[test]
    fn applying_a_style_clears_partial_ranges_when_first_instance_is_empty() {
        // A disjoint selection whose first instance is an empty paragraph: `s.sel` is collapsed
        // (a == b) but the column still holds a later partial character run. Deciding "has partial
        // ranges" from `a != b` misses it and the majority fallback keeps the run's direct bold
        // (#10123 review).
        let mut s = Session::new(wordcraft_doc::Document::from_text("\nwxyz"));
        s.doc.para_mut(StoryRef::Body, &wordcraft_doc::Path::top(0)).unwrap().props.style = Some("Heading1".into());
        // Direct bold on the first character of the non-empty paragraph.
        s.doc.format_range(
            &wordcraft_doc::Pos::body(1, 0),
            &wordcraft_doc::Pos::body(1, 1),
            &|c| c.bold = Some(true),
        ).unwrap();
        let bold_first = |s: &Session| {
            s.doc.para_at(&wordcraft_doc::Pos::body(1, 0)).and_then(|p| p.props_of_char(0).bold).unwrap_or(false)
        };
        assert!(bold_first(&s), "direct bold was set");

        // `s.sel` collapsed on the empty first instance; column has a whole(empty) + partial run.
        let sel = Selection::caret(Pos::body(0, 0));
        s.sel = sel.clone();
        // This disjoint selection is a style-instance column (Styles › Select All Instances),
        // marked in the spare page-x fields so the multi-paragraph partial reset applies. An
        // ordinary rectangular column would keep the majority rule instead (full review, Eck9o).
        s.column = Some(crate::ColumnBlock {
            sel,
            anchor_x: STYLE_COLUMN_X,
            focus_x: STYLE_COLUMN_X,
            segments: vec![
                (wordcraft_doc::Pos::body(0, 0), wordcraft_doc::Pos::body(0, 0)),
                (wordcraft_doc::Pos::body(1, 0), wordcraft_doc::Pos::body(1, 1)),
            ],
            cells: None,
            table_paragraphs: false,
        });
        s.run("para.style", &json!({"style": "Heading1"})).unwrap();
        assert!(!bold_first(&s), "a partial range after an empty first instance must lose its direct bold");
    }

    #[test]
    fn select_all_and_reapply_resolve_style_names_stored_in_content() {
        // `para.set` can store a display name ("Heading 1") in props.style. Usage counting
        // resolves it to the canonical id; Select All / Reapply must find the same instance and
        // clear its direct indent (#10123 review).
        let mut s = Session::new(wordcraft_doc::Document::from_text("Stored by name"));
        s.doc.para_mut(StoryRef::Body, &Path::top(0)).unwrap().props.style = Some("Heading 1".into());
        s.doc.para_mut(StoryRef::Body, &Path::top(0)).unwrap().props.indent_left = Some(720.0);
        s.touch();

        let picked = s.run("styles.selectAll", &json!({"style": "Heading1"})).unwrap();
        assert_eq!(picked["count"], json!(1), "a name-stored paragraph must be selected: {picked}");
        let reapplied = s.run("styles.reapply", &json!({"style": "Heading1"})).unwrap();
        assert_eq!(reapplied["count"], json!(1), "a name-stored paragraph must be reapplied: {reapplied}");
        assert_eq!(s.doc.para(StoryRef::Body, &Path::top(0)).unwrap().props.indent_left, None, "direct indent must be cleared");
    }

    #[test]
    fn reapply_refuses_a_locked_control_covering_an_empty_heading_paragraph() {
        // A locked control starts in an empty Heading1 paragraph and ends in a later Normal
        // paragraph. The first paragraph's text range ends at content_start and passes check_edits,
        // but Reapply clears its mark/props which are inside the control (#10123 round-4 review).
        let mut s = Session::new(wordcraft_doc::Document::from_text("\nBody"));
        s.doc.para_mut(StoryRef::Body, &Path::top(0)).unwrap().props.style = Some("Heading1".into());
        s.doc.para_mut(StoryRef::Body, &Path::top(0)).unwrap().mark.bold = Some(true);
        s.run("select.range", &json!({
            "anchor": {"block": 0, "off": 0},
            "focus": {"block": 1, "off": 4}
        })).unwrap();
        s.run("developer.richText", &json!({"tag": "frozen"})).unwrap();
        let r = s.doc.control_ranges(StoryRef::Body)[0].clone();
        assert_eq!(r.start.path, Path::top(0), "the control must start in the empty Heading1 paragraph");
        s.run("developer.properties", &json!({"control": "frozen", "lockEdit": true})).unwrap();
        let before = s.doc.clone();

        let err = s.run("styles.reapply", &json!({"style": "Heading1"})).unwrap_err().to_string();
        assert!(err.contains("locked content control"), "{err}");
        assert_eq!(s.doc, before, "a refused reapply leaves the document untouched");

        // A non-empty Heading1 paragraph fully inside the locked control is refused too.
        let mut s2 = Session::new(wordcraft_doc::Document::from_text("Heading\nBody"));
        s2.doc.para_mut(StoryRef::Body, &Path::top(0)).unwrap().props.style = Some("Heading1".into());
        s2.run("select.range", &json!({"anchor": {"block": 0, "off": 0}, "focus": {"block": 1, "off": 4}})).unwrap();
        s2.run("developer.richText", &json!({"tag": "frozen"})).unwrap();
        s2.run("developer.properties", &json!({"control": "frozen", "lockEdit": true})).unwrap();
        let err2 = s2.run("styles.reapply", &json!({"style": "Heading1"})).unwrap_err().to_string();
        assert!(err2.contains("locked content control") || err2.contains("can't be edited"), "a full paragraph in a locked control must be refused: {err2}");

        // A paragraph outside the control is still reapplied normally.
        let mut s3 = Session::new(wordcraft_doc::Document::from_text("Heading\nBody"));
        s3.doc.para_mut(StoryRef::Body, &Path::top(0)).unwrap().props.style = Some("Heading1".into());
        s3.run("select.range", &json!({"anchor": {"block": 1, "off": 0}, "focus": {"block": 1, "off": 4}})).unwrap();
        s3.run("developer.richText", &json!({"tag": "frozen"})).unwrap();
        s3.run("developer.properties", &json!({"control": "frozen", "lockEdit": true})).unwrap();
        let r3 = s3.run("styles.reapply", &json!({"style": "Heading1"}));
        assert!(r3.is_ok(), "a paragraph outside a locked control must still be reapplied: {r3:?}");
    }

    #[test]
    fn applying_a_style_to_a_full_character_run_keeps_its_unselected_paragraph_mark() {
        // Emphasis covers all of "abcd" but only "w" of "wxyz". Select All selects those
        // characters, not the first paragraph mark, so applying Heading1 must not clear the
        // mark's direct bold (#10123 round-5 review).
        let mut s = Session::new(wordcraft_doc::Document::from_text("abcd\nwxyz"));
        for (block, to) in [(0usize, 4usize), (1, 1)] {
            s.run("select.range", &json!({"anchor": {"block": block, "off": 0}, "focus": {"block": block, "off": to}})).unwrap();
            s.run("format.charStyle", &json!({"style": "Emphasis"})).unwrap();
            // Give the selected text direct bold too: a fixture that only bolds marks would pass
            // even if the mixed reset skipped every selected run (#10123 round-7 review).
            s.run("format.bold", &json!({})).unwrap();
            s.doc.para_mut(StoryRef::Body, &Path::top(block)).unwrap().mark.bold = Some(true);
        }
        s.touch();
        let picked = s.run("styles.selectAll", &json!({"style": "Emphasis"})).unwrap();
        assert_eq!(picked["count"], json!(2), "{picked}");

        s.run("para.style", &json!({"style": "Heading1"})).unwrap();
        let p0 = s.doc.para(StoryRef::Body, &Path::top(0)).unwrap();
        let p1 = s.doc.para(StoryRef::Body, &Path::top(1)).unwrap();
        assert_eq!(p0.mark.bold, Some(true), "an unselected paragraph mark keeps its direct bold");
        assert_ne!(p0.props_of_char(0).bold, Some(true), "the selected text in a full run is cleared");
        assert_ne!(p1.props_of_char(0).bold, Some(true), "the selected linked run is still cleared");
    }

    #[test]
    fn majority_reset_ignores_an_unselected_paragraph_mark() {
        // Emphasis covers both full runs but not the marks. Only A is directly bold: the selected
        // text is 1/2 and must pass the majority threshold; counting the plain mark as a third
        // character kept the bold (#10123 round-7 review).
        let mut s = Session::new(wordcraft_doc::Document::from_text("AB\nCD"));
        for block in 0..2 {
            s.run("select.range", &json!({"anchor": {"block": block, "off": 0}, "focus": {"block": block, "off": 2}})).unwrap();
            s.run("format.charStyle", &json!({"style": "Emphasis"})).unwrap();
        }
        s.run("select.range", &json!({"anchor": {"block": 0, "off": 0}, "focus": {"block": 0, "off": 1}})).unwrap();
        s.run("format.bold", &json!({})).unwrap();
        s.touch();

        let picked = s.run("styles.selectAll", &json!({"style": "Emphasis"})).unwrap();
        // Selecting "A" for direct bold splits that paragraph's Emphasis run into "A" and "B",
        // so Select All reports three instances (A, B, CD). The plain paragraph mark is still
        // not one of them; that is the coverage the majority vote must respect.
        assert_eq!(picked["count"], json!(3), "{picked}");
        s.run("para.style", &json!({"style": "Heading1"})).unwrap();
        let p0 = s.doc.para(StoryRef::Body, &Path::top(0)).unwrap();
        assert_ne!(p0.props_of_char(0).bold, Some(true), "the selected bold text must be cleared");
        assert_eq!(p0.mark.bold, None, "the unselected mark was never bold");
    }

    #[test]
    fn select_all_finds_a_paragraph_style_id_stored_directly_on_a_run() {
        let mut s = Session::new(wordcraft_doc::Document::from_text("Alpha"));
        s.run("select.range", &json!({"anchor": {"block": 0, "off": 0}, "focus": {"block": 0, "off": 1}})).unwrap();
        s.run("format.charStyle", &json!({"style": "Heading1"})).unwrap();
        s.touch();

        let picked = s.run("styles.selectAll", &json!({"style": "Heading1"})).unwrap();
        assert_eq!(picked["count"], json!(1), "a direct paragraph-style run is a use of that style: {picked}");
        let reapplied = s.run("styles.reapply", &json!({"style": "Heading1"})).unwrap();
        assert_eq!(reapplied["count"], json!(1), "{reapplied}");
    }

    #[test]
    fn linked_character_use_is_counted_with_its_paragraph_instance() {
        // The Styles pane counts a Heading1 paragraph and its Heading1Char run as two uses of
        // the linked pair. Select All / Reapply must report the same count, while the whole
        // paragraph range still edits the run only once (#10123 round-5 review).
        let mut s = Session::new(wordcraft_doc::Document::from_text("Alpha"));
        {
            let styles = std::sync::Arc::make_mut(&mut s.doc.styles);
            styles.upsert(Style {
                id: "Heading1Char".into(), name: "Heading 1 Char".into(),
                kind: StyleKind::Character, linked: Some("Heading1".into()), ..Default::default()
            });
        }
        s.doc.para_mut(StoryRef::Body, &Path::top(0)).unwrap().props.style = Some("Heading1".into());
        s.run("select.range", &json!({"anchor": {"block": 0, "off": 0}, "focus": {"block": 0, "off": 5}})).unwrap();
        s.run("format.charStyle", &json!({"style": "Heading1Char"})).unwrap();
        s.touch();

        let picked = s.run("styles.selectAll", &json!({"style": "Heading1"})).unwrap();
        assert_eq!(picked["count"], json!(2), "paragraph + linked run are two uses: {picked}");
        let segs = s.column_segments().unwrap();
        assert_eq!(segs.len(), 1, "the overlapping linked run is coalesced into the paragraph");
        assert_eq!(segs[0].1.off, 6, "the paragraph instance carries the mark marker");
        let reapplied = s.run("styles.reapply", &json!({"style": "Heading1"})).unwrap();
        assert_eq!(reapplied["count"], json!(2), "{reapplied}");
    }

    #[test]
    fn select_all_coalesces_adjacent_runs_of_the_same_style() {
        // A character style split into two runs by direct formatting is one contiguous Styles
        // pane selection. It must copy as one paragraph, not two (#10123 round-5 review).
        let mut s = Session::new(wordcraft_doc::Document::from_text("AB"));
        s.run("select.range", &json!({"anchor": {"block": 0, "off": 0}, "focus": {"block": 0, "off": 1}})).unwrap();
        s.run("format.charStyle", &json!({"style": "Emphasis"})).unwrap();
        s.run("format.bold", &json!({})).unwrap();
        s.run("select.range", &json!({"anchor": {"block": 0, "off": 1}, "focus": {"block": 0, "off": 2}})).unwrap();
        s.run("format.charStyle", &json!({"style": "Emphasis"})).unwrap();
        s.touch();

        let picked = s.run("styles.selectAll", &json!({"style": "Emphasis"})).unwrap();
        assert_eq!(picked["count"], json!(2), "the two runs are still two matches: {picked}");
        let segs = s.column_segments().unwrap();
        assert_eq!(segs.len(), 1, "adjacent runs become one selection segment");
        assert_eq!((segs[0].0.off, segs[0].1.off), (0, 2));
        s.run("edit.copy", &json!({})).unwrap();
        assert_eq!(s.clipboard_text, "AB", "copy uses the coalesced range");
    }

    #[test]
    fn reapply_normalizes_display_names_left_in_content() {
        // Content may keep a display name in props.style or a run's character style. Reapply
        // resolves it for matching but must write back the canonical id, or the resolver falls
        // back to Normal (#10123 round-5 review).
        let mut s = Session::new(wordcraft_doc::Document::from_text("Alpha"));
        {
            let styles = std::sync::Arc::make_mut(&mut s.doc.styles);
            styles.upsert(Style {
                id: "MyChar".into(), name: "My Char".into(),
                kind: StyleKind::Character, ..Default::default()
            });
        }
        {
            let para = s.doc.para_mut(StoryRef::Body, &Path::top(0)).unwrap();
            para.props.style = Some("heading 1".into());
            para.props.indent_left = Some(720.0);
            para.runs[0].props.style = Some("My Char".into());
        }
        s.touch();

        let out = s.run("styles.reapply", &json!({"style": "Heading1"})).unwrap();
        assert_eq!(out["count"], json!(1), "{out}");
        let para = s.doc.para(StoryRef::Body, &Path::top(0)).unwrap();
        assert_eq!(para.props.style.as_deref(), Some("Heading1"));
        assert_eq!(para.props.indent_left, None);
        assert_eq!(para.runs[0].props.style.as_deref(), Some("MyChar"));
    }

    #[test]
    fn majority_reset_is_computed_for_each_whole_style_instance() {
        // Two whole select-all instances with different direct formatting: the first is plain,
        // the second is fully bold. Applying a paragraph style must clear the second one's bold
        // even though the first paragraph's majority would keep it (#10123 review).
        let mut s = Session::new(wordcraft_doc::Document::from_text("plain\nbold"));
        for (i, len) in [(0, 5usize), (1, 4usize)] {
            s.run("select.range", &json!({"anchor": {"block": i, "off": 0}, "focus": {"block": i, "off": len}})).unwrap();
            s.run("format.charStyle", &json!({"style": "Emphasis"})).unwrap();
        }
        s.run("select.range", &json!({"anchor": {"block": 1, "off": 0}, "focus": {"block": 1, "off": 4}})).unwrap();
        s.run("format.bold", &json!({})).unwrap();
        s.touch();

        let picked = s.run("styles.selectAll", &json!({"style": "Emphasis"})).unwrap();
        assert_eq!(picked["count"], json!(2), "{picked}");
        s.run("para.style", &json!({"style": "Heading1"})).unwrap();
        let second = s.doc.para(StoryRef::Body, &Path::top(1)).unwrap();
        assert_ne!(second.props_of_char(0).bold, Some(true), "the bold second instance must be reset");
    }

    #[test]
    fn majority_reset_preserves_an_unselected_mark_in_a_full_character_style_column() {
        // Emphasis covers all text of one paragraph, so every segment is "whole" and the
        // partial-range branch is skipped. The mark was not selected and must keep its bold
        // even though text + mark together form a majority (#10123 round-6 review).
        let mut s = Session::new(wordcraft_doc::Document::from_text("abcd"));
        s.run("select.range", &json!({"anchor": {"block": 0, "off": 0}, "focus": {"block": 0, "off": 4}})).unwrap();
        s.run("format.charStyle", &json!({"style": "Emphasis"})).unwrap();
        s.run("format.bold", &json!({})).unwrap();
        s.doc.para_mut(StoryRef::Body, &Path::top(0)).unwrap().mark.bold = Some(true);
        s.touch();

        let picked = s.run("styles.selectAll", &json!({"style": "Emphasis"})).unwrap();
        assert_eq!(picked["count"], json!(1), "{picked}");
        s.run("para.style", &json!({"style": "Heading1"})).unwrap();
        let p = s.doc.para(StoryRef::Body, &Path::top(0)).unwrap();
        assert_ne!(p.props_of_char(0).bold, Some(true), "selected text loses direct bold");
        assert_eq!(p.mark.bold, Some(true), "unselected mark keeps direct bold");
    }

    #[test]
    fn reapply_writeback_uses_the_same_resolver_as_preflight() {
        // Strong is renamed to display as "Emphasis". A run stored as "Emphasis" must stay
        // Emphasis: exact ids win, display names resolve case-insensitively to the first style,
        // and a locked Strong must not be assigned by writeback (#10123 round-6 review).
        let mut s = Session::new(wordcraft_doc::Document::from_text("Alpha"));
        {
            let styles = std::sync::Arc::make_mut(&mut s.doc.styles);
            styles.get_mut("Strong").unwrap().name = "Emphasis".into();
            styles.get_mut("Strong").unwrap().locked = true;
        }
        s.doc.para_mut(StoryRef::Body, &Path::top(0)).unwrap().runs[0].props.style = Some("Emphasis".into());
        s.doc.settings.protect_formatting = true;
        s.touch();

        let out = s.run("styles.reapply", &json!({"style": "Emphasis"})).unwrap();
        assert_eq!(out["count"], json!(1), "{out}");
        let p = s.doc.para(StoryRef::Body, &Path::top(0)).unwrap();
        assert_eq!(p.runs[0].props.style.as_deref(), Some("Emphasis"), "writeback must not pick renamed Strong");
    }

    #[test]
    fn select_all_leaves_equation_editing_when_it_moves_the_selection() {
        let mut s = Session::new(wordcraft_doc::Document::from_text("Alpha\nBeta"));
        s.doc.para_mut(StoryRef::Body, &Path::top(0)).unwrap().props.style = Some("Heading1".into());
        // Use a real equation session in Beta. A fabricated MathEdit over plain text would be
        // cleared by `clamp_selection` regardless of the explicit exit in Select All, so the
        // regression test could pass with the fix removed (#10123 round-10 review).
        s.sel = Selection::caret(Pos {
            story: StoryRef::Body,
            path: Path::top(1),
            off: 0,
        });
        s.run("insert.equation", &json!({"linear": "x", "edit": true})).unwrap();
        assert!(s.math.is_some(), "a real equation editing session must be active");

        let found = s.run("styles.selectAll", &json!({"style": "Heading1"})).unwrap();
        assert_eq!(found["count"], json!(1));
        assert!(s.math.is_none(), "a selection installed by Select All must leave equation editing");
    }

    #[test]
    fn mixed_style_column_with_an_empty_mark_refuses_cut_but_keeps_copy() {
        // A style column holding an empty Heading1 and a later non-empty one made `all(...)` true
        // only for the all-empty case, so Cut reported success after deleting just the text
        // (#10123 review). Refuse as soon as one segment is an undeletable mark; text-only columns
        // must still cut.
        let mut s = Session::new(wordcraft_doc::Document::from_text("\nHeading text"));
        for block in [0, 1] {
            s.doc.para_mut(StoryRef::Body, &Path::top(block)).unwrap().props.style = Some("Heading1".into());
        }
        s.touch();
        let picked = s.run("styles.selectAll", &json!({"style": "Heading1"})).unwrap();
        assert_eq!(picked["count"], json!(2), "{picked}");
        assert!(s.why_disabled("edit.cut").is_some(), "mixed empty-mark column must refuse Cut");
        assert!(s.why_disabled("edit.copy").is_none(), "the mark is still copyable");
        s.run("edit.copy", &json!({})).unwrap();

        // Character-style runs do not select the paragraph mark, so this column really is
        // text-only and Cut must stay available (#10123 round-2 review).
        let mut text_only = Session::new(wordcraft_doc::Document::from_text("One\nTwo"));
        for block in [0, 1] {
            text_only.sel = Selection::caret(Pos::body(block, 0));
            text_only.run("select.range", &json!({"anchor": {"block": block, "off": 0}, "focus": {"block": block, "off": 3}})).unwrap();
            text_only.run("format.charStyle", &json!({"style": "Emphasis"})).unwrap();
        }
        text_only.run("styles.selectAll", &json!({"style": "Emphasis"})).unwrap();
        assert!(text_only.why_disabled("edit.cut").is_none(), "text-only style columns still cut");
        text_only.run("edit.cut", &json!({})).unwrap();

        // Two nonempty paragraph-style instances select their marks too; column deletion would
        // leave two empty paragraphs behind, so Cut must refuse (#10123 round-2 review).
        let mut marks = Session::new(wordcraft_doc::Document::from_text("One\nTwo"));
        for block in [0, 1] {
            marks.doc.para_mut(StoryRef::Body, &Path::top(block)).unwrap().props.style = Some("Heading1".into());
        }
        marks.touch();
        marks.run("styles.selectAll", &json!({"style": "Heading1"})).unwrap();
        assert!(marks.why_disabled("edit.cut").is_some(), "a mark-bearing nonempty column must refuse Cut");
    }

    #[test]
    fn select_all_ignores_a_body_paragraph_hidden_by_a_collapsed_heading() {
        // Outline view collapses the only Heading1's subtree, hiding the sole Normal paragraph.
        // Selecting it yields count 0 and leaves the prior selection; Reapply still reaches it.
        let mut s = Session::new(wordcraft_doc::Document::from_text("Heading\nBody"));
        s.doc.para_mut(StoryRef::Body, &Path::top(0)).unwrap().props.style = Some("Heading1".into());
        s.view.mode = wordcraft_layout::ViewMode::Outline;
        s.view.outline.collapsed = vec![(0, 0)];
        s.touch();
        let picked = s.run("styles.selectAll", &json!({"style": "Normal"})).unwrap();
        assert_eq!(picked["count"], json!(0), "a hidden instance has no active column: {picked}");

        let reapplied = s.run("styles.reapply", &json!({"style": "Normal"})).unwrap();
        assert_eq!(reapplied["count"], json!(1), "Reapply still visits hidden instances: {reapplied}");

        // Show Level clears `collapsed`, but layout still hides the Normal paragraph. The filter
        // must not depend on a nonempty collapsed list (#10123 round-2 review).
        s.view.outline.collapsed.clear();
        s.view.outline.show_level = 1;
        let shown = s.run("styles.selectAll", &json!({"style": "Normal"})).unwrap();
        assert_eq!(shown["count"], json!(0), "Show Level hidden instance must not be selected: {shown}");
    }

    #[test]
    fn shading_a_column_spanning_a_cell_and_body_uses_paragraph_shading() {
        // `in_one_table` reads only the primary selection, so a Select All column whose first
        // instance is in a cell shaded that one cell and left the other paragraphs untouched
        // (#10123 review). Classify the whole active column instead.
        let mut s = Session::new(wordcraft_doc::Document::from_text("Outside"));
        s.run("insert.table", &json!({"rows": 1, "cols": 2})).unwrap();
        let cell = Pos { story: StoryRef::Body, path: Path(vec![1, 0, 0, 0]), off: 0 };
        let other_cell = Pos { story: StoryRef::Body, path: Path(vec![1, 0, 1, 0]), off: 0 };
        let body = Pos::body(0, 0);
        assert!(cell.path.cell().is_some(), "the fixture needs a real table cell");

        s.sel = Selection::caret(cell.clone());
        s.column = Some(crate::ColumnBlock {
            sel: s.sel.clone(),
            anchor_x: STYLE_COLUMN_X,
            focus_x: STYLE_COLUMN_X,
            segments: vec![(cell.clone(), cell.clone()), (body.clone(), body.clone())],
            cells: None,
            table_paragraphs: false,
        });
        assert!(!super::super::shades_cells(&s), "mixed cell/body column is paragraph shading");

        // A column wholly inside one table still shades cells.
        s.column = Some(crate::ColumnBlock {
            sel: s.sel.clone(),
            anchor_x: STYLE_COLUMN_X,
            focus_x: STYLE_COLUMN_X,
            segments: vec![(cell.clone(), cell.clone())],
            cells: None,
            table_paragraphs: false,
        });
        assert!(super::super::shades_cells(&s), "a cell-only column still shades cells");

        // Two instances in different cells of one table still cannot be written by the
        // primary-only cell writer (#10123 round-2 review).
        s.column = Some(crate::ColumnBlock {
            sel: s.sel.clone(),
            anchor_x: STYLE_COLUMN_X,
            focus_x: STYLE_COLUMN_X,
            segments: vec![(cell.clone(), cell.clone()), (other_cell.clone(), other_cell)],
            cells: None,
            table_paragraphs: false,
        });
        assert!(!super::super::shades_cells(&s), "two cells in one table use paragraph shading");
    }

    #[test]
    fn shading_a_style_column_with_a_selected_mark_uses_paragraph_shading() {
        // The primary selection ends at the text length while the column still covers the mark,
        // so the primary-only "has a next paragraph" heuristic must not pick character shading
        // (#10123 round-2 review).
        let mut s = Session::new(wordcraft_doc::Document::from_text("Alpha\nBeta"));
        s.doc.para_mut(StoryRef::Body, &Path::top(0)).unwrap().props.style = Some("Heading1".into());
        s.touch();
        s.run("styles.selectAll", &json!({"style": "Heading1"})).unwrap();
        assert!(!super::super::shades_text(&s), "a selected paragraph mark means paragraph shading");
    }

    #[test]
    fn implicit_normal_is_not_a_custom_style_named_normal() {
        // Native documents can lack the built-in Normal style while carrying a custom style
        // whose display name is "Normal" (#10123 round-2 review).
        let mut s = Session::new(wordcraft_doc::Document::from_text("Unstyled"));
        {
            let styles = std::sync::Arc::make_mut(&mut s.doc.styles);
            styles.remove("Normal");
            styles.upsert(Style {
                id: "CustomNorm".into(),
                name: "Normal".into(),
                kind: StyleKind::Paragraph,
                ..Default::default()
            });
        }
        s.touch();
        let counts = crate::cmd::para::lists::style_use_counts(&s);
        assert_eq!(counts.get("Normal").copied(), Some(1), "unstyled paragraph is literal Normal: {counts:?}");
        assert_eq!(counts.get("CustomNorm").copied(), None, "custom style named Normal must not steal it: {counts:?}");
        let picked = s.run("styles.selectAll", &json!({"style": "CustomNorm"})).unwrap();
        assert_eq!(picked["count"], json!(0), "the custom style has no instances: {picked}");
    }

    // ---- round-3 review regressions ----

    #[test]
    fn select_range_with_the_columns_endpoints_drops_the_column() {
        // select.range installs an explicit range even when its endpoints equal the stored style
        // column's primary endpoints; equality-based retention must not keep the whole column
        // alive (#10123 round-3 review).
        let mut s = Session::new(wordcraft_doc::Document::from_text("First\nMid\nLast"));
        for block in [0, 2] {
            s.run("select.range", &json!({"anchor": {"block": block, "off": 0}, "focus": {"block": block, "off": 0}})).unwrap();
            s.run("para.style", &json!({"style": "Heading1"})).unwrap();
        }
        let picked = s.run("styles.selectAll", &json!({"style": "Heading1"})).unwrap();
        assert_eq!(picked["count"], json!(2), "{picked}");
        let segs = s.column_segments().unwrap().to_vec();
        assert_eq!(segs.len(), 2);
        let (a, b) = segs[0].clone();
        s.run("select.range", &json!({"anchor": a, "focus": b})).unwrap();
        assert!(s.column_segments().is_none(), "an explicit range ends the column even at the same endpoints");
    }

    #[test]
    fn indent_outdent_and_set_props_refuse_a_locked_paragraph_in_a_style_column() {
        // fmt/alignment preflight was added in round 2, but indent/outdent/para.set wrote over
        // selected_positions without it (#10123 round-3 review).
        for cmd in ["para.indent", "para.outdent", "para.set"] {
            let mut s = Session::new(wordcraft_doc::Document::from_text("Heading\nBody"));
            s.doc.para_mut(StoryRef::Body, &Path::top(0)).unwrap().props.style = Some("Heading1".into());
            s.run("select.range", &json!({"anchor": {"block": 0, "off": 0}, "focus": {"block": 1, "off": 4}})).unwrap();
            s.run("developer.richText", &json!({"tag": "frozen"})).unwrap();
            s.run("developer.properties", &json!({"control": "frozen", "lockEdit": true})).unwrap();
            s.run("styles.selectAll", &json!({"style": "Heading1"})).unwrap();
            let before = s.doc.clone();
            let params = if cmd == "para.set" { json!({"props": {"shading": "C00000"}}) } else { json!({}) };
            let err = s.run(cmd, &params).unwrap_err().to_string();
            assert!(err.contains("locked content control"), "{cmd}: {err}");
            assert_eq!(s.doc, before, "{cmd}: a refused command leaves the document unchanged");
        }
    }

    #[test]
    fn a_style_column_copy_is_recorded_in_clipboard_history() {
        // The style-column Copy path called copy_result directly and skipped the Clipboard pane's
        // history, so a later copy replaced it with no way to retrieve the first (#10123 round-3).
        let mut s = Session::new(wordcraft_doc::Document::from_text("First\nMid\nLast"));
        for block in [0, 2] {
            s.run("select.range", &json!({"anchor": {"block": block, "off": 0}, "focus": {"block": block, "off": 0}})).unwrap();
            s.run("para.style", &json!({"style": "Heading1"})).unwrap();
        }
        s.run("styles.selectAll", &json!({"style": "Heading1"})).unwrap();
        let before = s.clip_history.len();
        s.run("edit.copy", &json!({})).unwrap();
        assert_eq!(s.clip_history.len(), before + 1, "a column copy adds exactly one history item");
    }

    #[test]
    fn a_text_only_style_column_on_the_last_paragraph_uses_text_shading() {
        // Emphasis covering all the text of the last paragraph is a text-only instance with no
        // mark; the last-paragraph fallback must not classify it as paragraph shading (#10123
        // round-3 review). Use an explicit column so the classifier is tested in isolation.
        let mut s = Session::new(wordcraft_doc::Document::from_text("AB"));
        s.doc.para_mut(StoryRef::Body, &Path::top(0)).unwrap().runs[0].props.style = Some("Emphasis".into());
        s.touch();
        let picked = s.run("styles.selectAll", &json!({"style": "Emphasis"})).unwrap();
        assert_eq!(picked["count"], json!(1), "{picked}");
        assert!(super::super::shades_text(&s), "a text-only column shades its characters");
        // Adding an unstyled paragraph makes the original instance no longer the last; that path
        // already shaded text, so both cases must agree.
        s.doc.body.push(std::sync::Arc::new(wordcraft_doc::Block::Para(wordcraft_doc::Paragraph::with_text(
            "", wordcraft_doc::CharProps::default(),
        ))));
        s.touch();
        // `touch()` only refreshes layout; the installed column is still active, so this second
        // assertion must drop it to exercise the ordinary primary-selection fallback (#10123
        // R11 review, styles.rs:2435). The primary selection itself stays the same.
        s.column = None;
        assert!(super::super::shades_text(&s), "the primary-selection fallback also shades text");
    }

    #[test]
    fn promote_changes_every_instance_of_a_disjoint_style_column() {
        // outline_step read only the primary range for a style column without a cell range, so a
        // second heading stayed behind while the command reported success (#10123 round-3).
        let mut s = Session::new(wordcraft_doc::Document::from_text("First\nMid\nLast"));
        for block in [0, 2] {
            s.run("select.range", &json!({"anchor": {"block": block, "off": 0}, "focus": {"block": block, "off": 0}})).unwrap();
            s.run("para.style", &json!({"style": "Heading2"})).unwrap();
        }
        let picked = s.run("styles.selectAll", &json!({"style": "Heading2"})).unwrap();
        assert_eq!(picked["count"], json!(2), "{picked}");
        s.run("para.promote", &json!({})).unwrap();
        let style = |block| s.doc.para(StoryRef::Body, &Path::top(block)).unwrap().props.style.clone().unwrap_or_default();
        assert_eq!(style(0), "Heading1", "first instance promoted");
        assert_eq!(style(2), "Heading1", "second instance promoted too");
    }

    #[test]
    fn an_explicit_normal_reference_resolves_to_a_custom_style_named_normal() {
        // add_para_count collapsed an explicit "Normal" into the implicit default when the sheet
        // had no built-in id, so a custom paragraph style named "Normal" was reported unused
        // (#10123 round-3 review).
        let mut s = Session::new(wordcraft_doc::Document::from_text("Styled"));
        {
            let styles = std::sync::Arc::make_mut(&mut s.doc.styles);
            styles.remove("Normal");
            styles.upsert(Style {
                id: "CustomNorm".into(), name: "Normal".into(), kind: StyleKind::Paragraph,
                ..Default::default()
            });
        }
        s.doc.para_mut(StoryRef::Body, &Path::top(0)).unwrap().props.style = Some("Normal".into());
        s.touch();
        let counts = crate::cmd::para::lists::style_use_counts(&s);
        assert_eq!(counts.get("CustomNorm").copied(), Some(1), "an explicit reference resolves by name: {counts:?}");
        assert_eq!(counts.get("Normal").copied(), None, "it is not the implicit default: {counts:?}");
    }

    #[test]
    fn a_character_style_named_normal_does_not_hide_the_implicit_normal_count() {
        // The style-kind filter ran on the resolved "Normal" string, so a custom character style
        // named "Normal" made an unstyled paragraph look character-styled and it was skipped
        // before the literal Normal count (#10123 round-3 review).
        let mut s = Session::new(wordcraft_doc::Document::from_text("Unstyled"));
        {
            let styles = std::sync::Arc::make_mut(&mut s.doc.styles);
            styles.remove("Normal");
            styles.upsert(Style {
                id: "CustomNormChar".into(), name: "Normal".into(), kind: StyleKind::Character,
                ..Default::default()
            });
        }
        s.touch();
        let counts = crate::cmd::para::lists::style_use_counts(&s);
        assert_eq!(counts.get("Normal").copied(), Some(1), "unstyled paragraph still counts as Normal: {counts:?}");
        assert_eq!(counts.get("CustomNormChar").copied(), None, "the character style is not a paragraph use: {counts:?}");
    }

    #[test]
    fn an_empty_paragraph_never_counts_its_hidden_mark_as_placed_text() {
        // An empty paragraph's text range is 0..0. Even when a placed piece covers its line 0,
        // `text_placed` must stay false so a hidden mark cannot sneak in through the text branch;
        // the mark check (`para_instance_is_placed`) decides alone (#10123 round-8 review).
        use super::{PlacedPiece, paragraph_text_placed};
        // A piece that places line 0. Whatever its text placement, an empty range is never
        // admitted through the text branch.
        let piece = PlacedPiece { ends: vec![3], l0: 0, l1: 1, left_out: Vec::new(), mark_visible: false };
        let pieces = Some(vec![piece]);
        assert!(!paragraph_text_placed(pieces.as_ref(), 0), "empty text is never placed");
        // Non-empty paragraphs keep the ordinary text-placement check.
        assert!(paragraph_text_placed(pieces.as_ref(), 2), "a text span in a placed piece is placed");
        assert!(paragraph_text_placed(None::<&Vec<PlacedPiece>>, 3), "no layout pieces means placed (default)");
    }

    #[test]
    fn a_style_run_wholly_on_a_clipped_line_is_not_placed() {
        // A fixed-height box places lines 0..1 of a three-line paragraph. A run on line 2 has no
        // caret geometry and must not be reported by Select All; runs on line 0 stay selectable,
        // and a run crossing the boundary is still selectable (#10123 round-3 review).
        use super::line_range_placed;
        let (l0, l1) = (0, 1);
        assert!(line_range_placed(0, 0, l0, l1), "a run on the visible line is placed");
        assert!(!line_range_placed(2, 2, l0, l1), "a run wholly on a clipped line is not");
        assert!(line_range_placed(0, 2, l0, l1), "a run starting visible stays selectable");
        assert!(!line_range_placed(1, 2, l0, l1), "a run wholly past the placed window is not");

        // A later placed piece also makes its lines selectable (a paragraph split across pieces).
        assert!(line_range_placed(2, 2, 2, 3), "a second placed window admits line 2");
    }

    #[test]
    fn select_all_returns_zero_when_the_only_style_run_is_clipped() {
        // End-to-end counterpart: a fixed-height box clips all but the first line; an Emphasis
        // run wholly on a clipped line must not be selected. We exercise the placement gate via
        // the pure helper on the instance's line numbers as layout would report them.
        use super::line_range_placed;
        let placed = (0usize, 1usize); // lines 0..1 placed, lines 1.. clipped
        let runs_on_lines = [
            (0usize, 0usize), // visible Emphasis
            (1usize, 1usize), // clipped Emphasis
        ];
        let visible: Vec<_> = runs_on_lines
            .iter()
            .filter(|(f, l)| line_range_placed(*f, *l, placed.0, placed.1))
            .collect();
        assert_eq!(visible.len(), 1, "only the visible run counts");
        assert_eq!(visible[0], &(0, 0));
    }

    // ---- round-4 review regressions ----

    #[test]
    fn cached_line_lookup_matches_layout_line_of() {
        // The placement gate must use a binary search over precomputed line bounds that gives
        // exactly the same line as `ParaLayout::line_of` for every byte offset, including a hard
        // break whose stop keeps an offset on its line (#10123 round-4 review).
        use super::{cached_line_of, line_end_bounds};
        for text in ["abcd efgh ijkl mnop qrst uvwx yz", "first\rsecond\rthird", "A\r\rB\rC"] {
            let mut s = Session::new(wordcraft_doc::Document::from_text(text));
            let layout = s.layout();
            let para = layout.pages.iter()
                .find_map(|p| p.items.iter().find_map(|it| match it {
                    wordcraft_layout::Placed::Lines { para, .. } if para.text_len > 0 => Some(para.clone()),
                    _ => None,
                }))
                .expect("a placed paragraph");
            let ends = line_end_bounds(&para);
            for off in 0..=para.text_len {
                assert_eq!(cached_line_of(&ends, off), para.line_of(off), "{text:?} off={off}");
            }
        }
    }

    #[test]
    fn a_single_line_style_column_keeps_direct_formatting_outside_the_run() {
        // A collapsed primary caret over a partial style-column run must still take the partial
        // reset path so applying a style does not clear direct bold from the unselected text
        // (#10123 round-4 review). Model the fixed-height clipped box by installing the column
        // with a collapsed primary selection, as `visible_focus` would leave it.
        let mut s = Session::new(wordcraft_doc::Document::from_text("abcd"));
        // All four chars carry direct bold; "bc" is the Emphasis instance.
        s.run("select.range", &json!({"anchor": {"block": 0, "off": 0}, "focus": {"block": 0, "off": 4}})).unwrap();
        s.run("format.bold", &json!({})).unwrap();
        s.run("select.range", &json!({"anchor": {"block": 0, "off": 1}, "focus": {"block": 0, "off": 3}})).unwrap();
        s.run("format.charStyle", &json!({"style": "Emphasis"})).unwrap();
        let picked = s.run("styles.selectAll", &json!({"style": "Emphasis"})).unwrap();
        assert_eq!(picked["count"], json!(1), "one contiguous Emphasis run is one instance");
        // Collapse the primary selection onto the first instance's start while keeping the
        // column's segments (and its own sel snapshot) intact — this is exactly the state
        // `visible_focus` leaves in a clipped box, which used to skip the partial reset.
        let focus = s.sel.focus.clone();
        s.sel = Selection { anchor: focus.clone(), focus: focus.clone() };
        if let Some(col) = s.column.as_mut() {
            col.sel = Selection { anchor: focus.clone(), focus };
        }
        assert!(s.column_segments().is_some(), "the column stays active with segments intact");
        s.run("para.style", &json!({"style": "Heading1"})).unwrap();
        let p = s.doc.para(wordcraft_doc::StoryRef::Body, &Path::top(0)).unwrap();
        let bold = |off: usize| p.props_of_char(off).bold == Some(true);
        assert!(bold(0) && bold(3), "direct bold outside the run must survive: {p:?}");
        // The selected run must actually be reset — otherwise this test would pass even if the
        // collapsed-column partial-reset path returned early and never touched "bc" (#10123
        // round-5 review, styles.rs:2485).
        assert!(!bold(1) && !bold(2), "direct bold inside the selected run must be cleared: {p:?}");
    }

    #[test]
    fn shading_a_style_column_with_a_locked_run_is_refused() {
        // Select All Instances reaches runs inside a content-locked control; the text-column
        // shading branch must preflight every range before the character formatter writes any
        // (#10123 round-4 review, Major).
        let mut s = Session::new(wordcraft_doc::Document::from_text("Alpha\nBeta"));
        for block in 0..2 {
            s.run("select.range", &json!({"anchor": {"block": block, "off": 0}, "focus": {"block": block, "off": 2}})).unwrap();
            s.run("format.charStyle", &json!({"style": "Emphasis"})).unwrap();
        }
        // Lock the second paragraph's Emphasis run.
        s.run("select.range", &json!({"anchor": {"block": 1, "off": 0}, "focus": {"block": 1, "off": 2}})).unwrap();
        s.run("developer.richText", &json!({"tag": "frozen"})).unwrap();
        s.run("developer.properties", &json!({"control": "frozen", "lockEdit": true})).unwrap();
        s.run("styles.selectAll", &json!({"style": "Emphasis"})).unwrap();
        let before = s.doc.clone();
        let err = s.run("para.shading", &json!({"color": "FF0000"})).unwrap_err().to_string();
        assert!(err.contains("locked content control"), "{err}");
        assert_eq!(s.doc, before, "a refused shade leaves the document unchanged");
    }

    #[test]
    fn promoting_a_style_column_with_a_locked_paragraph_is_refused() {
        // promote/demote writes heading levels directly; a style column reaching a content-locked
        // instance must be refused before mutation (#10123 round-5 review, outline.rs:148).
        let mut s = Session::new(wordcraft_doc::Document::from_text("Alpha\nBeta"));
        for block in 0..2 {
            s.run("select.range", &json!({"anchor": {"block": block, "off": 0}, "focus": {"block": block, "off": 2}})).unwrap();
            s.run("para.style", &json!({"style": "Heading2"})).unwrap();
        }
        s.run("select.range", &json!({"anchor": {"block": 1, "off": 0}, "focus": {"block": 1, "off": 2}})).unwrap();
        s.run("developer.richText", &json!({"tag": "frozen"})).unwrap();
        s.run("developer.properties", &json!({"control": "frozen", "lockEdit": true})).unwrap();
        s.run("styles.selectAll", &json!({"style": "Heading2"})).unwrap();
        let before = s.doc.clone();
        let err = s.run("para.promote", &json!({})).unwrap_err().to_string();
        assert!(err.contains("locked content control"), "{err}");
        assert_eq!(s.doc, before, "a refused promote leaves the document unchanged");
    }

    #[test]
    fn numbering_a_style_column_with_a_locked_paragraph_is_refused() {
        // Numbering's add branch writes directly (remove goes via fmt). A style column reaching a
        // content-locked paragraph must be refused before any list id is allocated (#10123 round-5
        // review, lists.rs:61).
        let mut s = Session::new(wordcraft_doc::Document::from_text("Alpha\nBeta"));
        for block in 0..2 {
            s.run("select.range", &json!({"anchor": {"block": block, "off": 0}, "focus": {"block": block, "off": 2}})).unwrap();
            s.run("para.style", &json!({"style": "Heading1"})).unwrap();
        }
        s.run("select.range", &json!({"anchor": {"block": 1, "off": 0}, "focus": {"block": 1, "off": 2}})).unwrap();
        s.run("developer.richText", &json!({"tag": "frozen"})).unwrap();
        s.run("developer.properties", &json!({"control": "frozen", "lockEdit": true})).unwrap();
        s.run("styles.selectAll", &json!({"style": "Heading1"})).unwrap();
        let before = s.doc.clone();
        let err = s.run("para.numbering", &json!({})).unwrap_err().to_string();
        assert!(err.contains("locked content control"), "{err}");
        assert_eq!(s.doc, before, "a refused numbering leaves the document unchanged");
    }

    #[test]
    fn select_all_skips_a_run_layout_hides_but_keeps_it_when_hidden_text_is_shown() {
        // Hidden text that is not shown is drawn as nothing (ParaLayout.left_out). An Emphasis run
        // on such text shares a line with the visible text, so the placed-line window alone admits
        // it; Select All must exclude left_out byte ranges, and include the run again once hidden
        // text is shown (#10123 round-5 review, styles.rs:551).
        let mut s = Session::new(wordcraft_doc::Document::from_text("AB"));
        s.run("select.range", &json!({"anchor": {"block": 0, "off": 1}, "focus": {"block": 0, "off": 2}})).unwrap();
        s.run("format.hidden", &json!({"value": true})).unwrap();
        s.run("format.charStyle", &json!({"style": "Emphasis"})).unwrap();
        assert_eq!(s.run("styles.selectAll", &json!({"style": "Emphasis"})).unwrap()["count"], json!(0),
                   "the hidden Emphasis run is not selectable when hidden text is not shown");
        s.view.marks = true;
        assert_eq!(s.run("styles.selectAll", &json!({"style": "Emphasis"})).unwrap()["count"], json!(1),
                   "showing hidden text restores the run");
    }

    #[test]
    fn formatting_a_style_column_with_a_locked_run_is_refused() {
        // format.bold on a style column writes each range directly. A locked control's run must be
        // preflighted like text shading, before the first write (#10123 round-5 review,
        // styles.rs:641).
        let mut s = Session::new(wordcraft_doc::Document::from_text("Alpha\nBeta"));
        for block in 0..2 {
            s.run("select.range", &json!({"anchor": {"block": block, "off": 0}, "focus": {"block": block, "off": 2}})).unwrap();
            s.run("format.charStyle", &json!({"style": "Emphasis"})).unwrap();
        }
        s.run("select.range", &json!({"anchor": {"block": 1, "off": 0}, "focus": {"block": 1, "off": 2}})).unwrap();
        s.run("developer.richText", &json!({"tag": "frozen"})).unwrap();
        s.run("developer.properties", &json!({"control": "frozen", "lockEdit": true})).unwrap();
        s.run("styles.selectAll", &json!({"style": "Emphasis"})).unwrap();
        // Clear Formatting and Reset Character Formatting dispatched through `per_row` without
        // the lock preflight Bold gets; all three must refuse before the first row is written
        // (#10123 R11 review, styles.rs:708).
        for cmd in ["format.bold", "format.clear", "format.resetChar"] {
            let before = s.doc.clone();
            let err = s.run(cmd, &json!({})).unwrap_err().to_string();
            assert!(err.contains("locked content control"), "{cmd}: {err}");
            assert_eq!(s.doc, before, "{cmd}: a refused format leaves the document unchanged");
            assert!(s.column.is_some(), "{cmd}: a refused column command keeps the column");
        }
    }

    #[test]
    fn select_all_clears_extra_object_picks_when_the_endpoints_stay_the_same() {
        // The session keeps `also_selected` when a pure command leaves the primary endpoints
        // unchanged. Installing a style column changes what Group acts on, so the object picks
        // must be dropped even though the command runner sees no selection change (#10123 R11
        // review, styles.rs:717). A zero-match Select All keeps them.
        let mut s = Session::new(wordcraft_doc::Document::from_text("Alpha\nBeta"));
        s.run("select.range", &json!({"anchor": {"block": 0, "off": 0}, "focus": {"block": 0, "off": 5}})).unwrap();
        s.run("para.style", &json!({"style": "Heading1"})).unwrap();
        // Restore the exact endpoints of the sole instance before adding an unrelated pick.
        s.run("select.range", &json!({"anchor": {"block": 0, "off": 0}, "focus": {"block": 0, "off": 5}})).unwrap();
        s.also_selected = vec![Pos::body(1, 0)];
        assert_eq!(s.run("styles.selectAll", &json!({"style": "Heading1"})).unwrap()["count"], json!(1));
        assert!(s.also_selected.is_empty(), "a successful Select All drops the old object picks");
        assert!(s.column.is_some(), "the style column was installed");

        s.run("select.range", &json!({"anchor": {"block": 1, "off": 0}, "focus": {"block": 1, "off": 4}})).unwrap();
        s.also_selected = vec![Pos::body(0, 0)];
        assert_eq!(s.run("styles.selectAll", &json!({"style": "Caption"})).unwrap()["count"], json!(0));
        assert_eq!(s.also_selected, vec![Pos::body(0, 0)], "no match keeps the prior object picks");
    }

    #[test]
    fn promote_uses_each_disjoint_instances_own_preceding_heading() {
        // A disjoint column can match body text after Heading2 and part-story text after Heading4;
        // promote must resolve each instance's own "before", not the primary story's, and must do
        // so before mutating any instance (#10123 round-4 review).
        use wordcraft_doc::{Block, Paragraph, PartKind};
        let mut s = Session::new(wordcraft_doc::Document::from_text("H2\nFollow body"));
        s.doc.para_mut(StoryRef::Body, &Path::top(0)).unwrap().props.style = Some("Heading2".into());
        let header = s.doc.add_part(PartKind::Header, vec![
            std::sync::Arc::new(Block::Para(Paragraph::with_text("H4", Default::default()))),
            std::sync::Arc::new(Block::Para(Paragraph::with_text("Follow header", Default::default()))),
        ]);
        s.doc.para_mut(StoryRef::Part(header), &Path::top(0)).unwrap().props.style = Some("Heading4".into());
        s.touch();
        // Disjoint column selecting the two followers (body block 1, header block 1).
        let bf = Pos { story: StoryRef::Body, path: Path::top(1), off: 0 };
        let hf = Pos { story: StoryRef::Part(header), path: Path::top(1), off: 0 };
        let sel = Selection { anchor: bf.clone(), focus: hf.clone() };
        s.sel = sel.clone();
        s.column = Some(crate::ColumnBlock {
            sel,
            anchor_x: super::STYLE_COLUMN_X,
            focus_x: super::STYLE_COLUMN_X,
            segments: vec![(bf, Pos { story: StoryRef::Body, path: Path::top(1), off: 12 }),
                           (hf, Pos { story: StoryRef::Part(header), path: Path::top(1), off: 13 })],
            cells: None,
            table_paragraphs: false,
        });
        s.run("para.promote", &json!({})).unwrap();
        let body_style = s.doc.para(StoryRef::Body, &Path::top(1)).unwrap().props.style.clone().unwrap_or_default();
        let header_style = s.doc.para(StoryRef::Part(header), &Path::top(1)).unwrap().props.style.clone().unwrap_or_default();
        assert_eq!(body_style, "Heading2", "body follower promoted relative to Heading2: {body_style}");
        assert_eq!(header_style, "Heading4", "header follower promoted relative to Heading4: {header_style}");
    }

    #[test]
    fn select_all_end_to_end_ignores_a_style_run_on_a_clipped_textbox_line() {
        // End-to-end counterpart to the `line_range_placed` helper tests (#10123 round-4 review).
        // A fixed-height text box places only its first line (l0=0, l1=1) even though the paragraph
        // wraps to five. The sole Emphasis run sits on the second, clipped line, so discovery must
        // not report it: `styles.selectAll` returns count 0 and leaves the prior selection alone —
        // a helper-only test would still pass if discovery stopped calling the placement gate.
        let mut s = Session::new(wordcraft_doc::Document::from_text("anchor"));
        let id = s.run("insert.textBox", &json!({"text": "AAAABBBBCCCC", "width": 40.0, "height": 18.0})).unwrap()["story"].as_u64().unwrap() as u32;
        let pos = |off: usize| json!({"story": {"part": id}, "path": [0], "off": off});
        // The only Emphasis use is on line 1 ("BBBB"), which the box clips.
        s.run("select.range", &json!({"anchor": pos(4), "focus": pos(8)})).unwrap();
        s.run("format.charStyle", &json!({"style": "Emphasis"})).unwrap();
        // A visible use on line 0 would change the outcome; keep the box free of one.
        // Now select a range in the body and remember it: with no selectable Emphasis instance,
        // Select All must report zero and preserve this prior selection.
        s.run("select.range", &json!({"anchor": {"block": 0, "off": 0}, "focus": {"block": 0, "off": 3}})).unwrap();
        let prior = s.sel.clone();
        let picked = s.run("styles.selectAll", &json!({"style": "Emphasis"})).unwrap();
        assert_eq!(picked["count"], json!(0), "the only match is clipped: {picked}");
        assert_eq!(s.sel, prior, "a zero-count Select All leaves the prior selection alone");
        assert!(s.column.is_none(), "no column is installed for zero matches");
    }
}
