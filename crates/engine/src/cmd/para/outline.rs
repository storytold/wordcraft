use super::lists::touch_all;
use super::{Block, CmdError, CmdResult, NumRef, ParaProps, Pos, Session, SortKey, Value, p, sel_result, sort_key};
use std::sync::Arc;
use wordcraft_doc::InlineObject;

/// Move Paragraph Up / Down (Alt+Shift+Up/Down, ⌃⇧↑/↓ on macOS): the paragraphs the selection
/// touches swap places with the paragraph above or below, in their own container (the story or
/// a table cell), keeping their formatting and list membership; the selection moves with them.
/// A selection that ends at the very start of a paragraph doesn't touch that paragraph (a
/// selected paragraph includes its mark). Refused at the top or bottom of the container, next to
/// a table, across a section break and for a selection across table cells.
pub(super) fn move_paras(s: &mut Session, up: bool) -> CmdResult {
    // Outline view: what's collapsed moves with its heading, past whole shown paragraphs.
    if let Some(r) = crate::cmd::outline::move_shown(s, up) {
        return r;
    }
    let (a, b) = s.sel.ordered();
    if a.story != b.story || a.path.parent() != b.path.parent() {
        return Err(CmdError::Failed("select paragraphs in one place (not across table cells) to move them".into()));
    }
    let i0 = a.path.last();
    let mut i1 = b.path.last();
    let past_end = i1 > i0 && b.off == 0;
    if past_end {
        i1 -= 1;
    }
    let bl = s.doc.container_mut(a.story, &a.path)?;
    let (lo, hi) = if up {
        let Some(n) = i0.checked_sub(1) else { return Err(CmdError::Failed("already at the top".into())) };
        (n, i1)
    } else {
        let n = i1.saturating_add(1);
        if n >= bl.len() {
            return Err(CmdError::Failed("already at the bottom".into()));
        }
        (i0, n)
    };
    let neighbour = if up { lo } else { hi };
    if !matches!(bl.get(neighbour).map(|b| &**b), Some(Block::Para(_))) {
        return Err(CmdError::Failed("a table is in the way".into()));
    }
    let Some(slice) = bl.get_mut(lo..=hi) else { return Err(CmdError::Failed("bad range".into())) };
    if slice.iter().any(|b| b.as_para().is_some_and(|p| p.section.is_some())) {
        return Err(CmdError::Failed("paragraphs don't move across a section break".into()));
    }
    if up {
        slice.rotate_left(1);
    } else {
        slice.rotate_right(1);
    }
    // The selection follows the moved paragraphs.
    let len = bl.len();
    let shift = |p: &Pos| -> Pos {
        let i = p.path.last();
        let j = if (i0..=i1).contains(&i) {
            if up { i - 1 } else { i + 1 }
        } else if !up && i == i1 + 1 {
            // The end just past the range: the start of whatever follows it now.
            return if i1 + 2 < len {
                Pos { path: p.path.with_last(i1 + 2), off: 0, ..p.clone() }
            } else {
                Pos { path: p.path.with_last(i1 + 1), off: usize::MAX, ..p.clone() }
            };
        } else {
            i
        };
        Pos { path: p.path.with_last(j), ..p.clone() }
    };
    let (anchor, focus) = (shift(&s.sel.anchor), shift(&s.sel.focus));
    s.sel = crate::Selection { anchor: s.doc.clamp(&anchor), focus: s.doc.clamp(&focus) };
    s.goal_x = None;
    sel_result(s)
}

/// The heading level (1–9) a paragraph's style gives it, if it is a heading.
fn heading_level(s: &Session, props: &ParaProps) -> Option<u8> {
    s.doc.styles.resolve_para(props).outline_level.filter(|l| *l < 9).map(|l| l + 1)
}

/// Give paragraph `path` Heading `level` (1–9), or make it body text (`None`: the default
/// paragraph style); its own outline level goes, so the style's counts.
pub(crate) fn set_heading(s: &mut Session, story: wordcraft_doc::StoryRef, path: &wordcraft_doc::Path, level: Option<u8>) -> Result<(), CmdError> {
    let style = level.map(|n| ensure_heading_style(s, n.clamp(1, 9)));
    let para = s.doc.para_mut(story, path)?;
    para.props.style = style;
    para.props.outline_level = None;
    para.touch();
    Ok(())
}

