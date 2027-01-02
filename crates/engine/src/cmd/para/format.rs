use super::{Align, CmdError, CmdResult, LineSpacing, NumRef, ParaProps, Pos, Session, Value, json, p, sel_result};
use std::collections::BTreeMap;
use wordcraft_doc::{Document, Path, StoryRef};

/// Resolved paragraph props of the selection: those of the paragraph the caret is in, or of the
/// last paragraph a selection covers when it ends at the next paragraph's start.
pub fn cur(s: &Session) -> wordcraft_doc::resolve::ResolvedPara {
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
    let story = s.sel.focus.story;
    for path in crate::cmd::selected_paths(s) {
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

pub fn fmt(s: &mut Session, f: &dyn Fn(&mut ParaProps)) -> CmdResult {
    let story = s.sel.focus.story;
    for path in crate::cmd::selected_paths(s) {
        let para = s.doc.para_mut(story, &path)?;
        f(&mut para.props);
        para.touch();
    }
    sel_result(s)
}

/// `a` is the alignment as seen on the page (the buttons): in a right-to-left paragraph
/// Align Left is its end edge.
pub(super) fn align(s: &mut Session, a: Align) -> CmdResult {
    let r = cur(s);
    // Clicking the active alignment again returns to the start edge (Word).
    let logical = a.visual(r.bidi);
    let target = if r.align == logical && logical != Align::Left { None } else { Some(a) };
    let focus_rtl = r.bidi;
    fmt(s, &|p| {
        let rtl = p.bidi.unwrap_or(focus_rtl);
        p.align = Some(target.map_or(Align::Left, |a| a.visual(rtl)));
    })
}

/// Set the alignment as seen on the page in every selected paragraph, in its own direction.
pub(super) fn set_align(s: &mut Session, a: Align) -> CmdResult {
    let focus_rtl = cur(s).bidi;
    fmt(s, &|p| p.align = Some(a.visual(p.bidi.unwrap_or(focus_rtl))))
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
    let story = s.sel.focus.story;
    for path in crate::cmd::selected_paths(s) {
        let Some(para) = s.doc.para(story, &path) else { continue };
        let rtl = s.doc.styles.resolve_para(&para.props.clone().overlaid(&props)).bidi;
        let anchor_lock = props
            .frame
            .as_ref()
            .filter(|frame| frame.anchor_lock.is_none())
            .and_then(|_| para.props.frame.as_ref().and_then(|frame| frame.anchor_lock));
        let para = s.doc.para_mut(story, &path)?;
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
        let Some(para) = s.doc.para(story, &path) else { continue };
        let chars = s.doc.styles.resolve_para(&para.props).indent_chars;
        let [l, r, f] = [0, 1, 2].map(|i| set[i] && chars[i] != 0.0);
        if l || r || f {
            s.doc.para_mut(story, &path)?.props.cancel_char_indents(l, r, f);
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

/// The start indent before a hanging step, without laying out the document or including ODF padding.
fn hanging_start(doc: &Document, story: StoryRef, path: &Path, table_cols: &mut BTreeMap<Path, usize>) -> wordcraft_doc::Result<f32> {
    let para = doc.para(story, path).ok_or_else(|| wordcraft_doc::DocError::BadPath(path.to_string()))?;
    let p = &para.props;
    let mut rp = doc.styles.resolve_para(p);
    // Layout finds the list without the table style. Switching a list off drops inherited
    // indents. A direct list beats the style; a style giving the list can set its own indent.
    if p.indent_left.is_none() && p.indent_left_chars.unwrap_or(0.0) == 0.0 {
        if p.numbering.is_some_and(|n| n.num == 0) {
            return Ok(0.0);
        }
        if let Some(n) = rp.numbering
            && (p.numbering.is_some() || !doc.styles.indents_over_list(&rp.style).0)
            && doc.numbering.abstract_of(n.num).is_some()
            && let Some(level) = doc.numbering.level(n.num, n.level.min(8))
        {
            return Ok(level.indent);
        }
    }
    // A table can supply the indent and the paragraph mark's size, including a conditional
    // size for just this cell. Only character indents need the cell's character formatting.
    let mut table_chr = None;
    if let Some((parent, row, col)) = path.cell()
        && let Some(t) = doc.table(story, &parent)
        && let Some(st) = t.props.style.as_deref().and_then(|id| doc.styles.table_style(id))
    {
        rp = doc.styles.resolve_para_in(p, Some(&st.para));
        if rp.indent_chars[0] != 0.0
            && let Some(cell) = t.rows.get(row).and_then(|r| r.cells.get(col))
        {
            let bands = (st.parts.band_size.unwrap_or(0), st.parts.col_band_size.unwrap_or(0));
            // Counting columns walks every row, so do it only once per selected table.
            let cols = *table_cols.entry(parent).or_insert_with(|| t.cols());
            let grid = (t.grid_col(row, col), cell.span(), cols);
            let mut chr = wordcraft_doc::CharProps::default();
            for part in wordcraft_doc::styles::PartSet::of_cell(&t.props.look, bands, (row, t.rows.len()), grid).iter() {
                chr.overlay(&st.part(part).chr);
            }
            table_chr = Some(chr);
        }
    }
    if rp.indent_chars[0] != 0.0 {
        rp.set_char_unit(doc.styles.resolve_char_in(p.style.as_deref(), table_chr.as_ref(), &para.mark).size);
    }
    Ok(rp.indent_left)
}

pub(super) fn hanging_indent(s: &mut Session, reduce: bool) -> CmdResult {
    let story = s.sel.focus.story;
    let mut table_cols = BTreeMap::new();
    for path in crate::cmd::selected_paths(s) {
        let left = hanging_start(&s.doc, story, &path, &mut table_cols)?;
        let para = s.doc.para_mut(story, &path)?;
        para.props.indent_left = Some(if reduce { (left - 36.0).max(0.0) } else { left + 36.0 });
        para.props.indent_first = Some(if reduce { 0.0 } else { -36.0 });
        para.props.cancel_char_indents(true, false, true);
        para.touch();
    }
    sel_result(s)
}

pub fn indent(s: &mut Session, _: &Value) -> CmdResult {
    let a = s.sel.ordered().0;
    let paths = crate::cmd::selected_paths(s);
    let tab = s.doc.settings.default_tab.max(1.0);
    for path in paths {
        let (num, left) = {
            let Some(p) = s.doc.para(a.story, &path) else { continue };
            (p.props.numbering.filter(|n| n.num != 0), s.doc.styles.resolve_para(&p.props).indent_left)
        };
        let para = s.doc.para_mut(a.story, &path)?;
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
    let a = s.sel.ordered().0;
    let paths = crate::cmd::selected_paths(s);
    let tab = s.doc.settings.default_tab.max(1.0);
    for path in paths {
        let (num, left) = {
            let Some(p) = s.doc.para(a.story, &path) else { continue };
            (p.props.numbering.filter(|n| n.num != 0), s.doc.styles.resolve_para(&p.props).indent_left)
        };
        let para = s.doc.para_mut(a.story, &path)?;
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
