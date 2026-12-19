//! Navigation pane outline editing: promote, demote, delete and drag a whole section.
//! Adapted from renlixing87/wordcraft feat/nav-outline-tree (issue #1199) to the 0.19.1 engine API.
//! A heading names a whole section: the paragraphs under it down to the next heading of the same
//! or a shallower level move with it.

use serde_json::{Value, json};
use wordcraft_doc::{
    Block, ParaProps, Paragraph, Path, Pos, StoryRef, StyleKind, numbering::NumberingIndex, props::NumRef,
    section::NumFormat,
};

use crate::cmd::sel_result;
use crate::{CmdError, CmdResult, CommandSpec, Selection, Session};

const TARGET: &str = r#"{"path"?: [block indices], "block"?: body paragraph index (default: the caret's paragraph)}"#;

/// Cut/Delete/Move remove whole blocks directly, which cannot be represented as a text
/// deletion revision. Refuse before touching the document whenever Track Changes is on, even
/// under `trackedChanges` protection: that protection forces tracking on and Reject cannot
/// restore whole removed blocks.
fn refuse_while_tracking(s: &Session) -> Result<(), CmdError> {
    if s.doc.settings.track_changes {
        return Err(CmdError::Params("section cut, delete and move are unavailable while Track Changes is on".into()));
    }
    Ok(())
}

pub fn specs() -> Vec<CommandSpec> {
    vec![
        CommandSpec::new("nav.promote", "Promote", "Navigation Pane", |s, v| step(s, v, true)).params(TARGET),
        CommandSpec::new("nav.demote", "Demote", "Navigation Pane", |s, v| step(s, v, false)).params(TARGET),
        CommandSpec::new("nav.select", "Select Section", "Navigation Pane", select_section).params(TARGET).pure(),
        CommandSpec::new("nav.copy", "Copy Section", "Navigation Pane", |s, v| clipboard_section(s, v, true))
            .params(TARGET)
            .pure(),
        CommandSpec::new("nav.cut", "Cut Section", "Navigation Pane", |s, v| clipboard_section(s, v, false)).params(TARGET),
        CommandSpec::new("nav.remove", "Delete Section", "Navigation Pane", remove).params(TARGET),
        CommandSpec::new("nav.move", "Move Section", "Navigation Pane", move_to).params(
            r#"{"path": [block indices] (the heading to move), "before"?: [block indices] (the paragraph it goes in front of; absent = the end of its container)}"#,
        ),
    ]
}

/// A style is a TOC entry when its id or its *built-in* display name says so. Imported styles can
/// carry a `Heading 2` name in an id such as `TOCHeading2`, so checking only the id is not enough.
/// Only Word's built-in localized TOC names (`目录 1`..`目录 9`, `目录标题`) count here: a custom
/// style such as `产品目录` is an ordinary heading and must stay a section boundary.
fn is_toc_style(s: &Session, id: &str) -> bool {
    if id.to_ascii_lowercase().starts_with("toc") {
        return true;
    }
    s.doc.styles.get(id).is_some_and(|st| {
        let name = st.name.trim();
        let lower = name.to_ascii_lowercase();
        // Only Word's complete built-in TOC names count: `TOC 1`..`TOC 9` and `TOC Heading`.
        // A custom style such as `Tocqueville` merely starts with `toc` and is an ordinary heading
        // that must stay a section boundary (#10131 review).
        let english_toc = lower.strip_prefix("toc").is_some_and(|rest| {
            let rest = rest.trim();
            rest.eq_ignore_ascii_case("heading")
                || (rest.len() == 1 && rest.as_bytes()[0].is_ascii_digit() && rest.as_bytes()[0] != b'0')
        });
        english_toc
            || (name.starts_with("目录")
                && (name == "目录标题"
                    || {
                        let suffix = name["目录".len()..].trim();
                        suffix.len() == 1 && suffix.as_bytes()[0].is_ascii_digit() && suffix.as_bytes()[0] != b'0'
                    }))
    })
}

/// The heading level (1-9) resolved through its style, or None for body text and TOC entries.
fn level(s: &Session, path: &Path) -> Option<u8> {
    let para = s.doc.para(StoryRef::Body, path)?;
    let rp = s.doc.styles.resolve_para(&para.props);
    if is_toc_style(s, &rp.style) {
        return None;
    }
    rp.outline_level.filter(|l| *l < 9).map(|l| l + 1)
}

/// The heading level a paragraph style gives a paragraph, resolved through its `basedOn` chain.
fn style_level(s: &Session, id: &str) -> Option<u8> {
    s.doc
        .styles
        .resolve_para(&ParaProps { style: Some(id.to_string()), ..Default::default() })
        .outline_level
        .filter(|l| *l < 9)
        .map(|l| l + 1)
}

/// One eligibility rule for both style lookup paths: a paragraph style with the requested level
/// that navigation will also recognize on the next command.
fn heading_style_candidate(s: &Session, st: &wordcraft_doc::Style, level: u8) -> bool {
    st.kind == StyleKind::Paragraph && style_level(s, &st.id) == Some(level) && !is_toc_style(s, &st.id)
}

/// The list a paragraph style is linked to, if any. A style-linked list is what Word's
/// "multilevel list linked to heading styles" produces: the paragraph itself has no `numPr`.
fn style_numbering(s: &Session, id: &str) -> Option<NumRef> {
    s.doc
        .styles
        .resolve_para(&ParaProps { style: Some(id.to_string()), ..Default::default() })
        .numbering
        .filter(|n| n.num != 0)
}

/// A style change is direct formatting when the section has no heading style for the target
/// level. Word's "Limit formatting to a selection of styles" then forbids it, as it forbids a
/// locked target style. Validate the whole section before any heading is touched.
fn check_step_formatting(s: &Session, headings: &[(Path, u8)], up: bool, styles: &HeadingStyles) -> Result<(), CmdError> {
    if !s.doc.settings.protect_formatting {
        return Ok(());
    }
    for (_, old) in headings {
        let to = if up { old.saturating_sub(1).max(1) } else { old.saturating_add(1).min(9) };
        let Some(id) = styles.get(to) else {
            return Err(CmdError::Disabled("nav.promote/nav.demote: formatting is limited to the document's styles".into()));
        };
        if s.doc.styles.get(id).is_some_and(|st| st.locked) {
            return Err(CmdError::Disabled(format!("nav.promote/nav.demote: the style {id:?} is locked in this document")));
        }
    }
    Ok(())
}

/// Find the document's *existing* heading style for `n` instead of adding a built-in `Heading{n}`.
/// Word names these localized styles (`标题 2` in Chinese Word); the VBA template looks them up by
/// display name, so we do the same before falling back to a style with the same outline level.
pub(crate) fn heading_style_id(s: &Session, n: u8) -> Option<String> {
    let names = [format!("标题 {n}"), format!("标题{n}"), format!("Heading {n}"), format!("Heading{n}")];
    for name in &names {
        if let Some(st) = s.doc.styles.find(name)
            && heading_style_candidate(s, st, n)
        {
            return Some(st.id.clone());
        }
    }
    // A localized Word file may use a different display name and a numeric style id (`2`). Pick
    // the document's own paragraph style that already carries this exact outline level.
    s.doc
        .styles
        .styles
        .iter()
        .filter(|st| heading_style_candidate(s, st, n))
        .min_by_key(|st| {
            let exact = st.id == format!("Heading{n}")
                || st.name.eq_ignore_ascii_case(&format!("Heading {n}"))
                || st.name == format!("标题 {n}")
                || st.name == format!("标题{n}");
            (if exact { 0 } else { 1 }, st.priority.unwrap_or(99), st.id.clone())
        })
        .map(|st| st.id.clone())
}

/// Resolve each target heading level once per section edit. `heading_style_id` scans the whole
/// style sheet when no conventional name matches, and resolving a style walks its `basedOn` chain
/// with linear lookups; the sheet does not change during a command, so caching each level —
/// including misses — keeps a large section from repeating that work for every heading. The same
/// cached result feeds both the formatting preflight and the edit, so the chosen style is stable.
struct HeadingStyles(Vec<Option<String>>);

impl HeadingStyles {
    fn new(s: &Session, up: bool, headings: &[(Path, u8)]) -> Self {
        let mut by_level: Vec<Option<String>> = vec![None; 10];
        for (_, old) in headings {
            let to = if up { old.saturating_sub(1).max(1) } else { old.saturating_add(1).min(9) };
            if by_level[to as usize].is_none() {
                by_level[to as usize] = heading_style_id(s, to);
            }
        }
        Self(by_level)
    }

    fn get(&self, level: u8) -> Option<&str> {
        self.0.get(level as usize).and_then(|v| v.as_deref())
    }
}

fn shifted_list_level(level: u8, up: bool) -> u8 {
    if up { level.saturating_sub(1) } else { level.saturating_add(1).min(8) }
}

/// Whether a list reference shows a visible label. A `none` level with literal text still shows
/// something; an empty `none` level exists only to count and restart deeper levels.
fn numbered_destination(numbering: &NumberingIndex<'_>, n: &NumRef) -> bool {
    let Some(def) = numbering.level(n.num, n.level) else { return false };
    if def.format != NumFormat::None {
        return true;
    }
    // A `none` level still renders literal text, but `%k` placeholders whose referenced level is
    // also `none` render empty. Mirror `render_label()` instead of trusting the raw template.
    let mut chars = def.text.chars().peekable();
    let mut literal = String::new();
    while let Some(c) = chars.next() {
        if c == '%'
            && let Some(digit) = chars.peek().copied().and_then(|d| d.to_digit(10))
            && (1..=9).contains(&digit)
        {
            chars.next();
            let referenced = numbering.level(n.num, (digit - 1) as u8).map(|l| l.format).unwrap_or(NumFormat::Decimal);
            if referenced != NumFormat::None {
                return true;
            }
        } else {
            literal.push(c);
        }
    }
    !literal.trim().is_empty()
}

/// Read-only version of the numbering check in `shift_one`. A whole-section change must run it
/// for every heading before mutating any of them, or a later invalid level can leave earlier
/// headings already shifted (#10131 review).
fn check_shift_numbering(s: &Session, path: &Path, from: u8, up: bool, numbering: &NumberingIndex<'_>, styles: &HeadingStyles) -> Result<(), CmdError> {
    let to = if up { from.saturating_sub(1).max(1) } else { from.saturating_add(1).min(9) };
    let source = s.doc.para(StoryRef::Body, path).ok_or_else(|| CmdError::Params(format!("no paragraph at {path:?}")))?;
    let effective = source
        .props
        .numbering
        .or_else(|| s.doc.styles.resolve_para(&source.props).numbering)
        .filter(|n| n.num != 0);
    let target_style = styles.get(to).map(str::to_string);
    let target_numbering = target_style.as_deref().and_then(|id| style_numbering(s, id));
    let shifted = effective.map(|n| shifted_list_level(n.level, up));
    let carried = effective.and_then(|n| shifted.map(|level| NumRef { num: n.num, level }));
    let destination = target_numbering.or(carried);
    if effective.is_some_and(|n| numbered_destination(numbering, &n))
        && destination.is_some_and(|n| !numbered_destination(numbering, &n))
    {
        return Err(CmdError::Params("the destination list level has no number".into()));
    }
    Ok(())
}

/// Change one heading by one level, keeping the style and numbering relationship the document
/// already uses. This is the engine-side equivalent of the VBA `para.Range.Style = "标题 " & n`.
fn shift_one(s: &mut Session, path: &Path, from: u8, up: bool, numbering: &NumberingIndex<'_>, styles: &HeadingStyles) -> Result<u8, CmdError> {
    let to = if up { from.saturating_sub(1).max(1) } else { from.saturating_add(1).min(9) };
    let source = s
        .doc
        .para(StoryRef::Body, path)
        .ok_or_else(|| CmdError::Params(format!("no paragraph at {path:?}")))?;
    // A heading is usually numbered through its style, without direct `numPr`. When the target
    // style has no list of its own, carry that effective list forward and only shift its level.
    let effective = source
        .props
        .numbering
        .or_else(|| s.doc.styles.resolve_para(&source.props).numbering)
        .filter(|n| n.num != 0);
    let target_style = styles.get(to).map(str::to_string);
    let target_numbering = target_style.as_deref().and_then(|id| style_numbering(s, id));
    // Validate the reference the paragraph will actually use after the edit: either the target
    // style's list or the carried direct list. A visibly numbered heading must not lose its
    // number because a level is undefined or is an empty `none` level.
    let shifted = effective.map(|n| shifted_list_level(n.level, up));
    let carried = effective.and_then(|n| shifted.map(|level| NumRef { num: n.num, level }));
    let destination = target_numbering.or(carried);
    if effective.is_some_and(|n| numbered_destination(numbering, &n))
        && destination.is_some_and(|n| !numbered_destination(numbering, &n))
    {
        return Err(CmdError::Params("the destination list level has no number".into()));
    }
    let para = s.doc.para_mut(StoryRef::Body, path)?;
    if let Some(id) = target_style {
        para.props.style = Some(id);
        para.props.outline_level = None;
        if target_numbering.is_some() {
            // The style now supplies the list and its level; a leftover direct numPr would
            // override the style's automatic number and show the old level.
            para.props.numbering = None;
        } else if let Some(n) = effective {
            para.props.numbering = Some(NumRef { num: n.num, level: shifted.unwrap_or(n.level) });
        }
    } else {
        // No existing style for that level: don't invent one. Keep the paragraph's style and
        // carry the level directly, as Word does with an explicit outline level.
        para.props.outline_level = Some(to - 1);
        if let Some(n) = effective {
            para.props.numbering = Some(NumRef { num: n.num, level: shifted.unwrap_or(n.level) });
        }
    }
    para.touch();
    Ok(to)
}

/// Install the caret a section edit leaves behind. Pending character formatting and the old
/// vertical movement goal belong to the position the command was invoked from; carrying either to
/// the new caret would format unrelated text or make the next Up/Down jump back to the old column
/// (Promote/Demote, Delete Section and Move Section all do this, #10131 round-8 review).
fn set_section_caret(s: &mut Session, path: Path) {
    s.sel = Selection::caret(Pos { story: StoryRef::Body, path, off: 0 });
    s.pending = None;
    s.goal_x = None;
    // A successful section edit installs a new caret; leaving equation editing active would send
    // the next keystroke back into the old equation (#10131 round-9 review).
    s.math = None;
}

fn path_from(v: &Value, key: &str) -> Result<Path, CmdError> {
    let arr = v
        .as_array()
        .ok_or_else(|| CmdError::Params(format!("`{key}` holds block indices")))?;
    let mut p = Path::default();
    for x in arr {
        let i = x.as_u64().ok_or_else(|| CmdError::Params(format!("`{key}` holds block indices")))?;
        p.0.push(u32::try_from(i).map_err(|_| CmdError::Params(format!("`{key}` index out of range")))?);
    }
    if p.0.is_empty() {
        return Err(CmdError::Params(format!("`{key}` is empty")));
    }
    Ok(p)
}

fn target(s: &Session, v: &Value) -> Result<Path, CmdError> {
    // A non-object parameter (an array, a scalar) must be refused, not silently treated as `{}`
    // (the caret default): `nav.remove` with `[0]` would delete the section at the caret
    // (#10131 review).
    if !v.is_object() {
        return Err(CmdError::Params("parameters must be a JSON object".into()));
    }
    if v.get("path").is_some() {
        return path_from(v.get("path").unwrap(), "path");
    }
    if let Some(block) = v.get("block") {
        let b = block.as_u64().ok_or_else(|| CmdError::Params("`block` must be a non-negative integer".into()))?;
        let i = u32::try_from(b).map_err(|_| CmdError::Params("`block` out of range".into()))? as usize;
        let p = Path::top(i);
        if s.doc.para(StoryRef::Body, &p).is_none() {
            return Err(CmdError::Params(format!("no paragraph at block {i}")));
        }
        return Ok(p);
    }
    if s.sel.focus.story != StoryRef::Body {
        return Err(CmdError::Params("`path` or `block` required: the caret isn't in the body".into()));
    }
    Ok(s.sel.focus.path.clone())
}

fn heading(s: &Session, path: &Path) -> Result<(Path, u8), CmdError> {
    if s.doc.para(StoryRef::Body, path).is_none() {
        return Err(CmdError::Params(format!("no paragraph at {path:?}")));
    }
    let l = level(s, path).ok_or_else(|| CmdError::Params("that paragraph is not a heading".into()))?;
    Ok((path.clone(), l))
}

/// Headings a section-level change must move. The navigation tree shows headings inside table
/// cells as part of the outline, so a nested child has to move with its parent. Snapshot every
/// descendant before the first edit; the table blocks themselves stay where they are.
fn collect_step_headings(s: &Session, path: &Path, out: &mut Vec<(Path, u8)>) {
    if let Some(l) = level(s, path) {
        out.push((path.clone(), l));
    }
    let Some(Block::Table(t)) = s.doc.block(StoryRef::Body, path) else { return };
    for (row, r) in t.rows.iter().enumerate() {
        for (col, c) in r.cells.iter().enumerate() {
            for block in 0..c.blocks.len() {
                let mut p = path.clone();
                p.0.extend([row as u32, col as u32, block as u32]);
                collect_step_headings(s, &p, out);
            }
        }
    }
}