/// Make sure the built-in `Heading{n}` style (and its linked character style) is in the
/// document, for files that didn't bring it.
pub(crate) fn ensure_heading_style(s: &mut Session, n: u8) -> String {
    let id = format!("Heading{n}");
    if s.doc.styles.get(&id).is_none() {
        let builtin = wordcraft_doc::styles::StyleSheet::builtin();
        for sid in [id.clone(), format!("{id}Char")] {
            if s.doc.styles.get(&sid).is_none()
                && let Some(st) = builtin.get(&sid).cloned()
            {
                Arc::make_mut(&mut s.doc.styles).upsert(st);
            }
        }
        touch_all(s);
    }
    id
}

/// Make sure the built-in style `id` is in the document, with the styles it is based on and
/// linked to, for a file that didn't bring it (#9927): a paragraph a command puts in that style
/// otherwise names a style the document doesn't have. A style of the file's own with that id or
/// name is left as it is.
pub(crate) fn ensure_builtin_style(s: &mut Session, id: &str) {
    if s.doc.styles.get(id).is_some() {
        return;
    }
    let builtin = wordcraft_doc::styles::StyleSheet::builtin();
    let mut wanted = vec![id.to_string()];
    let mut added = false;
    while let Some(sid) = wanted.pop() {
        let Some(st) = builtin.get(&sid) else { continue };
        if s.doc.styles.get(&sid).is_some() || s.doc.styles.find(&st.name).is_some() {
            continue;
        }
        wanted.extend(st.based_on.iter().chain(&st.linked).cloned());
        Arc::make_mut(&mut s.doc.styles).upsert(st.clone());
        added = true;
    }
    if added {
        touch_all(s);
    }
}

/// The heading before `path` in its own story, for promoted body text.
fn preceding_heading_level(s: &Session, story: wordcraft_doc::StoryRef, path: &wordcraft_doc::Path) -> u8 {
    s.doc
        .para_paths(story)
        .into_iter()
        .take_while(|p| p < path)
        .filter_map(|p| s.doc.para(story, &p).and_then(|q| heading_level(s, &q.props)))
        .last()
        .unwrap_or(1)
}

