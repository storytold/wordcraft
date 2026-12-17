use super::format::fmt;
use super::{CmdError, CmdResult, LineSpacing, ListKind, NumRef, ParaProps, Session, Style, StyleKind, Value, json, p, sel_result};
use std::collections::BTreeMap;
use std::sync::Arc;
use wordcraft_doc::{Block, Path, StoryRef};

fn same_kind_for(s: &Session, v: &Value, kind: ListKind, n: &NumRef) -> bool {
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
}

/// Toggle lists using effective paragraph numbering; an explicit off request removes numbering.
pub(super) fn list(s: &mut Session, v: &Value, default: ListKind) -> CmdResult {
    let kind = p::str(v, "kind").and_then(ListKind::parse).unwrap_or(default);
    let off = p::bool(v, "off").unwrap_or(false);
    let a = s.sel.ordered().0;
    // Toggle: if every selected paragraph already has this kind of list, remove it. Resolve each
    // target in its own story so a `tools.selectAllTables` selection covering body and header
    // tables decides the toggle from the actual cells, not an empty focus-story path list
    // (#10127 review, outside-diff).
    let current: Vec<Option<NumRef>> = crate::cmd::selected_para_targets(s)
        .into_iter()
        .map(|(story, path)| s.doc.para(story, &path).and_then(|x| s.doc.styles.resolve_para(&x.props).numbering).filter(|n| n.num != 0))
        .collect();
    let remove = off || (!current.is_empty() && current.iter().all(|n| {
        n.as_ref().is_some_and(|n| same_kind_for(s, v, kind, n))
    }));
    if remove {
        let keep_list_style = s.doc.styles.resolve_para(&ParaProps { style: Some("ListParagraph".into()), ..Default::default() }).numbering.is_some();
        return fmt(s, &|p| {
            p.numbering = Some(NumRef { num: 0, level: 0 });
            p.indent_left = None;
            p.indent_first = None;
            p.indent_left_chars = None;
            p.indent_first_chars = None;
            if p.style.as_deref() == Some("ListParagraph") && !keep_list_style {
                p.style = None;
            }
        });
    }
    // Continue the list of the previous paragraph *in the same story* when it has the same
    // kind. A disjoint selection can span body and header paragraphs; the old focus-story
    // lookup wrote the body's list id into a header target (#10123 review).
    let positions = crate::cmd::selected_positions(s);
    // The add branch writes numbering directly, while remove goes through `fmt` (which preflights
    // locks). Preflight every target before allocating a list id so a style column cannot number a
    // content-locked paragraph (#10123 round-5 review, lists.rs:61).
    super::format::check_fmt_unlocked(s, &positions)?;
    // Build each story's paragraph-path list once. `Document::prev_para` rebuilds the whole
    // `para_paths(story)` Vec on every call, so calling it per selected paragraph is quadratic
    // for a large selection in one story. Cache only the paths: numbering is read from the live
    // document below, so earlier edits in this loop are still observed (#10123 review).
    let mut paths_by_story: std::collections::HashMap<StoryRef, Vec<Path>> = std::collections::HashMap::new();
    let mut new_num: Option<u32> = None;
    // A table cell selection — one column or a multi-column rectangle — is one list: choose its
    // continuation id once and apply it to every selected cell. Two failure modes are avoided:
    // (1) looking up each cell's predecessor can pick an unselected neighbour, splitting the
    // selection across lists (#10123 round-5 review); (2) always starting a fresh list discards a
    // genuinely matching predecessor such as a numbered paragraph just before the table (#10123
    // round-6 review, lists.rs:87). Disjoint style instances are not a cell range and keep their
    // per-target predecessor lookup below.
    let table_cells = s.cell_range().is_some_and(|r| !r.stream);
    // Choose the continuation once from the first target's preceding paragraph, if it matches.
    // Later cells reuse it without inspecting their (possibly unselected) neighbours.
    let table_cont: Option<Option<NumRef>> = if table_cells {
        let first = positions.first().map(|at| {
            let paths = s.doc.para_paths(at.story);
            paths.binary_search(&at.path).ok().and_then(|i| i.checked_sub(1)).map(|i| paths[i].clone())
        }).flatten();
        Some(first.and_then(|q| {
            let story = positions.first().map(|at| at.story)?;
            s.doc.para(story, &q).and_then(|x| x.props.numbering)
                .filter(|n| n.num != 0 && same_kind_for(s, v, kind, &NumRef { level: 0, ..*n }))
        }))
    } else {
        None
    };
    for at in positions {
        let prev_path = {
            let paths = paths_by_story.entry(at.story).or_insert_with(|| s.doc.para_paths(at.story));
            paths
                .binary_search(&at.path)
                .ok()
                .and_then(|i| i.checked_sub(1))
                .map(|i| paths[i].clone())
        };
        let prev_num = if let Some(cont) = table_cont {
            cont
        } else {
            prev_path
                .and_then(|q| s.doc.para(at.story, &q).and_then(|x| x.props.numbering))
                .filter(|n| n.num != 0 && same_kind_for(s, v, kind, &NumRef { level: 0, ..*n }))
        };
        let num = match prev_num {
            Some(n) => n.num,
            None => match new_num {
                Some(n) => n,
                None => {
                    let n = match kind {
                        ListKind::Bullet | ListKind::BulletChar(_) => match s.doc.numbering.find_kind(kind) {
                            Some(n) => n,
                            None => Arc::make_mut(&mut s.doc.numbering).try_add_list(kind)?,
                        },
                        _ => Arc::make_mut(&mut s.doc.numbering).try_add_list(kind)?,
                    };
                    new_num = Some(n);
                    n
                }
            },
        };
        let para = s.doc.para_mut(at.story, &at.path)?;
        let level = para.props.numbering.filter(|n| n.num != 0).map(|n| n.level).unwrap_or(0);
        para.props.numbering = Some(NumRef { num, level });
        para.props.indent_left = None;
        para.props.indent_first = None;
        para.props.indent_left_chars = None;
        para.props.indent_first_chars = None;
        if para.props.style.is_none() || para.props.style.as_deref() == Some("Normal") {
            para.props.style = Some("ListParagraph".into());
        }
        para.touch();
    }
    sel_result(s)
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

fn canonical_style_id(sheet: &wordcraft_doc::StyleSheet, id: &str) -> String {
    // Content can name a style by its id or its display name; count both against the canonical id.
    let Some(st) = sheet.find(id) else {
        return id.to_string();
    };
    // A linked pair is shown once, as its paragraph half. A run formatted with the character
    // half therefore has to count towards that half, or a linked style used only as a character
    // style reports `useCount: 0` and disappears from the Styles pane's "In Use" filter.
    if st.kind == StyleKind::Character
        && let Some(para_id) = st.linked.as_deref()
        && let Some(para) = sheet.get(para_id)
        && para.kind == StyleKind::Paragraph
        && para.linked.as_deref() == Some(st.id.as_str())
    {
        return para.id.clone();
    }
    st.id.clone()
}

fn add_count_with(
    counts: &mut BTreeMap<String, usize>,
    sheet: &wordcraft_doc::StyleSheet,
    id: &str,
    fold_linked_character: bool,
) {
    // A linked character reference folds into its paragraph half only when it is stored on a
    // run. `para.set` can also store a character-style id in paragraph properties; that must be
    // counted as the character style itself, not advertised as a Heading1 paragraph use the
    // Select All / Reapply actions cannot find (#10123 round-9 review).
    let canon = if fold_linked_character {
        canonical_style_id(sheet, id)
    } else {
        sheet.find(id).map_or_else(|| id.to_string(), |st| st.id.clone())
    };
    *counts.entry(canon).or_insert(0) += 1;
}

fn add_run_count(counts: &mut BTreeMap<String, usize>, sheet: &wordcraft_doc::StyleSheet, id: &str) {
    add_count_with(counts, sheet, id, true);
}

fn add_para_count(counts: &mut BTreeMap<String, usize>, sheet: &wordcraft_doc::StyleSheet, id: &str, implicit: bool) {
    // An absent `props.style` is the literal built-in id "Normal" even in a native document that
    // does not store that style. Resolving it by display name would attribute those paragraphs to
    // a custom style merely named "Normal" (#10123 round-2 review). Crucially this is decided by
    // whether the reference is *absent*, not by the resolved string: an explicit `"Normal"` must
    // still go through the id-or-name lookup so a custom paragraph style named "Normal" is
    // counted (#10123 round-3 review).
    if implicit {
        *counts.entry("Normal".to_string()).or_insert(0) += 1;
        return;
    }
    add_count_with(counts, sheet, id, false);
}

/// How many paragraphs, runs and tables reference each style, keyed by canonical style id.
/// Paragraphs without an explicit pStyle count towards the sheet's default style (Normal), so
/// "Styles in use" never hides Normal. Both the Manage Styles dialog and the right-hand Styles
/// pane read this: the pane's right-click shows the number, and the dialog's recommended sort
/// uses it so custom styles (which have no `uiPriority`) visibly respond to the sort choice.
///
/// The result is cached for the document revision. The Styles pane asks for it on every frame;
/// without the cache every idle repaint would walk the whole document and its headers/footers.
pub fn style_use_counts(s: &Session) -> BTreeMap<String, usize> {
    // A custom registry handler may change a paragraph's style and call `styles.manage` before it
    // returns. The revision is bumped only after the outer handler finishes, so a cached count
    // from this same revision still reports the pre-edit useCount to the nested query. Bypass both
    // the read and the write while an enclosing command is still running (`run_depth > 1` for a
    // nested call): Styles-pane queries outside any edit keep their revision-keyed cache
    // (#10123 round-6 review, lists.rs:219).
    let nested_edit = s.run_depth > 1;
    let stamp = (s.document_id(), s.rev());
    let mut cache = s.style_counts.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if !nested_edit
        && let Some((made_for, counts)) = cache.as_ref()
        && *made_for == stamp
    {
        return counts.clone();
    }

    let mut counts = BTreeMap::new();

    fn walk_blocks(blocks: &wordcraft_doc::Blocks, sheet: &wordcraft_doc::StyleSheet, counts: &mut BTreeMap<String, usize>) {
        for b in blocks {
            match &**b {
                Block::Para(p) => {
                    // Distinguish an absent style from an explicit one *before* the style-kind
                    // filter. Resolving the absent style first made a custom character style named
                    // "Normal" look like the paragraph's style, so the paragraph was skipped and
                    // never reached the literal `Normal` count (#10123 round-3 review).
                    let implicit = p.props.style.is_none();
                    let id = p.props.style.clone().unwrap_or_else(|| sheet.resolve_para(&p.props).style);
                    // `para.set` can store a character-style id in paragraph properties. That is a
                    // raw reference, not an actionable instance: Select All / Reapply for character
                    // styles only match runs. Counting it here makes Manage Styles report `inUse`
                    // and `useCount` for a style no action can find (#10123 round-10 review). An
                    // implicit reference is never that: it is the built-in default paragraph style.
                    if implicit || !sheet.find(&id).is_some_and(|st| st.kind == StyleKind::Character) {
                        add_para_count(counts, sheet, &id, implicit);
                    }
                    for r in &p.runs {
                        if let Some(id) = &r.props.style {
                            add_run_count(counts, sheet, id);
                        }
                    }
                }
                Block::Table(t) => {
                    if let Some(id) = &t.props.style {
                        add_para_count(counts, sheet, id, false);
                    }
                    for row in &t.rows {
                        for cell in &row.cells {
                            walk_blocks(&cell.blocks, sheet, counts);
                        }
                    }
                }
            }
        }
    }

    for story in [wordcraft_doc::StoryRef::Body]
        .into_iter()
        .chain(s.doc.parts.keys().map(|k| wordcraft_doc::StoryRef::Part(*k)))
    {
        if let Some(blocks) = s.doc.story(story) {
            walk_blocks(blocks, &s.doc.styles, &mut counts);
        }
    }
    // Don't let a nested, pre-revision count poison the cache with a stale stamp that a later
    // Styles-pane read at the same stamp would trust (#10123 round-6 review).
    if !nested_edit {
        *cache = Some((stamp, counts.clone()));
    }
    counts
}

/// Manage Styles' list: paragraph, character, linked and table styles (a linked pair once, as
/// its paragraph half), sorted as recommended (most used, then priority, then name) or
/// alphabetically.
pub fn manage_list(s: &Session, alphabetical: bool) -> Value {
    let sheet = &s.doc.styles;
    let counts = style_use_counts(s);
    let in_use = |st: &Style| counts.contains_key(&st.id);
    let links_back = |a: &Style, b: &str| sheet.get(b).is_some_and(|x| x.linked.as_deref() == Some(a.id.as_str()));
    let mut list: Vec<&Style> = sheet
        .styles
        .iter()
        .filter(|st| match st.kind {
            StyleKind::Numbering => false,
            // The character half of a linked pair is listed as the linked style. The rule lives
            // on StyleSheet so the Organizer's list folds the same pair (Word's visible list).
            StyleKind::Character => !sheet.is_linked_character_twin(st),
            _ => true,
        })
        .collect();
    if alphabetical {
        list.sort_by_cached_key(|st| st.name.to_lowercase());
    } else {
        // "As Recommended": most used first, then Word's uiPriority, then name. Custom styles
        // almost always have no uiPriority; without the usage key they all fell back to name and
        // switching the sort order looked like it did nothing.
        list.sort_by_cached_key(|st| {
            (
                std::cmp::Reverse(counts.get(&st.id).copied().unwrap_or(0)),
                st.priority.unwrap_or(99),
                st.name.to_lowercase(),
            )
        });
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
                let builtin = st.builtin || (st.kind == StyleKind::Table && crate::cmd::table_style::is_builtin_table_style(st));
                json!({
                    "id": st.id,
                    "name": st.name,
                    "type": ty,
                    "builtIn": builtin,
                    "inUse": in_use(st),
                    "useCount": counts.get(&st.id).copied().unwrap_or(0),
                    "custom": !builtin,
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
    for (k, v) in [("bold", c.bold), ("italic", c.italic), ("caps", c.caps), ("smallCaps", c.small_caps)] {
        if let Some(b) = v {
            f.insert(k.into(), json!(b));
        }
    }
    if let Some(wordcraft_doc::TextColor::Rgb(rgb)) = c.color {
        f.insert("color".into(), json!(rgb.hex()));
    }
    let pp = &st.para;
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
    if let Some(LineSpacing::Multiple(m)) = pp.line_spacing {
        f.insert("lineSpacing".into(), json!(m));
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Session;
    use wordcraft_doc::{Path, StoryRef, Style, StyleKind};

    #[test]
    fn a_character_style_in_paragraph_props_is_not_an_actionable_use() {
        let mut s = Session::new(wordcraft_doc::Document::from_text("Alpha"));
        {
            let styles = std::sync::Arc::make_mut(&mut s.doc.styles);
            styles.get_mut("Heading1").unwrap().linked = Some("Heading1Char".into());
            styles.styles.push(Style {
                id: "Heading1Char".into(),
                name: "Heading 1 Char".into(),
                kind: StyleKind::Character,
                linked: Some("Heading1".into()),
                ..Default::default()
            });
        }
        s.doc.para_mut(StoryRef::Body, &Path::top(0)).unwrap().props.style = Some("Heading1Char".into());
        s.touch();

        let counts = style_use_counts(&s);
        assert_eq!(counts.get("Heading1"), None, "a paragraph-property character reference is not a paragraph use");
        assert_eq!(counts.get("Heading1Char"), None, "it is not a selectable character-style instance either");
        let picked = s.run("styles.selectAll", &serde_json::json!({"style": "Heading1Char"})).unwrap();
        assert_eq!(picked["count"], serde_json::json!(0), "Manage Styles must not advertise an action that finds nothing");
    }

    #[test]
    fn a_multi_paragraph_selection_continues_one_list_without_rescanning_paths() {
        let mut s = Session::new(wordcraft_doc::Document::from_text("A\nB\nC\nD"));
        s.run("select.all", &serde_json::json!({})).unwrap();
        s.run("para.numbering", &serde_json::json!({})).unwrap();

        let mut num = None;
        for block in 0..4 {
            let n = s
                .doc
                .para(StoryRef::Body, &Path::top(block))
                .and_then(|p| p.props.numbering)
                .filter(|n| n.num != 0)
                .unwrap_or_else(|| panic!("paragraph {block} did not join a list"));
            if let Some(expected) = num {
                assert_eq!(expected, n.num, "earlier list ids must propagate to later paragraphs");
            } else {
                num = Some(n.num);
            }
        }
    }
}
