use super::format::fmt;
use super::{CmdError, CmdResult, LineSpacing, ListKind, NumRef, ParaProps, Session, Style, StyleKind, Value, json, p, sel_result};
use std::sync::Arc;

/// Partition the selected paragraphs into `(list_paths, blank_paths)` using the
/// `skip_blank_list_paragraphs` preference. Blanks are skipped only beside text: a caret in an
/// empty paragraph starts a list there, and empty table cells selected on their own (a column for
/// row numbers) are numbered.
pub(crate) fn list_target_paths(s: &Session) -> (Vec<wordcraft_doc::Path>, Vec<wordcraft_doc::Path>) {
    let story = s.sel.ordered().0.story;
    let selected = crate::cmd::selected_paths(s);
    let is_blank = |path: &wordcraft_doc::Path| s.doc.para(story, path).is_some_and(|x| x.is_empty());
    let skip_blank = s.prefs.skip_blank_list_paragraphs && !selected.iter().all(is_blank);
    selected.into_iter().partition(|path| !(skip_blank && is_blank(path)))
}

/// Remove numbering, direct list indents, and (when it adds no numbering) `ListParagraph`.
fn clear_list_props(props: &mut ParaProps, keep_list_style: bool) {
    props.numbering = Some(NumRef { num: 0, level: 0 });
    props.indent_left = None;
    props.indent_first = None;
    props.indent_left_chars = None;
    props.indent_first_chars = None;
    if props.style.as_deref() == Some("ListParagraph") && !keep_list_style {
        props.style = None;
    }
}

/// Apply `f` to `list_paths`, clearing numbering from any skipped `blank_paths` that were already
/// in a list so no old bullet or number is left among the new list.
pub(crate) fn apply_to_list_targets(
    s: &mut Session,
    list_paths: &[wordcraft_doc::Path],
    blank_paths: &[wordcraft_doc::Path],
    f: &dyn Fn(&mut ParaProps),
) -> CmdResult {
    let story = s.sel.ordered().0.story;
    if !blank_paths.is_empty() {
        let keep_list_style = s.doc.styles.resolve_para(&ParaProps { style: Some("ListParagraph".into()), ..Default::default() }).numbering.is_some();
        for path in blank_paths {
            let para = s.doc.para(story, path);
            if para.is_some_and(|x| s.doc.styles.resolve_para(&x.props).numbering.is_some_and(|n| n.num != 0)) {
                let para = s.doc.para_mut(story, path)?;
                clear_list_props(&mut para.props, keep_list_style);
                para.touch();
            }
        }
    }
    for path in list_paths {
        let para = s.doc.para_mut(story, path)?;
        f(&mut para.props);
        para.touch();
    }
    sel_result(s)
}

/// Apply `f` to the selected paragraphs that should receive a list, clearing numbering from any
/// skipped blank paragraphs that were already in a list.
pub(crate) fn fmt_list(s: &mut Session, f: &dyn Fn(&mut ParaProps)) -> CmdResult {
    let (list_paths, blank_paths) = list_target_paths(s);
    apply_to_list_targets(s, &list_paths, &blank_paths, f)
}