/// Promote / Demote (Alt+Shift+Left/Right, ⌃⇧←/→ on macOS), Word's outline keys outside Outline
/// view: a heading goes up or down one level (Heading 1 and Heading 9 are the ends); body text
/// promoted becomes a heading at the level of the heading before it (Heading 1 when there is
/// none) and can't be demoted further; a list item changes list level like Shift+Tab / Tab.
pub(super) fn outline_step(s: &mut Session, promote: bool) -> CmdResult {
    let table_paragraphs = s.column.as_ref().is_some_and(|c| c.table_paragraphs);
    // Outline view: the headings hidden under a collapsed heading move a level with it. A
    // table-paragraph selection resolves to exact cross-story targets, so a carry computed from
    // the merged selection would also move collapsed headings outside the selected tables. Skip
    // the carry there; ordinary collapsed-heading selections keep it (#10127 review).
    let carried = if table_paragraphs {
        Vec::new()
    } else {
        crate::cmd::outline::hidden_subheadings(s)
    };
    let (a, b) = s.sel.ordered();
    // Styles › Select All Instances installs a disjoint column whose instances can sit in
    // different stories. `selected_paths()` drops the story and `paths_between()` only reads
    // the primary range, so either would promote/demote just the first instance while reporting
    // success. Use the story-qualified targets whenever a column is active, and keep the old
    // stream-range path for an ordinary contiguous selection (#10123 round-3 review).
    let targets: Vec<(wordcraft_doc::StoryRef, wordcraft_doc::Path)> = if s.column_segments().is_some() {
        crate::cmd::selected_positions(s).into_iter().map(|at| (at.story, at.path)).collect()
    } else if s.cell_range().is_some_and(|range| !range.stream) {
        crate::cmd::selected_paths(s).into_iter().map(|path| (a.story, path)).collect()
    } else {
        s.doc.paths_between(&a, &b).into_iter().map(|path| (a.story, path)).collect()
    };
    // The heading before the selection, for promoted body text. For an ordinary contiguous
    // selection this is computed once from the primary range. A disjoint style column can match
    // body instances in several stories (a Heading2 follower in the body and a Heading4 follower
    // in a header); promoting each relative to the primary story's heading would make both
    // Heading2. Determine each instance's own preceding heading *before* any mutation, so one
    // promotion cannot become another's "before" (#10123 round-4 review).
    // One ordered traversal per story builds every target's preceding heading in a single pass.
    // Calling a per-target `before_of` rescans all preceding paragraphs each time — quadratic for
    // a large style column (#10123 round-5 review, outline.rs:171). The snapshot is still taken
    // before any mutation, so one promotion cannot become another's "before".
    // A genuine table-cell selection is contiguous but not a style column: it must keep one
    // shared preceding heading, or promoting the left column could borrow an unselected heading
    // from the right column. Only disjoint style columns need per-target predecessors
    // (#10123 full review, outline.rs:164).
    let befores: Vec<u8> = if s.column_segments().is_some() && s.cell_range().is_none() {
        let mut result = vec![1u8; targets.len()];
        let mut by_story: std::collections::HashMap<wordcraft_doc::StoryRef, Vec<(usize, wordcraft_doc::Path)>> =
            std::collections::HashMap::new();
        for (i, (story, path)) in targets.iter().enumerate() {
            by_story.entry(*story).or_default().push((i, path.clone()));
        }
        for (story, mut entries) in by_story {
            entries.sort_by(|x, y| x.1.cmp(&y.1));
            let mut level = 1u8;
            let mut paths = s.doc.para_paths(story).into_iter();
            let mut next = paths.next();
            for (i, path) in entries {
                while let Some(p) = &next {
                    if *p >= path { break; }
                    if let Some(q) = s.doc.para(story, p) {
                        if let Some(h) = heading_level(s, &q.props) { level = h; }
                    }
                    next = paths.next();
                }
                result[i] = level;
            }
        }
        result
    } else {
        let before = s.doc
            .para_paths(a.story)
            .into_iter()
            .take_while(|p| p < &a.path)
            .filter_map(|p| s.doc.para(a.story, &p).and_then(|q| heading_level(s, &q.props)))
            .last()
            .unwrap_or(1);
        vec![before; targets.len()]
    };
    // Plan the actual writes first: a boundary heading with no promotion target, or a list level
    // already at the end, is not written and must not make the whole command fail because it is
    // locked. Only headings and list levels that will change are preflighted (#10123 full review,
    // outline.rs:206). This keeps the all-or-nothing guarantee for writes that do happen.
    enum Planned { Level(wordcraft_doc::Pos, NumRef), Heading(wordcraft_doc::Pos, u8) }
    let mut plan: Vec<Planned> = Vec::new();
    // `ensure_heading_style` mutates the sheet (adds missing built-in definitions). Calling it
    // here, before the lock preflight, would leave those definitions behind when a later target
    // is locked and the command fails. Plan only the level; resolve the id after preflight
    // (#10123 local review, outline.rs:221/238).
    let target_plan_start = plan.len();
    for ((story, path), before) in targets.iter().zip(befores.iter()) {
        let Some(p) = s.doc.para(*story, path) else { continue };
        let at = wordcraft_doc::Pos { story: *story, path: path.clone(), off: 0 };
        let list = p.props.numbering.filter(|n| n.num != 0);
        match (list, heading_level(s, &p.props)) {
            (Some(n), _) => {
                let level = if promote { n.level.saturating_sub(1) } else { n.level.saturating_add(1).min(8) };
                if level != n.level {
                    plan.push(Planned::Level(at, NumRef { num: n.num, level }));
                }
            }
            (None, Some(h)) if promote => {
                if let Some(n) = h.checked_sub(1).filter(|l| *l >= 1) {
                    plan.push(Planned::Heading(at, n));
                }
            }
            (None, Some(h)) => {
                if let Some(n) = (h + 1 <= 9).then_some(h + 1) {
                    plan.push(Planned::Heading(at, n));
                }
            }
            (None, None) if promote => plan.push(Planned::Heading(at, *before)),
            (None, None) => {}
        }
    }
    // Hidden subheadings move *with* their collapsed parent. If the selected parent itself has no
    // change (a Heading1 cannot promote), promoting its Heading2 child on its own would make them
    // siblings while the parent stays put — nothing was actually promoted (#10123 local review,
    // outline.rs:238). Only carry children when a selected target is really moving.
    if plan.len() > target_plan_start {
        for (j, h) in &carried {
            let n = if promote { h.saturating_sub(1).max(1) } else { (h + 1).min(9) };
            if n != *h {
                plan.push(Planned::Heading(wordcraft_doc::Pos::body(*j, 0), n));
            }
        }
    }
    let locked_targets: Vec<wordcraft_doc::Pos> = plan.iter().map(|p| match p {
        Planned::Level(at, _) | Planned::Heading(at, _) => at.clone(),
    }).collect();
    super::format::check_fmt_unlocked(s, &locked_targets)?;
    let mut changed = false;
    for step in plan {
        match step {
            Planned::Level(at, numbering) => {
                let para = s.doc.para_mut(at.story, &at.path)?;
                para.props.numbering = Some(numbering);
                super::format::drop_direct_indents(&mut para.props);
                para.touch();
            }
            Planned::Heading(at, level) => {
                // Resolve the built-in definition only now that every target passed preflight, so
                // a refused command leaves no orphan Heading definitions behind.
                let id = ensure_heading_style(s, level);
                let para = s.doc.para_mut(at.story, &at.path)?;
                para.props.style = Some(id);
                para.props.outline_level = None;
                para.touch();
            }
        }
        changed = true;
    }
    if !changed {
        return Err(CmdError::Failed(if promote { "nothing to promote".into() } else { "nothing to demote".into() }));
    }
    sel_result(s)
}

