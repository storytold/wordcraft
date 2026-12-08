//! Two cleanup macros ported from the user's Word VBA template:
//! `tools.cleanUnusedStyles` removes unused custom styles ("ghost" styles), and
//! `tools.selectAllTables` selects every table in the document at once. Both mirror the VBA
//! semantics conservatively: built-in styles and anything still referenced stay, and the table
//! selection uses the same disjoint `ColumnBlock.segments` representation as `styles.selectAll`
//! so the body text between tables is never part of the selection.

use std::collections::BTreeSet;

use serde_json::{Value, json};
use wordcraft_doc::{Block, Path, Pos, StoryRef};

use crate::{CmdResult, CommandSpec, ColumnBlock, Selection, Session};

pub fn specs() -> Vec<CommandSpec> {
    vec![
        CommandSpec::new("tools.cleanUnusedStyles", "Clean Unused Styles", "View › Macros", clean_unused_styles)
            .params("{keep?: [styleId], delete?: [styleId]} → {before, after, deleted, kept, protected, failed, deletedStyles}"),
        CommandSpec::new("tools.previewUnusedStyles", "Preview Unused Styles", "View › Macros", preview_unused_styles)
            .params("{} → {candidates: [{id, name}], kept, protected}")
            .pure(),
        CommandSpec::new("tools.selectAllTables", "Select All Tables", "View › Macros", select_all_tables)
            .params("{} → {count, tables}")
            .pure(),
    ]
}

/// Stories to scan: body plus every part (headers, footers, notes, text boxes, …).
fn stories(s: &Session) -> Vec<StoryRef> {
    std::iter::once(StoryRef::Body).chain(s.doc.parts.keys().map(|k| StoryRef::Part(*k))).collect()
}

/// Collect every paragraph/character/table style id actually referenced by content. Walks nested
/// tables recursively, like the VBA `ScanStory` walking `rng.Paragraphs`.
pub(crate) fn collect_used_styles(s: &Session) -> BTreeSet<String> {
    let mut used = BTreeSet::new();
    let walk = |story: StoryRef, blocks: &wordcraft_doc::Blocks, used: &mut BTreeSet<String>| {
        fn walk_blocks(blocks: &wordcraft_doc::Blocks, used: &mut BTreeSet<String>) {
            for b in blocks {
                match &**b {
                    Block::Para(p) => {
                        if let Some(id) = &p.props.style {
                            used.insert(id.clone());
                        }
                        // Reject restores the old style from a tracked formatting change; deleting
                        // that style would leave the paragraph pointing at a missing definition.
                        if let Some(Some(id)) = p.props.fmt_change.as_ref().map(|c| &c.old.style) {
                            used.insert(id.clone());
                        }
                        // Deleting a paragraph's text keeps its mark formatting; that style is
                        // still used for paragraph metrics even when no run refers to it.
                        if let Some(id) = &p.mark.style {
                            used.insert(id.clone());
                        }
                        for r in &p.runs {
                            if let Some(id) = &r.props.style {
                                used.insert(id.clone());
                            }
                            if let Some(Some(id)) = r.props.fmt_change.as_ref().map(|c| &c.old.style) {
                                used.insert(id.clone());
                            }
                        }
                    }
                    Block::Table(t) => {
                        if let Some(id) = &t.props.style {
                            used.insert(id.clone());
                        }
                        if let Some(Some(id)) = t.props.fmt_change.as_ref().map(|c| &c.old.style) {
                            used.insert(id.clone());
                        }
                        for row in &t.rows {
                            for cell in &row.cells {
                                walk_blocks(&cell.blocks, used);
                            }
                        }
                    }
                }
            }
        }
        let _ = story;
        walk_blocks(blocks, used);
    };
    for story in stories(s) {
        if let Some(blocks) = s.doc.story(story) {
            walk(story, blocks, &mut used);
        }
    }
    used
}

/// Strip the linked-style twin suffix (`X Char`, `X 字符`, `X字符`) as the VBA `StripTwin` does.
fn strip_twin(name: &str) -> &str {
    let mut out = name;
    loop {
        if let Some(v) = out.strip_suffix(" Char") {
            out = v;
        } else if let Some(v) = out.strip_suffix(" 字符") {
            out = v;
        } else if let Some(v) = out.strip_suffix("字符") {
            out = v;
        } else {
            return out;
        }
    }
}