/// Promote or demote the whole section the heading names. Like the VBA `LocateSection` +
/// `ApplyLevelChange` macros, every heading from this one up to (but not including) the next
/// heading of the same or a shallower level moves one level; body text between them is untouched.
fn step(s: &mut Session, v: &Value, up: bool) -> CmdResult {
    let at = target(s, v)?;
    let (path, l) = heading(s, &at)?;
    let end = section_end(s, &path)?;
    let first = path.last();
    let container = path.parent().to_vec();
    // Snapshot the section before changing anything: shifting the first heading would otherwise
    // change where the section ends while we are still walking it.
    let mut headings = Vec::new();
    for i in first..end {
        let mut p = Path(container.clone());
        p.0.push(i as u32);
        collect_step_headings(s, &p, &mut headings);
    }
    // Validate the whole section first. Clamping one heading would flatten a child into a
    // sibling, so a section that already touches the limit must stay untouched.
    if headings.iter().any(|(_, old)| if up { *old <= 1 } else { *old >= 9 }) {
        return Err(CmdError::Params("the section has a heading already at the level limit".into()));
    }
    // Resolve the target style for each level once. The style sheet does not change during the
    // edit, so both the preflight and every shift reuse the same result, including misses.
    let styles = HeadingStyles::new(s, up, &headings);
    check_step_formatting(s, &headings, up, &styles)?;
    // #10131 review: shifting a section writes every heading's paragraph properties, so a
    // heading inside a content-locked control must refuse the whole command before any write.
    let edits: Vec<(Pos, Pos)> = headings
        .iter()
        .filter_map(|(p, _)| {
            s.doc.para(StoryRef::Body, p).map(|para| {
                (
                    Pos { story: StoryRef::Body, path: p.clone(), off: 0 },
                    Pos { story: StoryRef::Body, path: p.clone(), off: para.len() },
                )
            })
        })
        .collect();
    crate::cmd::controls::check_edits(s, StoryRef::Body, edits.iter().map(owned_pair))?;
    // Numbering definitions do not change during the edit: build the lookup once per section
    // change instead of rehashing every list for every heading.
    let numbering_snapshot = (*s.doc.numbering).clone();
    let numbering = NumberingIndex::new(&numbering_snapshot);
    // The numbering check must cover the whole section before the first write; otherwise a
    // later heading with no visible destination level leaves the earlier ones already shifted.
    for (p, old) in &headings {
        check_shift_numbering(s, p, *old, up, &numbering, &styles)?;
    }
    let mut changed = Vec::new();
    for (p, old) in headings {
        let to = shift_one(s, &p, old, up, &numbering, &styles)?;
        changed.push(json!({"path": p.0, "from": old, "to": to}));
    }
    set_section_caret(s, path.clone());
    Ok(json!({"path": path.0, "level": level(s, &path).unwrap_or(l), "changed": changed}))
}

/// (&Pos, &Pos) from owned pairs, for the batch control-lock preflight.
fn owned_pair((a, b): &(Pos, Pos)) -> (&Pos, &Pos) {
    (a, b)
}

/// The document range a section covers: its heading through the paragraph before the next
/// heading of the same or a shallower level. Ending at the next heading's start includes the last
/// paragraph mark, as Word's `Range(gStartH.Range.Start, endRange.Start)` does.
fn section_range(s: &Session, v: &Value) -> Result<(Path, usize, Pos, Pos), CmdError> {
    let at = target(s, v)?;
    let (path, _) = heading(s, &at)?;
    let end = section_end(s, &path)?;
    let first = path.last();
    let container = path.parent().to_vec();
    let len = s.doc.container(StoryRef::Body, &Path(container.clone())).map(Vec::len).unwrap_or(end);
    let anchor = Pos { story: StoryRef::Body, path: path.clone(), off: 0 };
    let focus = if end < len {
        let mut p = Path(container.clone());
        p.0.push(end as u32);
        Pos { story: StoryRef::Body, path: p, off: 0 }
    } else {
        let mut p = Path(container);
        p.0.push(end.saturating_sub(1) as u32);
        s.doc.clamp(&Pos { story: StoryRef::Body, path: p, off: usize::MAX })
    };
    Ok((path, end - first, anchor, focus))
}

/// Find the end of the last paragraph inside a block. A table is not a paragraph position, so
/// follow its last cell (and nested tables) down to the paragraph the clipboard can end at.
fn last_para_in_block(s: &Session, path: &Path) -> Option<Pos> {
    if let Some(para) = s.doc.para(StoryRef::Body, path) {
        return Some(Pos { story: StoryRef::Body, path: path.clone(), off: para.len() });
    }
    let Block::Table(table) = s.doc.block(StoryRef::Body, path)? else { return None };
    let (row, row_data) = table.rows.iter().enumerate().rev().find(|(_, r)| !r.cells.is_empty())?;
    let col = row_data.cells.len().checked_sub(1)?;
    let mut cell_path = path.clone();
    cell_path.0.push(row as u32);
    cell_path.0.push(col as u32);
    let last = row_data.cells[col].blocks.len().checked_sub(1)?;
    cell_path.0.push(last as u32);
    last_para_in_block(s, &cell_path)
}

/// `section_range` ends at the next heading's start so block deletion keeps the section
/// boundary. A *stream selection* must instead end at the last paragraph of this section:
/// `copy_range()` treats its focus as a closed range and would otherwise copy the next heading
/// as an empty heading-styled paragraph (V1.12/V1.13 bug).
fn section_selection_focus(s: &Session, path: &Path, blocks: usize, fallback: Pos) -> Pos {
    if blocks == 0 {
        return fallback;
    }
    let mut last = Path(path.parent().to_vec());
    last.0.push((path.last() + blocks - 1) as u32);
    // A table with no rows (or empty cells) has no paragraph position, so `last_para_in_block`
    // returns None. Falling back to `fallback` (the next heading's start) would copy an empty
    // paragraph with the peer heading's style into the clipboard fragment (#10131 review,
    // finding 4841100624). Use the table block's own end position instead: the clipboard fragment
    // ends at the table, not at the next heading.
    if let Some(p) = last_para_in_block(s, &last) {
        return p;
    }
    let off = s.doc.clamp(&Pos { story: StoryRef::Body, path: last.clone(), off: usize::MAX }).off;
    Pos { story: StoryRef::Body, path: last, off }
}

/// A section is a stream selection, not whatever cell or column selection was active when the
/// command ran. Clear both: `column::dispatch` only drops a block whose saved `sel` no longer
/// matches, so a cell selection with the very same endpoints would otherwise survive here.
fn set_section_selection(s: &mut Session, anchor: &Pos, focus: &Pos) {
    s.column = None;
    s.column_mode = false;
    // A widened table origin is only meaningful for the selection that was widened. Installing a
    // fresh section selection must drop it, or `selection_ends()` would report the stale mid-cell
    // origin instead of the section focus when the two happen to match.
    s.widened = None;
    s.sel = Selection { anchor: anchor.clone(), focus: focus.clone() };
    s.goal_x = None;
    s.math = None;
    // Typing after a section selection must use the selected text's formatting, not the caret
    // formatting pending from wherever the command was invoked (`select.range` does the same).
    s.pending = None;
    // A fresh section selection replaces the selection a pending review change ("Next Change")
    // targeted; keeping it would apply the next accept/reject to a stale target (#10131 review).
    s.review_target = None;
}

/// VBA `SectionSelectOnly`: make the whole section the selection without changing it.
fn select_section(s: &mut Session, v: &Value) -> CmdResult {
    let (path, blocks, anchor, focus) = section_range(s, v)?;
    let focus = section_selection_focus(s, &path, blocks, focus);
    set_section_selection(s, &anchor, &focus);
    let mut r = sel_result(s)?;
    r["path"] = json!(path.0);
    r["blocks"] = json!(blocks);
    Ok(r)
}

/// Copy the section's blocks straight to the clipboard instead of nesting `edit.copy`. A section
/// can be just an empty numbered heading followed by its next sibling: its selection is collapsed,
/// which Copy refuses ("nothing is selected") and `copy_with` skips. `copy_range` still clones
/// that one paragraph with its style and numbering. Only these whole-section commands use this
/// path, so Copy at an ordinary bare caret stays disabled.
fn copy_section(s: &mut Session, anchor: &Pos, focus: &Pos) -> CmdResult {
    let f = s.doc.copy_range_keeping_endpoint(anchor, focus);
    let text = f.clipboard_text();
    let r = super::edit::copy_result(s, f, text)?;
    // This copy replaced the clipboard. A pending tracked move from an earlier cut must not be
    // paired with a later, unrelated paste when the texts happen to match.
    s.pending_move = None;
    if let Some(f) = &s.clipboard {
        let styles = s.clipboard_styles.clone().unwrap_or_else(|| s.doc.styles.clone());
        let numbering = s.clipboard_numbering.clone().unwrap_or_else(|| s.doc.numbering.clone());
        s.clip_history.push(f, &s.clipboard_text, styles, numbering, std::sync::Arc::new(s.doc.revisions.clone()));
    }
    Ok(r)
}

/// VBA `SectionCopy` / `SectionCut`: select the section, copy its blocks to the clipboard, then
/// (for Cut) remove exactly those blocks. `edit.cut` deletes a *range* whose end is the next
/// heading's start; `delete_range` merges that heading into the first paragraph and keeps the
/// first paragraph's style, so the following section inherits the cut section's style.
fn clipboard_section(s: &mut Session, v: &Value, copy: bool) -> CmdResult {
    if !copy {
        refuse_while_tracking(s)?;
    }
    let (path, blocks, anchor, focus) = section_range(s, v)?;
    if !copy {
        let container = path.parent().to_vec();
        check_section_deletion(s, &container, path.last(), path.last() + blocks, "cutting")?;
    }
    let focus = section_selection_focus(s, &path, blocks, focus);
    // For Cut: stage the clipboard/history update so a rejected cut (dispatcher protection
    // check or delete failure) does not leave the rejected section in the clipboard (#10131
    // review, finding 4841100656). Save the current clipboard state, do the copy+delete, and
    // only commit the clipboard if the delete succeeds.
    if !copy {
        let saved_clipboard = s.clipboard.clone();
        let saved_text = s.clipboard_text.clone();
        let saved_styles = s.clipboard_styles.clone();
        let saved_numbering = s.clipboard_numbering.clone();
        let saved_history_len = s.clip_history.len();
        let mut r = copy_section(s, &anchor, &focus)?;
        set_section_selection(s, &anchor, &focus);
        if let Err(e) = delete_section_blocks(s, &path, blocks) {
            // Restore the clipboard/history to the pre-cut state.
            s.clipboard = saved_clipboard;
            s.clipboard_text = saved_text;
            s.clipboard_styles = saved_styles;
            s.clipboard_numbering = saved_numbering;
            s.clip_history.truncate(saved_history_len);
            return Err(e);
        }
        r["path"] = json!(path.0);
        r["blocks"] = json!(blocks);
        Ok(r)
    } else {
        let mut r = copy_section(s, &anchor, &focus)?;
        set_section_selection(s, &anchor, &focus);
        r["path"] = json!(path.0);
        r["blocks"] = json!(blocks);
        Ok(r)
    }
}

/// Whether a marker paragraph at `p` lies in one of the whole blocks `[first, end)` of
/// `container`. Match the `container` prefix first, then read the block index immediately after
/// it: a descendant paragraph inside a trailing table (`container` + `[1,0,0,0]`) belongs to block
/// 1, while the next section's heading (`container` + `[2]`) belongs to block 2 and is excluded
/// (#10131 review, finding 4897590129). An exact-parent check would misclassify table-cell
/// markers as outside a section that actually contains them.
fn marker_in_blocks(p: &Path, container: &[u32], first: usize, end: usize) -> bool {
    p.0.len() > container.len()
        && p.0.starts_with(container)
        && (first..end).contains(&(p.0[container.len()] as usize))
}

/// `delete_range` keeps a control marker whose partner lies outside the deleted range. Whole-block
/// removal must apply the same rule: refuse before editing if a control would be split.
fn splits_control(s: &Session, container: &[u32], first: usize, end: usize) -> bool {
    s.doc.control_ranges(StoryRef::Body).iter().any(|r| {
        marker_in_blocks(&r.start.path, container, first, end)
            != marker_in_blocks(&r.end.path, container, first, end)
    })
}

/// Bookmarks are marker pairs keyed by name. A whole-block removal that drops one marker while
/// the other survives produces an unpaired bookmark (the same defect range deletion already
/// avoids). Match a `BookmarkStart` to its `BookmarkEnd` by name and refuse when exactly one of
/// them falls inside the removed blocks. Both markers inside is fine: the bookmark is removed
/// whole. An already-unpaired marker is not our concern here.
/// Existing documents can hold tables deeper than the editor is allowed to *insert*
/// (`MAX_TABLE_DEPTH` 18): the native reader accepts tables ~24 deep. The preflight inspects
/// existing structure, so it must walk past the insertion limit or it silently misses a marker
/// in a deep cell and lets a whole-block removal leave its partner orphaned (#10131 review
/// 4904552718). Stay well below the reader's own recursion bound (NATIVE_MAX_DEPTH 192) so the
/// walk cannot exhaust the stack. Go To-depth checks still filter the collected markers by path
/// depth afterwards, so widening the walk does not change that view.
const MARKER_SCAN_MAX_DEPTH: usize = 48;

/// Collect bookmark markers from every paragraph reachable in `bl`, descending tables to
/// [`MARKER_SCAN_MAX_DEPTH`]. `para_paths` stops at `PARA_WALK_DEPTH` (16), but existing documents
/// can be deeper, so the Delete Section preflight walks further (#10131 review 4901301210).
fn bookmark_markers_at_depth(
    bl: &wordcraft_doc::Blocks,
    prefix: &mut Vec<u32>,
    depth: usize,
    out: &mut Vec<(wordcraft_doc::Path, wordcraft_doc::InlineObject)>,
) {
    if depth > MARKER_SCAN_MAX_DEPTH {
        return;
    }
    for (i, block) in bl.iter().enumerate() {
        prefix.push(i as u32);
        match &**block {
            Block::Para(p) => {
                for (_, obj) in p.objects_with_offsets() {
                    if matches!(obj,
                        wordcraft_doc::InlineObject::BookmarkStart { .. }
                        | wordcraft_doc::InlineObject::BookmarkEnd { .. }
                        | wordcraft_doc::InlineObject::FieldStart { .. }
                        | wordcraft_doc::InlineObject::FieldEnd
                    ) {
                        out.push((Path(prefix.clone()), obj.clone()));
                    }
                }
            }
            Block::Table(t) => {
                for (r, row) in t.rows.iter().enumerate() {
                    for (c, cell) in row.cells.iter().enumerate() {
                        prefix.push(r as u32);
                        prefix.push(c as u32);
                        bookmark_markers_at_depth(&cell.blocks, prefix, depth + 1, out);
                        prefix.pop();
                        prefix.pop();
                    }
                }
            }
        }
        prefix.pop();
    }
}

/// A range field is a `FieldStart` ... `FieldEnd` pair with ordinary content between. Removing one
/// marker leaves the other half of the field behind; Move can also put the end before the start.
/// The shared preflight checks the same document-order walk used above for bookmarks.
fn splits_field(s: &Session, container: &[u32], first: usize, end: usize) -> bool {
    use std::collections::HashMap;
    let mut markers = Vec::new();
    if let Some(bl) = s.doc.story(StoryRef::Body) {
        bookmark_markers_at_depth(bl, &mut Vec::new(), 0, &mut markers);
    }
    // #10131 review 4904552721: a field never crosses a block list. One shared stack would let
    // an orphan FieldEnd in a table cell pop a body FieldStart, hiding a split. Key the stack by
    // the containing block list (the path without the paragraph index).
    let mut open: HashMap<Vec<u32>, Vec<bool>> = HashMap::new();
    for (path, obj) in markers {
        let list = path.0[..path.0.len().saturating_sub(1)].to_vec();
        let removed = marker_in_blocks(&path, container, first, end);
        match obj {
            wordcraft_doc::InlineObject::FieldStart { .. } => {
                open.entry(list).or_default().push(removed);
            }
            wordcraft_doc::InlineObject::FieldEnd => {
                if let Some(start_removed) = open.get_mut(&list).and_then(Vec::pop)
                    && start_removed != removed
                {
                    return true;
                }
            }
            _ => {}
        }
    }
    false
}

/// Pair endpoints in document order, the same way Go To resolves a bookmark: a start closes
/// with the next same-named end *after* it. A standalone end that precedes any start is not a
/// pair and must not be zipped onto a later start (#10131 review finding 4901301215).
fn bookmark_pairing_splits(
    markers: impl IntoIterator<Item = (wordcraft_doc::Path, wordcraft_doc::InlineObject)>,
    container: &[u32],
    first: usize,
    end: usize,
) -> bool {
    use std::collections::HashMap;
    let mut open: HashMap<String, Vec<bool>> = HashMap::new();
    let mut split = false;
    for (path, obj) in markers {
        let removed = marker_in_blocks(&path, container, first, end);
        match obj {
            wordcraft_doc::InlineObject::BookmarkStart { name } => open.entry(name).or_default().push(removed),
            wordcraft_doc::InlineObject::BookmarkEnd { name } => {
                // Go To uses the *first* same-named start and the next matching end, so every
                // pending start of this name closes with this end. Deleting a later pair must not
                // orphan an earlier start; check all pending starts, not just pop one.
                if let Some(pending) = open.get_mut(&name) {
                    for start_removed in pending.iter() {
                        split |= *start_removed != removed;
                    }
                    pending.clear();
                }
            }
            _ => {}
        }
    }
    split
}

