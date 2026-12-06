use super::{Align, CmdError, CmdResult, LineSpacing, NumRef, ParaProps, Pos, Session, Value, json, p, sel_result};
use std::collections::BTreeMap;
use wordcraft_doc::styles::{PartSet, TableStyleProps};
use wordcraft_doc::{CharProps, Path, StoryRef};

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
    let props: ParaProps = serde_json::from_value(v.get("props").cloned().unwrap_or(Value::Null)).map_err(|e| CmdError::Params(e.to_string()))?;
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
    sel_result(s)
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

/// Apply the indent of a different list level while leaving boundary commands unchanged.
pub(in crate::cmd) fn change_list_level(s: &mut Session, story: StoryRef, path: &Path, number: NumRef, level: u8) -> Result<(), CmdError> {
    if level != number.level {
        let para = s.doc.para_mut(story, path)?;
        para.props.numbering = Some(NumRef { level, ..number });
        drop_direct_indents(&mut para.props);
        para.touch();
    }
    Ok(())
}

/// Change the list level using the numbering inherited by the selected paragraph.
pub(super) fn list_level(s: &mut Session, v: &Value) -> CmdResult {
    let level = p::u64(v, "level").unwrap_or(0).min(8) as u8;
    let story = s.sel.focus.story;
    let mut tables = TableTextCache::new();
    for path in crate::cmd::selected_paths(s) {
        let Some(para) = s.doc.para(story, &path) else { continue };
        let (number, _, _) = indent_props(s, para, story, &path, &mut tables);
        let Some(number) = number.filter(|n| n.num != 0) else {
            continue;
        };
        change_list_level(s, story, &path, number, level)?;
    }
    sel_result(s)
}

/// Resolve each table style and grid width once per command, rather than scanning all
/// table rows again for every selected cell paragraph.
type TableTextCache = BTreeMap<Path, Option<(TableStyleProps, usize)>>;

/// The nearest enclosing table's paragraph defaults and conditional cell character format,
/// using the same style parts and precedence as table layout.
fn table_text(s: &Session, story: StoryRef, path: &Path, tables: &mut TableTextCache) -> Option<(ParaProps, CharProps)> {
    let (table_path, row, cell) = path.cell()?;
    let table = s.doc.table(story, &table_path)?;
    let selected = table.rows.get(row)?.cells.get(cell)?;
    let (style, cols) = tables
        .entry(table_path)
        .or_insert_with(|| {
            let style = s.doc.styles.table_style(table.props.style.as_deref()?)?;
            Some((style, table.cols()))
        })
        .as_ref()?;
    let parts = PartSet::of_cell(
        &table.props.look,
        (style.parts.band_size.unwrap_or(0), style.parts.col_band_size.unwrap_or(0)),
        (row, table.rows.len()),
        (table.grid_col(row, cell), selected.span(), *cols),
    );
    let mut chr = CharProps::default();
    for part in parts.iter() {
        chr.overlay(&style.part(part).chr);
    }
    Some((style.para.clone(), chr))
}

/// Resolve the command's indent origin as layout does, including table defaults and the
/// paragraph mark's conditional cell formatting. A list cancellation drops style indents.
fn indent_props(s: &Session, p: &wordcraft_doc::Paragraph, story: StoryRef, path: &Path, tables: &mut TableTextCache) -> (Option<NumRef>, f32, f32) {
    let table = table_text(s, story, path, tables);
    let mut resolved = s.doc.styles.resolve_para_in(&p.props, table.as_ref().map(|t| &t.0));
    if resolved.indent_chars.iter().any(|c| *c != 0.0) {
        resolved.set_char_unit(s.doc.styles.resolve_char_in(p.props.style.as_deref(), table.as_ref().map(|t| &t.1), &p.mark).size);
    }
    if p.props.numbering.is_some_and(|n| n.num == 0) {
        if p.props.indent_left.is_none() && !p.props.indent_left_chars.is_some_and(|c| c != 0.0) {
            resolved.indent_left = 0.0;
        }
        if p.props.indent_first.is_none() && !p.props.indent_first_chars.is_some_and(|c| c != 0.0) {
            resolved.indent_first = 0.0;
        }
    }
    (resolved.numbering, resolved.indent_left, resolved.indent_first)
}

/// Move the leading text edge to the adjacent default tab stop while retaining a hanging
/// first-line offset. Outdent stops at the margin and keeps an edge already before it.
fn adjacent_tab_indent(left: f32, first: f32, tab: f32, increase: bool) -> f32 {
    let hanging = first.min(0.0);
    let origin = left + hanging;
    if !increase && origin <= 0.0 {
        return left;
    }
    let target = if increase { ((origin / tab).floor() + 1.0) * tab } else { (((origin / tab).ceil() - 1.0) * tab).max(0.0) };
    target - hanging
}

/// Indent effective list numbering by one level, or advance an ordinary paragraph to a tab stop.
/// A cancelled list remains unnumbered and follows ordinary paragraph indentation.
pub fn indent(s: &mut Session, _: &Value) -> CmdResult {
    let a = s.sel.ordered().0;
    let paths = crate::cmd::selected_paths(s);
    let tab = s.doc.settings.default_tab.max(1.0);
    let mut tables = TableTextCache::new();
    for path in paths {
        let (num, left, first) = {
            let Some(p) = s.doc.para(a.story, &path) else { continue };
            indent_props(s, p, a.story, &path, &mut tables)
        };
        let para = s.doc.para_mut(a.story, &path)?;
        match num {
            Some(n) => {
                let level = n.level.saturating_add(1).min(8);
                if level != n.level {
                    para.props.numbering = Some(NumRef { num: n.num, level });
                    drop_direct_indents(&mut para.props);
                }
            }
            None => {
                let target = adjacent_tab_indent(left, first, tab, true);
                if target != left {
                    para.props.indent_left = Some(target);
                    para.props.cancel_char_indents(true, false, false);
                }
            }
        }
        para.touch();
    }
    sel_result(s)
}

/// Outdent effective list numbering by one level, or retreat an ordinary paragraph to a tab stop.
/// A cancelled list retains its cancellation override while its text remains indentable.
pub fn outdent(s: &mut Session, _: &Value) -> CmdResult {
    let a = s.sel.ordered().0;
    let paths = crate::cmd::selected_paths(s);
    let tab = s.doc.settings.default_tab.max(1.0);
    let mut tables = TableTextCache::new();
    for path in paths {
        let (num, left, first) = {
            let Some(p) = s.doc.para(a.story, &path) else { continue };
            indent_props(s, p, a.story, &path, &mut tables)
        };
        let para = s.doc.para_mut(a.story, &path)?;
        match num {
            Some(n) => {
                let level = n.level.saturating_sub(1);
                if level != n.level {
                    para.props.numbering = Some(NumRef { num: n.num, level });
                    drop_direct_indents(&mut para.props);
                }
            }
            None => {
                let target = adjacent_tab_indent(left, first, tab, false);
                if target != left {
                    para.props.indent_left = Some(target);
                    para.props.cancel_char_indents(true, false, false);
                }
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
