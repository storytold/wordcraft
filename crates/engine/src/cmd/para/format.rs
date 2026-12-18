use super::{Align, CmdError, CmdResult, LineSpacing, NumRef, ParaProps, Pos, Session, Value, json, p, sel_result};
use wordcraft_doc::control::{control_covers_path, control_covers_table_descendant};

/// Resolved paragraph props of the selection: those of the paragraph the caret is in, or of the
/// last paragraph a selection covers when it ends at the next paragraph's start.
pub fn cur(s: &Session) -> wordcraft_doc::resolve::ResolvedPara {
    // A table-paragraph selection (CellRange / selectAllTables) stores its real targets in
    // `column.segments`. Sampling through `para_paths_in` drops the final empty-cell paragraph at
    // a stream endpoint, so the last covered path can be an ordinary paragraph *between* tables;
    // an align toggle then reads that paragraph's state instead of the selected cell's (#10127
    // review). Sample the actual segment targets so every selected cell paragraph, empty ones
    // included, is eligible.
    if s.cell_range().is_some() || s.column.as_ref().is_some_and(|c| c.table_paragraphs) {
        if let Some(segs) = s.column_segments() {
            let focus = &s.sel.focus;
            let sample = segs.iter()
                .find(|(a, b)| a.story == focus.story && a.path == focus.path && b.story == focus.story)
                .or_else(|| segs.first())
                .map(|(a, _)| (a.story, a.path.clone()));
            if let Some((story, path)) = sample {
                let props = s.doc.para(story, &path).map(|p| p.props.clone()).unwrap_or_default();
                return s.doc.styles.resolve_para(&props);
            }
        }
    }
    // A selection ending at the next paragraph's start doesn't format that paragraph (#418), so
    // its state comes from the last paragraph it does cover.
    let (a, b) = s.sel.ordered();
    let mut at = s.sel.focus.clone();
    if let Some(last) = s.doc.para_paths_in(&a, &b).pop()
        && last != at.path
        && at == b
    {
        at = Pos { path: last, off: 0, ..at };
    }
    let props = s.doc.para_at(&at).map(|p| p.props.clone()).unwrap_or_default();
    s.doc.styles.resolve_para(&props)
}

/// The paragraph formatting of the table style of the table the paragraph at `path` is in, as
/// layout resolves the paragraph with it (`None` outside a table, or for a table without a style).
fn table_style_para(doc: &wordcraft_doc::Document, story: wordcraft_doc::StoryRef, path: &wordcraft_doc::Path) -> Option<ParaProps> {
    // [.., table, row, cell, block]: the innermost table is the path less its last three steps.
    let table = path.0.len().checked_sub(3).filter(|&n| n > 0).and_then(|n| doc.table(story, &wordcraft_doc::Path(path.0[..n].to_vec())))?;
    Some(doc.styles.table_style(table.props.style.as_deref()?)?.para)
}

/// After setting the space before/after in points in the selected paragraphs: keep spacing in
/// lines (each paragraph's own or inherited, from its style or its table's style) from winning
/// over it, as Word does (`w:beforeLines="0"`). Paragraphs without spacing in lines are left as
/// they are.
pub(super) fn cancel_line_spacing(s: &mut Session, before: bool, after: bool) -> CmdResult {
    // A disjoint selection can span stories: resolve each paragraph with its own story, the same
    // way `fmt` and `set_props` do. Using the focus story would cancel spacing on an unselected
    // paragraph with the same path and miss the selected one (#10122 review).
    for pos in crate::cmd::selected_positions(s) {
        let (story, path) = (pos.story, pos.path);
        let Some(para) = s.doc.para(story, &path) else { continue };
        let table = table_style_para(&s.doc, story, &path);
        let [b, a] = s.doc.styles.resolve_para_in(&para.props, table.as_ref()).space_lines;
        let (b, a) = (before && b != 0.0, after && a != 0.0);
        if b || a {
            let para = s.doc.para_mut(story, &path)?;
            for (on, lines) in [(b, &mut para.props.space_before_lines), (a, &mut para.props.space_after_lines)] {
                if on {
                    *lines = Some(0.0);
                }
            }
            para.touch();
        }
    }
    sel_result(s)
}