fn splits_bookmark(s: &Session, container: &[u32], first: usize, end: usize) -> bool {
    let mut markers = Vec::new();
    if let Some(bl) = s.doc.story(StoryRef::Body) {
        bookmark_markers_at_depth(bl, &mut Vec::new(), 0, &mut markers);
    }
    // Keep the editor-depth walk: a bookmark whose only end lives in a depth-17 cell is still
    // protected even though Go To cannot see it. Also run the walk Go To actually uses, which
    // stops at PARA_WALK_DEPTH; otherwise a deep end can hide the shallow end that defines the
    // navigable range and a section edit would silently break Go To (#10131 review 6318723012).
    if bookmark_pairing_splits(markers.iter().cloned(), container, first, end) {
        return true;
    }
    let visible = markers.into_iter().filter(|(path, _)| {
        (path.0.len().saturating_sub(1)) / 3 <= wordcraft_doc::PARA_WALK_DEPTH
    });
    bookmark_pairing_splits(visible, container, first, end)
}

/// Give every bookmark endpoint a stable identity equal to its original document-order ordinal.
/// The probe below is a clone, so renaming its markers cannot affect the live document. Without
/// this, re-numbering identical markers after a move hides a rebind: `Start, Start, End, End`
/// still looks like the same two pairs no matter which end each start now reaches. The original
/// name is kept before the separator so Go To's "next matching end" rule can still be simulated.
fn stamp_bookmark_ids(doc: &mut wordcraft_doc::Document) {
    use std::collections::HashMap;
    let mut starts: HashMap<String, usize> = HashMap::new();
    let mut ends: HashMap<String, usize> = HashMap::new();
    doc.objects_mut(
        &|o| matches!(o,
            wordcraft_doc::InlineObject::BookmarkStart { .. }
            | wordcraft_doc::InlineObject::BookmarkEnd { .. }
        ),
        &mut |o| match o {
            wordcraft_doc::InlineObject::BookmarkStart { name } => {
                let n = starts.entry(name.clone()).or_default();
                *n += 1;
                *name = format!("{name}\u{1}s{n}");
            }
            wordcraft_doc::InlineObject::BookmarkEnd { name } => {
                let n = ends.entry(name.clone()).or_default();
                *n += 1;
                *name = format!("{name}\u{1}e{n}");
            }
            _ => {}
        },
    );
}

/// Which stamped end currently closes each stamped start, matching by the original bookmark name
/// in document order (the same rule Go To uses). Marker names are `name\u{1}{s|e}{ordinal}` after
/// [`stamp_bookmark_ids`], so a pair is `(original name, start id, end id)` and a rebind shows up
/// as a changed end id for the same start id.
///
/// Go To closes *every* pending start of a name with the next matching end, so duplicate starts
/// can legitimately share one end. Recording only one start per end (a FIFO `pop_front`) makes a
/// safe move look like a rebind when two starts share an end (#10131 review 4903257512): with
/// `Start X, Start X, End X` in A and another `End X` in B, moving A after B keeps both starts'
/// next end unchanged, but FIFO drops the second pair. Drain all pending starts for the end.
fn bookmark_pairs(
    doc: &wordcraft_doc::Document,
    max_depth: Option<usize>,
) -> Vec<(String, String, String)> {
    let mut markers = Vec::new();
    if let Some(bl) = doc.story(StoryRef::Body) {
        bookmark_markers_at_depth(bl, &mut Vec::new(), 0, &mut markers);
    }
    // #10131 review 4903771197: Go To walks only to PARA_WALK_DEPTH. A deep end it cannot see
    // must not define an association at that depth, so compare there too when requested.
    if let Some(max_depth) = max_depth {
        markers.retain(|(path, _)| (path.0.len().saturating_sub(1)) / 3 <= max_depth);
    }
    let mut open: std::collections::HashMap<String, std::collections::VecDeque<String>> = std::collections::HashMap::new();
    let mut pairs = Vec::new();
    for (_, obj) in markers {
        let (name, endpoint) = match &obj {
            wordcraft_doc::InlineObject::BookmarkStart { name }
            | wordcraft_doc::InlineObject::BookmarkEnd { name } => {
                // #10131 review 4904552725: the separator is appended by `stamp_bookmark_ids`, so
                // split at the *last* one. A native bookmark name may itself contain `\u{1}`;
                // `split_once` would truncate the name and merge distinct bookmarks' identities.
                let (name, endpoint) = name.rsplit_once('\u{1}').unwrap_or((name.as_str(), ""));
                (name.to_owned(), endpoint.to_owned())
            }
            _ => continue,
        };
        match obj {
            wordcraft_doc::InlineObject::BookmarkStart { .. } => {
                open.entry(name).or_default().push_back(endpoint);
            }
            wordcraft_doc::InlineObject::BookmarkEnd { .. } => {
                // Go To uses the first same-named start and resolves each pending start to this
                // next matching end, so *all* pending starts close here. Drain them instead of
                // popping one; otherwise a preserved association is reported as a rebind.
                if let Some(pending) = open.get_mut(&name) {
                    for start in pending.drain(..) {
                        pairs.push((name.clone(), start, endpoint.clone()));
                    }
                }
            }
            _ => {}
        }
    }
    pairs.sort();
    pairs
}

/// #10131 review 4903013909: two complete same-named bookmarks can be moved so that a start now
/// closes with the other pair's end. The source split check misses that; simulate the splice and
/// compare endpoint associations before touching the live document.
fn move_rebinds_bookmark(doc: &wordcraft_doc::Document, container: &[u32], first: usize, end: usize, to: usize) -> bool {
    let mut probe = doc.clone();
    // Stamp before both snapshots so identical same-named endpoints keep the identity they had
    // before the move; otherwise the ordinals are reassigned in the moved order and no rebind
    // can ever be observed.
    stamp_bookmark_ids(&mut probe);
    // #10131 review 4903771197: compare associations at both the full editor depth and Go To's
    // PARA_WALK_DEPTH. A move that inserts a complete same-named pair between a shallow start
    // and a deep end keeps the full-depth pairs but flips what Go To actually resolves to.
    let before_full = bookmark_pairs(&probe, None);
    let before_goto = bookmark_pairs(&probe, Some(wordcraft_doc::PARA_WALK_DEPTH));
    let mut path = Path(container.to_vec());
    path.0.push(first as u32);
    let taken: Vec<_> = {
        let Ok(blocks) = probe.container_mut(StoryRef::Body, &path) else { return false };
        if first >= blocks.len() || end > blocks.len() { return false; }
        blocks.drain(first..end).collect()
    };
    let mut landing = Path(container.to_vec());
    landing.0.push(to as u32);
    let Ok(blocks) = probe.container_mut(StoryRef::Body, &landing) else { return false };
    if to > blocks.len() { return false; }
    blocks.splice(to..to, taken);
    bookmark_pairs(&probe, None) != before_full
        || bookmark_pairs(&probe, Some(wordcraft_doc::PARA_WALK_DEPTH)) != before_goto
}


/// Field endpoints pair by document order: a `FieldStart` closes with the next `FieldEnd`.
/// Each marker carries a stable id from the pre-move document so a standalone `FieldEnd` moved
/// into an existing field is detected as a changed association (#10131 review 4903771199).
#[derive(Clone, PartialEq)]
struct FieldMarker {
    /// The block list containing the paragraph: body is `[]`, a table cell is `[b,r,c,...]`.
    /// A field never spans two block lists (#10131 review 4904552729).
    list: Vec<u32>,
    block: usize,   // block index within `list`
    id: usize,      // stable ordinal among field markers in the original document
    start: bool,
    instr: String,  // FieldStart instruction; empty for FieldEnd
}

fn field_markers(doc: &wordcraft_doc::Document) -> Vec<FieldMarker> {
    let mut markers = Vec::new();
    if let Some(bl) = doc.story(StoryRef::Body) {
        let mut raw = Vec::new();
        bookmark_markers_at_depth(bl, &mut Vec::new(), 0, &mut raw);
        // #10131 review 4903972816: reserve 0 for the unpaired-start sentinel in `field_pairs`.
        // If real markers also started at 0, an orphan FieldEnd at document index 0 and an
        // unpaired FieldStart could share the signature `(start_id, 0, instr)` before and after a
        // move that pairs them, hiding the rebind. Real ids start at 1.
        let mut id = 1;
        for (path, obj) in raw {
            let (start, instr) = match obj {
                wordcraft_doc::InlineObject::FieldStart { instr, .. } => (true, instr),
                wordcraft_doc::InlineObject::FieldEnd => (false, String::new()),
                _ => continue,
            };
            // The path is `[...block list..., paragraph index]`; the list is everything before
            // the last component. Markers in different lists must never share a stack.
            let block = path.0.last().copied().unwrap_or(0) as usize;
            let list = path.0[..path.0.len().saturating_sub(1)].to_vec();
            markers.push(FieldMarker { list, block, id, start, instr });
            id += 1;
        }
    }
    markers
}

/// Pair field markers with stack semantics *within each block list* and return each `FieldStart`
/// id with the `FieldEnd` id that closed it (id 0 when unpaired). Order-independent: a safe move
/// that keeps every pair intact in its list produces the same signature. The list prefix is part
/// of the signature so a cell end cannot close a body start (#10131 review 4904552729).
fn field_pairs(markers: &[FieldMarker]) -> Vec<(Vec<u32>, usize, usize, String)> {
    use std::collections::HashMap;
    let mut open: HashMap<Vec<u32>, Vec<&FieldMarker>> = HashMap::new();
    let mut pairs = Vec::new();
    for m in markers {
        let stack = open.entry(m.list.clone()).or_default();
        if m.start {
            stack.push(m);
        } else if let Some(s) = stack.pop() {
            pairs.push((m.list.clone(), s.id, m.id, s.instr.clone()));
        }
    }
    for (list, stack) in open {
        for s in stack {
            pairs.push((list.clone(), s.id, 0, s.instr.clone()));
        }
    }
    pairs.sort();
    pairs
}

/// Block order after `drain(first..end)` followed by `splice(to..to, taken)`.
/// `to` is the landing position `move_to` already adjusted by subtracting the removed span;
/// subtracting it here again would check a different splice (#10131 review 4903972819).
fn field_reorder_blocks(total: usize, first: usize, end: usize, to: usize) -> Option<Vec<usize>> {
    if first >= total || end > total { return None; }
    let remaining: Vec<usize> = (0..first).chain(end..total).collect();
    let insert_at = to.min(remaining.len());
    let mut order: Vec<usize> = remaining[..insert_at].to_vec();
    order.extend(first..end);
    order.extend(remaining[insert_at..].iter().copied());
    Some(order)
}

/// Precompute old-block index → new-rank once so the marker sort key is constant time.
/// Scanning `new_order` inside `sort_by_key` re-evaluates the key on every comparison and is
/// quadratic on large documents (#10131 review 4903972821).
fn field_rank_table(new_order: &[usize], total: usize) -> Vec<usize> {
    let mut rank: Vec<usize> = vec![usize::MAX; total];
    for (r, block) in new_order.iter().enumerate() {
        if let Some(slot) = rank.get_mut(*block) { *slot = r; }
    }
    rank
}

/// #10131 review 4903771199: a section carrying a standalone `FieldEnd` can move before an
/// existing field's end and close that field early. The source-split check cannot see it
/// because the end was unpaired before the move. Reorder the field markers the way the block
/// splice does and compare pair identities; a safe move keeps all pairs intact.
fn move_rebinds_field(doc: &wordcraft_doc::Document, container: &[u32], first: usize, end: usize, to: usize) -> bool {
    let markers = field_markers(doc);
    if markers.is_empty() {
        return false;
    }
    // #10131 review 4904552732: a same-cell move must be checked too. `first/end/to` are block
    // indices within `container`, so read that list's length (body uses the whole story; a cell
    // container uses a synthetic child index just like `container_len`).
    let total = if container.is_empty() {
        doc.story(StoryRef::Body).map(|b| b.len()).unwrap_or(0)
    } else {
        let mut probe = Path(container.to_vec());
        probe.0.push(0);
        doc.container(StoryRef::Body, &probe).map(Vec::len).unwrap_or(0)
    };
    let Some(new_order) = field_reorder_blocks(total, first, end, to) else { return false; };
    let rank = field_rank_table(&new_order, total);
    let before = field_pairs(&markers);
    let mut after = markers.clone();
    // #10131 review 4904552729: only the moved list is reordered. Re-rank its markers by the new
    // block order; every other list stays in place. Sorting by (list, block, id) keeps each
    // list's document order stable for pairing (a cell end can never enter the body stack).
    for m in &mut after {
        if m.list.as_slice() == container {
            m.block = rank.get(m.block).copied().unwrap_or(usize::MAX);
        }
    }
    after.sort_by(|a, b| a.list.cmp(&b.list).then(a.block.cmp(&b.block)).then(a.id.cmp(&b.id)));
    before != field_pairs(&after)
}

/// Preflight a whole-block removal while the document and clipboard are still untouched. A
/// control whose markers are both inside the section is removed whole; a deletion-locked one
/// must not be removed, just as ordinary range deletion refuses it.
fn check_section_deletion(
    s: &mut Session,
    container: &[u32],
    first: usize,
    end: usize,
    verb: &str,
) -> Result<(), CmdError> {
    if splits_control(s, container, first, end) {
        return Err(CmdError::Params(format!("{verb} this section would split a content control")));
    }
    if splits_bookmark(s, container, first, end) {
        return Err(CmdError::Params(format!("{verb} this section would split a bookmark")));
    }
    // #10131 review 4903013908: Cut and Delete must not leave one half of a range field behind.
    if splits_field(s, container, first, end) {
        return Err(CmdError::Params(format!("{verb} this section would split a field")));
    }
    let path_at = |i: usize| {
        let mut p = Path(container.to_vec());
        p.0.push(i as u32);
        p
    };
    // The exclusive block boundary after `end` includes every descendant of the final block
    // (cell paragraphs of a trailing table included) without needing a paragraph position in
    // that block, and never reaches the next heading.
    let from = Pos { story: StoryRef::Body, path: path_at(first), off: 0 };
    let to = Pos { story: StoryRef::Body, path: path_at(end), off: 0 };
    crate::cmd::controls::check_delete(s, &from, &to)
}

/// Length of the block list that `container` names. `Document::container` expects a path to a
/// block *inside* the list and drops the last component itself, so a cell prefix such as
/// `[1,0,0]` must not be passed directly: that asks for the table's parent and returns `None`.
/// The child index is never read by `container`, so a synthetic `0` is enough.
fn container_len(s: &Session, container: &[u32]) -> usize {
    let mut probe = Path(container.to_vec());
    probe.0.push(0);
    s.doc.container(StoryRef::Body, &probe).map(Vec::len).unwrap_or(0)
}

/// Remove whole blocks `first..first+blocks` instead of deleting a range across the boundary.
/// The following heading stays its own paragraph with its own style and numbering.
fn delete_section_blocks(s: &mut Session, path: &Path, blocks: usize) -> Result<(), CmdError> {
    let first = path.last();
    let container = path.parent().to_vec();
    check_section_deletion(s, &container, first, first + blocks, "cutting")?;
    // Section-property inheritance must run at the original indices, before any block moves.
    for i in (first..first + blocks).rev() {
        if container.is_empty() {
            // A surviving section can inherit headers/footers from the one whose break is being
            // removed. Use the document's absorption path before the block disappears, or the
            // references are lost with the break.
            let mut at = Path::default();
            at.0.push(i as u32);
            if s.doc.block(StoryRef::Body, &at).is_some_and(|b| matches!(b, Block::Para(p) if p.section.is_some())) {
                s.doc.remove_section_break(i);
            }
        }
    }
    // Drain the whole interval once: removing one block at a time shifts the surviving suffix
    // for every removed block.
    {
        let blocks_mut = s.doc.container_mut(StoryRef::Body, path)?;
        let end = (first + blocks).min(blocks_mut.len());
        if first < end {
            blocks_mut.drain(first..end);
        }
    }
    s.doc.ensure_nonempty();
    let len = container_len(s, &container);
    // Cutting through the end of a container leaves Word's final empty paragraph mark behind.
    // Build the path in that container: a table cell's last block must not create a body paragraph.
    if first >= len {
        let mut tail = Path(container.clone());
        tail.0.push(len as u32);
        s.doc.insert_block(StoryRef::Body, &tail, Block::Para(Paragraph::new()))?;
    }
    let len = container_len(s, &container);
    let at = first.min(len.saturating_sub(1));
    let mut back = Path(container);
    back.0.push(at as u32);
    let back = if s.doc.para(StoryRef::Body, &back).is_some() {
        back
    } else {
        s.doc.start_of(StoryRef::Body).path
    };
    set_section_caret(s, back);
    Ok(())
}

