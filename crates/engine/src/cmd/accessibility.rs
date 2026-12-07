//! The accessibility checker (Review › Check Accessibility): what makes the body hard to use with
//! a screen reader or hard to read, as `{"kind": "error|warning|tip", "rule", "issue", "where",
//! "pos"?, "select"?, "fix"?, "action"?}` items.
//!
//! `where` is the paragraph (or table) path; `pos` a place to put the caret there; `select` the
//! range that selects the object an issue is about; `action` a command (`{"label", "command",
//! "params"}`) that fixes it, run with the caret at `pos` (or the object selected). The rules and
//! their wording are our own; the contrast rule uses the WCAG 2 contrast ratio.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use serde_json::{Value, json};
use wordcraft_doc::para::{InlineObject, OBJ};
use wordcraft_doc::props::{Rgb, TextColor, VMerge};
use wordcraft_doc::table::Table;
use wordcraft_doc::{Block, Document, Paragraph, Path, Pos, StoryRef};

/// Most issues reported (a hostile document can't make the report huge).
const MAX_ISSUES: usize = 500;
/// This many empty paragraphs in a row look like spacing made with Enter.
const BLANK_RUN: usize = 3;

/// How many tables deep [`nested_tables`] goes, a bound on its recursion. It is past the nesting
/// editing allows ([`wordcraft_doc::table::MAX_TABLE_DEPTH`]) and the 24 levels the .docx reader
/// keeps; a model built deeper some other way has its tables below this level left out.
const TABLE_WALK_DEPTH: usize = 32;

/// The tables inside a cell in `blocks` (at path `at`, inside `depth` tables), in document order
/// with a table before the ones inside it, each with the first paragraph directly in its cells if
/// it has one, into `out`. It stops at [`MAX_ISSUES`] tables, all a report can show: tables share
/// their blocks (a pasted table shares the tables in its cells with its source), so a small
/// document can stand for far more tables than it stores.
fn nested_tables(blocks: &[Arc<Block>], at: &mut Vec<u32>, depth: usize, out: &mut BTreeMap<Path, Option<Path>>) {
    for (i, b) in blocks.iter().enumerate() {
        if out.len() >= MAX_ISSUES {
            return;
        }
        let Block::Table(t) = &**b else { continue };
        at.push(i as u32);
        let me = (depth > 0).then(|| Path(at.clone()));
        if let Some(me) = &me {
            out.insert(me.clone(), None);
        }
        let mut first = None;
        'rows: for (r, row) in t.rows.iter().enumerate() {
            for (c, cell) in row.cells.iter().enumerate() {
                // Once the report is full, only this table's own first paragraph is still wanted.
                if first.is_some() && out.len() >= MAX_ISSUES {
                    break 'rows;
                }
                at.extend([r as u32, c as u32]);
                if first.is_none()
                    && let Some(k) = cell.blocks.iter().position(|b| b.as_para().is_some())
                {
                    let mut p = at.clone();
                    p.push(k as u32);
                    first = Some(Path(p));
                }
                if depth + 1 < TABLE_WALK_DEPTH {
                    nested_tables(&cell.blocks, at, depth + 1, out);
                }
                at.truncate(at.len().saturating_sub(2));
            }
        }
        if let Some(me) = me
            && let Some(f) = out.get_mut(&me)
        {
            *f = first;
        }
        at.pop();
    }
}

/// The checker's findings for `doc`, errors first, then warnings, then tips (each in document order).
pub fn check(doc: &Document) -> Vec<Value> {
    let mut c = Checker { doc, issues: Vec::new() };
    c.run();
    let rank = |v: &Value| match v["kind"].as_str() {
        Some("error") => 0,
        Some("warning") => 1,
        _ => 2,
    };
    c.issues.sort_by_key(rank);
    c.issues.truncate(MAX_ISSUES);
    c.issues
}

struct Checker<'a> {
    doc: &'a Document,
    issues: Vec<Value>,
}

fn at(path: &Path, off: usize) -> Pos {
    Pos { story: StoryRef::Body, path: path.clone(), off }
}