/// Paragraph-property writes cover the paragraph mark as well as its text. A style column can
/// reach paragraphs in every story, including ones inside a locked content control, so preflight
/// all targets before the first mutation and refuse the whole command if any is locked
/// (#10123 round-2 review). Reapply applies the same rule.
pub(super) fn check_fmt_unlocked(s: &Session, targets: &[Pos]) -> Result<(), CmdError> {
    let mut locked_by_story: std::collections::HashMap<wordcraft_doc::StoryRef, Vec<(Pos, Pos)>> =
        std::collections::HashMap::new();
    // One prefix walk per table, not one per paragraph: Select All over thousands of cells would
    // otherwise re-scan every preceding row for each target (local R11 review, control.rs:579).
    let wrappers = s.doc.locked_wrappers_at(targets);
    for (at, wrapper_locked) in targets.iter().zip(wrappers) {
        // A table, row or cell can itself be wrapped in a locked content control. Those wrappers
        // use `ControlWrap`, which `control_ranges()` omits, so a cell paragraph must be refused
        // as well (#10123 round-4 review). Unlocked wrappers stay editable.
        if wrapper_locked {
            return Err(CmdError::Disabled("paragraph formatting: a selected paragraph is inside a locked content control".into()));
        }
        let locked = locked_by_story.entry(at.story).or_insert_with(|| {
            s.doc.control_ranges(at.story).into_iter()
                .filter(|r| !r.control.lock.can_edit())
                .map(|r| (r.content_start(), r.end.clone()))
                .collect()
        });
        if locked.iter().any(|(cs, end)| control_covers_path(cs, end, &at.path)) {
            return Err(CmdError::Disabled("paragraph formatting: a selected paragraph is inside a locked content control".into()));
        }
    }
    Ok(())
}

/// Shading a table writes whole cells using the selection's *rectangle* (`selected_cells`), not
/// the paragraph stream `selected_positions` walks. Those two differ when a range starts inside
/// one cell and ends inside another: the paragraph walk includes intermediate cells the writer
/// skips, and can drop the endpoint cell the writer still shades. Preflight exactly the cells
/// the writer will touch, so a locked cell is refused and an editable column is not blocked by an
/// unrelated locked cell (#10123 round-8 review, para.rs:223).
pub(super) fn check_shade_cells_unlocked(s: &Session) -> Result<(), CmdError> {
    let story = s.sel.focus.story;
    let Some((table_path, _, _)) = s.sel.focus.path.cell() else { return Ok(()) };
    let locked = s.doc.control_ranges(story).into_iter()
        .filter(|r| !r.control.lock.can_edit())
        .map(|r| (r.content_start(), r.end.clone()))
        .collect::<Vec<_>>();
    // Index the story's paragraphs by their cell prefix in one pass. Re-scanning every paragraph
    // for each selected cell made a whole-table shade quadratic in cells × paragraphs (#10123
    // local review, format.rs:78). The index also feeds the inline-control check below.
    let mut paras_by_cell: std::collections::HashMap<Vec<u32>, Vec<wordcraft_doc::Path>> =
        std::collections::HashMap::new();
    for para in s.doc.para_paths(story) {
        if para.0.len() >= 2 {
            paras_by_cell.entry(para.0[..para.0.len() - 1].to_vec()).or_default().push(para);
        }
    }
    let mut cell_positions: Vec<Pos> = Vec::new();
    for (row, col) in crate::cmd::table::selected_cells(s) {
        // Keep the complete table path: `Path::cell()` returns the full prefix for a nested
        // table (e.g. [0,0,0,0] for a cell at [0,0,0,0,r,c,0]). Using only prefix[0] would
        // preflight the outer cell and miss a lock on the nested cell the writer actually
        // shades (#10123 full review, Eb9gZ).
        let mut path = table_path.0.clone();
        path.push(row as u32);
        path.push(col as u32);
        let cell_path = wordcraft_doc::Path(path);
        // A non-editable inline control can open in a later paragraph of the cell. Shading writes
        // cell properties, so any covered paragraph must refuse the whole cell — checking only
        // paragraph 0 let a lock opened later slip through (#10123 full review, format.rs:80).
        // Check inline-control coverage on each contained paragraph path, not just the cell
        // prefix: an inline lock inside a cell is missed by the cell-path test (#10123 local
        // review, format.rs:89).
        let contained = paras_by_cell.get(&cell_path.0).cloned().unwrap_or_default();
        if contained.is_empty() {
            let mut p = cell_path.0.clone();
            p.push(0);
            cell_positions.push(Pos { story, path: wordcraft_doc::Path(p), off: 0 });
        } else {
            for para in &contained {
                cell_positions.push(Pos { story, path: para.clone(), off: 0 });
            }
        }
        if locked.iter().any(|(cs, end)| {
            control_covers_path(cs, end, &cell_path)
                || contained.iter().any(|para| control_covers_path(cs, end, para))
        }) {
            return Err(CmdError::Disabled("paragraph formatting: a selected cell is inside a locked content control".into()));
        }
    }
    let wrappers = s.doc.locked_wrappers_at(&cell_positions);
    if wrappers.into_iter().any(|locked| locked) {
        return Err(CmdError::Disabled("paragraph formatting: a selected cell is inside a locked content control".into()));
    }
    Ok(())
}