fn remove(s: &mut Session, v: &Value) -> CmdResult {
    refuse_while_tracking(s)?;
    let at = target(s, v)?;
    let (path, _) = heading(s, &at)?;
    let end = section_end(s, &path)?;
    let container = path.parent().to_vec();
    let first = path.last();
    check_section_deletion(s, &container, first, end, "deleting")?;
    // eliets2 review `nav.rs:718`: the cut path absorbs section properties before draining, or
    // a surviving section loses the header/footer references held by the deleted section break.
    // Delete Section drains the same blocks and must do the same, at the original indices.
    for i in (first..end).rev() {
        if container.is_empty() {
            let mut at = Path::default();
            at.0.push(i as u32);
            if s.doc.block(StoryRef::Body, &at).is_some_and(|b| matches!(b, Block::Para(p) if p.section.is_some())) {
                s.doc.remove_section_break(i);
            }
        }
    }
    // #10131 review finding 4901301219: drain the whole section before repairing the container.
    // Removing one block at a time makes a table temporarily last, which inserts a blank
    // terminator that survives even after the table and heading are gone (Intro → H1 → Table →
    // Tail left Intro plus a stray blank). Only repair when the surviving container is empty or
    // ends in a table; a surviving paragraph such as Intro already satisfies the invariant.
    {
        let blocks_mut = s.doc.container_mut(StoryRef::Body, &path)?;
        let to = end.min(blocks_mut.len());
        if first < to {
            blocks_mut.drain(first..to);
        }
    }
    s.doc.ensure_nonempty();
    // #10131 review 4904552738: `container` can be a table-cell prefix `[b,r,c]`, which
    // `Document::container` treats as a block path and returns None for, yielding a false zero.
    // `container_len` appends the synthetic child so the cell's block list resolves.
    let left = container_len(s, &container);
    // A story/container must end in a paragraph. After draining a section, add a terminator only
    // when the survivor is empty or ends in a table. A surviving plain paragraph such as Intro
    // already satisfies the invariant — adding another leaves a stray blank (#10131 finding 674).
    if left == 0 || {
        let mut tail = Path(container.clone());
        tail.0.push((left - 1) as u32);
        matches!(s.doc.block(StoryRef::Body, &tail), Some(Block::Table(_)))
    } {
        let mut tail = Path(container.clone());
        tail.0.push(left as u32);
        s.doc.insert_block(StoryRef::Body, &tail, Block::Para(Paragraph::new()))?;
    }
    let left = container_len(s, &container);
    let at = if first < left { first } else { left.saturating_sub(1) };
    let mut back = Path(container);
    back.0.push(at as u32);
    let back = if s.doc.para(StoryRef::Body, &back).is_some() {
        back
    } else {
        s.doc.start_of(StoryRef::Body).path
    };
    set_section_caret(s, back);
    Ok(json!({"removed": end - first}))
}

fn move_to(s: &mut Session, v: &Value) -> CmdResult {
    refuse_while_tracking(s)?;
    let from = target(s, v)?;
    let (path, _) = heading(s, &from)?;
    let end = section_end(s, &path)?;
    let first = path.last();
    let container = path.parent().to_vec();
    let len = s.doc.container(StoryRef::Body, &path).map(Vec::len).unwrap_or(end);
    let before = match v.get("before") {
        Some(x) if !x.is_null() => {
            let p = path_from(x, "before")?;
            if p.parent() != container.as_slice() {
                return Err(CmdError::Params("`before` is not in the same container as the heading".into()));
            }
            if p.last() >= len {
                return Err(CmdError::Params("`before` is not a block in the same container".into()));
            }
            Some(p.last())
        }
        _ => None,
    };
    let at = before.unwrap_or(len);
    if at >= first && at <= end {
        return Ok(json!({"moved": 0}));
    }
    // Moving a block that carries a section break would give the surrounding blocks different
    // page settings, just like the paragraph move commands already refuse. No-ops above keep
    // their success response even when the section ends in a break.
    {
        let blocks = s.doc.container(StoryRef::Body, &path).ok_or_else(|| CmdError::Params(format!("no block at {path:?}")))?;
        // #10131 review 4904552745: inspect the whole affected span, not just the moved blocks.
        // A break on a block crossed between the source and the destination changes the moved
        // section's page settings, just as the paragraph move commands refuse (first/at are in
        // the same container, so `min..max` covers both the moved span and the crossed blocks).
        if blocks
            .get(first.min(at)..end.max(at))
            .is_some_and(|range| range.iter().any(|b| matches!(&**b, Block::Para(p) if p.section.is_some())))
        {
            return Err(CmdError::Failed("sections don't move across a page section break".into()));
        }
    }
    // Moving removes the section from its current place first. A deletion-locked control wholly
    // inside the section is just as forbidden as a split one.
    check_section_deletion(s, &container, first, end, "moving")?;
    let landing_at = if at > end { at - (end - first) } else { at };
    if move_rebinds_bookmark(&s.doc, &container, first, end, landing_at) {
        return Err(CmdError::Failed("moving this section would rebind a bookmark".into()));
    }
    if move_rebinds_field(&s.doc, &container, first, end, landing_at) {
        return Err(CmdError::Failed("moving this section would rebind a field".into()));
    }
    // Check the destination in the original document, before draining shifts block indices. A
    // zero-length edit refuses a point strictly inside a content control locked against edits
    // while still allowing an editable boundary.
    let dest = if at < len {
        let mut p = Path(container.clone());
        p.0.push(at as u32);
        Pos { story: StoryRef::Body, path: p, off: 0 }
    } else {
        let last = len.saturating_sub(1);
        let mut p = Path(container.clone());
        p.0.push(last as u32);
        let off = s.doc.para(StoryRef::Body, &p).map_or(0, Paragraph::len);
        Pos { story: StoryRef::Body, path: p, off }
    };
    crate::cmd::controls::check_edit(s, &dest, &dest)?;
    // A zero-length `check_edit` treats a point equal to a control's closing marker as outside,
    // but inserting a block *before* that marker puts the moved section inside the control. Refuse
    // a destination exactly at a non-editable control's closing marker; a point at the opening
    // marker stays allowed (#10132 review).
    let at_closing_marker = s.doc.control_ranges(StoryRef::Body).iter().any(|r| {
        !r.control.lock.can_edit()
            && (&dest.path, dest.off) == (&r.end.path, r.end.off)
            && (&dest.path, dest.off) != (&r.content_start().path, r.content_start().off)
    });
    if at_closing_marker {
        return Err(CmdError::Disabled("nav.move: destination is inside a locked content control".into()));
    }
    let taken: Vec<_> = {
        let blocks = s.doc.container_mut(StoryRef::Body, &path)?;
        blocks.drain(first..end).collect()
    };
    let to = if at > end { at - (end - first) } else { at };
    let mut landing = Path(container);
    landing.0.push(to as u32);
    let blocks = s.doc.container_mut(StoryRef::Body, &landing)?;
    // One splice keeps the move linear in the number of blocks instead of shifting the whole
    // suffix once per moved block.
    blocks.splice(to..to, taken);
    // A story/cell must end in a paragraph. Moving the last heading away can leave a table
    // as the final block; add the same terminator the editor inserts elsewhere.
    let ends_in_table = s
        .doc
        .container(StoryRef::Body, &landing)
        .and_then(|blocks| blocks.last())
        .is_some_and(|b| !matches!(&**b, Block::Para(_)));
    if ends_in_table {
        let mut tail = Path(path.parent().to_vec());
        let tail_len = s.doc.container(StoryRef::Body, &landing).map(Vec::len).unwrap_or(0);
        tail.0.push(tail_len as u32);
        s.doc.insert_block(StoryRef::Body, &tail, Block::Para(Paragraph::new()))?;
    }
    let mut now = Path(path.parent().to_vec());
    now.0.push(to as u32);
    set_section_caret(s, now);
    Ok(json!({"moved": end - first}))
}

fn section_end(s: &Session, path: &Path) -> Result<usize, CmdError> {
    let l = level(s, path).ok_or_else(|| CmdError::Params("that paragraph is not a heading".into()))?;
    let container = s.doc.container(StoryRef::Body, path).ok_or_else(|| CmdError::Params(format!("no block at {path:?}")))?;
    let first = path.last();
    for i in first + 1..container.len() {
        let mut p = Path(path.parent().to_vec());
        p.0.push(i as u32);
        // A table-cell heading at the same or a shallower level ends the section in the outline
        // just like a body heading does (#10131 review, finding 4843681801). `collect_step_headings`
        // already recurses into tables, so `section_end` must too, or step/demote would include
        // cell headings that the outline never counted as part of the section.
        if let Some(Block::Table(t)) = s.doc.block(StoryRef::Body, &p) {
            for (row, r) in t.rows.iter().enumerate() {
                for (col, c) in r.cells.iter().enumerate() {
                    for block in 0..c.blocks.len() {
                        let mut cp = p.clone();
                        cp.0.extend([row as u32, col as u32, block as u32]);
                        if level(s, &cp).is_some_and(|n| n <= l) {
                            return Ok(i);
                        }
                    }
                }
            }
        }
        if level(s, &p).is_some_and(|n| n <= l) {
            return Ok(i);
        }
    }
    Ok(container.len())
}


#[cfg(test)]
mod tests {
    use serde_json::json;
    use wordcraft_doc::props::{CharProps, NumRef};
    use wordcraft_doc::section::SectionProps;
    use wordcraft_doc::{Block, ContentControl, ControlKind, ControlLock, InlineObject, Paragraph, Path, StoryRef, Style, Table};

    use crate::{Selection, Session};
    use super::{level, specs};

    #[test]
    fn read_only_navigation_specs_are_pure() {
        let specs = specs();
        for id in ["nav.select", "nav.copy"] {
            let spec = specs.iter().find(|s| s.id == id).unwrap();
            assert!(!spec.mutates, "{id} must not be treated as a document edit");
        }
        let cut = specs.iter().find(|s| s.id == "nav.cut").unwrap();
        assert!(cut.mutates, "nav.cut still edits the document");
    }

    #[test]
    fn invalid_block_parameter_is_rejected() {
        let mut s = two_sections();
        let before = texts(&s);
        for params in [
            json!({"block": 4294967296u64}),
            json!({"block": -1}),
            json!({"block": "0"}),
        ] {
            assert!(s.run("nav.remove", &params).is_err(), "{params} must not fall back to the caret");
        }
        assert_eq!(texts(&s), before, "invalid parameters must leave the document untouched");
    }

    #[test]
    fn destructive_nav_commands_refuse_while_tracking() {
        let mut s = two_sections();
        s.run("review.trackChanges", &json!({"value": true})).unwrap();
        let before = texts(&s);
        for (cmd, params) in [
            ("nav.cut", json!({"path": [0]})),
            ("nav.remove", json!({"path": [0]})),
            ("nav.move", json!({"path": [4], "before": [0]})),
        ] {
            assert!(s.run(cmd, &params).is_err(), "{cmd} must refuse before editing");
        }
        assert_eq!(texts(&s), before, "a refused command must leave the document untouched");
    }

    #[test]
    fn tracking_protection_does_not_reopen_destructive_nav_commands() {
        let mut s = two_sections();
        s.doc.settings.protection = Some("trackedChanges".into());
        s.doc.settings.track_changes = true;
        let before = texts(&s);
        for (cmd, params) in [
            ("nav.cut", json!({"path": [0]})),
            ("nav.remove", json!({"path": [0]})),
            ("nav.move", json!({"path": [4], "before": [0]})),
        ] {
            assert!(s.run(cmd, &params).is_err(), "{cmd} must refuse under trackedChanges protection");
        }
        assert_eq!(texts(&s), before, "a refused command must leave the document untouched");
    }

    #[test]
    fn demote_refuses_a_locked_target_style_under_formatting_restrictions() {
        let mut s = two_sections();
        let id = super::heading_style_id(&s, 2).unwrap();
        std::sync::Arc::make_mut(&mut s.doc.styles).get_mut(&id).unwrap().locked = true;
        s.doc.settings.protect_formatting = true;
        let before = levels(&s);
        assert!(s.run("nav.demote", &json!({"path": [0]})).is_err(), "a locked Heading 2 must not be applied");
        assert_eq!(levels(&s), before, "the whole section stays unchanged");
    }

    #[test]
    fn demote_carries_a_style_linked_list_when_the_target_style_has_none() {
        let mut s = two_sections();
        let id = super::heading_style_id(&s, 1).unwrap();
        std::sync::Arc::make_mut(&mut s.doc.styles).get_mut(&id).unwrap().para.numbering = Some(NumRef { num: 7, level: 0 });
        s.run("nav.demote", &json!({"path": [0]})).unwrap();
        let p = s.doc.para(StoryRef::Body, &Path::top(0)).unwrap();
        assert_eq!(p.props.numbering, Some(NumRef { num: 7, level: 1 }), "the effective list follows the demoted heading");
    }

    #[test]
    fn removing_a_section_that_splits_a_content_control_is_refused() {
        let mut s = two_sections();
        let props = CharProps::default();
        let start = s.doc.para_mut(StoryRef::Body, &Path::top(1)).unwrap();
        start.insert_object(start.len(), InlineObject::ControlStart { control: Box::default() }, &props).unwrap();
        let end = s.doc.para_mut(StoryRef::Body, &Path::top(3)).unwrap();
        end.insert_object(end.len(), InlineObject::ControlEnd, &props).unwrap();
        let before = texts(&s);

        assert!(s.run("nav.remove", &json!({"path": [2]})).is_err());
        assert_eq!(texts(&s), before, "the split control must be refused before any edit");
        assert!(s.run("nav.cut", &json!({"path": [2]})).is_err());
        assert_eq!(texts(&s), before, "cut must apply the same control-marker rule");
    }

    #[test]
    fn removing_a_section_that_splits_a_bookmark_is_refused() {
        let mut s = two_sections();
        let props = CharProps::default();
        // Section [2] is paragraphs 2..4. A bookmark that starts before it and ends inside it
        // would lose its end and leave an unpaired start.
        let start = s.doc.para_mut(StoryRef::Body, &Path::top(1)).unwrap();
        start.insert_object(start.len(), InlineObject::BookmarkStart { name: "cross".into() }, &props).unwrap();
        let end = s.doc.para_mut(StoryRef::Body, &Path::top(3)).unwrap();
        end.insert_object(end.len(), InlineObject::BookmarkEnd { name: "cross".into() }, &props).unwrap();
        let before = texts(&s);

        assert!(s.run("nav.remove", &json!({"path": [2]})).is_err(), "delete must not split a bookmark");
        assert_eq!(texts(&s), before, "a refused delete must leave the document untouched");
        assert!(s.run("nav.cut", &json!({"path": [2]})).is_err(), "cut must apply the same bookmark rule");
        assert_eq!(texts(&s), before, "a refused cut must leave the document untouched");
        assert_eq!(s.doc.bookmarks().len(), 1, "the bookmark pair stays intact");
    }

    #[test]
    fn removing_a_section_with_a_bookmark_ending_in_its_table_is_allowed() {
        // A bookmark that starts in heading A (`[0]`) and ends in a cell paragraph of A's own
        // table (`[1,0,0,0]`) is wholly inside A's section (the next H1 is at `[2]`).
        // `insert.bookmark` permits that range, so removing the section must be allowed: both
        // markers are removed with it. The containment test must match the container prefix and
        // inspect the block index immediately after it, so table descendants count as inside
        // (#10131 review, finding 4897590129).
        let mut s = Session::new(wordcraft_doc::Document::new());
        s.run("document.setText", &json!({"text": "A\nB\nC"})).unwrap();
        s.doc.insert_block(StoryRef::Body, &Path::top(1), Block::Table(Table::new(1, 1, 100.0))).unwrap();
        s.run("select.range", &json!({"anchor": {"block": 0, "off": 0}, "focus": {"block": 0, "off": 0}})).unwrap();
        s.run("para.heading1", &json!({})).unwrap();
        s.run("select.range", &json!({"anchor": {"block": 2, "off": 0}, "focus": {"block": 2, "off": 0}})).unwrap();
        s.run("para.heading1", &json!({})).unwrap();
        let props = CharProps::default();
        let start = s.doc.para_mut(StoryRef::Body, &Path::top(0)).unwrap();
        start.insert_object(start.len(), InlineObject::BookmarkStart { name: "cross".into() }, &props).unwrap();
        let cell_path = Path(vec![1, 0, 0, 0]);
        let end = s.doc.para_mut(StoryRef::Body, &cell_path).unwrap();
        end.insert_object(end.len(), InlineObject::BookmarkEnd { name: "cross".into() }, &props).unwrap();
        assert_eq!(s.doc.bookmarks().len(), 1, "the bookmark pair is intact before removal");

        assert!(s.run("nav.remove", &json!({"path": [0]})).is_ok(), "the whole bookmark is inside the section being removed");
        assert!(s.doc.bookmarks().is_empty(), "no endpoint survives");
    }

    #[test]
    fn removing_a_section_whose_bookmark_crosses_into_the_next_section_is_refused() {
        let mut s = two_sections();
        let props = CharProps::default();
        // Start inside the removed section, end in the following one: the surviving end would
        // become unpaired. This is the exact case StrajnarFilip reported.
        let start = s.doc.para_mut(StoryRef::Body, &Path::top(2)).unwrap();
        start.insert_object(start.len(), InlineObject::BookmarkStart { name: "cross".into() }, &props).unwrap();
        let end = s.doc.para_mut(StoryRef::Body, &Path::top(4)).unwrap();
        end.insert_object(end.len(), InlineObject::BookmarkEnd { name: "cross".into() }, &props).unwrap();
        let before = texts(&s);

        assert!(s.run("nav.remove", &json!({"path": [2]})).is_err());
        assert_eq!(texts(&s), before, "the whole section stays untouched");
        assert_eq!(s.doc.bookmarks().len(), 1, "the bookmark start is still there");
        assert!(s.run("nav.move", &json!({"path": [2], "before": [5]})).is_err(), "move uses the same preflight");
        assert_eq!(texts(&s), before, "a refused move must leave the document untouched");
    }