impl Checker<'_> {
    fn push(&mut self, v: Value) {
        if self.issues.len() < MAX_ISSUES * 2 {
            self.issues.push(v);
        }
    }

    fn run(&mut self) {
        let doc = self.doc;
        let mut last_level: Option<u8> = None;
        // Tables with a paragraph of their own (the ones the table rules look at).
        let mut tables: BTreeSet<Path> = BTreeSet::new();
        // Every table inside a cell, with its first own paragraph if it has one. Found by walking
        // the tables, not the paragraphs: the paragraph walk stops short of the deepest tables.
        let mut nested: BTreeMap<Path, Option<Path>> = BTreeMap::new();
        nested_tables(&doc.body, &mut Vec::new(), 0, &mut nested);
        let mut blank: Vec<Path> = Vec::new();
        for path in doc.para_paths(StoryRef::Body) {
            let Some(p) = doc.para(StoryRef::Body, &path) else { continue };
            if let Some((tp, _, _)) = path.cell() {
                tables.insert(tp);
            }
            self.objects(&path, p);
            // Empty paragraphs in a row (top level, no section break): spacing made with Enter.
            let consecutive = blank.last().is_none_or(|b| b.0.len() == 1 && path.0.len() == 1 && b.last() + 1 == path.last());
            if path.0.len() == 1 && p.text.trim().is_empty() && p.section.is_none() && consecutive {
                blank.push(path.clone());
            } else {
                self.blank_run(&blank);
                blank.clear();
                if path.0.len() == 1 && p.text.trim().is_empty() && p.section.is_none() {
                    blank.push(path.clone());
                }
            }
            let rp = doc.styles.resolve_para(&p.props);
            if let Some(l) = rp.outline_level.filter(|_| !p.plain_text().trim().is_empty()) {
                if let Some(prev) = last_level
                    && l > prev + 1
                {
                    self.push(json!({"kind": "warning", "rule": "headingOrder", "issue": format!("Heading level skipped (Heading {} after Heading {})", l + 1, prev + 1), "where": path.0, "pos": at(&path, 0), "fix": "Use the next heading level down, so the outline has no gaps"}));
                }
                last_level = Some(l);
            }
            if p.runs.iter().any(|r| r.props.link.is_some()) {
                let txt = p.plain_text().to_lowercase();
                if txt.contains("click here") {
                    self.push(json!({"kind": "tip", "rule": "linkText", "issue": "Link text \"click here\" isn't descriptive", "where": path.0, "pos": at(&path, 0)}));
                }
            }
            self.contrast(&path, p, rp.shading);
        }
        self.blank_run(&blank);
        // Table by table in document order (a path sorts before the paths inside it).
        let mut all: BTreeSet<&Path> = tables.iter().collect();
        all.extend(nested.keys());
        for tp in all {
            if let Some(first) = nested.get(tp) {
                // The caret goes in the table's own text, so the fix acts on it and not on a table
                // in its first cell or around it; a table with no text of its own gets no place.
                let mut v = json!({"kind": "warning", "rule": "nestedTable", "issue": "Table is inside another table's cell, which screen readers can lose track of", "where": tp.0, "fix": "Move the table out of the cell, or convert it to text (Table Layout › Convert to Text)"});
                if let Some(p) = first {
                    v["pos"] = json!(at(p, 0));
                }
                self.push(v);
            }
            if tables.contains(tp)
                && let Some(t) = doc.table(StoryRef::Body, tp)
            {
                self.table(tp, t);
            }
        }
        if doc.core.title.trim().is_empty() {
            self.push(json!({"kind": "tip", "rule": "docTitle", "issue": "Document has no title", "fix": "file.properties {title}"}));
        }
    }

    fn blank_run(&mut self, blank: &[Path]) {
        if blank.len() >= BLANK_RUN
            && let Some(first) = blank.first()
        {
            self.push(json!({"kind": "tip", "rule": "blankParagraphs", "issue": format!("{} empty paragraphs in a row", blank.len()), "where": first.0, "pos": at(first, 0), "fix": "Use Space Before/After (Layout › Paragraph) or a page break instead of empty paragraphs"}));
        }
    }

    /// Alt text and reading order of the drawings in paragraph `p`.
    fn objects(&mut self, path: &Path, p: &Paragraph) {
        for off in p.object_offsets() {
            let Some(o) = p.object_at(off).filter(|o| o.is_drawing()) else { continue };
            let pos = at(path, off);
            let select = json!({"anchor": pos, "focus": at(path, off + OBJ.len_utf8())});
            // Ink: every stroke is its own object, so asking about each would bury the report. A
            // hidden drawing isn't shown, so nobody reads it.
            if o.is_decorative() || o.ink().is_some() || o.frame().is_some_and(|(_, _, f)| f.hidden) {
                continue;
            }
            let titled = o.frame().is_some_and(|(_, _, f)| !f.alt.title.trim().is_empty());
            let described = !o.alt_text().trim().is_empty() || titled;
            if !described && !self.speaks_for_itself(o) {
                let (rule, issue) = match o {
                    InlineObject::Graphic { .. } => ("altText", "Chart or diagram has no alternative text"),
                    _ => ("altText", "Missing alternative text"),
                };
                self.push(json!({
                    "kind": "error", "rule": rule, "issue": issue, "what": kind_of(o), "where": path.0, "pos": pos, "select": select,
                    "fix": "Describe it in the Alt Text pane (object.altText), or mark it decorative",
                    "action": {"label": "Mark as decorative", "command": "object.altText", "params": {"decorative": true}},
                }));
            }
            if o.is_floating() {
                let mut v = json!({"kind": "tip", "rule": "floating", "issue": "Object isn't in line with text, so its reading order is unclear", "what": kind_of(o), "where": path.0, "pos": pos, "select": select, "fix": "Place it in line with text (Layout › Wrap Text)"});
                // Charts and diagrams keep their imported placement (see objects.rs).
                if !matches!(o, InlineObject::Graphic { .. }) {
                    v["action"] = json!({"label": "In Line with Text", "command": "arrange.wrap", "params": {"wrap": "inline"}});
                }
                self.push(v);
            }
        }
    }

    /// A text box with text in it is read out as that text.
    fn speaks_for_itself(&self, o: &InlineObject) -> bool {
        o.text_box().and_then(|id| self.doc.parts.get(&id)).is_some_and(|part| {
            part.blocks.iter().any(|b| match &**b {
                Block::Para(p) => !p.plain_text().trim().is_empty(),
                _ => true,
            })
        })
    }

    /// Text whose colour is too close to what it's drawn on (WCAG 2: 4.5:1, 3:1 for large text).
    fn contrast(&mut self, path: &Path, p: &Paragraph, para_shading: Option<Rgb>) {
        let doc = self.doc;
        let cell = path.cell().and_then(|(tp, r, c)| {
            let t = doc.table(StoryRef::Body, &tp)?;
            t.rows.get(r).and_then(|row| row.cells.get(c)).and_then(|c| c.props.shading).or(t.props.shading)
        });
        let page = doc.settings.page_color.unwrap_or(Rgb::WHITE);
        let mut start = 0usize;
        for r in &p.runs {
            let text = p.text.get(start..start.saturating_add(r.len)).unwrap_or("");
            start = start.saturating_add(r.len);
            if text.trim().is_empty() || r.props.hidden == Some(true) {
                continue;
            }
            let rc = doc.styles.resolve_char(p.props.style.as_deref(), &r.props);
            let TextColor::Rgb(fg) = rc.color else { continue };
            let bg = rc.highlight.or(rc.shading).or(para_shading).or(cell).unwrap_or(page);
            let ratio = contrast_ratio(fg, bg);
            let large = rc.size >= 18.0 || (rc.bold && rc.size >= 14.0);
            let need = if large { 3.0 } else { 4.5 };
            if ratio < need {
                let kind = if ratio < 3.0 { "warning" } else { "tip" };
                self.push(json!({"kind": kind, "rule": "contrast", "issue": format!("Text is hard to read: contrast {:.1}:1, {need}:1 needed", ratio), "where": path.0, "pos": at(path, 0), "fix": "Use a darker or lighter text colour, or change the shading behind it"}));
                return;
            }
        }
    }

    fn table(&mut self, tp: &Path, t: &Table) {
        let cell_pos = |r: usize, c: usize| {
            let mut v = tp.0.clone();
            v.extend([r as u32, c as u32, 0]);
            at(&Path(v), 0)
        };
        if t.props.caption.as_deref().is_none_or(|s| s.trim().is_empty()) && t.props.description.as_deref().is_none_or(|s| s.trim().is_empty()) {
            self.push(json!({"kind": "warning", "rule": "tableAltText", "issue": "Table has no alternative text", "where": tp.0, "pos": cell_pos(0, 0), "fix": "Give it a title or description (table.altText)"}));
        }
        if t.rows.len() >= 2 && !t.rows.first().is_some_and(|r| r.props.header) {
            self.push(json!({
                "kind": "warning", "rule": "tableHeader", "issue": "Table has no header row", "where": tp.0, "pos": cell_pos(0, 0),
                "fix": "Repeat the first row as a header row (table.repeatHeader)",
                "action": {"label": "Repeat Header Rows", "command": "table.repeatHeader", "params": {"value": true}},
            }));
        }
        let empty = |c: &wordcraft_doc::table::Cell| {
            c.blocks.iter().all(|b| match &**b {
                Block::Para(p) => p.text.trim().is_empty(),
                _ => false,
            })
        };
        // A table with nothing in it yet is being filled in, not used for spacing.
        let filled = !t.rows.iter().flat_map(|r| &r.cells).all(empty);
        if t.rows.len() >= 2 && filled {
            for (r, row) in t.rows.iter().enumerate() {
                if !row.cells.is_empty() && row.cells.iter().all(empty) {
                    self.push(json!({"kind": "warning", "rule": "blankRow", "issue": format!("Row {} of a table is empty: it looks like spacing", r + 1), "where": tp.0, "pos": cell_pos(r, 0), "fix": "Delete the row and use cell margins or spacing instead"}));
                }
            }
        }
        let cols = t.rows.iter().map(|r| r.cells.len()).max().unwrap_or(0);
        if cols >= 2 && t.rows.len() >= 2 && filled {
            for c in 0..cols.min(63) {
                if t.rows.iter().all(|row| row.cells.get(c).is_none_or(empty)) {
                    self.push(json!({"kind": "warning", "rule": "blankColumn", "issue": format!("Column {} of a table is empty: it looks like spacing", c + 1), "where": tp.0, "pos": cell_pos(0, c), "fix": "Delete the column and use cell margins instead"}));
                }
            }
        }
        if t.rows.iter().flat_map(|r| &r.cells).any(|c| c.span() > 1 || c.props.vmerge != VMerge::None) {
            self.push(json!({"kind": "tip", "rule": "mergedCells", "issue": "Table has merged cells, which screen readers can lose track of", "where": tp.0, "pos": cell_pos(0, 0), "fix": "Split the merged cells (Table Layout › Merge)"}));
        }
    }
}