/// Character-format ranges can come from a disjoint style column that reaches into every story,
/// including a run inside a content-locked control. The character formatter writes each column
/// range directly; a control's own `lock` does not activate the document-protection guard. Refuse
/// the whole command if any range is locked, before the first write (#10123 round-4 review).
pub(crate) fn check_ranges_unlocked(s: &Session) -> Result<(), CmdError> {
    // The character formatter writes each non-empty column segment, clamped to its paragraph.
    // Gather them directly (as `crate::cmd::format::column_rows` does) so a locked run anywhere
    // in a disjoint style column is caught before the first write.
    let rows: Vec<(Pos, Pos)> = s.column_segments()
        .into_iter()
        .flat_map(|segs| segs.iter())
        .map(|(a, b)| (s.doc.clamp(a), s.doc.clamp(b)))
        // Keep an empty column segment when it names a real paragraph: Select All Instances can
        // match only the visible mark of an empty Heading1, which the writer still formats.
        // Dropping it let Bold change a locked mark (or silently skip it beside an editable
        // match) (#10123 full review, format.rs:266).
        .filter(|(a, b)| {
            let empty_mark = a == b && s.doc.para(a.story, &a.path).is_some();
            (a != b || empty_mark || s.cell_range().is_some()) && a.path == b.path && a.story == b.story
        })
        .map(|(a, b)| if a <= b { (a, b) } else { (b, a) })
        .collect();
    if rows.is_empty() {
        return Ok(());
    }
    // Cache the non-editable control ranges once per story. A style column can hold thousands of
    // segments; rescanning the whole story per segment is quadratic (#10123 round-5 review,
    // format.rs:71). Every range is still checked before the first write.
    let mut locked_by_story: std::collections::HashMap<wordcraft_doc::StoryRef, Vec<(Pos, Pos)>> =
        std::collections::HashMap::new();
    let wrapper_positions: Vec<Pos> = rows.iter().map(|(a, _)| a.clone()).collect();
    let wrappers = s.doc.locked_wrappers_at(&wrapper_positions);
    for ((a, b), wrapper_locked) in rows.into_iter().zip(wrappers) {
        if wrapper_locked {
            return Err(CmdError::Disabled("text formatting: selected text is inside a locked content control".into()));
        }
        let locked = locked_by_story.entry(a.story).or_insert_with(|| {
            s.doc.control_ranges(a.story).into_iter()
                .filter(|r| !r.control.lock.can_edit())
                .map(|r| (r.content_start(), r.end.clone()))
                .collect()
        });
        let refused = locked.iter().any(|(cs, end)| {
            // A control can close after a table: a cell segment's path sorts after the table
            // boundary, so the plain overlap test misses it. Only the descendant branch applies
            // here — the whole-paragraph branch of `control_covers_path` would wrongly refuse an
            // empty range anchored at content_start, bypassing the mark write below.
            control_covers_table_descendant(end, &a.path)
                || control_covers_table_descendant(end, &b.path)
                || ((&a.path, a.off) < (&end.path, end.off) && (&b.path, b.off) > (&cs.path, cs.off))
        });
        if refused {
            return Err(CmdError::Disabled("text formatting: selected text is inside a locked content control".into()));
        }
        // `format_range` also formats a fully selected paragraph's mark, not just its text. A row
        // clamped to `[0, content_start]` of an empty paragraph in a locked control passes the
        // text-overlap test above (its end equals content_start) yet still changes the mark, which
        // is inside the control. Refuse such a mark write using the same distinction as Reapply
        // (#10123 round-6 review, format.rs:83). Text-only rows keep working.
        let mark_write = if a.story == b.story && a.path == b.path && a.off == 0 {
            s.doc.para(a.story, &a.path)
                .is_some_and(|para| b.off >= para.len())
        } else {
            false
        };
        if mark_write && locked.iter().any(|(cs, end)| control_covers_path(cs, end, &a.path)) {
            return Err(CmdError::Disabled("text formatting: a selected paragraph mark is inside a locked content control".into()));
        }
    }
    Ok(())
}