    #[test]
    fn deleting_a_section_splitting_a_bookmark_in_a_deep_table_is_refused() {
        // #10131 review finding 4901301210: a bookmark end in a depth-17 table cell (editing
        // supports 18) was invisible to `para_paths`, which stops at 16, so Delete Section
        // removed the table and orphaned the start in the preceding heading.
        use std::sync::Arc;
        let mut s = Session::new(wordcraft_doc::Document::new());
        s.run("document.setText", &json!({"text": "First\nSec\nTail"})).unwrap();
        // Two level-1 sections: First[0] (kept) and Sec[1] with Tail[2] + the deep table (removed).
        for block in [0usize, 1] {
            s.run("select.range", &json!({"anchor": {"block": block, "off": 0}, "focus": {"block": block, "off": 0}})).unwrap();
            s.run("para.heading1", &json!({})).unwrap();
        }
        // Nest a one-cell table 17 deep; put the bookmark end in the deepest cell paragraph,
        // which lies in the Sec section being deleted.
        let mut table = Table::new(1, 1, 100.0);
        if let Some(cell) = table.rows.get_mut(0).and_then(|r| r.cells.get_mut(0)) {
            let props = CharProps::default();
            if let Block::Para(p) = Arc::make_mut(&mut cell.blocks[0]) {
                p.insert_object(p.len(), InlineObject::BookmarkEnd { name: "deep".into() }, &props).unwrap();
            }
        }
        for _ in 1..17 {
            let mut outer = Table::new(1, 1, 100.0);
            if let Some(cell) = outer.rows.get_mut(0).and_then(|r| r.cells.get_mut(0)) {
                cell.blocks.insert(0, Arc::new(Block::Table(table)));
            }
            table = outer;
        }
        s.doc.insert_block(StoryRef::Body, &Path::top(3), Block::Table(table)).unwrap();
        let hprops = CharProps::default();
        let head = s.doc.para_mut(StoryRef::Body, &Path::top(0)).unwrap();
        head.insert_object(head.len(), InlineObject::BookmarkStart { name: "deep".into() }, &hprops).unwrap();
        let before = s.doc.clone();
        assert!(s.run("nav.remove", &json!({"path": [1]})).is_err(), "the depth-17 bookmark end must be seen");
        assert_eq!(s.doc, before, "a refused delete leaves the document untouched");
    }

    #[test]
    fn deleting_a_section_that_breaks_the_go_to_bookmark_pair_is_refused() {
        // #10131 review 6318723012: a depth-17 end hides a shallower end from the editor-depth
        // walk, but Go To skips the deep cell and pairs the start with the shallow end. Deleting
        // the section holding that shallow end must be refused too.
        use std::sync::Arc;
        let mut s = two_sections();
        let props = CharProps::default();
        let mut table = Table::new(1, 1, 100.0);
        if let Some(cell) = table.rows.get_mut(0).and_then(|r| r.cells.get_mut(0))
            && let Block::Para(p) = Arc::make_mut(&mut cell.blocks[0])
        {
            p.insert_object(p.len(), InlineObject::BookmarkEnd { name: "go".into() }, &props).unwrap();
        }
        for _ in 1..17 {
            let mut outer = Table::new(1, 1, 100.0);
            if let Some(cell) = outer.rows.get_mut(0).and_then(|r| r.cells.get_mut(0)) {
                cell.blocks.insert(0, Arc::new(Block::Table(table)));
            }
            table = outer;
        }
        s.doc.insert_block(StoryRef::Body, &Path::top(2), Block::Table(table)).unwrap();
        let start = s.doc.para_mut(StoryRef::Body, &Path::top(0)).unwrap();
        start.insert_object(start.len(), InlineObject::BookmarkStart { name: "go".into() }, &props).unwrap();
        let shallow = s.doc.para_mut(StoryRef::Body, &Path::top(6)).unwrap();
        shallow.insert_object(shallow.len(), InlineObject::BookmarkEnd { name: "go".into() }, &props).unwrap();

        let before = texts(&s);
        assert!(s.run("nav.remove", &json!({"path": [5]})).is_err(),
            "the end Go To actually uses must stay paired with the start");
        assert_eq!(texts(&s), before, "the refused delete leaves the document untouched");
    }

    #[test]
    fn deleting_a_section_with_only_the_end_of_a_go_to_bookmark_is_refused() {
        // #10131 review finding 4901301215: a standalone end in the preface, then start X in
        // section A and the matching end X in section B. Go To pairs A's start with B's end;
        // deleting B must be refused because B holds only that pair's end. Pairing by name zip
        // wrongly matched A's start with the earlier standalone end and let the delete through.
        let mut s = two_sections();
        s.run("document.setText", &json!({"text": "Preface\nOne\none text\nTwo\ntwo text"})).unwrap();
        for (i, l) in [(1u8, 1u8), (3, 1)] {
            s.run("select.range", &json!({"anchor": {"block": i, "off": 0}, "focus": {"block": i, "off": 0}})).unwrap();
            s.run(&format!("para.heading{}", l), &json!({})).unwrap();
        }
        let props = CharProps::default();
        let put = |s: &mut Session, block, mark: InlineObject| {
            let p = s.doc.para_mut(StoryRef::Body, &Path::top(block)).unwrap();
            let at = p.len();
            p.insert_object(at, mark, &props).unwrap();
        };
        put(&mut s, 0, InlineObject::BookmarkEnd { name: "X".into() });
        put(&mut s, 1, InlineObject::BookmarkStart { name: "X".into() });
        put(&mut s, 3, InlineObject::BookmarkEnd { name: "X".into() });
        let before = texts(&s);
        assert!(s.run("nav.remove", &json!({"path": [3]})).is_err(), "B holds only the Go To bookmark end");
        assert_eq!(texts(&s), before, "the refused delete leaves the document untouched");
    }

    #[test]
    fn removing_a_section_with_a_whole_bookmark_inside_it_is_allowed() {
        let mut s = two_sections();
        let props = CharProps::default();
        // Both markers live in the removed section: the bookmark disappears with its section,
        // so there is no unpaired endpoint left behind.
        for name in ["BookmarkStart", "BookmarkEnd"] {
            let p = s.doc.para_mut(StoryRef::Body, &Path::top(3)).unwrap();
            let mark = if name == "BookmarkStart" { InlineObject::BookmarkStart { name: "inner".into() } } else { InlineObject::BookmarkEnd { name: "inner".into() } };
            p.insert_object(p.len(), mark, &props).unwrap();
        }

        assert!(s.run("nav.remove", &json!({"path": [2]})).is_ok(), "a whole bookmark may be removed with its section");
        assert!(s.doc.bookmarks().is_empty(), "no bookmark endpoint survives");
    }

    #[test]
    fn removing_a_section_with_two_complete_same_named_bookmarks_is_allowed() {
        let mut s = two_sections();
        let props = CharProps::default();
        // One full pair before the removed section, one full pair inside it. No individual
        // bookmark is split, so pairing by document order must not produce a false positive.
        let outside = s.doc.para_mut(StoryRef::Body, &Path::top(1)).unwrap();
        outside.insert_object(outside.len(), InlineObject::BookmarkStart { name: "dup".into() }, &props).unwrap();
        outside.insert_object(outside.len(), InlineObject::BookmarkEnd { name: "dup".into() }, &props).unwrap();
        let inside = s.doc.para_mut(StoryRef::Body, &Path::top(3)).unwrap();
        inside.insert_object(inside.len(), InlineObject::BookmarkStart { name: "dup".into() }, &props).unwrap();
        inside.insert_object(inside.len(), InlineObject::BookmarkEnd { name: "dup".into() }, &props).unwrap();

        assert!(s.run("nav.remove", &json!({"path": [2]})).is_ok(), "two whole pairs must not be mistaken for a split");
        assert_eq!(s.doc.bookmarks().len(), 1, "only the outside pair survives");
    }

    #[test]
    fn removing_a_section_that_orphans_an_earlier_duplicate_bookmark_start_is_refused() {
        // #10131 review finding 4902316899: Go To resolves from the *first* same-named start
        // to the next matching end. With Start X(A), Start X(B), End X(B), deleting B closes
        // A's start as well; popping only B's start left A orphaned.
        let mut s = two_sections();
        let props = CharProps::default();
        let put = |s: &mut Session, block, mark: InlineObject| {
            let p = s.doc.para_mut(StoryRef::Body, &Path::top(block)).unwrap();
            let at = p.len();
            p.insert_object(at, mark, &props).unwrap();
        };
        put(&mut s, 1, InlineObject::BookmarkStart { name: "X".into() });
        put(&mut s, 5, InlineObject::BookmarkStart { name: "X".into() });
        put(&mut s, 5, InlineObject::BookmarkEnd { name: "X".into() });
        let before = texts(&s);
        assert!(s.run("nav.remove", &json!({"path": [4]})).is_err(), "B's end also closes A's earlier start");
        assert_eq!(texts(&s), before, "the refused delete leaves the document untouched");
    }

    #[test]
    fn deleting_a_section_that_splits_a_range_field_is_refused() {
        // #10131 review 4903013908: one half of a FieldStart/FieldEnd pair must never survive.
        let mut s = two_sections();
        let props = CharProps::default();
        let put = |s: &mut Session, block, mark: InlineObject| {
            let p = s.doc.para_mut(StoryRef::Body, &Path::top(block)).unwrap();
            let at = p.len();
            p.insert_object(at, mark, &props).unwrap();
        };
        put(&mut s, 1, InlineObject::FieldStart { instr: "REF X".into(), locked: false, dirty: false });
        put(&mut s, 5, InlineObject::FieldEnd);
        let before = texts(&s);
        assert!(s.run("nav.remove", &json!({"path": [4]})).is_err(), "B holds only the field end");
        assert_eq!(texts(&s), before, "the refused delete leaves the document untouched");
    }

    fn same_named_bookmarks_in_two_sections() -> Session {
        let mut s = two_sections();
        let props = CharProps::default();
        let put = |s: &mut Session, block, mark: InlineObject| {
            let p = s.doc.para_mut(StoryRef::Body, &Path::top(block)).unwrap();
            let at = p.len();
            p.insert_object(at, mark, &props).unwrap();
        };
        // A's pair spans its heading and following paragraph; B holds a complete pair.
        put(&mut s, 0, InlineObject::BookmarkStart { name: "X".into() });
        put(&mut s, 1, InlineObject::BookmarkEnd { name: "X".into() });
        put(&mut s, 4, InlineObject::BookmarkStart { name: "X".into() });
        put(&mut s, 5, InlineObject::BookmarkEnd { name: "X".into() });
        s
    }

    #[test]
    fn move_rebind_detects_a_same_named_bookmark_pair_moved_into_another_pair() {
        // #10131 review 4903013909: Both pairs are complete in the source, but splicing B
        // between A's start and end makes Go To stop at B's end instead of A's original end.
        let s = same_named_bookmarks_in_two_sections();
        assert!(!super::move_rebinds_bookmark(&s.doc, &[], 4, 6, 4), "moving B onto itself changes nothing");
        assert!(super::move_rebinds_bookmark(&s.doc, &[], 4, 6, 1), "B between A's start and end rebinds A");
        assert!(!super::move_rebinds_bookmark(&s.doc, &[], 4, 6, 2), "B after A's end leaves A's pair intact");
    }



    #[test]
    fn moving_a_section_with_a_standalone_field_end_into_a_field_is_refused() {
        // #10131 review 4903771199: B holds a standalone FieldEnd with no partner. Moving it
        // between A's FieldStart and FieldEnd closes A's field early; the source-split check
        // misses it because the end was unpaired before the move.
        let mut s = two_sections();
        let props = CharProps::default();
        let put = |s: &mut Session, block, mark: InlineObject| {
            let p = s.doc.para_mut(StoryRef::Body, &Path::top(block)).unwrap();
            let at = p.len();
            p.insert_object(at, mark, &props).unwrap();
        };
        put(&mut s, 0, InlineObject::FieldStart { instr: "REF A".into(), locked: false, dirty: false });
        put(&mut s, 1, InlineObject::FieldEnd);
        put(&mut s, 4, InlineObject::FieldEnd); // standalone in B
        let before = texts(&s);
        assert!(s.run("nav.move", &json!({"path": [4], "before": [1]})).is_err(),
            "B's standalone end must not close A's field early");
        assert_eq!(texts(&s), before, "the refused move leaves the document untouched");
        assert!(s.run("nav.move", &json!({"path": [4], "before": [2]})).is_ok(),
            "moving B after A's complete field stays allowed");
    }

    #[test]
    fn moving_an_unpaired_field_start_before_an_orphan_end_is_refused() {
        // #10131 review 4903972816: the first marker used to get id 0, the same value used for an
        // unpaired start. An orphan FieldEnd (id 0) followed by an unpaired FieldStart could look
        // like an unchanged `(start, 0, instr)` pair after a move that actually pairs them.
        let mut s = two_sections();
        let props = CharProps::default();
        let put = |s: &mut Session, block, mark: InlineObject| {
            let p = s.doc.para_mut(StoryRef::Body, &Path::top(block)).unwrap();
            let at = p.len();
            p.insert_object(at, mark, &props).unwrap();
        };
        put(&mut s, 0, InlineObject::FieldEnd); // orphan end, first marker in the document
        put(&mut s, 4, InlineObject::FieldStart { instr: "REF X".into(), locked: false, dirty: false });
        let before = texts(&s);
        // Moving B (unpaired start) before A's orphan end would create a real range field.
        assert!(s.run("nav.move", &json!({"path": [4], "before": [0]})).is_err(),
            "the new FieldStart/FieldEnd pairing must be refused");
        assert_eq!(texts(&s), before, "the refused move leaves the document untouched");
        // IDs are distinct from the sentinel even with a single marker.
        let markers = super::field_markers(&s.doc);
        assert!(markers.iter().all(|m| m.id >= 1), "real field ids must not use the 0 sentinel");
    }

    #[test]
    fn forward_move_lands_at_the_adjusted_position_without_re_subtracting() {
        // #10131 review 4903972819: `move_to` passes the already-adjusted landing position.
        // `field_reorder_blocks` must splice at `to` directly; re-subtracting the removed span
        // would check a different block order and can reject a safe forward move.
        let order = super::field_reorder_blocks(5, 0, 1, 4).unwrap();
        assert_eq!(order, vec![1, 2, 3, 4, 0],
            "block 0 lands at index 4, not index 3 from a second subtraction");
    }

    #[test]
    fn field_marker_sort_uses_precomputed_rank() {
        // #10131 review 4903972821: the rank table maps each old block index to its new
        // position, so the sort key is a constant-time lookup instead of a scan of new_order.
        let order = vec![2usize, 0, 1, 3];
        let rank = super::field_rank_table(&order, 4);
        assert_eq!(rank, vec![1, 2, 0, 3]);
        let mut markers = vec![
            super::FieldMarker { list: vec![], block: 0, id: 1, start: true, instr: "A".into() },
            super::FieldMarker { list: vec![], block: 2, id: 2, start: false, instr: String::new() },
            super::FieldMarker { list: vec![], block: 1, id: 3, start: true, instr: "B".into() },
        ];
        markers.sort_by_key(|m| (m.list.clone(), rank.get(m.block).copied().unwrap_or(usize::MAX), m.id));
        assert_eq!(markers.iter().map(|m| m.id).collect::<Vec<_>>(), vec![2, 1, 3],
            "markers follow new block order: block 2, then 0, then 1");
    }

    #[test]
    fn bookmark_pairs_at_go_to_depth_skips_deep_endpoints() {
        // #10131 review 4903771197: Go To walks only to PARA_WALK_DEPTH (16). A bookmark end in
        // a depth-17 cell is invisible to it, so at Go To depth the start pairs with the later
        // shallow end instead. Comparing associations at both depths lets the move guard catch a
        // rebind that the full-depth view alone misses.
        use std::sync::Arc;
        let mut s = Session::new(wordcraft_doc::Document::new());
        s.run("document.setText", &json!({"text": "A\nA body\nB\nB body"})).unwrap();
        for block in [0usize, 2] {
            s.run("select.range", &json!({"anchor": {"block": block, "off": 0}, "focus": {"block": block, "off": 0}})).unwrap();
            s.run("para.heading1", &json!({})).unwrap();
        }
        let props = CharProps::default();
        // Start in A's heading; the shallow end lives in B's body (block 3) so that the deep
        // end below (inserted earlier in document order) is the one full-depth pairing sees.
        let head = s.doc.para_mut(StoryRef::Body, &Path::top(0)).unwrap();
        head.insert_object(head.len(), InlineObject::BookmarkStart { name: "X".into() }, &props).unwrap();
        let shallow = s.doc.para_mut(StoryRef::Body, &Path::top(3)).unwrap();
        shallow.insert_object(shallow.len(), InlineObject::BookmarkEnd { name: "X".into() }, &props).unwrap();
        // A deeper end between them: nest a table past PARA_WALK_DEPTH with an end X.
        let mut table = Table::new(1, 1, 100.0);
        if let Some(cell) = table.rows.get_mut(0).and_then(|r| r.cells.get_mut(0))
            && let Block::Para(p) = Arc::make_mut(&mut cell.blocks[0])
        {
            p.insert_object(p.len(), InlineObject::BookmarkEnd { name: "X".into() }, &props).unwrap();
        }
        for _ in 1..17 {
            let mut outer = Table::new(1, 1, 100.0);
            if let Some(cell) = outer.rows.get_mut(0).and_then(|r| r.cells.get_mut(0)) {
                cell.blocks.insert(0, Arc::new(Block::Table(table)));
            }
            table = outer;
        }
        s.doc.insert_block(StoryRef::Body, &Path::top(2), Block::Table(table)).unwrap();

        super::stamp_bookmark_ids(&mut s.doc);
        let full = super::bookmark_pairs(&s.doc, None);
        let goto = super::bookmark_pairs(&s.doc, Some(wordcraft_doc::PARA_WALK_DEPTH));
        // Full depth sees the deep end and pairs the start with it; Go To skips the deep cell and
        // pairs with the shallow end in A's body. The two views must differ for the guard to work.
        assert_ne!(full, goto, "the deep end must change the association only in the full-depth view");
        assert!(goto.iter().any(|(name, _, end)| name == "X" && end.starts_with("e")),
            "Go To still pairs the start with a shallow end X");
    }

