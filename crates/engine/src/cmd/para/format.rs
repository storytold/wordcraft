use super::{Align, CmdError, CmdResult, LineSpacing, NumRef, ParaProps, Pos, Session, Value, json, p, sel_result};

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

/// Paragraph-property writes cover the paragraph mark as well as its text. A style column can
/// reach paragraphs in every story, including ones inside a locked content control, so preflight
/// all targets before the first mutation and refuse the whole command if any is locked
/// (#10123 round-2 review). Reapply applies the same rule.
fn check_fmt_unlocked(s: &Session, targets: &[Pos]) -> Result<(), CmdError> {
    let mut locked_by_story: std::collections::HashMap<wordcraft_doc::StoryRef, Vec<(Pos, Pos)>> =
        std::collections::HashMap::new();
    for at in targets {
        // A table, row or cell can itself be wrapped in a locked content control. Those wrappers
        // use `ControlWrap`, which `control_ranges()` omits, so a cell paragraph must be refused
        // as well (#10123 round-4 review). Unlocked wrappers stay editable.
        if s.doc.locked_wrapper_at(at.story, &at.path) {
            return Err(CmdError::Disabled("paragraph formatting: a selected paragraph is inside a locked content control".into()));
        }
        let locked = locked_by_story.entry(at.story).or_insert_with(|| {
            s.doc.control_ranges(at.story).into_iter()
                .filter(|r| !r.control.lock.can_edit())
                .map(|r| (r.content_start(), r.end.clone()))
                .collect()
        });
        if locked.iter().any(|(cs, end)| {
            cs.path == at.path || (cs.path < at.path && at.path <= end.path)
        }) {
            return Err(CmdError::Disabled("paragraph formatting: a selected paragraph is inside a locked content control".into()));
        }
    }
    Ok(())
}

/// Character-format ranges can come from a disjoint style column that reaches into every story,
/// including a run inside a content-locked control. The character formatter writes each column
/// range directly; a control's own `lock` does not activate the document-protection guard. Refuse
/// the whole command if any range is locked, before the first write (#10123 round-4 review).
pub(super) fn check_ranges_unlocked(s: &Session) -> Result<(), CmdError> {
    // The character formatter writes each non-empty column segment, clamped to its paragraph.
    // Gather them directly (as `crate::cmd::format::column_rows` does) so a locked run anywhere
    // in a disjoint style column is caught before the first write.
    let rows: Vec<(Pos, Pos)> = s.column_segments()
        .into_iter()
        .flat_map(|segs| segs.iter())
        .map(|(a, b)| (s.doc.clamp(a), s.doc.clamp(b)))
        .filter(|(a, b)| (a != b || s.cell_range().is_some()) && a.path == b.path && a.story == b.story)
        .map(|(a, b)| if a <= b { (a, b) } else { (b, a) })
        .collect();
    if rows.is_empty() {
        return Ok(());
    }
    for (a, b) in rows {
        if s.doc.locked_wrapper_at(a.story, &a.path) {
            return Err(CmdError::Disabled("text formatting: selected text is inside a locked content control".into()));
        }
        let refused = s.doc.control_ranges(a.story).into_iter()
            .filter(|r| !r.control.lock.can_edit())
            .any(|r| {
                let (cs, end) = (r.content_start(), r.end);
                (&a.path, a.off) < (&end.path, end.off) && (&b.path, b.off) > (&cs.path, cs.off)
            });
        if refused {
            return Err(CmdError::Disabled("text formatting: selected text is inside a locked content control".into()));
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
    align_in_each_direction(s, |p| target.map_or(Align::Left, |a| a.visual(p.bidi)))
}

/// Set the alignment as seen on the page in every selected paragraph, in its own direction.
pub(super) fn set_align(s: &mut Session, a: Align) -> CmdResult {
    align_in_each_direction(s, |p| a.visual(p.bidi))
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