/// Whether a style's linked twin is in use (VBA `TwinInUse`). The document's own naming uses
/// `id`/`name` with `linked` references, so check both the explicit link and the suffix forms.
fn twin_in_use(s: &Session, id: &str, name: &str, used: &BTreeSet<String>) -> bool {
    let base = strip_twin(name);
    if base != name {
        return used.contains(base) || s.doc.styles.find(base).is_some_and(|st| used.contains(&st.id));
    }
    if s.doc.styles.get(id).and_then(|st| st.linked.as_deref()).is_some_and(|l| used.contains(l)) {
        return true;
    }
    [" Char", " 字符", "字符"].iter().any(|suffix| {
        let twin = format!("{base}{suffix}");
        used.contains(&twin) || s.doc.styles.find(&twin).is_some_and(|st| used.contains(&st.id))
    })
}

/// Styles that would be deleted, plus the kept/protected summary, before anything is removed.
/// `keep` holds style ids the user unticked in the preview dialog; they stay for this run.
fn deletion_plan(
    s: &Session,
    keep: &BTreeSet<String>,
    approved: Option<&BTreeSet<String>>,
) -> (Vec<String>, Vec<String>, BTreeSet<String>) {
    let used = collect_used_styles(s);
    let mut to_delete: Vec<String> = Vec::new();
    let mut kept: Vec<String> = Vec::new();

    // Classify: built-ins and referenced custom styles stay; unused custom styles go.
    for st in &s.doc.styles.styles {
        if st.builtin {
            continue;
        }
        let by_id = used.contains(&st.id) || used.contains(&st.name);
        if by_id {
            kept.push(st.name.clone());
            continue;
        }
        // A linked twin that is still used is kept to avoid deleting only half of a pair.
        if twin_in_use(s, &st.id, &st.name, &used) {
            kept.push(format!("{}（孪生在用）", st.name));
            continue;
        }
        // A style whose twin name is not the base name is a twin itself: keep it as VBA does.
        if strip_twin(&st.name) != st.name {
            kept.push(format!("{}（使用中）", st.name));
            continue;
        }
        to_delete.push(st.id.clone());
    }

    // Unticked in the preview dialog: keep this time but still let it protect its parents.
    if !keep.is_empty() {
        let mut remaining = Vec::new();
        for id in to_delete {
            if keep.contains(&id) {
                let name = s.doc.styles.get(&id).map(|x| x.name.clone()).unwrap_or_else(|| id.clone());
                kept.push(format!("{name}（手动保留）"));
            } else {
                remaining.push(id);
            }
        }
        to_delete = remaining;
    }

    // The dialog sends the exact IDs it reviewed. Filter before protection: an unapproved style
    // is retained, so its parents must be protected even if they were otherwise unused.
    if let Some(approved) = approved {
        to_delete.retain(|id| approved.contains(id));
    }

    // Protect every dependency of every style that stays (VBA step 3). A retained style may
    // reach an unused style through `next` or `linked`, not only through `based_on`; the visited
    // set terminates cycles.
    let deleting: BTreeSet<&str> = to_delete.iter().map(String::as_str).collect();
    let mut protected: BTreeSet<String> = BTreeSet::new();
    let mut pending: Vec<String> = Vec::new();
    for st in &s.doc.styles.styles {
        if deleting.contains(st.id.as_str()) {
            continue;
        }
        pending.extend([st.based_on.clone(), st.next.clone(), st.linked.clone()].into_iter().flatten());
    }
    while let Some(id) = pending.pop() {
        if !protected.insert(id.clone()) {
            continue;
        }
        if let Some(st) = s.doc.styles.get(&id) {
            pending.extend([st.based_on.clone(), st.next.clone(), st.linked.clone()].into_iter().flatten());
        }
    }
    let mut final_list = Vec::new();
    for id in to_delete {
        if protected.contains(&id) {
            let name = s.doc.styles.get(&id).map(|x| x.name.clone()).unwrap_or(id.clone());
            kept.push(format!("{name}（被继承）"));
        } else {
            final_list.push(id);
        }
    }
    (final_list, kept, protected)
}