    #[test]
    fn bookmark_pairs_maps_every_pending_start_to_the_next_matching_end() {
        // #10131 review 4903257512: Go To closes *every* pending same-named start with the next
        // matching end, so two starts may legitimately share one end. A FIFO `pop_front` mapped
        // only the first start and zipped the second onto a later end.
        let mut s = two_sections();
        let props = CharProps::default();
        let put = |s: &mut Session, block, mark: InlineObject| {
            let p = s.doc.para_mut(StoryRef::Body, &Path::top(block)).unwrap();
            let at = p.len();
            p.insert_object(at, mark, &props).unwrap();
        };
        put(&mut s, 0, InlineObject::BookmarkStart { name: "X".into() });
        put(&mut s, 1, InlineObject::BookmarkStart { name: "X".into() });
        put(&mut s, 1, InlineObject::BookmarkEnd { name: "X".into() });
        put(&mut s, 5, InlineObject::BookmarkEnd { name: "X".into() });

        super::stamp_bookmark_ids(&mut s.doc);
        let pairs = super::bookmark_pairs(&s.doc, None);
        assert_eq!(pairs.len(), 2, "both starts close with the first end; the trailing end is unpaired");
        assert_eq!(pairs[0].0, "X");
        assert_eq!(pairs[1].0, "X");
        assert_eq!(pairs[0].2, pairs[1].2, "the two starts share the same next end");
        assert_ne!(pairs[0].1, pairs[1].1, "the starts keep distinct identities");
    }

    #[test]
    fn moving_a_section_after_another_is_allowed_when_two_starts_share_an_end() {
        // #10131 review 4903257512: A holds Start X, Start X, End X and B holds a trailing End X.
        // Moving A after B leaves both starts resolving to A's original end, so the move is safe;
        // FIFO pairing reported a false rebind and rejected it.
        let mut s = two_sections();
        let props = CharProps::default();
        let put = |s: &mut Session, block, mark: InlineObject| {
            let p = s.doc.para_mut(StoryRef::Body, &Path::top(block)).unwrap();
            let at = p.len();
            p.insert_object(at, mark, &props).unwrap();
        };
        put(&mut s, 0, InlineObject::BookmarkStart { name: "X".into() });
        put(&mut s, 1, InlineObject::BookmarkStart { name: "X".into() });
        put(&mut s, 1, InlineObject::BookmarkEnd { name: "X".into() });
        put(&mut s, 5, InlineObject::BookmarkEnd { name: "X".into() });
        let before = texts(&s);
        assert!(s.run("nav.move", &json!({"path": [0]})).is_ok(),
            "both starts still reach their original next end after the move");
        assert_eq!(texts(&s).len(), before.len(), "the move preserves every paragraph");
    }

    #[test]
    fn moving_a_section_between_a_bookmarks_endpoints_is_refused() {
        let mut s = same_named_bookmarks_in_two_sections();
        let before = texts(&s);
        assert!(s.run("nav.move", &json!({"path": [4], "before": [1]})).is_err(),
            "A's start must keep resolving to A's original end");
        assert_eq!(texts(&s), before, "the refused move leaves the document untouched");
        assert!(s.run("nav.move", &json!({"path": [4], "before": [2]})).is_ok(),
            "moving B after A's complete pair stays allowed");
    }

    #[test]
    fn removing_a_deletion_locked_control_inside_a_section_is_refused() {
        let mut s = two_sections();
        let mut control = ContentControl::new(ControlKind::RichText);
        control.lock = ControlLock::SdtContentLocked;
        let props = CharProps::default();
        let start = s.doc.para_mut(StoryRef::Body, &Path::top(1)).unwrap();
        start.insert_object(start.len(), InlineObject::ControlStart { control: Box::new(control) }, &props).unwrap();
        let end = s.doc.para_mut(StoryRef::Body, &Path::top(3)).unwrap();
        end.insert_object(end.len(), InlineObject::ControlEnd, &props).unwrap();
        let before = texts(&s);
        s.clipboard_text = "keep".into();

        assert!(s.run("nav.remove", &json!({"path": [0]})).is_err(), "a locked whole control cannot be removed");
        assert!(s.run("nav.cut", &json!({"path": [0]})).is_err(), "cut must check before touching the clipboard");
        assert_eq!(texts(&s), before, "the document stayed unchanged");
        assert_eq!(s.clipboard_text, "keep", "a refused cut must not change the clipboard");
    }

    #[test]
    fn moving_a_section_that_splits_a_content_control_is_refused() {
        let mut s = two_sections();
        let props = CharProps::default();
        let start = s.doc.para_mut(StoryRef::Body, &Path::top(1)).unwrap();
        start.insert_object(start.len(), InlineObject::ControlStart { control: Box::default() }, &props).unwrap();
        let end = s.doc.para_mut(StoryRef::Body, &Path::top(4)).unwrap();
        end.insert_object(end.len(), InlineObject::ControlEnd, &props).unwrap();
        let before = texts(&s);

        assert!(s.run("nav.move", &json!({"path": [0], "before": [5]})).is_err());
        assert_eq!(texts(&s), before, "the move must be refused before draining the section");
    }

    #[test]
    fn cutting_a_final_heading_in_a_cell_adds_the_paragraph_inside_the_cell() {
        let mut table = Table::new(1, 1, 100.0);
        let cell = &mut table.rows[0].cells[0];
        // `Table::new` leaves one empty paragraph; start with exactly the two intended ones so
        // index 1 really is the heading and not the preceding paragraph.
        cell.blocks.clear();
        cell.blocks.push(std::sync::Arc::new(Block::Para(Paragraph::with_text("Intro", CharProps::default()))));
        cell.blocks.push(std::sync::Arc::new(Block::Para(Paragraph::with_text("Head", CharProps::default()))));
        let mut s = Session::new(wordcraft_doc::Document::new());
        s.doc.body.push(std::sync::Arc::new(Block::Table(table)));
        s.doc.body.push(std::sync::Arc::new(Block::Para(Paragraph::new())));
        let at = json!({"anchor": {"story": "body", "path": [1, 0, 0, 1], "off": 0}, "focus": {"story": "body", "path": [1, 0, 0, 1], "off": 0}});
        s.run("select.range", &at).unwrap();
        s.run("para.heading1", &json!({})).unwrap();

        s.run("nav.cut", &json!({"path": [1, 0, 0, 1]})).unwrap();
        assert_eq!(s.doc.body.len(), 3, "no blank paragraph may be added to the body");
        let cell = s.doc.body[1].as_table().unwrap().rows[0].cells[0].clone();
        assert_eq!(cell.blocks.len(), 2, "the cell keeps Intro and a new blank paragraph");
        assert!(matches!(&**cell.blocks.first().unwrap(), Block::Para(p) if p.text == "Intro"), "the preceding paragraph must survive");
        assert!(matches!(&**cell.blocks.last().unwrap(), Block::Para(p) if p.text.is_empty()));
    }

    #[test]
    fn moving_a_heading_away_from_a_table_keeps_a_final_paragraph() {
        let mut s = Session::new(wordcraft_doc::Document::new());
        s.run("document.setText", &json!({"text": "A\nB"})).unwrap();
        s.doc.insert_block(StoryRef::Body, &Path::top(1), Block::Table(Table::new(1, 1, 100.0))).unwrap();
        for i in [0usize, 2] {
            s.run("select.range", &json!({"anchor": {"block": i, "off": 0}, "focus": {"block": i, "off": 0}})).unwrap();
            s.run("para.heading1", &json!({})).unwrap();
        }
        assert!(matches!(&**s.doc.body.last().unwrap(), Block::Para(_)));

        s.run("nav.move", &json!({"path": [2], "before": [0]})).unwrap();
        assert!(
            matches!(&**s.doc.body.last().unwrap(), Block::Para(_)),
            "the body must still end in a paragraph after the table moves to the end"
        );
    }

    #[test]
    fn copying_a_section_ending_in_a_table_excludes_the_next_heading() {
        let mut s = Session::new(wordcraft_doc::Document::new());
        s.run("document.setText", &json!({"text": "A\nB"})).unwrap();
        s.doc.insert_block(StoryRef::Body, &Path::top(1), Block::Table(Table::new(1, 1, 100.0))).unwrap();
        for i in [0usize, 2] {
            s.run("select.range", &json!({"anchor": {"block": i, "off": 0}, "focus": {"block": i, "off": 0}})).unwrap();
            s.run("para.heading1", &json!({})).unwrap();
        }

        s.run("nav.select", &json!({"path": [0]})).unwrap();
        assert_ne!(s.sel.focus.path.0.first().copied(), Some(2), "the focus must not be the next heading");
        assert_eq!(s.sel.focus.path.0.first().copied(), Some(1), "the focus is inside the table");

        let copied = s.run("nav.copy", &json!({"path": [0]})).unwrap();
        assert!(!copied["text"].as_str().unwrap().contains('B'), "the following heading must not be copied");
    }

    #[test]
    fn a_whole_section_selection_drops_a_cell_selection_with_the_same_endpoints() {
        let mut table = Table::new(1, 1, 100.0);
        let cell = &mut table.rows[0].cells[0];
        cell.blocks.clear();
        cell.blocks.push(std::sync::Arc::new(Block::Para(Paragraph::with_text("Head", CharProps::default()))));
        cell.blocks.push(std::sync::Arc::new(Block::Para(Paragraph::with_text("body", CharProps::default()))));
        let mut s = Session::new(wordcraft_doc::Document::new());
        s.doc.body.push(std::sync::Arc::new(Block::Table(table)));
        s.doc.body.push(std::sync::Arc::new(Block::Para(Paragraph::new())));
        let head = json!({"story": "body", "path": [1, 0, 0, 0], "off": 0});
        s.run("select.range", &json!({"anchor": head.clone(), "focus": head})).unwrap();
        s.run("para.heading1", &json!({})).unwrap();
        let path = json!([1, 0, 0, 0]);

        // A whole cell's ends are exactly this section's ends: the stale CellRange would survive
        // `column::dispatch`'s "selection moved" check unless nav clears it itself.
        crate::cmd::table::select_range(&mut s, StoryRef::Body, &Path::top(1), (0, 0), (0, 0)).unwrap();
        let cell_sel = s.sel.clone();
        assert!(s.cell_range().is_some(), "the test must start from a cell selection");

        let selected = s.run("nav.select", &json!({"path": path.clone()})).unwrap();
        assert_eq!(selected["blocks"], json!(2));
        assert_eq!(s.sel, cell_sel, "the section's ends coincide with the cell selection's");
        assert!(s.cell_range().is_none(), "nav.select must drop the cell selection");
        assert!(!s.column_mode, "nav.select must also leave column mode");

        let copied = s.run("edit.copy", &json!({})).unwrap();
        let frag = s.clipboard.as_ref().expect("Copy after nav.select fills the clipboard");
        assert!(frag.blocks.iter().all(|b| matches!(b, Block::Para(_))), "copy section paragraphs, not the cell rectangle: {frag:?}");
        assert!(copied["text"].as_str().unwrap().contains("body"), "the section body must be copied");

        crate::cmd::table::select_range(&mut s, StoryRef::Body, &Path::top(1), (0, 0), (0, 0)).unwrap();
        s.run("nav.copy", &json!({"path": path})).unwrap();
        let frag = s.clipboard.as_ref().unwrap();
        assert!(
            frag.blocks.iter().all(|b| matches!(b, Block::Para(p) if p.text == "Head" || p.text == "body")),
            "nav.copy takes the section's paragraphs from inside the cell: {frag:?}"
        );
    }

    #[test]
    fn an_empty_numbered_heading_section_can_be_copied_and_cut() {
        let mut s = doc(&[("", Some(1)), ("Next", Some(1)), ("next text", None)]);
        s.run("caret.set", &json!({"pos": {"block": 0, "off": 0}})).unwrap();
        s.run("para.numbering", &json!({"kind": "outline"})).unwrap();
        let props = s.doc.para(StoryRef::Body, &Path::top(0)).unwrap().props.clone();
        assert!(props.numbering.is_some(), "the empty heading must be numbered");
        let at = json!({"path": [0]});

        let copied = s.run("nav.copy", &at).unwrap();
        let frag = s.clipboard.as_ref().expect("nav.copy fills the clipboard even for an empty heading");
        assert_eq!(frag.blocks.len(), 1, "the section is just the empty heading");
        let Some(Block::Para(p)) = frag.blocks.first() else { panic!("expected a paragraph: {frag:?}") };
        assert!(p.text.is_empty(), "the empty heading stays empty");
        assert_eq!(p.props, props, "the empty heading keeps its style and numbering");
        assert!(!copied["text"].as_str().unwrap().contains("Next"), "the next section must not be copied");
        assert!(s.sel.is_collapsed(), "an empty heading's section selection has one position");
        assert!(s.run("edit.copy", &json!({})).is_err(), "plain Copy at an empty caret stays disabled");

        let cut = s.run("nav.cut", &at).unwrap();
        assert_eq!(cut["blocks"], json!(1));
        assert_eq!(texts(&s), ["Next", "next text"], "cut removes the empty heading section");
        assert_eq!(levels(&s), [Some(1), None], "the following heading keeps its own level");
    }

    #[test]
    fn section_copy_keeps_a_real_empty_subheading_at_the_end() {
        let mut s = doc(&[("Parent", Some(1)), ("body", None), ("", Some(2)), ("Next", Some(1)), ("next", None)]);
        s.run("nav.copy", &json!({"path": [0]})).unwrap();
        let frag = s.clipboard.as_ref().expect("nav.copy fills the clipboard");
        assert_eq!(frag.blocks.len(), 3, "the empty subheading belongs to the copied section");
        let Some(Block::Para(last)) = frag.blocks.last() else { panic!("expected a final paragraph: {frag:?}") };
        assert!(last.text.is_empty(), "a real empty subheading must survive");
        assert!(!frag.trailing_endpoint_is_placeholder, "it is selected content, not a range endpoint");
    }

    #[test]
    fn section_copy_clears_a_pending_tracked_move() {
        let mut s = two_sections();
        s.pending_move = Some(crate::cmd::moves::PendingMove {
            rev: 1, text: "stale".into(), author: s.author.clone(),
        });
        s.run("nav.copy", &json!({"path": [0]})).unwrap();
        assert!(s.pending_move.is_none(), "a replacement clipboard must not keep a stale move");
    }

    #[test]
    fn section_edits_clear_a_pending_caret_format() {
        // Every command below installs a new caret. Pending formatting and the old vertical goal
        // must not follow it into an unrelated paragraph on the next keystroke or Up/Down
        // (#10131 reviews).
        let cases = [
            ("nav.promote", json!({"path": [2]})),
            ("nav.demote", json!({"path": [2]})),
            ("nav.remove", json!({"path": [2]})),
            ("nav.move", json!({"path": [4], "before": [0]})),
        ];
        for (cmd, params) in cases {
            let mut s = two_sections();
            s.pending = Some(CharProps::default());
            s.goal_x = Some(320.0);
            s.run(cmd, &params).unwrap();
            assert!(s.pending.is_none(), "{cmd} must clear pending formatting with its new caret");
            assert_eq!(s.goal_x, None, "{cmd} must clear the old vertical goal with its new caret");
        }

        // A no-op move does not install a caret, so it has no reason to discard pending state.
        let mut s = two_sections();
        s.pending = Some(CharProps::default());
        s.goal_x = Some(320.0);
        let r = s.run("nav.move", &json!({"path": [0], "before": [2]})).unwrap();
        assert_eq!(r["moved"], json!(0));
        assert!(s.pending.is_some(), "a no-op move leaves the caret and its pending format alone");
        assert_eq!(s.goal_x, Some(320.0), "a no-op move leaves the vertical goal alone");
    }

    #[test]
    fn section_commands_leave_equation_editing() {
        for (cmd, params) in [
            ("nav.select", json!({"path": [0]})),
            ("nav.demote", json!({"path": [2]})),
        ] {
            let mut s = two_sections();
            // A fabricated MathEdit over plain text would be cleared by `clamp_selection`
            // regardless of this PR's explicit exit, so the test would pass with the fix removed.
            s.sel = Selection::caret(wordcraft_doc::Pos {
                story: StoryRef::Body,
                path: Path::top(1),
                off: 0,
            });
            s.run("insert.equation", &json!({"linear": "x", "edit": true})).unwrap();
            assert!(s.math.is_some(), "a real equation editing session must be active");
            s.run(cmd, &params).unwrap();
            assert!(s.math.is_none(), "{cmd} must leave equation editing when it installs a section selection");
        }
    }

    #[test]
    fn nav_move_rejects_a_stale_explicit_destination() {
        let mut s = two_sections();
        let err = s.run("nav.move", &json!({"path": [0], "before": [999]})).unwrap_err().to_string();
        assert!(err.contains("not a block"), "{err}");
    }