/// Toggle lists using effective paragraph numbering; an explicit off request removes numbering.
pub(super) fn list(s: &mut Session, v: &Value, default: ListKind) -> CmdResult {
    let kind = p::str(v, "kind").and_then(ListKind::parse).unwrap_or(default);
    let off = p::bool(v, "off").unwrap_or(false);
    let a = s.sel.ordered().0;
    let (list_paths, blank_paths) = list_target_paths(s);
    // Toggle: if every paragraph the list applies to already has this kind of list, remove it.
    let current: Vec<Option<NumRef>> = list_paths
        .iter()
        .map(|p| s.doc.para(a.story, p).and_then(|x| s.doc.styles.resolve_para(&x.props).numbering).filter(|n| n.num != 0))
        .collect();
    let same_kind = |n: &NumRef| {
        let want = wordcraft_doc::numbering::levels_for(kind);
        // Is the list's level `i` (with this list's own overrides) the preset's level `i`?
        let level_is = |i: u8, with_text: bool| match (s.doc.numbering.level(n.num, i), want.get(usize::from(i))) {
            (Some(l), Some(w)) => {
                (w.format == wordcraft_doc::section::NumFormat::Bullet) == (l.format == wordcraft_doc::section::NumFormat::Bullet)
                    // A named preset is the same one only in its number style and text: "1." and "A." are
                    // both `%1.`, so picking one over the other changes the list, not switches it off (#4281).
                    && (!with_text || (w.text == l.text && w.format == l.format))
            }
            _ => false,
        };
        let named = p::str(v, "kind").is_some();
        // A named preset is told by its first level as well as the paragraph's own, as deeper levels of
        // two presets can look alike; unless the list starts with the other kind of marker (a bullet
        // above numbers, or the reverse), where the paragraph's own level decides.
        let is_bullet = |i: u8| s.doc.numbering.level(n.num, i).map(|l| l.format == wordcraft_doc::section::NumFormat::Bullet);
        let one_kind_throughout = is_bullet(0) == is_bullet(n.level);
        level_is(n.level, named) && (!named || !one_kind_throughout || level_is(0, true))
    };
    let remove = off || (!current.is_empty() && current.iter().all(|n| n.as_ref().is_some_and(same_kind)));
    if remove {
        let keep_list_style = s.doc.styles.resolve_para(&ParaProps { style: Some("ListParagraph".into()), ..Default::default() }).numbering.is_some();
        return fmt(s, &|p| clear_list_props(p, keep_list_style));
    }
    // Continue the list of the previous paragraph if it has the same kind; else a new list.
    let prev_num = s
        .doc
        .prev_para(a.story, &a.path)
        .and_then(|q| s.doc.para(a.story, &q).and_then(|x| x.props.numbering))
        .filter(|n| n.num != 0 && same_kind(&NumRef { level: 0, ..*n }));
    let num = match prev_num {
        Some(n) => n.num,
        None => match kind {
            ListKind::Bullet | ListKind::BulletChar(_) => match s.doc.numbering.find_kind(kind) {
                Some(n) => n,
                None => Arc::make_mut(&mut s.doc.numbering).try_add_list(kind)?,
            },
            _ => Arc::make_mut(&mut s.doc.numbering).try_add_list(kind)?,
        },
    };
    apply_to_list_targets(s, &list_paths, &blank_paths, &|props| {
        let level = props.numbering.filter(|n| n.num != 0).map(|n| n.level).unwrap_or(0);
        props.numbering = Some(NumRef { num, level });
        props.indent_left = None;
        props.indent_first = None;
        props.indent_left_chars = None;
        props.indent_first_chars = None;
        if props.style.is_none() || props.style.as_deref() == Some("Normal") {
            props.style = Some("ListParagraph".into());
        }
    })
}

pub(super) fn restart_numbering(s: &mut Session, _: &Value) -> CmdResult {
    let f = s.sel.focus.clone();
    let Some(n) = s.doc.para_at(&f).and_then(|p| p.props.numbering).filter(|n| n.num != 0) else {
        return Err(CmdError::Failed("not in a numbered list".into()));
    };
    let new = Arc::make_mut(&mut s.doc.numbering).restart(n.num).ok_or_else(|| CmdError::Failed("bad list".into()))?;
    // This paragraph and the following ones of the same list use the new instance.
    let paths: Vec<_> = s.doc.para_paths(f.story).into_iter().filter(|p| *p >= f.path).collect();
    for path in paths {
        let para = s.doc.para_mut(f.story, &path)?;
        match para.props.numbering {
            Some(x) if x.num == n.num => {
                para.props.numbering = Some(NumRef { num: new, level: x.level });
                para.touch();
            }
            _ => {
                if para.props.numbering.is_none() && !para.is_empty() {
                    break;
                }
            }
        }
    }
    sel_result(s)
}

/// Manage Styles' list: paragraph, character, linked and table styles (a linked pair once, as
/// its paragraph half), sorted as recommended (priority, then name) or alphabetically.
pub fn manage_list(s: &Session, alphabetical: bool) -> Value {
    let sheet = &s.doc.styles;
    let links_back = |a: &Style, b: &str| sheet.get(b).is_some_and(|x| x.linked.as_deref() == Some(a.id.as_str()));
    let mut list: Vec<&Style> = sheet
        .styles
        .iter()
        .filter(|st| match st.kind {
            StyleKind::Numbering => false,
            // The character half of a linked pair is listed as the linked style.
            StyleKind::Character => {
                !st.linked.as_deref().is_some_and(|l| sheet.get(l).is_some_and(|x| x.kind == StyleKind::Paragraph) && links_back(st, l))
            }
            _ => true,
        })
        .collect();
    if alphabetical {
        list.sort_by_cached_key(|st| st.name.to_lowercase());
    } else {
        list.sort_by_cached_key(|st| (st.priority.unwrap_or(99), st.name.to_lowercase()));
    }
    Value::Array(
        list.into_iter()
            .map(|st| {
                let ty = match st.kind {
                    // Linked: its character half links back (or isn't in the document yet).
                    StyleKind::Paragraph
                        if st.linked.as_deref().is_some_and(|l| sheet.get(l).is_none_or(|x| x.kind == StyleKind::Character && links_back(st, l))) =>
                    {
                        "linked"
                    }
                    StyleKind::Paragraph => "paragraph",
                    StyleKind::Character => "character",
                    _ => "table",
                };
                json!({
                    "id": st.id,
                    "name": st.name,
                    "type": ty,
                    "builtIn": st.builtin || (st.kind == StyleKind::Table && crate::cmd::table_style::is_builtin_table_style(st)),
                    "inGallery": st.quick && !st.hidden && st.kind != StyleKind::Table,
                    "hidden": st.hidden,
                    "basedOn": st.based_on.as_deref().and_then(|b| sheet.get(b)).map(|b| b.name.clone()),
                    "priority": st.priority,
                    "format": own_format(st),
                })
            })
            .collect(),
    )
}