/// Read-only preview for the UI: the candidate list the user may untick. Nothing is removed.
fn preview_unused_styles(s: &mut Session, _v: &Value) -> CmdResult {
    let (ids, kept, protected) = deletion_plan(s, &BTreeSet::new(), None);
    let candidates: Vec<Value> = ids
        .iter()
        .filter_map(|id| s.doc.styles.get(id).map(|st| json!({"id": id, "name": st.name.clone()})))
        .collect();
    Ok(json!({"candidates": candidates, "kept": kept.len(), "protected": protected.len()}))
}

fn clean_unused_styles(s: &mut Session, v: &Value) -> CmdResult {
    let before = s.doc.styles.styles.len();
    let keep: BTreeSet<String> = v
        .get("keep")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect())
        .unwrap_or_default();
    // The dialog sends the exact IDs the user reviewed. Only those may be removed; a style that
    // became unused after the preview must not be deleted without approval. The filter runs
    // inside `deletion_plan` so unapproved styles retain their dependencies.
    let approved = v
        .get("delete")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect::<BTreeSet<String>>());
    let (final_list, kept, protected) = deletion_plan(s, &keep, approved.as_ref());

    let mut deleted = 0usize;
    let mut failed = 0usize;
    let mut deleted_names = Vec::new();
    for id in final_list {
        let name = s.doc.styles.get(&id).map(|x| x.name.clone()).unwrap_or_else(|| id.clone());
        if std::sync::Arc::make_mut(&mut s.doc.styles).remove(&id).is_some() {
            deleted += 1;
            deleted_names.push(name);
        } else {
            failed += 1;
        }
    }
    let after = s.doc.styles.styles.len();
    s.status = format!("Unused styles cleaned: {deleted} removed, {after} left");
    Ok(json!({
        "before": before,
        "after": after,
        "deleted": deleted,
        "kept": kept.len(),
        "protected": protected.len(),
        "failed": failed,
        "deletedStyles": deleted_names,
    }))
}

/// Collect the paragraph ranges of every table cell, in document order, as disjoint segments.
fn table_segments(s: &Session) -> Vec<(Pos, Pos)> {
    /// Recurse a table's cells, emitting one segment per paragraph inside it. Body paragraphs
    /// outside tables (including Word's mandatory paragraph after a table) are not selected.
    fn table_paragraphs(story: StoryRef, table_path: &[u32], blocks: &wordcraft_doc::Blocks, out: &mut Vec<(Pos, Pos)>) {
        for (i, b) in blocks.iter().enumerate() {
            let mut path = table_path.to_vec();
            path.push(i as u32);
            match &**b {
                Block::Para(p) => {
                    out.push((
                        Pos { story, path: Path(path.clone()), off: 0 },
                        Pos { story, path: Path(path), off: p.len() },
                    ));
                }
                Block::Table(t) => {
                    for (r, row) in t.rows.iter().enumerate() {
                        for (c, cell) in row.cells.iter().enumerate() {
                            let mut inner = path.clone();
                            inner.extend([r as u32, c as u32]);
                            table_paragraphs(story, &inner, &cell.blocks, out);
                        }
                    }
                }
            }
        }
    }
    let mut out = Vec::new();
    for story in stories(s) {
        if let Some(blocks) = s.doc.story(story) {
            for (i, b) in blocks.iter().enumerate() {
                if let Block::Table(t) = &**b {
                    for (r, row) in t.rows.iter().enumerate() {
                        for (c, cell) in row.cells.iter().enumerate() {
                            let inner = vec![i as u32, r as u32, c as u32];
                            table_paragraphs(story, &inner, &cell.blocks, &mut out);
                        }
                    }
                }
            }
        }
    }
    out
}