/// Sort the selected paragraphs in one container, without moving section breaks: a break on the
/// last selected paragraph stays at the end of the range, and one before it refuses the sort.
pub(super) fn sort(s: &mut Session, v: &Value) -> CmdResult {
    let desc = p::bool(v, "descending").unwrap_or(false);
    let (a, b) = s.sel.ordered();
    if a.path.parent() != b.path.parent() {
        return Err(CmdError::Failed("select paragraphs in one place to sort".into()));
    }
    let (i0, mut i1) = (a.path.last(), b.path.last());
    if i1 > i0 && b.off == 0 {
        i1 -= 1;
    }
    let lang = s.doc.para(a.story, &a.path).and_then(|p| crate::cmd::para_lang(&s.doc, p)).or_else(|| crate::cmd::default_lang(s));
    let bl = s.doc.container_mut(a.story, &a.path)?;
    let Some(slice) = bl.get_mut(i0..=i1) else { return Err(CmdError::Failed("bad range".into())) };
    if slice.iter().any(|b| !matches!(**b, Block::Para(_))) {
        return Err(CmdError::Failed("sorting tables isn't supported here; use Table › Sort".into()));
    }
    // A section's page setup belongs to its boundary, not to the paragraph's sort key. A break
    // on the last paragraph ends the sorted range and stays on whichever paragraph ends up last.
    let last = slice.len() - 1;
    if slice[..last].iter().any(|b| b.as_para().is_some_and(|p| p.section.is_some())) {
        return Err(CmdError::Failed("select paragraphs without section breaks to sort".into()));
    }
    // A control's markers must travel together. Local pairs and paragraphs inside a larger
    // control are safe, but moving a boundary apart loses the control when the file is saved.
    if slice.iter().filter_map(|b| b.as_para()).any(|p| {
        let mut depth = 0usize;
        for object in &p.objects {
            match object {
                InlineObject::ControlStart { .. } => depth = depth.saturating_add(1),
                InlineObject::ControlEnd => {
                    let Some(remaining) = depth.checked_sub(1) else { return true };
                    depth = remaining;
                }
                _ => {}
            }
        }
        depth != 0
    }) {
        return Err(CmdError::Failed("select paragraphs without cross-paragraph content control boundaries to sort".into()));
    }
    let section = if slice[last].as_para().is_some_and(|p| p.section.is_some()) {
        match Arc::make_mut(&mut slice[last]) {
            Block::Para(p) => {
                p.touch();
                p.section.take()
            }
            Block::Table(_) => None,
        }
    } else {
        None
    };
    let mut keyed: Vec<_> =
        slice.iter().map(|b| (natural_key(&b.as_para().map(|p| p.plain_text()).unwrap_or_default(), lang.as_deref()), b.clone())).collect();
    keyed.sort_by(|(x, _), (y, _)| {
        let o = natural_cmp(x, y);
        if desc { o.reverse() } else { o }
    });
    for (dst, (_, blk)) in slice.iter_mut().zip(keyed) {
        *dst = blk;
    }
    if section.is_some()
        && let Block::Para(p) = Arc::make_mut(&mut slice[last])
    {
        p.section = section;
        p.touch();
    }
    s.sel = crate::Selection { anchor: Pos { off: 0, ..a }, focus: b };
    sel_result(s)
}

/// A paragraph's sort key: the number it starts with, then its text in its language's order.
fn natural_key(text: &str, lang: Option<&str>) -> (Option<f64>, SortKey) {
    let num = text.trim().split(|c: char| !c.is_ascii_digit()).next().and_then(|n| n.parse::<f64>().ok());
    (num, sort_key(text, lang))
}

/// Paragraphs starting with a number come first, in numeric order ("item 2" < "item 10" within
/// the same number, by text); the rest follow in collation order. A total order.
fn natural_cmp(a: &(Option<f64>, SortKey), b: &(Option<f64>, SortKey)) -> std::cmp::Ordering {
    let num = match (a.0, b.0) {
        (Some(x), Some(y)) => x.total_cmp(&y),
        (Some(_), None) => std::cmp::Ordering::Less,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (None, None) => std::cmp::Ordering::Equal,
    };
    num.then_with(|| a.1.cmp(&b.1))
}
