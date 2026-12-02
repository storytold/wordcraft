//! Navigation pane outline editing: promote, demote, delete and drag a whole section.
//! Adapted from renlixing87/wordcraft feat/nav-outline-tree (issue #1199) to the 0.19.1 engine API.
//! A heading names a whole section: the paragraphs under it down to the next heading of the same
//! or a shallower level move with it.

use serde_json::{Value, json};
use wordcraft_doc::{Block, ParaProps, Paragraph, Path, Pos, StoryRef, StyleKind, props::NumRef};

use crate::cmd::sel_result;
use crate::{CmdError, CmdResult, CommandSpec, Selection, Session};

const TARGET: &str = r#"{"path"?: [block indices], "block"?: body paragraph index (default: the caret's paragraph)}"#;

pub fn specs() -> Vec<CommandSpec> {
    vec![
        CommandSpec::new("nav.promote", "Promote", "Navigation Pane", |s, v| step(s, v, true)).params(TARGET),
        CommandSpec::new("nav.demote", "Demote", "Navigation Pane", |s, v| step(s, v, false)).params(TARGET),
        CommandSpec::new("nav.select", "Select Section", "Navigation Pane", select_section).params(TARGET),
        CommandSpec::new("nav.copy", "Copy Section", "Navigation Pane", |s, v| clipboard_section(s, v, true)).params(TARGET),
        CommandSpec::new("nav.cut", "Cut Section", "Navigation Pane", |s, v| clipboard_section(s, v, false)).params(TARGET),
        CommandSpec::new("nav.remove", "Delete Section", "Navigation Pane", remove).params(TARGET),
        CommandSpec::new("nav.move", "Move Section", "Navigation Pane", move_to).params(
            r#"{"path": [block indices] (the heading to move), "before"?: [block indices] (the paragraph it goes in front of; absent = the end of its container)}"#,
        ),
    ]
}