pub fn fmt(s: &mut Session, f: &dyn Fn(&mut ParaProps)) -> CmdResult {
    let targets = crate::cmd::selected_positions(s);
    check_fmt_unlocked(s, &targets)?;
    for at in targets {
        let para = s.doc.para_mut(at.story, &at.path)?;
        f(&mut para.props);
        para.touch();
    }
    sel_result(s)
}

/// Like [`fmt`], but the callback also receives each target's *resolved* reading order. Alignment
/// is visual, so a paragraph with no direct `bidi` must be interpreted in its own effective
/// direction, not the focused paragraph's: a table-paragraph selection can span an LTR body cell
/// and an RTL header cell, and using the focus direction for both aligns the body cell wrong
/// (#10127 review).
fn fmt_directional(s: &mut Session, f: &dyn Fn(&mut ParaProps, bool)) -> CmdResult {
    // Keep the P3 all-or-nothing lock preflight on the P9 per-paragraph direction path.
    check_fmt_unlocked(s, &crate::cmd::selected_positions(s))?;
    for (story, path) in crate::cmd::selected_para_targets(s) {
        let bidi = s.doc.para(story, &path)
            .map(|p| s.doc.styles.resolve_para(&p.props).bidi)
            .unwrap_or(false);
        let para = s.doc.para_mut(story, &path)?;
        f(&mut para.props, bidi);
        para.touch();
    }
    sel_result(s)
}

/// `a` is the alignment as seen on the page (the buttons): in a right-to-left paragraph
/// Align Left is its end edge.
/// Resolve each target paragraph's own direction before converting a page edge. A paragraph can
/// inherit RTL from its style without a direct `bidi` value (a header, for instance); reusing the
/// caret paragraph's direction would align it to the wrong visual side (#10123 post-push review).
/// This mirrors `set_props`, which resolves direction per paragraph with `resolve_para`.
fn align_in_each_direction(s: &mut Session, edge: impl Fn(&wordcraft_doc::resolve::ResolvedPara) -> Align) -> CmdResult {
    let targets = crate::cmd::selected_positions(s);
    check_fmt_unlocked(s, &targets)?;
    for at in targets {
        let Some(para) = s.doc.para(at.story, &at.path) else { continue };
        let resolved = s.doc.styles.resolve_para(&para.props);
        let logical = edge(&resolved);
        let para = s.doc.para_mut(at.story, &at.path)?;
        para.props.align = Some(logical);
        para.touch();
    }
    sel_result(s)
}

pub(super) fn align(s: &mut Session, a: Align) -> CmdResult {
    let r = cur(s);
    // Clicking the active alignment again returns to the start edge (Word). The toggle decision
    // is made at the caret; each selected paragraph still converts that choice in its own
    // resolved direction below.
    let logical = a.visual(r.bidi);
    let target = if r.align == logical && logical != Align::Left { None } else { Some(a) };
    fmt_directional(s, &|p, rtl| {
        p.align = Some(target.map_or(Align::Left, |a| a.visual(rtl)));
    })
}