/// Count top-level and nested table blocks in document order.
fn table_paths(s: &Session) -> Vec<Path> {
    fn walk(blocks: &wordcraft_doc::Blocks, prefix: &[u32], out: &mut Vec<Path>) {
        for (i, b) in blocks.iter().enumerate() {
            let mut path = prefix.to_vec();
            path.push(i as u32);
            if let Block::Table(t) = &**b {
                out.push(Path(path.clone()));
                for (r, row) in t.rows.iter().enumerate() {
                    for (c, cell) in row.cells.iter().enumerate() {
                        let mut inner = path.clone();
                        inner.extend([r as u32, c as u32]);
                        walk(&cell.blocks, &inner, out);
                    }
                }
            }
        }
    }
    let mut out = Vec::new();
    for story in stories(s) {
        if let Some(blocks) = s.doc.story(story) {
            walk(blocks, &[], &mut out);
        }
    }
    out
}

fn select_all_tables(s: &mut Session, _v: &Value) -> CmdResult {
    let tables = table_paths(s);
    let segments = table_segments(s);
    s.column = None;
    if let (Some((first, _)), Some((_, last))) = (segments.first(), segments.last()) {
        // The disjoint pieces are in `column.segments`, but the live `sel` must span them or the
        // canvas skips selection painting entirely (it gates on `!sel.is_collapsed()`). Anchoring
        // from the first piece to the last makes every table visibly shaded while formatting
        // still acts cell-by-cell through the segments, never on the body text in between.
        s.sel = Selection { anchor: first.clone(), focus: last.clone() };
        s.column = Some(ColumnBlock {
            sel: s.sel.clone(),
            anchor_x: 0.0,
            focus_x: 0.0,
            segments,
            cells: None,
        });
        s.column_mode = false;
        s.widened = None;
        s.goal_x = None;
        s.pending = None;
    }
    let mut out = crate::cmd::sel_result(s)?;
    out["count"] = json!(tables.len());
    out["tables"] = json!(tables.iter().map(|p| p.0.clone()).collect::<Vec<_>>());
    s.status = format!("Selected all tables: {}", tables.len());
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use wordcraft_doc::{Document, PartKind, Style, StyleKind, Table};
    use wordcraft_doc::props::{CharProps, ParaProps, PropChange};
    use wordcraft_doc::para::Run;

    fn session() -> Session {
        Session::new(Document::new())
    }

    fn style(id: &str, name: &str, kind: StyleKind) -> Style {
        Style { id: id.into(), name: name.into(), kind, ..Default::default() }
    }

    #[test]
    fn read_only_macro_specs_are_pure() {
        let specs = specs();
        for id in ["tools.previewUnusedStyles", "tools.selectAllTables"] {
            let spec = specs.iter().find(|s| s.id == id).unwrap();
            assert!(!spec.mutates, "{id} must not be treated as a document edit");
        }
        let clean = specs.iter().find(|s| s.id == "tools.cleanUnusedStyles").unwrap();
        assert!(clean.mutates, "cleanUnusedStyles still edits the document");
    }

    #[test]
    fn cleanup_deletes_only_approved_style_ids() {
        let mut s = session();
        std::sync::Arc::make_mut(&mut s.doc.styles).styles.push(style("GhostA", "Ghost A", StyleKind::Paragraph));
        std::sync::Arc::make_mut(&mut s.doc.styles).styles.push(style("GhostB", "Ghost B", StyleKind::Paragraph));
        let r = s.run("tools.cleanUnusedStyles", &json!({"confirmed": true, "delete": ["GhostA"]})).unwrap();
        assert_eq!(r["deleted"], json!(1), "{r}");
        assert!(s.doc.styles.get("GhostA").is_none());
        assert!(s.doc.styles.get("GhostB").is_some(), "a style not in the approved list must stay");
    }

    #[test]
    fn select_all_tables_formats_tables_in_every_story() {
        let mut s = session();
        s.doc.body = vec![std::sync::Arc::new(Block::Table(Table::new(1, 1, 100.0)))];
        let header = s.doc.add_part(PartKind::Header, vec![std::sync::Arc::new(Block::Table(Table::new(1, 1, 100.0)))]);
        s.run("tools.selectAllTables", &json!({})).unwrap();
        s.run("para.indent", &json!({})).unwrap();

        let cell = Path(vec![0, 0, 0, 0]);
        assert!(s.doc.para(StoryRef::Body, &cell).unwrap().props.indent_left.is_some());
        assert!(
            s.doc.para(StoryRef::Part(header), &cell).unwrap().props.indent_left.is_some(),
            "the header table's cell must be formatted in its own story"
        );
    }

    #[test]
    fn removes_unused_custom_styles_but_keeps_builtins_and_used_ones() {
        let mut s = session();
        std::sync::Arc::make_mut(&mut s.doc.styles).styles.push(style("UsedPara", "Used Para", StyleKind::Paragraph));
        std::sync::Arc::make_mut(&mut s.doc.styles).styles.push(style("GhostPara", "Ghost Para", StyleKind::Paragraph));
        std::sync::Arc::make_mut(&mut s.doc.styles).styles.push(style("GhostChar", "Ghost Char", StyleKind::Character));
        s.run("document.setText", &json!({"text": "正文"})).unwrap();
        s.run("select.range", &json!({"anchor": {"block": 0, "off": 0}, "focus": {"block": 0, "off": 0}})).unwrap();
        s.run("para.style", &json!({"style": "Used Para"})).unwrap();

        let r = s.run("tools.cleanUnusedStyles", &json!({})).unwrap();
        assert_eq!(r["deleted"], json!(1), "{r}");
        assert!(s.doc.styles.get("UsedPara").is_some());
        assert!(s.doc.styles.get("GhostPara").is_none());
        // Ghost Char is the linked twin of Ghost Para; VBA deliberately keeps one half.
        assert!(s.doc.styles.get("GhostChar").is_some());
        assert!(s.doc.styles.get("Normal").is_some(), "built-in style must stay");
        // Text still referencing the used style is untouched.
        assert_eq!(s.doc.para(StoryRef::Body, &Path::top(0)).unwrap().text, "正文");
    }

    #[test]
    fn protects_parent_style_of_a_kept_style() {
        let mut s = session();
        let base = style("MyBase", "My Base", StyleKind::Paragraph);
        let mut derived = style("MyDerived", "My Derived", StyleKind::Paragraph);
        derived.based_on = Some("MyBase".into());
        std::sync::Arc::make_mut(&mut s.doc.styles).styles.push(base);
        std::sync::Arc::make_mut(&mut s.doc.styles).styles.push(derived);
        s.run("document.setText", &json!({"text": "正文"})).unwrap();
        s.run("select.range", &json!({"anchor": {"block": 0, "off": 0}, "focus": {"block": 0, "off": 0}})).unwrap();
        s.run("para.style", &json!({"style": "My Derived"})).unwrap();

        let r = s.run("tools.cleanUnusedStyles", &json!({})).unwrap();
        assert_eq!(r["deleted"], json!(0), "{r}");
        assert!(s.doc.styles.get("MyBase").is_some(), "parent of a used style must be protected");
    }

    #[test]
    fn protects_the_whole_inheritance_chain_of_a_kept_style() {
        let mut s = session();
        let a = style("ChainA", "Chain A", StyleKind::Paragraph);
        let mut b = style("ChainB", "Chain B", StyleKind::Paragraph);
        b.based_on = Some("ChainA".into());
        let mut c = style("ChainC", "Chain C", StyleKind::Paragraph);
        c.based_on = Some("ChainB".into());
        let styles = std::sync::Arc::make_mut(&mut s.doc.styles);
        styles.styles.push(a);
        styles.styles.push(b);
        styles.styles.push(c);
        s.run("document.setText", &json!({"text": "正文"})).unwrap();
        s.run("select.range", &json!({"anchor": {"block": 0, "off": 0}, "focus": {"block": 0, "off": 0}})).unwrap();
        s.run("para.style", &json!({"style": "Chain C"})).unwrap();

        let r = s.run("tools.cleanUnusedStyles", &json!({})).unwrap();
        assert_eq!(r["deleted"], json!(0), "{r}");
        assert!(s.doc.styles.get("ChainA").is_some(), "grandparent of a used style must stay");
        assert!(s.doc.styles.get("ChainB").is_some(), "parent of a used style must stay");
        assert!(s.doc.styles.get("ChainC").is_some());
    }

    #[test]
    fn cleanup_keeps_the_old_style_of_a_tracked_formatting_change() {
        let mut s = session();
        std::sync::Arc::make_mut(&mut s.doc.styles).styles.push(style("OldStyle", "Old Style", StyleKind::Paragraph));
        s.run("document.setText", &json!({"text": "正文"})).unwrap();
        {
            let p = s.doc.para_mut(StoryRef::Body, &Path::top(0)).unwrap();
            p.props.fmt_change =
                PropChange::boxed(0, ParaProps { style: Some("OldStyle".into()), ..Default::default() });
        }

        let r = s.run("tools.cleanUnusedStyles", &json!({})).unwrap();
        assert_eq!(r["deleted"], json!(0), "{r}");
        assert!(s.doc.styles.get("OldStyle").is_some(), "Reject must be able to restore the old style");
    }

    #[test]
    fn cleanup_protects_next_and_linked_dependencies_of_a_parent() {
        let mut s = session();
        let mut parent = style("CleanBase", "Clean Base", StyleKind::Paragraph);
        parent.next = Some("CleanNext".into());
        parent.linked = Some("CleanLinked".into());
        let mut used = style("CleanUsed", "Clean Used", StyleKind::Paragraph);
        used.based_on = Some("CleanBase".into());
        let styles = std::sync::Arc::make_mut(&mut s.doc.styles);
        styles.styles.push(parent);
        styles.styles.push(style("CleanNext", "Clean Next", StyleKind::Paragraph));
        styles.styles.push(style("CleanLinked", "Clean Linked", StyleKind::Character));
        styles.styles.push(used);
        s.run("document.setText", &json!({"text": "正文"})).unwrap();
        s.run("select.range", &json!({"anchor": {"block": 0, "off": 0}, "focus": {"block": 0, "off": 0}})).unwrap();
        s.run("para.style", &json!({"style": "Clean Used"})).unwrap();

        let _r = s.run("tools.cleanUnusedStyles", &json!({})).unwrap();
        assert!(s.doc.styles.get("CleanBase").is_some());
        assert!(s.doc.styles.get("CleanNext").is_some(), "`next` of an inherited style must be protected");
        assert!(s.doc.styles.get("CleanLinked").is_some(), "`linked` of an inherited style must be protected");
    }

    #[test]
    fn cleanup_filters_approvals_before_protecting_dependencies() {
        let mut s = session();
        let mut parent = style("UnapprovedBase", "Unapproved Base", StyleKind::Paragraph);
        parent.based_on = Some("ApprovedParent".into());
        let styles = std::sync::Arc::make_mut(&mut s.doc.styles);
        styles.styles.push(style("ApprovedParent", "Approved Parent", StyleKind::Paragraph));
        styles.styles.push(parent);

        let r = s.run("tools.cleanUnusedStyles", &json!({"delete": ["ApprovedParent"]})).unwrap();
        assert_eq!(r["deleted"], json!(0), "{r}");
        assert!(s.doc.styles.get("UnapprovedBase").is_some(), "the unapproved style stays");
        assert!(s.doc.styles.get("ApprovedParent").is_some(), "the retained style's parent must stay");
    }

    #[test]
    fn linked_twin_in_use_is_kept() {
        let mut s = session();
        std::sync::Arc::make_mut(&mut s.doc.styles).styles.push(style("Remark", "Remark", StyleKind::Paragraph));
        std::sync::Arc::make_mut(&mut s.doc.styles).styles.push(style("RemarkChar", "Remark Char", StyleKind::Character));
        s.run("document.setText", &json!({"text": "正文"})).unwrap();
        {
            let p = s.doc.para_mut(StoryRef::Body, &Path::top(0)).unwrap();
            p.runs = vec![Run { len: p.text.len(), props: CharProps { style: Some("RemarkChar".into()), ..Default::default() } }];
        }

        let _r = s.run("tools.cleanUnusedStyles", &json!({})).unwrap();
        assert!(s.doc.styles.get("Remark").is_some(), "base of an in-use twin must be kept");
    }

    #[test]
    fn selects_every_table_as_disjoint_segments() {
        let mut s = session();
        s.run("document.setText", &json!({"text": "正文"})).unwrap();
        s.run("insert.table", &json!({"rows": 1, "cols": 1})).unwrap();
        s.run("edit.goto", &json!({"block": 2})).unwrap();
        s.run("insert.table", &json!({"rows": 1, "cols": 1})).unwrap();

        let r = s.run("tools.selectAllTables", &json!({})).unwrap();
        assert_eq!(r["count"], json!(2), "{r}");
        let block = s.column.as_ref().expect("a disjoint column block");
        assert!(block.segments.len() >= 2, "one segment per table cell paragraph");
        // A collapsed sel makes the canvas skip selection painting, so the tables looked unselected.
        assert!(!s.sel.is_collapsed(), "the live selection must span the tables to be visible");
        assert_eq!(block.sel, s.sel, "the column block must match the live selection to be painted");
        assert!(s.column_segments().is_some(), "painting reads the disjoint segments");
        // The body paragraph between the tables must not be part of the selection.
        let selected: Vec<Path> = block.segments.iter().map(|(a, _)| a.path.clone()).collect();
        let non_cells: Vec<Path> = selected.iter().filter(|p| p.cell().is_none()).cloned().collect();
        assert!(non_cells.is_empty(), "only table cell paragraphs are selected, got {non_cells:?}");
    }

    #[test]
    fn selecting_tables_in_a_document_without_tables_is_empty() {
        let mut s = session();
        s.run("document.setText", &json!({"text": "只有正文"})).unwrap();
        let r = s.run("tools.selectAllTables", &json!({})).unwrap();
        assert_eq!(r["count"], json!(0), "{r}");
        assert!(s.column.is_none());
    }

    #[test]
    fn preview_lists_only_deletable_styles_without_changing_the_document() {
        let mut s = session();
        std::sync::Arc::make_mut(&mut s.doc.styles).styles.push(style("GhostA", "Ghost A", StyleKind::Paragraph));
        std::sync::Arc::make_mut(&mut s.doc.styles).styles.push(style("GhostB", "Ghost B", StyleKind::Paragraph));
        let before = s.doc.styles.styles.len();
        let r = s.run("tools.previewUnusedStyles", &json!({})).unwrap();
        let names: Vec<&str> = r["candidates"].as_array().unwrap().iter().filter_map(|c| c["name"].as_str()).collect();
        assert!(names.contains(&"Ghost A"), "{r}");
        assert!(names.contains(&"Ghost B"), "{r}");
        assert!(!names.contains(&"Normal"), "built-in styles are never candidates");
        assert_eq!(s.doc.styles.styles.len(), before, "preview must not delete anything");
    }

    #[test]
    fn unticked_styles_are_kept_during_cleanup() {
        let mut s = session();
        std::sync::Arc::make_mut(&mut s.doc.styles).styles.push(style("GhostA", "Ghost A", StyleKind::Paragraph));
        std::sync::Arc::make_mut(&mut s.doc.styles).styles.push(style("GhostB", "Ghost B", StyleKind::Paragraph));
        let r = s.run("tools.cleanUnusedStyles", &json!({"keep": ["GhostB"]})).unwrap();
        assert_eq!(r["deleted"], json!(1), "{r}");
        assert!(s.doc.styles.get("GhostA").is_none());
        assert!(s.doc.styles.get("GhostB").is_some(), "unticked style must stay");
    }

    #[test]
    fn cleanup_keeps_a_style_used_only_by_a_paragraph_mark() {
        let mut s = session();
        s.run("document.setText", &json!({"text": "x"})).unwrap();
        std::sync::Arc::make_mut(&mut s.doc.styles).styles.push(style("MarkFace", "Mark Face", StyleKind::Character));
        s.doc.para_mut(StoryRef::Body, &Path::top(0)).unwrap().mark.style = Some("MarkFace".into());

        let preview = s.run("tools.previewUnusedStyles", &json!({})).unwrap();
        let names: Vec<&str> = preview["candidates"].as_array().unwrap().iter().filter_map(|x| x["name"].as_str()).collect();
        assert!(!names.contains(&"Mark Face"), "paragraph-mark formatting still uses this style: {names:?}");

        s.run("tools.cleanUnusedStyles", &json!({"confirmed": true, "delete": ["MarkFace"]})).unwrap();
        assert!(s.doc.styles.get("MarkFace").is_some(), "cleanup must not delete a paragraph-mark style");
    }
}