fn kind_of(o: &InlineObject) -> &'static str {
    match o {
        InlineObject::Image { ole: Some(_), .. } => "object",
        InlineObject::Image { .. } => "picture",
        InlineObject::Graphic { .. } => "chart",
        InlineObject::Shape { story: Some(_), .. } => "textBox",
        InlineObject::Shape { .. } => "shape",
        InlineObject::Group { .. } => "group",
        _ => "object",
    }
}

/// WCAG 2 relative luminance of an sRGB colour.
fn luminance(c: Rgb) -> f64 {
    let ch = |v: u8| {
        let s = v as f64 / 255.0;
        if s <= 0.04045 { s / 12.92 } else { ((s + 0.055) / 1.055).powf(2.4) }
    };
    0.2126 * ch(c.0) + 0.7152 * ch(c.1) + 0.0722 * ch(c.2)
}

/// WCAG 2 contrast ratio of two colours, 1 to 21.
pub fn contrast_ratio(a: Rgb, b: Rgb) -> f64 {
    let (la, lb) = (luminance(a), luminance(b));
    let (hi, lo) = if la >= lb { (la, lb) } else { (lb, la) };
    (hi + 0.05) / (lo + 0.05)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::sync::Arc;

    use serde_json::json;
    use wordcraft_doc::props::Rgb;
    use wordcraft_doc::{Block, Cell, Document, Paragraph, Path, StoryRef, Table, para_block};

    use crate::Session;

    fn rules(s: &mut Session) -> Vec<(String, String)> {
        let v = s.run("file.accessibility", &json!({})).unwrap();
        v["issues"]
            .as_array()
            .unwrap()
            .iter()
            .map(|i| (i["kind"].as_str().unwrap().to_string(), i["rule"].as_str().unwrap_or("").to_string()))
            .collect()
    }

    #[test]
    fn contrast_ratio_matches_wcag() {
        assert!((super::contrast_ratio(Rgb::BLACK, Rgb::WHITE) - 21.0).abs() < 0.01);
        assert!((super::contrast_ratio(Rgb(0x77, 0x77, 0x77), Rgb::WHITE) - 4.48).abs() < 0.01);
    }

    #[test]
    fn shapes_need_alt_text_unless_decorative_and_the_fix_marks_them() {
        let mut s = Session::new(Document::from_text("Title"));
        s.doc.core.title = "T".into();
        s.run("insert.shape", &json!({"kind": "ellipse"})).unwrap();
        assert!(rules(&mut s).contains(&("error".into(), "altText".into())));
        // The issue says how to fix it: select the object, run the action.
        let v = s.run("file.accessibility", &json!({})).unwrap();
        let i = v["issues"].as_array().unwrap().iter().find(|i| i["rule"] == "altText").unwrap().clone();
        s.run("select.range", &i["select"]).unwrap();
        s.run(i["action"]["command"].as_str().unwrap(), &i["action"]["params"]).unwrap();
        assert!(!rules(&mut s).iter().any(|(_, r)| r == "altText"));
    }

    /// The `where` of every finding of `rule` in `doc`.
    fn wheres(doc: &Document, rule: &str) -> Vec<Vec<u32>> {
        super::check(doc).iter().filter(|i| i["rule"] == rule).map(|i| serde_json::from_value(i["where"].clone()).unwrap()).collect()
    }

    /// `inner` after the text of cell (`r`, `c`) of `outer`, with the paragraph a cell ends with after it.
    fn nest(outer: &mut Table, r: usize, c: usize, inner: Table) {
        let blocks = &mut outer.rows[r].cells[c].blocks;
        blocks.push(Arc::new(Block::Table(inner)));
        blocks.push(para_block(Paragraph::new()));
    }

    #[test]
    fn a_table_in_a_cell_is_reported_and_converting_it_clears_that() {
        let mut s = Session::new(Document::from_text("Intro"));
        s.doc.core.title = "T".into();
        s.run("caret.docEnd", &json!({})).unwrap();
        s.run("insert.table", &json!({"rows": 2, "cols": 2})).unwrap();
        s.run("text.insert", &json!({"text": "Year"})).unwrap();
        let outer = s.sel.focus.path.cell().unwrap().0.0;
        let mut cell = outer.clone();
        cell.extend([1, 1, 0]);
        s.run("caret.set", &json!({"pos": {"story": "body", "path": cell, "off": 0}})).unwrap();
        s.run("insert.table", &json!({"rows": 1, "cols": 2})).unwrap();
        s.run("text.insert", &json!({"text": "in"})).unwrap();

        // Reported once, on the inner table, alongside the rules every table gets; the outer table isn't nested.
        let nested = wheres(&s.doc, "nestedTable");
        assert_eq!(nested.len(), 1, "{nested:?}");
        assert!(nested[0].starts_with(&outer) && nested[0].len() > outer.len(), "{nested:?} is inside {outer:?}");
        let alt = wheres(&s.doc, "tableAltText");
        assert!(alt.contains(&outer) && alt.contains(&nested[0]), "{alt:?}");
        // The same once saved as .docx and opened again.
        let back = wordcraft_docx::read(&wordcraft_docx::write(&s.doc).unwrap()).unwrap();
        assert_eq!(wheres(&back, "nestedTable"), nested);

        // The fix it names, with the caret where the finding says, clears it; undo brings it back.
        let v = s.run("file.accessibility", &json!({})).unwrap();
        let i = v["issues"].as_array().unwrap().iter().find(|i| i["rule"] == "nestedTable").unwrap().clone();
        s.run("caret.set", &json!({"pos": i["pos"]})).unwrap();
        s.run("table.toText", &json!({})).unwrap();
        assert!(wheres(&s.doc, "nestedTable").is_empty());
        assert!(wheres(&s.doc, "tableAltText").contains(&outer), "the outer table is still a table");
        s.run("edit.undo", &json!({})).unwrap();
        assert_eq!(wheres(&s.doc, "nestedTable"), nested);
    }

    /// The path of every table in `blocks` (a story's, at `at`), tables in cells included.
    fn all_tables(blocks: &[Arc<Block>], at: &[u32], out: &mut Vec<Vec<u32>>) {
        for (i, b) in blocks.iter().enumerate() {
            let Block::Table(t) = &**b else { continue };
            let mut tp = at.to_vec();
            tp.push(i as u32);
            for (r, row) in t.rows.iter().enumerate() {
                for (c, cell) in row.cells.iter().enumerate() {
                    let mut cp = tp.clone();
                    cp.extend([r as u32, c as u32]);
                    all_tables(&cell.blocks, &cp, out);
                }
            }
            out.push(tp);
        }
    }

    #[test]
    fn only_tables_inside_cells_are_nested() {
        let grid = || Table::new(2, 2, 200.0);
        let mut doc = Document::from_text("Intro");
        doc.core.title = "T".into();
        // Two tables one after the other, nothing between them.
        doc.body.push(Arc::new(Block::Table(grid())));
        doc.body.push(Arc::new(Block::Table(grid())));
        // Tables side by side in two cells of a row, and two in a row in one cell.
        let mut side = grid();
        nest(&mut side, 0, 0, grid());
        nest(&mut side, 0, 1, grid());
        nest(&mut side, 1, 0, grid());
        side.rows[1].cells[0].blocks.insert(2, Arc::new(Block::Table(grid())));
        doc.body.push(Arc::new(Block::Table(side)));
        // Merged cells above a cell holding a table.
        let mut merged = grid();
        let mut wide = Cell::with_text("Both");
        wide.props.span = 2;
        merged.rows[0].cells = vec![wide];
        nest(&mut merged, 1, 1, grid());
        doc.body.push(Arc::new(Block::Table(merged)));
        // Three tables deep.
        let mut middle = grid();
        nest(&mut middle, 0, 0, grid());
        let mut deep = grid();
        nest(&mut deep, 0, 0, middle);
        doc.body.push(Arc::new(Block::Table(deep)));
        // A table whose only cell holds nothing but another table: no paragraph of its own.
        let mut bare = Table::new(1, 1, 200.0);
        bare.rows[0].cells[0].blocks = vec![Arc::new(Block::Table(grid()))];
        let mut around = grid();
        nest(&mut around, 0, 0, bare);
        doc.body.push(Arc::new(Block::Table(around)));
        doc.body.push(para_block(Paragraph::new()));

        let mut tables = Vec::new();
        all_tables(&doc.body, &[], &mut tables);
        let (mut inside, top): (Vec<_>, Vec<_>) = tables.into_iter().partition(|t| t.len() > 1);
        assert!(top.len() >= 2 && inside.len() >= 8, "the fixture has tables at both levels");
        // Every table in a cell is reported once, and no table at the top level is.
        let mut nested = wheres(&doc, "nestedTable");
        nested.sort();
        inside.sort();
        assert_eq!(nested, inside);
        // The merged cells are still reported, once, on the table that has them.
        let merged_at = wheres(&doc, "mergedCells");
        assert_eq!(merged_at.len(), 1, "{merged_at:?}");
        let t = doc.table(StoryRef::Body, &Path(merged_at[0].clone())).unwrap();
        assert!(t.rows.iter().flat_map(|r| &r.cells).any(|c| c.span() > 1));
        // Each finding's place is the first paragraph directly in its table (these have one in
        // every cell), and a table with no paragraph of its own has none.
        let paras = doc.para_paths(StoryRef::Body);
        let mut bare = 0;
        for i in super::check(&doc).iter().filter(|i| i["rule"] == "nestedTable") {
            let tp: Vec<u32> = serde_json::from_value(i["where"].clone()).unwrap();
            let own = paras.iter().find(|p| p.cell().is_some_and(|c| c.0.0 == tp));
            match own {
                Some(first) => assert_eq!(i["pos"]["path"], json!(first.0), "{tp:?}"),
                None => {
                    bare += 1;
                    assert!(i.get("pos").is_none(), "{tp:?} has no paragraph to put the caret in");
                }
            }
        }
        assert_eq!(bare, 1, "the fixture has one table with no paragraph of its own");
    }

    /// Every table in a cell gets the warning, with its own paragraph as the place, however deep.
    fn every_nested_table_is_reported_at_its_own_paragraph(doc: &Document) {
        let mut tables = Vec::new();
        all_tables(&doc.body, &[], &mut tables);
        let mut inside: Vec<_> = tables.into_iter().filter(|t| t.len() > 1).collect();
        inside.sort();
        let issues = super::check(doc);
        let found: Vec<&serde_json::Value> = issues.iter().filter(|i| i["rule"] == "nestedTable").collect();
        let mut nested: Vec<Vec<u32>> = found.iter().map(|i| serde_json::from_value(i["where"].clone()).unwrap()).collect();
        nested.sort();
        assert_eq!(nested, inside);
        for i in found {
            let pos: wordcraft_doc::Pos = serde_json::from_value(i["pos"].clone()).unwrap();
            assert!(doc.para(StoryRef::Body, &pos.path).is_some(), "{pos:?} is a paragraph");
            assert_eq!(serde_json::to_value(pos.path.cell().unwrap().0.0).unwrap(), i["where"], "in the table itself");
        }
    }

    #[test]
    fn tables_nested_deeper_than_the_paragraph_walk_are_reported() {
        // As deep as editing allows: each table inserted in the cell of the one before.
        let mut s = Session::new(Document::from_text("Intro"));
        s.doc.core.title = "T".into();
        s.run("caret.docEnd", &json!({})).unwrap();
        for _ in 0..wordcraft_doc::table::MAX_TABLE_DEPTH {
            s.run("insert.table", &json!({"rows": 1, "cols": 1})).unwrap();
        }
        let mut tables = Vec::new();
        all_tables(&s.doc.body, &[], &mut tables);
        let deepest = tables.iter().map(|t| Path(t.clone()).depth()).max().unwrap();
        assert!(deepest > wordcraft_doc::PARA_WALK_DEPTH, "the tables go deeper than the paragraph walk ({deepest})");
        every_nested_table_is_reported_at_its_own_paragraph(&s.doc);

        // Deeper still, as a .docx file can be, saved and opened again: each table with its own
        // paragraph after the table inside it.
        let mut t = Table::new(1, 1, 200.0);
        for _ in 1..24 {
            let mut outer = Table::new(1, 1, 200.0);
            outer.rows[0].cells[0].blocks.insert(0, Arc::new(Block::Table(t)));
            t = outer;
        }
        let mut doc = Document::from_text("Intro");
        doc.core.title = "T".into();
        doc.body.push(Arc::new(Block::Table(t)));
        doc.body.push(para_block(Paragraph::new()));
        let back = wordcraft_docx::read(&wordcraft_docx::write(&doc).unwrap()).unwrap();
        let mut tables = Vec::new();
        all_tables(&back.body, &[], &mut tables);
        assert!(tables.len() > wordcraft_doc::table::MAX_TABLE_DEPTH, "the .docx keeps {} levels", tables.len());
        every_nested_table_is_reported_at_its_own_paragraph(&back);
    }

    /// A chain of `levels` tables, each in the only cell of the one around it, before that cell's paragraph.
    fn chain(levels: usize) -> Table {
        let mut t = Table::new(1, 1, 200.0);
        for _ in 1..levels {
            let mut outer = Table::new(1, 1, 200.0);
            outer.rows[0].cells[0].blocks.insert(0, Arc::new(Block::Table(t)));
            t = outer;
        }
        t
    }

    #[test]
    fn the_table_walk_stops_at_its_depth_bound() {
        let levels = super::TABLE_WALK_DEPTH + 8;
        let mut nested = BTreeMap::new();
        super::nested_tables(&[Arc::new(Block::Table(chain(levels)))], &mut Vec::new(), 0, &mut nested);
        assert!(!nested.is_empty() && nested.len() < levels - 1, "{} of {} nested tables", nested.len(), levels - 1);
        assert!(nested.keys().all(|p| p.depth() < super::TABLE_WALK_DEPTH), "only the tables above the bound");
    }

    #[test]
    fn tables_shared_many_times_are_walked_only_as_far_as_the_report_goes() {
        // Each level's cell holds the level below twice, the same table both times, as pasting a
        // table twice leaves it: 12 levels stored, thousands of tables in the document. Each table
        // has alt text and one row, so nesting is all there is to report.
        let titled = || {
            let mut t = Table::new(1, 1, 200.0);
            t.props.caption = Some("Totals".into());
            t
        };
        let mut t = titled();
        for _ in 1..12 {
            let inner = Arc::new(Block::Table(t));
            let mut outer = titled();
            outer.rows[0].cells[0].blocks.splice(0..0, [inner.clone(), inner]);
            t = outer;
        }
        let mut doc = Document::from_text("Intro");
        doc.core.title = "T".into();
        doc.body.push(Arc::new(Block::Table(t)));
        doc.body.push(para_block(Paragraph::new()));
        let mut tables = Vec::new();
        all_tables(&doc.body, &[], &mut tables);
        let mut inside: Vec<_> = tables.into_iter().filter(|t| t.len() > 1).collect();
        inside.sort();
        assert!(inside.len() > 2 * super::MAX_ISSUES, "the document stands for {} nested tables", inside.len());

        let mut nested = BTreeMap::new();
        super::nested_tables(&doc.body, &mut Vec::new(), 0, &mut nested);
        // It keeps as many as the report holds, no more and no fewer: the first in document order.
        assert_eq!(nested.len(), super::MAX_ISSUES, "the walk kept {} tables", nested.len());
        let kept: Vec<Vec<u32>> = nested.keys().map(|p| p.0.clone()).collect();
        assert_eq!(kept[..], inside[..kept.len()]);
        // And the report is full of them, in that order.
        let report = super::check(&doc);
        let shown = wheres(&doc, "nestedTable");
        assert_eq!(shown.len(), report.len(), "nothing but nesting to report");
        assert_eq!(report.len(), super::MAX_ISSUES, "the report is full");
        assert_eq!(shown[..], kept[..]);
    }

    #[test]
    fn a_nested_table_is_reported_in_document_order_even_when_the_report_is_full() {
        let mut outer = Table::new(2, 2, 200.0);
        nest(&mut outer, 0, 0, Table::new(2, 2, 100.0));
        let mut doc = Document::from_text("Intro");
        doc.core.title = "T".into();
        doc.body.push(Arc::new(Block::Table(outer)));
        // Enough later tables, each with warnings of its own, to fill the report.
        for _ in 0..super::MAX_ISSUES {
            doc.body.push(Arc::new(Block::Table(Table::new(2, 2, 200.0))));
        }
        doc.body.push(para_block(Paragraph::new()));
        let issues = super::check(&doc);
        let nested = issues.iter().position(|i| i["rule"] == "nestedTable").expect("the nested table is still reported");
        let later = issues.iter().position(|i| i["where"].as_array().is_some_and(|w| w.len() == 1 && w[0].as_u64() > Some(1))).unwrap();
        assert!(nested < later, "a nested table early in the document is reported before a later table");
    }

    #[test]
    fn a_nested_table_starting_with_a_table_is_found_and_fixed_by_its_own_paragraph() {
        // A table A whose cell holds B; B's first cell starts with a table C, then B's own text.
        let mut b = Table::new(3, 2, 200.0);
        b.rows[0].cells[0].blocks.insert(0, Arc::new(Block::Table(Table::new(1, 1, 100.0))));
        let mut a = Table::new(2, 2, 200.0);
        nest(&mut a, 1, 1, b);
        let mut doc = Document::from_text("Intro");
        doc.core.title = "T".into();
        doc.body.push(Arc::new(Block::Table(a)));
        doc.body.push(para_block(Paragraph::new()));
        let mut s = Session::new(doc);
        let rows_of = |s: &Session| {
            let mut tables = Vec::new();
            all_tables(&s.doc.body, &[], &mut tables);
            let mut rows: Vec<usize> = tables.iter().map(|t| s.doc.table(StoryRef::Body, &Path(t.clone())).unwrap().rows.len()).collect();
            rows.sort();
            rows
        };
        assert_eq!(rows_of(&s), vec![1, 2, 3]);

        let v = s.run("file.accessibility", &json!({})).unwrap();
        let issues = v["issues"].as_array().unwrap();
        let b_at = issues
            .iter()
            .filter(|i| i["rule"] == "nestedTable")
            .map(|i| i["where"].clone())
            .min_by_key(|w| w.as_array().map_or(0, Vec::len))
            .unwrap();
        let i = issues.iter().find(|i| i["rule"] == "nestedTable" && i["where"] == b_at).unwrap().clone();
        s.run("caret.set", &json!({"pos": i["pos"]})).unwrap();
        let b_path: Vec<u32> = serde_json::from_value(b_at).unwrap();
        assert_eq!(s.sel.focus.path.cell().map(|c| c.0.0), Some(b_path), "the caret is in B itself, not in C or outside");
        // The fix it names converts B: A (2 rows) and C (1 row) stay tables.
        s.run("table.toText", &json!({})).unwrap();
        assert_eq!(rows_of(&s), vec![1, 2]);
    }

    #[test]
    fn tables_blank_paragraphs_and_contrast_are_reported() {
        let mut s = Session::new(Document::from_text("Intro"));
        s.doc.core.title = "T".into();
        // Light grey text on white.
        s.run("select.all", &json!({})).unwrap();
        s.run("format.color", &json!({"color": "BBBBBB"})).unwrap();
        s.run("caret.docEnd", &json!({})).unwrap();
        for _ in 0..4 {
            s.run("text.newParagraph", &json!({})).unwrap();
        }
        s.run("insert.table", &json!({"rows": 3, "cols": 2})).unwrap();
        s.run("text.insert", &json!({"text": "Year"})).unwrap();
        let r = rules(&mut s);
        for want in
            [("warning", "contrast"), ("tip", "blankParagraphs"), ("warning", "tableHeader"), ("warning", "tableAltText"), ("warning", "blankRow")]
        {
            assert!(r.contains(&(want.0.into(), want.1.into())), "{want:?} in {r:?}");
        }
        // Fix the header row from the issue's action, with the caret where it says.
        let v = s.run("file.accessibility", &json!({})).unwrap();
        let i = v["issues"].as_array().unwrap().iter().find(|i| i["rule"] == "tableHeader").unwrap().clone();
        s.run("caret.set", &json!({"pos": i["pos"]})).unwrap();
        s.run(i["action"]["command"].as_str().unwrap(), &i["action"]["params"]).unwrap();
        assert!(!rules(&mut s).iter().any(|(_, r)| r == "tableHeader"));
    }
}