/// Set the alignment as seen on the page in every selected paragraph, in its own direction.
pub(super) fn set_align(s: &mut Session, a: Align) -> CmdResult {
    fmt_directional(s, &|p, rtl| p.align = Some(a.visual(rtl)))
}

/// Paragraph reading order (Word's Right-to-Left / Left-to-Right Text Direction buttons). Only
/// the direction changes: alignment and indents are logical, so a start-aligned paragraph moves
/// to the other side, as in Word. `rtl` is what the command turns on; `value: false` turns it off.
pub(super) fn direction(s: &mut Session, v: &Value, rtl: bool) -> CmdResult {
    let on = p::bool(v, "value").unwrap_or(true);
    let want = if on { rtl } else { !rtl };
    fmt(s, &|p| p.bidi = Some(want))
}

pub(super) fn tog(s: &mut Session, v: &Value, get: fn(&ParaProps) -> Option<bool>, set: fn(&mut ParaProps, bool)) -> CmdResult {
    let on = p::bool(v, "value").unwrap_or_else(|| {
        let r = cur(s);
        let props = s.doc.para_at(&s.sel.focus).map(|p| p.props.clone()).unwrap_or_default();
        let _ = r;
        !get(&props).unwrap_or(false)
    });
    fmt(s, &|p| set(p, on))
}

/// Asian Typography (the Paragraph dialog's tab): sets the given flags on every selected
/// paragraph and returns the resolved flags at the caret.
pub(super) fn asian_typography(s: &mut Session, v: &Value) -> CmdResult {
    let flag = |k: &str| p::bool(v, k);
    let (kinsoku, word_wrap, overflow, top_line, de, dn) =
        (flag("kinsoku"), flag("wordWrap"), flag("overflowPunct"), flag("topLinePunct"), flag("autoSpaceDE"), flag("autoSpaceDN"));
    let mut out = if [kinsoku, word_wrap, overflow, top_line, de, dn].iter().any(Option::is_some) {
        fmt(s, &|p| {
            let set = |field: &mut Option<bool>, val: Option<bool>| {
                if val.is_some() {
                    *field = val;
                }
            };
            set(&mut p.kinsoku, kinsoku);
            set(&mut p.word_wrap, word_wrap);
            set(&mut p.overflow_punct, overflow);
            set(&mut p.top_line_punct, top_line);
            set(&mut p.auto_space_de, de);
            set(&mut p.auto_space_dn, dn);
        })?
    } else {
        sel_result(s)?
    };
    let r = cur(s);
    if let Some(o) = out.as_object_mut() {
        o.insert(
            "asianTypography".into(),
            json!({
                "kinsoku": r.kinsoku, "wordWrap": r.word_wrap, "overflowPunct": r.overflow_punct,
                "topLinePunct": r.top_line_punct, "autoSpaceDE": r.auto_space_de, "autoSpaceDN": r.auto_space_dn,
            }),
        );
    }
    Ok(out)
}