    fn doc(lines: &[(&str, Option<u8>)]) -> Session {
        let mut s = Session::new(wordcraft_doc::Document::new());
        let text = lines.iter().map(|(t, _)| *t).collect::<Vec<_>>().join("\n");
        s.run("document.setText", &json!({"text": text})).unwrap();
        for (i, (_, l)) in lines.iter().enumerate() {
            if let Some(n) = l {
                s.run("select.range", &json!({"anchor": {"block": i, "off": 0}, "focus": {"block": i, "off": 0}})).unwrap();
                let cmd = format!("para.heading{n}");
                s.run(&cmd, &json!({})).unwrap();
            }
        }
        s
    }

    fn two_sections() -> Session {
        doc(&[("One", Some(1)), ("one text", None), ("One A", Some(2)), ("one a text", None), ("Two", Some(1)), ("two text", None)])
    }

    fn texts(s: &Session) -> Vec<String> {
        s.doc.para_paths(StoryRef::Body).into_iter().filter_map(|p| s.doc.para(StoryRef::Body, &p).map(|p| p.text.clone())).collect()
    }

    fn levels(s: &Session) -> Vec<Option<u8>> {
        (0..s.doc.para_paths(StoryRef::Body).len()).map(|i| level(s, &Path::top(i))).collect()
    }

    #[test]
    fn promote_and_demote_a_heading() {
        let mut s = two_sections();
        s.run("nav.promote", &json!({"path": [2]})).unwrap();
        assert_eq!(levels(&s), [Some(1), None, Some(1), None, Some(1), None]);
        s.run("nav.demote", &json!({"path": [2]})).unwrap();
        assert_eq!(levels(&s), [Some(1), None, Some(2), None, Some(1), None]);
        assert!(
            s.run("nav.promote", &json!({"path": [0]})).is_err(),
            "a section already at level 1 must not flatten its children into siblings"
        );
        assert_eq!(levels(&s), [Some(1), None, Some(2), None, Some(1), None]);
    }

    #[test]
    fn demoting_a_section_also_moves_headings_inside_table_cells() {
        let mut s = Session::new(wordcraft_doc::Document::new());
        s.run("document.setText", &json!({"text": "A\nNext"})).unwrap();
        let mut table = Table::new(1, 1, 100.0);
        let cell = &mut table.rows[0].cells[0];
        cell.blocks.clear();
        cell.blocks.push(std::sync::Arc::new(Block::Para(Paragraph::with_text("B", CharProps::default()))));
        s.doc.insert_block(StoryRef::Body, &Path::top(1), Block::Table(table)).unwrap();
        for i in [0usize, 2] {
            s.run("select.range", &json!({"anchor": {"block": i, "off": 0}, "focus": {"block": i, "off": 0}})).unwrap();
            s.run("para.heading1", &json!({})).unwrap();
        }
        let cell_at = json!({"story": "body", "path": [1, 0, 0, 0], "off": 0});
        s.run("select.range", &json!({"anchor": cell_at, "focus": cell_at})).unwrap();
        s.run("para.heading2", &json!({})).unwrap();

        s.run("nav.demote", &json!({"path": [0]})).unwrap();
        assert_eq!(level(&s, &Path::top(0)), Some(2));
        assert_eq!(level(&s, &Path(vec![1, 0, 0, 0])), Some(3), "the cell heading is a child of A");
        assert_eq!(level(&s, &Path::top(2)), Some(1), "the next section is untouched");
    }

    #[test]
    fn promoting_a_section_moves_all_of_its_headings_together() {
        let mut s = doc(&[
            ("Top", Some(1)),
            ("A", Some(2)),
            ("a text", None),
            ("A A", Some(3)),
            ("aa text", None),
            ("B", Some(2)),
        ]);
        s.run("nav.promote", &json!({"path": [1]})).unwrap();
        assert_eq!(
            levels(&s),
            [Some(1), Some(1), None, Some(2), None, Some(2)],
            "the level-3 child must follow its level-2 parent"
        );
    }

    #[test]
    fn deleting_a_heading_takes_its_section() {
        let mut s = two_sections();
        s.run("nav.remove", &json!({"path": [0]})).unwrap();
        assert_eq!(texts(&s), ["Two", "two text"]);
    }

    #[test]
    fn deleting_a_final_heading_section_ending_in_a_table_adds_no_blank_paragraph() {
        // #10131 review finding 4901301219: Intro → H1 → Table → Tail. Deleting the final H1
        // section used to remove blocks one by one; the table was temporarily last so a blank
        // terminator was inserted and survived, leaving Intro plus a stray empty paragraph.
        let mut s = Session::new(wordcraft_doc::Document::new());
        s.run("document.setText", &json!({"text": "Intro\nH1\nTail"})).unwrap();
        s.doc.insert_block(StoryRef::Body, &Path::top(2), Block::Table(Table::new(1, 1, 100.0))).unwrap();
        s.run("select.range", &json!({"anchor": {"block": 1, "off": 0}, "focus": {"block": 1, "off": 0}})).unwrap();
        s.run("para.heading1", &json!({})).unwrap();
        // Intro[0] H1[1] Table[2] Tail[3]; the H1 section is blocks 1..end (through Tail).
        s.run("nav.remove", &json!({"path": [1]})).unwrap();
        assert_eq!(texts(&s), ["Intro"], "a surviving plain paragraph needs no extra terminator");
    }

    #[test]
    fn selecting_copying_and_cutting_a_whole_section() {
        let mut s = two_sections();
        let sel = s.run("nav.select", &json!({"path": [0]})).unwrap();
        assert_eq!(sel["blocks"], json!(4));
        assert_eq!(
            s.sel.ordered(),
            (wordcraft_doc::Pos::body(0, 0), wordcraft_doc::Pos::body(3, 10)),
            "the selection must stop at this section's last paragraph, not at the next heading"
        );

        let copied = s.run("nav.copy", &json!({"path": [0]})).unwrap();
        let text = copied["text"].as_str().unwrap();
        assert!(text.contains("One A"), "the child heading must be copied: {text:?}");
        assert!(!text.contains("Two"), "the next section must not be copied: {text:?}");

        let cut = s.run("nav.cut", &json!({"path": [0]})).unwrap();
        assert!(cut["text"].as_str().unwrap().contains("One A"));
        assert_eq!(texts(&s), ["Two", "two text"], "cut removes the whole section");
    }

    #[test]
    fn copying_and_cutting_the_last_section_reaches_the_end() {
        let mut s = two_sections();
        let copied = s.run("nav.copy", &json!({"path": [4]})).unwrap();
        assert_eq!(copied["blocks"], json!(2));
        let text = copied["text"].as_str().unwrap();
        assert!(text.contains("Two"), "the last section must be copied: {text:?}");
        assert!(!text.contains("One"), "earlier sections must not be copied: {text:?}");

        s.run("nav.cut", &json!({"path": [4]})).unwrap();
        // Like Word, cutting through the end of the story leaves its final paragraph mark behind.
        assert_eq!(texts(&s), ["One", "one text", "One A", "one a text", ""]);
    }

    #[test]
    fn section_commands_use_the_caret_without_a_path() {
        let mut s = two_sections();
        s.run("caret.set", &json!({"pos": {"block": 2, "off": 1}})).unwrap();
        let sel = s.run("nav.select", &json!({})).unwrap();
        assert_eq!(sel["path"], json!([2]));
        assert_eq!(s.sel.ordered(), (wordcraft_doc::Pos::body(2, 0), wordcraft_doc::Pos::body(3, 10)));
    }

    #[test]
    fn a_section_is_dragged_with_everything_under_it() {
        let mut s = two_sections();
        s.run("nav.move", &json!({"path": [4], "before": [0]})).unwrap();
        assert_eq!(texts(&s), ["Two", "two text", "One", "one text", "One A", "one a text"]);
        assert_eq!(levels(&s), [Some(1), None, Some(1), None, Some(2), None]);
        s.run("nav.move", &json!({"path": [0]})).unwrap();
        assert_eq!(texts(&s), ["One", "one text", "One A", "one a text", "Two", "two text"]);
        let same = s.run("nav.move", &json!({"path": [0], "before": [2]})).unwrap();
        assert_eq!(same["moved"], json!(0));
    }

    #[test]
    fn commands_read_the_caret_when_given_no_path() {
        let mut s = two_sections();
        s.run("caret.set", &json!({"pos": {"block": 4, "off": 2}})).unwrap();
        s.run("nav.demote", &json!({})).unwrap();
        assert_eq!(levels(&s)[4], Some(2));
        let err = s.run("nav.demote", &json!({"path": [1]})).unwrap_err();
        assert!(format!("{err}").contains("not a heading"), "{err}");
    }
    #[test]
    fn directly_numbered_heading_uses_existing_styles_and_moves_list_level() {
        // Direct numbering has no style-linked list to fall back on. The heading still has to
        // take the document's existing Heading2 style (not a newly added one) and move its NumRef
        // level, so a manually applied multilevel list stays in sync with the outline level.
        let mut s = two_sections();
        s.run("caret.set", &json!({"pos": {"block": 4, "off": 0}})).unwrap();
        s.run("para.numbering", &json!({"kind": "outline"})).unwrap();
        let before_num = s.doc.para(StoryRef::Body, &Path::top(4)).unwrap().props.numbering;
        let styles_before: Vec<String> = s.doc.styles.styles.iter().map(|st| st.id.clone()).collect();
        assert!(before_num.is_some(), "the heading must be numbered for this test");

        s.run("nav.demote", &json!({"path": [4]})).unwrap();
        let after = s.doc.para(StoryRef::Body, &Path::top(4)).unwrap();
        assert_eq!(after.props.style.as_deref(), Some("Heading2"), "reuse the document's Heading2");
        let n = after.props.numbering.expect("numbering must survive");
        assert_eq!(n.num, before_num.unwrap().num, "list num id must not change");
        assert_eq!(n.level, 1, "demoted one list level down from 0");

        s.run("nav.promote", &json!({"path": [4]})).unwrap();
        let back = s.doc.para(StoryRef::Body, &Path::top(4)).unwrap();
        assert_eq!(back.props.style.as_deref(), Some("Heading1"));
        assert_eq!(back.props.numbering.unwrap().level, 0);
        let styles_after: Vec<String> = s.doc.styles.styles.iter().map(|st| st.id.clone()).collect();
        assert_eq!(styles_after, styles_before, "no style was added");
    }

    #[test]
    fn demoting_refuses_when_the_list_has_no_target_level() {
        let mut s = two_sections();
        s.run("caret.set", &json!({"pos": {"block": 4, "off": 0}})).unwrap();
        s.run("para.numbering", &json!({"kind": "outline"})).unwrap();
        let before = texts(&s);
        let num = s.doc.para(StoryRef::Body, &Path::top(4)).unwrap().props.numbering.unwrap().num;
        let abstract_id = s.doc.numbering.nums.iter().find(|n| n.id == num).unwrap().abstract_id;
        let numbering = std::sync::Arc::make_mut(&mut s.doc.numbering);
        numbering.abstracts.iter_mut().find(|a| a.id == abstract_id).unwrap().levels.truncate(1);

        let err = s.run("nav.demote", &json!({"path": [4]})).unwrap_err().to_string();
        assert!(err.contains("list level"), "{err}");
        assert_eq!(texts(&s), before, "the heading must keep its visible number");
    }

    #[test]
    fn demoting_a_section_preflights_numbering_for_every_heading() {
        // The first heading can demote to list level 1, but the second one would need level 2,
        // which this list does not define. The whole section must stay unchanged (#10131 review).
        let mut s = two_sections();
        let mut numbering = wordcraft_doc::Numbering::default();
        let num = numbering.add_list(wordcraft_doc::ListKind::Numbered);
        for a in &mut numbering.abstracts {
            a.levels.truncate(2);
        }
        s.doc.numbering = std::sync::Arc::new(numbering);
        for (block, level) in [(0usize, 0u8), (2usize, 1u8)] {
            s.doc.para_mut(StoryRef::Body, &Path::top(block)).unwrap().props.numbering = Some(NumRef { num, level });
        }
        s.touch();
        let before = levels(&s);

        // #10131 review Nitpick: call `step` directly instead of `Session::run`, so the
        // dispatcher's rollback cannot hide an edit made before the preflight refuses.
        let err = super::step(&mut s, &json!({"path": [0]}), false).unwrap_err().to_string();
        assert!(err.contains("list level"), "{err}");
        assert_eq!(levels(&s), before, "no heading may be shifted before the whole section passes preflight");
    }

    #[test]
    fn moving_a_section_with_a_page_section_break_is_refused() {
        let mut s = doc(&[
            ("A", Some(1)),
            ("a text", None),
            ("B", Some(1)),
            ("b text", None),
            ("C", Some(1)),
            ("c text", None),
        ]);
        // B's closing section break lives on its final paragraph, as in a landscape section.
        s.doc.para_mut(StoryRef::Body, &Path::top(3)).unwrap().section = Some(Box::new(SectionProps::default()));
        let before = texts(&s);

        let err = s.run("nav.move", &json!({"path": [2], "before": [0]})).unwrap_err().to_string();
        assert!(err.contains("section break"), "{err}");
        assert_eq!(texts(&s), before, "no block moved before the refusal");
    }

    #[test]
    fn moving_a_section_to_itself_with_a_page_section_break_is_a_noop() {
        let mut s = doc(&[
            ("A", Some(1)),
            ("a text", None),
            ("B", Some(1)),
            ("b text", None),
            ("C", Some(1)),
            ("c text", None),
        ]);
        s.doc.para_mut(StoryRef::Body, &Path::top(3)).unwrap().section = Some(Box::new(SectionProps::default()));
        let before = texts(&s);

        let r = s.run("nav.move", &json!({"path": [2], "before": [2]})).unwrap();
        assert_eq!(r["moved"], json!(0), "{r}");
        assert_eq!(texts(&s), before, "a no-op must not be blocked by the section break");
    }

    #[test]
    fn deleting_a_section_absorbs_its_page_section_break_into_the_following_section() {
        // eliets2 review `nav.rs:718`: B's closing break holds the header reference that C
        // inherits. The cut path calls remove_section_break before draining; Delete Section did
        // not, so deleting B dropped C's header reference with the break.
        let mut s = doc(&[
            ("A", Some(1)), ("a text", None),
            ("B", Some(1)), ("b text", None),
            ("C", Some(1)), ("c text", None),
        ]);
        let mut bsec = SectionProps::default();
        bsec.headers.default = Some(42);
        s.doc.para_mut(StoryRef::Body, &Path::top(3)).unwrap().section = Some(Box::new(bsec));
        s.run("nav.remove", &json!({"path": [2]})).unwrap();
        assert_eq!(s.doc.last_section.headers.default, Some(42), "the surviving section keeps B's header reference");
    }

    #[test]
    fn demoting_a_section_shifts_every_subheading_with_it() {
        let mut s = doc(&[
            ("One", Some(1)),
            ("one text", None),
            ("One A", Some(2)),
            ("one a text", None),
            ("One A a", Some(3)),
            ("one a a text", None),
            ("One B", Some(2)),
            ("one b text", None),
            ("Two", Some(1)),
            ("two text", None),
        ]);
        s.run("nav.demote", &json!({"path": [0]})).unwrap();
        assert_eq!(
            levels(&s),
            [Some(2), None, Some(3), None, Some(4), None, Some(3), None, Some(1), None],
            "every heading in the section moves; the following section stays"
        );
        s.run("nav.promote", &json!({"path": [2]})).unwrap();
        assert_eq!(levels(&s)[2], Some(2));
        assert_eq!(levels(&s)[4], Some(3), "the child of the section moves with it");
        assert_eq!(levels(&s)[6], Some(3), "a sibling outside the section does not move");
    }