/// The formatting a style sets itself (not what it inherits), for its description.
fn own_format(st: &Style) -> Value {
    let mut f = serde_json::Map::new();
    let c = &st.chr;
    if let Some(x) = &c.font {
        f.insert("font".into(), json!(x));
    }
    if let Some(x) = c.size {
        f.insert("size".into(), json!(x));
    }
    let pp = &st.para;
    for (k, v) in [
        ("bold", c.bold),
        ("italic", c.italic),
        ("caps", c.caps),
        ("smallCaps", c.small_caps),
        ("strike", c.strike),
        ("doubleStrike", c.double_strike),
        ("keepNext", pp.keep_next),
        ("keepLines", pp.keep_lines),
        ("pageBreakBefore", pp.page_break_before),
        ("widowControl", pp.widow_control),
        ("contextualSpacing", pp.contextual_spacing),
    ] {
        if let Some(b) = v {
            f.insert(k.into(), json!(b));
        }
    }
    if let Some(x) = c.underline {
        f.insert("underline".into(), json!(x));
    }
    if let Some(x) = c.highlight {
        f.insert("highlight".into(), json!(x));
    }
    if let Some(wordcraft_doc::TextColor::Rgb(rgb)) = c.color {
        f.insert("color".into(), json!(rgb.hex()));
    }
    if let Some(a) = pp.align {
        f.insert("align".into(), json!(a));
    }
    if let Some(x) = pp.space_before {
        f.insert("spaceBefore".into(), json!(x));
    }
    if let Some(x) = pp.space_after {
        f.insert("spaceAfter".into(), json!(x));
    }
    if let Some(x) = pp.indent_left {
        f.insert("indentLeft".into(), json!(x));
    }
    if let Some(x) = pp.indent_right {
        f.insert("indentRight".into(), json!(x));
    }
    if let Some(x) = pp.indent_first {
        f.insert("indentFirst".into(), json!(x));
    }
    // A multiple of single spacing, or At least / Exactly so many points.
    match pp.line_spacing {
        Some(LineSpacing::Multiple(m)) => f.insert("lineSpacing".into(), json!(m)),
        Some(LineSpacing::AtLeast(x)) => f.insert("lineAtLeast".into(), json!(x)),
        Some(LineSpacing::Exactly(x)) => f.insert("lineExactly".into(), json!(x)),
        None => None,
    };
    if let Some(x) = pp.outline_level {
        f.insert("outlineLevel".into(), json!(x));
    }
    if let Some(x) = pp.numbering {
        f.insert("numbering".into(), json!(x));
    }
    if let Some(x) = &pp.tabs {
        f.insert("tabs".into(), json!(x));
    }
    if let Some(x) = pp.shading {
        f.insert("shading".into(), json!(x.hex()));
    }
    if let Some(x) = &pp.borders {
        f.insert("borders".into(), json!(x));
    }
    Value::Object(f)
}

/// Style edits re-lay out every paragraph: the layout cache is keyed on the style sheet, so
/// nothing needs touching here (kept as the one place to hook style-change side effects).
pub fn touch_all(s: &mut Session) {
    s.dirty = true;
}

/// Which Home › Paragraph list buttons show as on.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ListButtons {
    pub bullets: bool,
    pub numbering: bool,
    pub multilevel: bool,
}

/// The list buttons for a paragraph with resolved `numbering` (the ribbon passes the paragraph
/// props it already resolved). The paragraph's own level decides Bullets (a bulleted level) or
/// Numbering (a numbered one); Multilevel is on too when the list numbers its levels together:
/// some level's label shows another level's number (`1.1.`) or uses legal numbering.
pub fn list_buttons(doc: &wordcraft_doc::Document, numbering: Option<NumRef>) -> ListButtons {
    let Some(n) = numbering.filter(|n| n.num != 0) else { return ListButtons::default() };
    let Some(level) = doc.numbering.level(n.num, n.level) else { return ListButtons::default() };
    let bullets = level.format == wordcraft_doc::section::NumFormat::Bullet;
    let joined = |i: u8| {
        doc.numbering.level(n.num, i).is_some_and(|l| {
            let own = u32::from(i) + 1;
            l.legal || l.text.split('%').skip(1).filter_map(|t| t.chars().next()?.to_digit(10)).any(|k| k != own)
        })
    };
    let multilevel = (0..9u8).any(joined);
    ListButtons { bullets, numbering: !bullets, multilevel }
}