/// Set Paragraph Formatting, the Paragraph dialog's OK as one undo step (#1346): `props` on
/// every selected paragraph, then `onPage`'s alignment and indents as seen on the page, each
/// paragraph's own direction (once `props` is applied) saying which edge is its start.
pub(super) fn set_props(s: &mut Session, v: &Value) -> CmdResult {
    let props: ParaProps = p::props(v, "props")?.ok_or_else(|| CmdError::Params("`props` is required".into()))?;
    let page = v.get("onPage").cloned().unwrap_or(Value::Null);
    let align = match p::str(&page, "align") {
        None => None,
        Some("left") => Some(Align::Left),
        Some("center") => Some(Align::Center),
        Some("right") => Some(Align::Right),
        Some("justify" | "both") => Some(Align::Justify),
        Some("distribute") => Some(Align::Distribute),
        Some(x) => return Err(CmdError::Params(format!("unknown alignment `{x}`"))),
    };
    let indent = |k: &str| p::f32(&page, k).map(|x| x.clamp(-1584.0, 1584.0));
    let (left, right) = (indent("left"), indent("right"));
    let targets = crate::cmd::selected_positions(s);
    check_fmt_unlocked(s, &targets)?;
    for at in targets {
        let story = at.story;
        let Some(para) = s.doc.para(story, &at.path) else { continue };
        let rtl = s.doc.styles.resolve_para(&para.props.clone().overlaid(&props)).bidi;
        let anchor_lock = props
            .frame
            .as_ref()
            .filter(|frame| frame.anchor_lock.is_none())
            .and_then(|_| para.props.frame.as_ref().and_then(|frame| frame.anchor_lock));
        let para = s.doc.para_mut(story, &at.path)?;
        para.props.overlay(&props);
        if let (Some(anchor_lock), Some(frame)) = (anchor_lock, para.props.frame.as_mut()) {
            frame.anchor_lock = Some(anchor_lock);
        }
        if let Some(a) = align {
            para.props.align = Some(a.visual(rtl));
        }
        let (start, end) = if rtl { (right, left) } else { (left, right) };
        if let Some(x) = start {
            para.props.indent_left = Some(x);
        }
        if let Some(x) = end {
            para.props.indent_right = Some(x);
        }
        para.touch();
        // An indent given in points wins over one in characters, the paragraph's own or its
        // style's, unless `props` gives the characters too: Word's dialog writes
        // `w:firstLineChars="0"` (and the like) for it. Paragraphs without one stay as they are.
        let points = |pt: bool, chars: Option<f32>| pt && chars.is_none();
        let set = [
            points(props.indent_left.is_some() || start.is_some(), props.indent_left_chars),
            points(props.indent_right.is_some() || end.is_some(), props.indent_right_chars),
            points(props.indent_first.is_some(), props.indent_first_chars),
        ];
        let Some(para) = s.doc.para(story, &at.path) else { continue };
        let chars = s.doc.styles.resolve_para(&para.props).indent_chars;
        let [l, r, f] = [0, 1, 2].map(|i| set[i] && chars[i] != 0.0);
        if l || r || f {
            s.doc.para_mut(story, &at.path)?.props.cancel_char_indents(l, r, f);
        }
    }
    // The space given in points (the dialog's Before/After) wins over spacing in lines, unless
    // `props` gives the lines too.
    let points_only = |pt: Option<f32>, lines: Option<f32>| pt.is_some() && lines.is_none();
    cancel_line_spacing(s, points_only(props.space_before, props.space_before_lines), points_only(props.space_after, props.space_after_lines))
}

/// A list item that moves to another level takes that level's indents: a direct indent (a ruler
/// drag, a pasted block, a Word file's `w:ind`) would otherwise win over them and leave the item
/// out of line with its level (#4287).
pub(in crate::cmd) fn drop_direct_indents(p: &mut ParaProps) {
    p.indent_left = None;
    p.indent_first = None;
    p.indent_left_chars = None;
    p.indent_first_chars = None;
}

pub fn indent(s: &mut Session, _: &Value) -> CmdResult {
    let tab = s.doc.settings.default_tab.max(1.0);
    let targets = crate::cmd::selected_positions(s);
    check_fmt_unlocked(s, &targets)?;
    for at in targets {
        let (num, left) = {
            let Some(p) = s.doc.para(at.story, &at.path) else { continue };
            (p.props.numbering.filter(|n| n.num != 0), s.doc.styles.resolve_para(&p.props).indent_left)
        };
        let para = s.doc.para_mut(at.story, &at.path)?;
        match num {
            Some(n) => {
                let level = n.level.saturating_add(1).min(8);
                para.props.numbering = Some(NumRef { num: n.num, level });
                if level != n.level {
                    drop_direct_indents(&mut para.props);
                }
            }
            None => {
                para.props.indent_left = Some(((left / tab).floor() + 1.0) * tab);
                para.props.cancel_char_indents(true, false, false);
            }
        }
        para.touch();
    }
    sel_result(s)
}