    /// A DOCX where Chinese heading styles are linked to one multilevel list, the way Word's
    /// "multilevel list linked to heading styles" is saved. The paragraphs themselves carry no
    /// `numPr`; the number comes from the style.
    fn chinese_numbered_headings() -> Session {
        const W: &str = r#"xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main""#;
        const RELS: &str = r#"xmlns="http://schemas.openxmlformats.org/package/2006/relationships""#;
        const TYPE: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
        let style = |id: &str, n: u8| {
            let lvl = n - 1;
            format!(
                r#"<w:style w:type="paragraph" w:styleId="{id}"><w:name w:val="标题 {n}"/><w:basedOn w:val="Normal"/><w:pPr><w:outlineLvl w:val="{lvl}"/><w:numPr><w:ilvl w:val="{lvl}"/><w:numId w:val="1"/></w:numPr></w:pPr></w:style>"#
            )
        };
        let styles = format!(
            r#"<w:styles {W}><w:style w:type="paragraph" w:default="1" w:styleId="Normal"><w:name w:val="Normal"/></w:style>{}{}{}{}</w:styles>"#,
            style("1", 1),
            style("2", 2),
            style("3", 3),
            style("4", 4)
        );
        let lvl = |i: u8| {
            format!(
                r#"<w:lvl w:ilvl="{i}"><w:start w:val="1"/><w:numFmt w:val="decimal"/><w:lvlText w:val="%1."/><w:pPr><w:ind w:left="{}" w:hanging="360"/></w:pPr></w:lvl>"#,
                360 * (u16::from(i) + 1)
            )
        };
        let numbering = format!(
            r#"<w:numbering {W}><w:abstractNum w:abstractNumId="0">{}{}{}{}</w:abstractNum><w:num w:numId="1"><w:abstractNumId w:val="0"/></w:num></w:numbering>"#,
            lvl(0),
            lvl(1),
            lvl(2),
            lvl(3)
        );
        let p = |st: &str, text: &str| format!(r#"<w:p><w:pPr><w:pStyle w:val="{st}"/></w:pPr><w:r><w:t>{text}</w:t></w:r></w:p>"#);
        let body = [
            p("1", "一"),
            p("2", "二"),
            p("3", "三"),
            r#"<w:p><w:r><w:t>正文</w:t></w:r></w:p>"#.to_string(),
            p("2", "四"),
            p("1", "五"),
        ]
        .concat();
        let document = format!(r#"<w:document {W}><w:body>{body}</w:body></w:document>"#);
        let rel = |id: &str, kind: &str, target: &str| {
            format!(r#"<Relationship Id="{id}" Type="{TYPE}/{kind}" Target="{target}"/>"#)
        };
        let main = format!("<Relationships {RELS}>{}</Relationships>", rel("rId1", "officeDocument", "word/document.xml"));
        let doc_rels = format!(
            "<Relationships {RELS}>{}{}</Relationships>",
            rel("rId1", "styles", "styles.xml"),
            rel("rId2", "numbering", "numbering.xml")
        );
        let ct = r#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/><Override PartName="/word/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.styles+xml"/><Override PartName="/word/numbering.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.numbering+xml"/></Types>"#;
        let mut z = craft_zip::Writer::new();
        for (name, data) in [
            ("[Content_Types].xml", ct),
            ("_rels/.rels", main.as_str()),
            ("word/_rels/document.xml.rels", doc_rels.as_str()),
            ("word/document.xml", document.as_str()),
            ("word/styles.xml", styles.as_str()),
            ("word/numbering.xml", numbering.as_str()),
        ] {
            z.add(name, data.as_bytes(), craft_zip::Compression::Stored).unwrap();
        }
        Session::new(crate::io::open_bytes("chinese.docx", &z.finish().unwrap()).unwrap())
    }

    fn style_ids(s: &Session) -> Vec<Option<String>> {
        s.doc
            .body
            .iter()
            .filter_map(|b| b.as_para())
            .map(|p| p.props.style.clone())
            .collect()
    }

    fn list_levels(s: &Session) -> Vec<Option<u8>> {
        s.doc
            .body
            .iter()
            .filter_map(|b| b.as_para())
            .map(|p| s.doc.styles.resolve_para(&p.props).numbering.filter(|n| n.num != 0).map(|n| n.level))
            .collect()
    }

    #[test]
    fn linked_chinese_heading_styles_move_with_their_automatic_numbers() {
        let mut s = chinese_numbered_headings();
        let styles_before: Vec<String> = s.doc.styles.styles.iter().map(|st| st.id.clone()).collect();
        assert_eq!(style_ids(&s), [Some("1".into()), Some("2".into()), Some("3".into()), None, Some("2".into()), Some("1".into())]);
        assert_eq!(list_levels(&s), [Some(0), Some(1), Some(2), None, Some(1), Some(0)]);

        // "二" (Heading 2) takes its child "三" with it. Both take the document's existing styles
        // and the list levels linked to those styles; no Heading3/Heading4 style is synthesized.
        let result = s.run("nav.demote", &json!({"path": [1]})).unwrap();
        assert_eq!(result["changed"].as_array().unwrap().len(), 2);
        assert_eq!(style_ids(&s), [Some("1".into()), Some("3".into()), Some("4".into()), None, Some("2".into()), Some("1".into())]);
        assert_eq!(list_levels(&s), [Some(0), Some(2), Some(3), None, Some(1), Some(0)]);
        let styles_after: Vec<String> = s.doc.styles.styles.iter().map(|st| st.id.clone()).collect();
        assert_eq!(styles_after, styles_before, "升降级不能新建样式");

        s.run("nav.promote", &json!({"path": [1]})).unwrap();
        assert_eq!(style_ids(&s)[1], Some("2".into()));
        assert_eq!(style_ids(&s)[2], Some("3".into()));
        assert_eq!(list_levels(&s), [Some(0), Some(1), Some(2), None, Some(1), Some(0)]);
    }

    #[test]
    fn cutting_a_section_keeps_the_following_heading_style() {
        let mut s = doc(&[("One", Some(2)), ("one text", None), ("Top", Some(1)), ("top text", None)]);
        s.run("nav.cut", &json!({"path": [0]})).unwrap();
        assert_eq!(texts(&s), ["Top", "top text"]);
        // The following section was a Heading 1 before the cut; it must not inherit the cut
        // section's Heading 2 through delete_range's merge.
        assert_eq!(s.doc.para(StoryRef::Body, &Path::top(0)).unwrap().props.style.as_deref(), Some("Heading1"));
        assert_eq!(levels(&s)[0], Some(1));
    }

    #[test]
    fn pasting_a_section_into_body_keeps_heading_styles() {
        let mut s = doc(&[("One", Some(2)), ("one text", None), ("Top", Some(1)), ("top text", None)]);
        s.run("nav.copy", &json!({"path": [0]})).unwrap();
        // Paste the section inside a plain body paragraph that carries an explicit Normal style.
        s.run("caret.set", &json!({"pos": {"block": 3, "off": 0}})).unwrap();
        s.run("para.normal", &json!({})).unwrap();
        assert_eq!(s.doc.para(StoryRef::Body, &Path::top(3)).unwrap().props.style.as_deref(), Some("Normal"));
        s.run("edit.paste", &json!({})).unwrap();
        let idx = texts(&s).iter().rposition(|t| t == "One").expect("the pasted heading");
        let p = Path::top(idx);
        assert_eq!(s.doc.para(StoryRef::Body, &p).unwrap().props.style.as_deref(), Some("Heading2"));
        assert_eq!(level(&s, &p), Some(2));
    }

    #[test]
    fn copying_and_pasting_a_section_does_not_add_an_empty_heading() {
        let mut s = doc(&[("One", Some(2)), ("one text", None), ("Top", Some(1)), ("top text", None)]);
        s.run("nav.copy", &json!({"path": [0]})).unwrap();
        let frag = s.clipboard.as_ref().expect("nav.copy must fill the session clipboard");
        assert_eq!(frag.blocks.len(), 2, "the fragment must contain only this section's paragraphs");
        assert!(
            !frag.blocks.iter().any(|b| matches!(b, Block::Para(p) if p.text.is_empty())),
            "the next heading must not be copied as an empty paragraph: {frag:?}"
        );

        s.run("caret.set", &json!({"pos": {"block": 3, "off": 0}})).unwrap();
        s.run("edit.paste", &json!({})).unwrap();
        assert_eq!(texts(&s), ["One", "one text", "Top", "One", "one text", "top text"]);
        for (i, p) in s.doc.para_paths(StoryRef::Body).into_iter().enumerate() {
            let para = s.doc.para(StoryRef::Body, &p).unwrap();
            assert!(
                !para.text.is_empty() || level(&s, &p).is_none(),
                "paragraph {i} is an empty heading left by the paste: {:?}",
                texts(&s)
            );
        }
    }

    #[test]
    fn shortcut_copy_after_select_section_does_not_add_an_empty_heading() {
        let mut s = doc(&[("One", Some(2)), ("one text", None), ("Top", Some(1)), ("top text", None)]);
        s.run("nav.select", &json!({"path": [0]})).unwrap();
        s.run("edit.copy", &json!({})).unwrap();
        let frag = s.clipboard.as_ref().expect("Command+C after nav.select must fill the clipboard");
        assert_eq!(frag.blocks.len(), 2, "the clipboard must contain only this section's paragraphs");
        assert!(
            !frag.blocks.iter().any(|b| matches!(b, Block::Para(p) if p.text.is_empty())),
            "the next heading must not be copied as an empty paragraph: {frag:?}"
        );

        s.run("caret.set", &json!({"pos": {"block": 3, "off": 0}})).unwrap();
        s.run("edit.paste", &json!({})).unwrap();
        assert_eq!(texts(&s), ["One", "one text", "Top", "One", "one text", "top text"]);
        for (i, p) in s.doc.para_paths(StoryRef::Body).into_iter().enumerate() {
            let para = s.doc.para(StoryRef::Body, &p).unwrap();
            assert!(
                !para.text.is_empty() || level(&s, &p).is_none(),
                "paragraph {i} is an empty heading left by the paste: {:?}",
                texts(&s)
            );
        }
    }

    #[test]
    fn pasting_a_section_at_a_heading_start_keeps_both_levels() {
        let mut s = doc(&[("One", Some(2)), ("one text", None), ("Top", Some(1)), ("top text", None)]);
        s.run("nav.copy", &json!({"path": [0]})).unwrap();
        s.run("caret.set", &json!({"pos": {"block": 2, "off": 0}})).unwrap();
        s.run("edit.paste", &json!({})).unwrap();
        let list = texts(&s);
        let pasted = Path::top(list.iter().rposition(|t| t == "One").expect("the pasted heading"));
        let target = Path::top(list.iter().position(|t| t == "Top").expect("the target heading"));
        assert_eq!(s.doc.para(StoryRef::Body, &pasted).unwrap().props.style.as_deref(), Some("Heading2"));
        assert_eq!(level(&s, &pasted), Some(2));
        assert_eq!(s.doc.para(StoryRef::Body, &target).unwrap().props.style.as_deref(), Some("Heading1"));
        assert_eq!(level(&s, &target), Some(1));
    }

    #[test]
    fn pasting_into_a_heading_middle_splits_and_preserves_styles() {
        let mut s = doc(&[("One", Some(2)), ("Top", Some(1)), ("tail", None)]);
        s.run("select.range", &json!({"anchor": {"block": 0, "off": 0}, "focus": {"block": 0, "off": 3}})).unwrap();
        s.run("edit.copy", &json!({})).unwrap();
        s.run("caret.set", &json!({"pos": {"block": 1, "off": 1}})).unwrap();
        s.run("edit.paste", &json!({})).unwrap();
        assert_eq!(texts(&s), ["One", "T", "One", "op", "tail"]);
        for (i, style, lv) in [(1, "Heading1", 1), (2, "Heading2", 2), (3, "Heading1", 1)] {
            let p = Path::top(i);
            assert_eq!(s.doc.para(StoryRef::Body, &p).unwrap().props.style.as_deref(), Some(style));
            assert_eq!(level(&s, &p), Some(lv));
        }
    }

    #[test]
    fn toc_named_heading_style_is_not_used_for_navigation() {
        let mut s = two_sections();
        std::sync::Arc::make_mut(&mut s.doc.styles).upsert(Style {
            id: "TOCHeading2".into(),
            name: "Heading 2".into(),
            kind: wordcraft_doc::StyleKind::Paragraph,
            para: wordcraft_doc::props::ParaProps { outline_level: Some(1), ..Default::default() },
            priority: Some(0),
            ..Default::default()
        });
        assert_ne!(super::heading_style_id(&s, 2).as_deref(), Some("TOCHeading2"), "a TOC style is not a navigation heading");
    }

    #[test]
    fn a_custom_style_with_目录_in_its_name_is_still_a_section_boundary() {
        let mut s = two_sections();
        // A custom heading style whose display name merely contains 目录 must stay a boundary;
        // only the built-in localized TOC names are TOC entries.
        std::sync::Arc::make_mut(&mut s.doc.styles).upsert(Style {
            id: "ProductCatalog".into(),
            name: "产品目录".into(),
            kind: wordcraft_doc::StyleKind::Paragraph,
            para: wordcraft_doc::props::ParaProps { outline_level: Some(0), ..Default::default() },
            priority: Some(0),
            ..Default::default()
        });
        s.doc.para_mut(StoryRef::Body, &Path::top(0)).unwrap().props.style = Some("ProductCatalog".into());
        assert!(!super::is_toc_style(&s, "ProductCatalog"), "产品目录 is not a built-in TOC style");
        assert_eq!(super::level(&s, &Path::top(0)), Some(1), "产品目录 stays a level-1 section boundary");

        // The built-in localized names are still recognized as TOC and excluded from navigation.
        std::sync::Arc::make_mut(&mut s.doc.styles).upsert(Style {
            id: "LocalToc1".into(),
            name: "目录 1".into(),
            kind: wordcraft_doc::StyleKind::Paragraph,
            para: wordcraft_doc::props::ParaProps { outline_level: Some(0), ..Default::default() },
            priority: Some(0),
            ..Default::default()
        });
        assert!(super::is_toc_style(&s, "LocalToc1"), "目录 1 is the built-in TOC style");

        // #10131 review 4918756154: only a single digit 1..9 after 目录 is the built-in name.
        // `目录 2026` is a custom heading and must stay a section boundary, and 目录 0 is not built-in.
        std::sync::Arc::make_mut(&mut s.doc.styles).upsert(Style {
            id: "YearCatalog".into(),
            name: "目录 2026".into(),
            kind: wordcraft_doc::StyleKind::Paragraph,
            para: wordcraft_doc::props::ParaProps { outline_level: Some(0), ..Default::default() },
            priority: Some(0),
            ..Default::default()
        });
        assert!(!super::is_toc_style(&s, "YearCatalog"),
            "目录 2026 is a custom style, not a built-in TOC name");
        assert_eq!(super::level(&s, &Path::top(0)), Some(1), "目录 2026 stays a section boundary");
    }

    #[test]
    fn a_custom_style_named_tocqueville_is_still_a_section_boundary() {
        // #10131 review: a display name that only starts with `toc` is not a built-in TOC name.
        // `Tocqueville` must stay an ordinary heading and a section boundary.
        let mut s = two_sections();
        std::sync::Arc::make_mut(&mut s.doc.styles).upsert(Style {
            id: "ProductCatalog".into(),
            name: "Tocqueville".into(),
            kind: wordcraft_doc::StyleKind::Paragraph,
            para: wordcraft_doc::props::ParaProps { outline_level: Some(0), ..Default::default() },
            priority: Some(0),
            ..Default::default()
        });
        s.doc.para_mut(StoryRef::Body, &Path::top(0)).unwrap().props.style = Some("ProductCatalog".into());
        assert!(!super::is_toc_style(&s, "ProductCatalog"), "Tocqueville is a custom style, not a TOC style");
        assert_eq!(super::level(&s, &Path::top(0)), Some(1), "Tocqueville stays a section boundary");

        // The complete built-in English TOC names are still recognised as TOC and excluded.
        for (id, name) in [("RealToc1", "TOC 1"), ("RealToc9", "TOC 9"), ("RealTocHeading", "TOC Heading")] {
            std::sync::Arc::make_mut(&mut s.doc.styles).upsert(Style {
                id: id.into(),
                name: name.into(),
                kind: wordcraft_doc::StyleKind::Paragraph,
                para: wordcraft_doc::props::ParaProps { outline_level: Some(0), ..Default::default() },
                priority: Some(0),
                ..Default::default()
            });
            assert!(super::is_toc_style(&s, id), "{name} is a built-in TOC name");
        }
    }

    #[test]
    fn moving_a_section_with_a_deletion_locked_control_is_refused() {
        let mut s = two_sections();
        let mut control = ContentControl::new(ControlKind::RichText);
        control.lock = ControlLock::SdtContentLocked;
        let props = CharProps::default();
        let start = s.doc.para_mut(StoryRef::Body, &Path::top(1)).unwrap();
        start.insert_object(start.len(), InlineObject::ControlStart { control: Box::new(control) }, &props).unwrap();
        let end = s.doc.para_mut(StoryRef::Body, &Path::top(2)).unwrap();
        end.insert_object(end.len(), InlineObject::ControlEnd, &props).unwrap();
        let before = texts(&s);

        assert!(s.run("nav.move", &json!({"path": [0], "before": [5]})).is_err());
        assert_eq!(texts(&s), before, "the move must be refused before draining the source");
    }

    #[test]
    fn moving_a_section_inside_a_content_locked_control_is_refused() {
        let mut s = two_sections();
        let mut control = ContentControl::new(ControlKind::RichText);
        control.lock = ControlLock::SdtContentLocked;
        let props = CharProps::default();
        // The source section ends at block 4, so its destination must be after that or `nav.move`
        // is a no-op before the destination is checked.
        let start = s.doc.para_mut(StoryRef::Body, &Path::top(4)).unwrap();
        start.insert_object(start.len(), InlineObject::ControlStart { control: Box::new(control) }, &props).unwrap();
        let end = s.doc.para_mut(StoryRef::Body, &Path::top(5)).unwrap();
        end.insert_object(end.len(), InlineObject::ControlEnd, &props).unwrap();
        let before = texts(&s);

        assert!(s.run("nav.move", &json!({"path": [0], "before": [5]})).is_err(), "the destination is inside a locked control");
        assert_eq!(texts(&s), before, "the move must be refused before draining the source");
    }

    #[test]
    fn moving_before_a_closing_marker_is_refused() {
        // A locked control whose closing marker is the first item of the destination paragraph:
        // inserting the section at off 0 would put it inside the control. `check_edit` sees a
        // zero-length edit at the closing marker as outside, so nav.move must check that boundary
        // explicitly (#10132 review).
        let mut s = two_sections();
        let mut control = ContentControl::new(ControlKind::RichText);
        control.lock = ControlLock::SdtContentLocked;
        let props = CharProps::default();
        let start = s.doc.para_mut(StoryRef::Body, &Path::top(4)).unwrap();
        start.insert_object(start.len(), InlineObject::ControlStart { control: Box::new(control) }, &props).unwrap();
        // Closing marker at off 0 of block 5 — the destination paragraph.
        let end = s.doc.para_mut(StoryRef::Body, &Path::top(5)).unwrap();
        end.insert_object(0, InlineObject::ControlEnd, &props).unwrap();
        let before = texts(&s);

        assert!(s.run("nav.move", &json!({"path": [0], "before": [5]})).is_err(), "inserting before the closing marker enters the locked control");
        assert_eq!(texts(&s), before, "the move must be refused before draining the source");
    }

}