/// The heading level (1-9) resolved through its style, or None for body text and TOC entries.
fn level(s: &Session, path: &Path) -> Option<u8> {
    let para = s.doc.para(StoryRef::Body, path)?;
    let rp = s.doc.styles.resolve_para(&para.props);
    if rp.style.starts_with("TOC") {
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

/// The list a paragraph style is linked to, if any. A style-linked list is what Word's
/// "multilevel list linked to heading styles" produces: the paragraph itself has no `numPr`.
fn style_numbering(s: &Session, id: &str) -> Option<NumRef> {
    s.doc
        .styles
        .resolve_para(&ParaProps { style: Some(id.to_string()), ..Default::default() })
        .numbering
}

/// Find the document's *existing* heading style for `n` instead of adding a built-in `Heading{n}`.
/// Word names these localized styles (`标题 2` in Chinese Word); the VBA template looks them up by
/// display name, so we do the same before falling back to a style with the same outline level.
pub(crate) fn heading_style_id(s: &Session, n: u8) -> Option<String> {
    let names = [format!("标题 {n}"), format!("标题{n}"), format!("Heading {n}"), format!("Heading{n}")];
    for name in &names {
        if let Some(st) = s.doc.styles.find(name)
            && st.kind == StyleKind::Paragraph
            && style_level(s, &st.id) == Some(n)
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
        .filter(|st| st.kind == StyleKind::Paragraph && style_level(s, &st.id) == Some(n))
        .filter(|st| {
            !st.id.to_ascii_lowercase().starts_with("toc") && !st.name.to_ascii_lowercase().starts_with("toc")
        })
        .min_by_key(|st| {
            let exact = st.id == format!("Heading{n}")
                || st.name.eq_ignore_ascii_case(&format!("Heading {n}"))
                || st.name == format!("标题 {n}")
                || st.name == format!("标题{n}");
            (if exact { 0 } else { 1 }, st.priority.unwrap_or(99), st.id.clone())
        })
        .map(|st| st.id.clone())
}

fn shifted_list_level(level: u8, up: bool) -> u8 {
    if up { level.saturating_sub(1) } else { level.saturating_add(1).min(8) }
}

/// Change one heading by one level, keeping the style and numbering relationship the document
/// already uses. This is the engine-side equivalent of the VBA `para.Range.Style = "标题 " & n`.
fn shift_one(s: &mut Session, path: &Path, from: u8, up: bool) -> Result<u8, CmdError> {
    let to = if up { from.saturating_sub(1).max(1) } else { from.saturating_add(1).min(9) };
    let direct = s
        .doc
        .para(StoryRef::Body, path)
        .ok_or_else(|| CmdError::Params(format!("no paragraph at {path:?}")))?
        .props
        .numbering
        .filter(|n| n.num != 0);
    let target_style = heading_style_id(s, to);
    let target_numbering = target_style.as_deref().and_then(|id| style_numbering(s, id));
    let para = s.doc.para_mut(StoryRef::Body, path)?;
    if let Some(id) = target_style {
        para.props.style = Some(id);
        para.props.outline_level = None;
        if target_numbering.is_some() {
            // The style now supplies the list and its level; a leftover direct numPr would
            // override the style's automatic number and show the old level.
            para.props.numbering = None;
        } else if let Some(n) = direct {
            para.props.numbering = Some(NumRef { num: n.num, level: shifted_list_level(n.level, up) });
        }
    } else {
        // No existing style for that level: don't invent one. Keep the paragraph's style and
        // carry the level directly, as Word does with an explicit outline level.
        para.props.outline_level = Some(to - 1);
        if let Some(n) = direct {
            para.props.numbering = Some(NumRef { num: n.num, level: shifted_list_level(n.level, up) });
        }
    }
    para.touch();
    Ok(to)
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
    if v.get("path").is_some() {
        return path_from(v.get("path").unwrap(), "path");
    }
    if let Some(b) = v.get("block").and_then(Value::as_u64) {
        let i = usize::try_from(b).map_err(|_| CmdError::Params("`block` out of range".into()))?;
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
        if let Some(old) = level(s, &p) {
            headings.push((p, old));
        }
    }
    let mut changed = Vec::new();
    for (p, old) in headings {
        let to = shift_one(s, &p, old, up)?;
        changed.push(json!({"path": p.0, "from": old, "to": to}));
    }
    s.sel = Selection::caret(Pos { story: StoryRef::Body, path: path.clone(), off: 0 });
    Ok(json!({"path": path.0, "level": level(s, &path).unwrap_or(l), "changed": changed}))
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
    s.doc
        .para(StoryRef::Body, &last)
        .map_or(fallback, |para| Pos { story: StoryRef::Body, path: last, off: para.len() })
}

/// VBA `SectionSelectOnly`: make the whole section the selection without changing it.
fn select_section(s: &mut Session, v: &Value) -> CmdResult {
    let (path, blocks, anchor, focus) = section_range(s, v)?;
    s.sel = Selection { anchor, focus: section_selection_focus(s, &path, blocks, focus) };
    s.goal_x = None;
    let mut r = sel_result(s)?;
    r["path"] = json!(path.0);
    r["blocks"] = json!(blocks);
    Ok(r)
}

/// VBA `SectionCopy` / `SectionCut`: select the section, copy it through the engine's clipboard
/// command, then (for Cut) remove exactly its blocks. `edit.cut` deletes a *range* whose end is
/// the next heading's start; `delete_range` merges that heading into the first paragraph and
/// keeps the first paragraph's style, so the following section inherits the cut section's style.
fn clipboard_section(s: &mut Session, v: &Value, copy: bool) -> CmdResult {
    let (path, blocks, anchor, focus) = section_range(s, v)?;
    s.sel = Selection { anchor, focus: section_selection_focus(s, &path, blocks, focus) };
    s.goal_x = None;
    let mut r = s.run("edit.copy", &json!({}))?;
    if !copy {
        delete_section_blocks(s, &path, blocks)?;
    }
    r["path"] = json!(path.0);
    r["blocks"] = json!(blocks);
    Ok(r)
}

/// Remove whole blocks `first..first+blocks` instead of deleting a range across the boundary.
/// The following heading stays its own paragraph with its own style and numbering.
fn delete_section_blocks(s: &mut Session, path: &Path, blocks: usize) -> Result<(), CmdError> {
    let first = path.last();
    let container = path.parent().to_vec();
    for i in (first..first + blocks).rev() {
        let mut p = Path(container.clone());
        p.0.push(i as u32);
        s.doc.remove_block(StoryRef::Body, &p)?;
    }
    s.doc.ensure_nonempty();
    let len = s.doc.container(StoryRef::Body, &Path(container.clone())).map(Vec::len).unwrap_or(0);
    // Cutting through the end of the story leaves Word's final empty paragraph mark behind.
    if first >= len {
        s.doc.insert_block(StoryRef::Body, &Path::top(len), Block::Para(Paragraph::new()))?;
    }
    let len = s.doc.container(StoryRef::Body, &Path(container.clone())).map(Vec::len).unwrap_or(len);
    let at = first.min(len.saturating_sub(1));
    let mut back = Path(container);
    back.0.push(at as u32);
    let back = if s.doc.para(StoryRef::Body, &back).is_some() {
        back
    } else {
        s.doc.start_of(StoryRef::Body).path
    };
    s.sel = Selection::caret(Pos { story: StoryRef::Body, path: back, off: 0 });
    Ok(())
}

fn remove(s: &mut Session, v: &Value) -> CmdResult {
    let at = target(s, v)?;
    let (path, _) = heading(s, &at)?;
    let end = section_end(s, &path)?;
    let container = path.parent().to_vec();
    let first = path.last();
    for i in (first..end).rev() {
        let mut p = Path(container.clone());
        p.0.push(i as u32);
        s.doc.remove_block(StoryRef::Body, &p)?;
    }
    s.doc.ensure_nonempty();
    let left = s.doc.container(StoryRef::Body, &Path(container.clone())).map(Vec::len).unwrap_or(0);
    let at = if first < left { first } else { left.saturating_sub(1) };
    let mut back = Path(container);
    back.0.push(at as u32);
    let back = if s.doc.para(StoryRef::Body, &back).is_some() {
        back
    } else {
        s.doc.start_of(StoryRef::Body).path
    };
    s.sel = Selection::caret(Pos { story: StoryRef::Body, path: back, off: 0 });
    Ok(json!({"removed": end - first}))
}

fn move_to(s: &mut Session, v: &Value) -> CmdResult {
    let from = target(s, v)?;
    let (path, _) = heading(s, &from)?;
    let end = section_end(s, &path)?;
    let first = path.last();
    let container = path.parent().to_vec();
    let before = match v.get("before") {
        Some(x) if !x.is_null() => {
            let p = path_from(x, "before")?;
            if p.parent() != container.as_slice() {
                return Err(CmdError::Params("`before` is not in the same container as the heading".into()));
            }
            Some(p.last())
        }
        _ => None,
    };
    let len = s.doc.container(StoryRef::Body, &path).map(Vec::len).unwrap_or(end);
    let at = before.map_or(len, |b| b.min(len));
    if at >= first && at <= end {
        return Ok(json!({"moved": 0}));
    }
    let taken: Vec<_> = {
        let blocks = s.doc.container_mut(StoryRef::Body, &path)?;
        blocks.drain(first..end).collect()
    };
    let to = if at > end { at - (end - first) } else { at };
    let mut landing = Path(container);
    landing.0.push(to as u32);
    let blocks = s.doc.container_mut(StoryRef::Body, &landing)?;
    for (n, b) in taken.into_iter().enumerate() {
        blocks.insert((to + n).min(blocks.len()), b);
    }
    let mut now = Path(path.parent().to_vec());
    now.0.push(to as u32);
    s.sel = Selection::caret(Pos { story: StoryRef::Body, path: now, off: 0 });
    Ok(json!({"moved": end - first}))
}

fn section_end(s: &Session, path: &Path) -> Result<usize, CmdError> {
    let l = level(s, path).ok_or_else(|| CmdError::Params("that paragraph is not a heading".into()))?;
    let container = s.doc.container(StoryRef::Body, path).ok_or_else(|| CmdError::Params(format!("no block at {path:?}")))?;
    let first = path.last();
    for i in first + 1..container.len() {
        let mut p = Path(path.parent().to_vec());
        p.0.push(i as u32);
        if level(s, &p).is_some_and(|n| n <= l) {
            return Ok(i);
        }
    }
    Ok(container.len())
}


#[cfg(test)]
mod tests {
    use serde_json::json;
    use wordcraft_doc::{Block, Path, StoryRef};

    use crate::Session;
    use super::level;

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
        s.run("nav.promote", &json!({"path": [0]})).unwrap();
        assert_eq!(levels(&s)[0], Some(1));
    }

    #[test]
    fn deleting_a_heading_takes_its_section() {
        let mut s = two_sections();
        s.run("nav.remove", &json!({"path": [0]})).unwrap();
        assert_eq!(texts(&s), ["Two", "two text"]);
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
        let before_num = s.doc.para(StoryRef::Body, &Path::top(4)).unwrap().props.numbering.clone();
        let styles_before: Vec<String> = s.doc.styles.styles.iter().map(|st| st.id.clone()).collect();
        assert!(before_num.is_some(), "the heading must be numbered for this test");

        s.run("nav.demote", &json!({"path": [4]})).unwrap();
        let after = s.doc.para(StoryRef::Body, &Path::top(4)).unwrap();
        assert_eq!(after.props.style.as_deref(), Some("Heading2"), "reuse the document's Heading2");
        let n = after.props.numbering.clone().expect("numbering must survive");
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

}