pub fn outdent(s: &mut Session, _: &Value) -> CmdResult {
    let tab = s.doc.settings.default_tab.max(1.0);
    let targets = crate::cmd::selected_positions(s);
    check_fmt_unlocked(s, &targets)?;
    for at in targets {
        let (num, left) = {
            let Some(p) = s.doc.para(at.story, &at.path) else { continue };
            (p.props.numbering.filter(|n| n.num != 0), s.doc.styles.resolve_para(&p.props).indent_left)
        };
        let para = s.doc.para_mut(at.story, &at.path)?;
        match num {
            Some(n) => {
                let level = n.level.saturating_sub(1);
                para.props.numbering = Some(NumRef { num: n.num, level });
                if level != n.level {
                    drop_direct_indents(&mut para.props);
                }
            }
            None => {
                para.props.indent_left = Some((((left / tab).ceil() - 1.0) * tab).max(0.0));
                para.props.cancel_char_indents(true, false, false);
            }
        }
        para.touch();
    }
    sel_result(s)
}

pub(super) fn ls(s: &mut Session, l: LineSpacing) -> CmdResult {
    fmt(s, &|p| p.line_spacing = Some(l))
}

pub(super) fn line_spacing(s: &mut Session, v: &Value) -> CmdResult {
    let l = if let Some(x) = p::f32(v, "atLeast") {
        LineSpacing::AtLeast(x.clamp(0.0, 1584.0))
    } else if let Some(x) = p::f32(v, "exactly") {
        LineSpacing::Exactly(x.clamp(0.7, 1584.0))
    } else {
        LineSpacing::Multiple(p::req_f32(v, "value")?.clamp(0.06, 132.0))
    };
    ls(s, l)
}

#[cfg(test)]
mod cross_story_tests {
    use std::sync::Arc;
    use super::*;
    use crate::{ColumnBlock, Selection};
    use wordcraft_doc::{PartKind, Pos, StoryRef};

    /// Setting spacing in points across a disjoint selection that spans stories cancels line-based
    /// spacing in every selected paragraph, using each one's own story (not the focus story).
    /// `cancel_line_spacing` must use the same per-position story as `set_props` (#10122 review).
    #[test]
    fn cancel_line_spacing_uses_each_selected_paragraphs_story() {
        let mut doc = wordcraft_doc::Document::from_text("BodyOne\nBodyTwo");
        let hdr = doc.add_part(PartKind::Header, vec![Arc::new(wordcraft_doc::Block::Para(wordcraft_doc::Paragraph::with_text("Head", Default::default())))]);
        let hs = StoryRef::Part(hdr);
        // Both selected paragraphs have line-based spacing in their style; the focus is in the body.
        for story in [StoryRef::Body, hs] {
            let p = doc.para_mut(story, &wordcraft_doc::Path::top(0)).unwrap();
            p.props.space_before_lines = Some(2.0);
        }
        let mut s = Session::new(doc);
        let body = Pos { story: StoryRef::Body, path: wordcraft_doc::Path::top(0), off: 0 };
        let head = Pos { story: hs, path: wordcraft_doc::Path::top(0), off: 0 };
        s.sel = Selection { anchor: body.clone(), focus: body.clone() };
        let segs = vec![(body.clone(), body.clone()), (head.clone(), head.clone())];
        s.column = Some(ColumnBlock { sel: s.sel.clone(), anchor_x: 0.0, focus_x: 0.0, segments: segs, cells: None, table_paragraphs: false });

        s.run("para.set", &serde_json::json!({"props": {"spaceBefore": 12.0}})).unwrap();

        assert_eq!(
            s.doc.para(StoryRef::Body, &wordcraft_doc::Path::top(0)).unwrap().props.space_before_lines,
            Some(0.0),
            "the body paragraph's line spacing is cancelled"
        );
        assert_eq!(
            s.doc.para(hs, &wordcraft_doc::Path::top(0)).unwrap().props.space_before_lines,
            Some(0.0),
            "the header paragraph's line spacing is cancelled too"
        );
    }
}
