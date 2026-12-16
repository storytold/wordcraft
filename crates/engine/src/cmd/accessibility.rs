//! The accessibility checker (Review › Check Accessibility): what makes the body hard to use with
//! a screen reader or hard to read, as `{"kind": "error|warning|tip", "rule", "issue", "where",
//! "pos"?, "select"?, "fix"?, "action"?}` items.
//!
//! `where` is the paragraph (or table) path; `pos` a place to put the caret there; `select` the
//! range that selects the object an issue is about; `action` a command (`{"label", "command",
//! "params"}`) that fixes it, run with the caret at `pos` (or the object selected). The rules and
//! their wording are our own; the contrast rule uses the WCAG 2 contrast ratio.

use serde_json::{Value, json};
use wordcraft_doc::para::{COLUMN_BREAK, InlineObject, OBJ, PAGE_BREAK};
use wordcraft_doc::props::{Rgb, TextColor, VMerge};
use wordcraft_doc::table::Table;
use wordcraft_doc::{Block, Document, Paragraph, Path, Pos, StoryRef};

/// Most issues reported (a hostile document can't make the report huge).
const MAX_ISSUES: usize = 500;
/// This many empty paragraphs in a row look like spacing made with Enter.
const BLANK_RUN: usize = 3;

/// The checker's findings for `doc`, errors first, then warnings, then tips.
pub fn check(doc: &Document) -> Vec<Value> {
    let mut c = Checker { doc, issues: [Vec::new(), Vec::new(), Vec::new()] };
    c.run();
    c.visual_headings();
    let mut issues: Vec<Value> = c.issues.into_iter().flatten().collect();
    issues.truncate(MAX_ISSUES);
    issues
}

struct Checker<'a> {
    doc: &'a Document,
    /// Findings by severity: errors, warnings, tips.
    issues: [Vec<Value>; 3],
}

fn at(path: &Path, off: usize) -> Pos {
    Pos { story: StoryRef::Body, path: path.clone(), off }
}

impl Checker<'_> {
    /// Keep `v` unless the buffer is full of findings at least as severe: a more severe finding
    /// displaces the latest of the least severe ones.
    fn push(&mut self, v: Value) {
        let rank = match v["kind"].as_str() {
            Some("error") => 0,
            Some("warning") => 1,
            _ => 2,
        };
        if self.issues.iter().map(Vec::len).sum::<usize>() >= MAX_ISSUES * 2 {
            let Some(worst) = self.issues.iter().rposition(|bucket| !bucket.is_empty()).filter(|&w| w > rank) else { return };
            self.issues[worst].pop();
        }
        self.issues[rank].push(v);
    }

    fn run(&mut self) {
        let doc = self.doc;
        let mut last_level: Option<u8> = None;
        let mut tables: Vec<Path> = Vec::new();
        let mut blank: Vec<Path> = Vec::new();
        for path in doc.para_paths(StoryRef::Body) {
            let Some(p) = doc.para(StoryRef::Body, &path) else { continue };
            if let Some((tp, _, _)) = path.cell()
                && !tables.contains(&tp)
            {
                tables.push(tp);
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
        for tp in tables {
            if let Some(t) = doc.table(StoryRef::Body, &tp) {
                self.table(&tp, t);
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

/// The longest label, and the length (in visible characters) a paragraph must pass to count as
/// prose; the warning itself needs a repeated label/prose pattern whose labels are bold and at
/// least 1.25 times as large as the prose that follows.
const VISUAL_HEADING_LENGTH: usize = 80;
/// Characters that end a sentence, in the scripts the checker knows.
const SENTENCE_END: [char; 10] = ['.', '!', '?', '\u{3002}', '\u{FF01}', '\u{FF1F}', '\u{FF0E}', '\u{061F}', '\u{06D4}', '\u{0964}'];
/// Characters that end a clause and so a label that is a sentence part, not a heading.
const CLAUSE_END: [char; 4] = [':', ';', '\u{FF1A}', '\u{FF1B}'];

fn is_visual_heading_label(text: &str) -> bool {
    text.chars().next().is_some_and(char::is_alphabetic)
        && text.chars().take(VISUAL_HEADING_LENGTH + 1).count() <= VISUAL_HEADING_LENGTH
        && !text.contains(['\n', '\r', '\t', PAGE_BREAK, COLUMN_BREAK])
        && !text.ends_with(|c| SENTENCE_END.contains(&c) || CLAUSE_END.contains(&c))
}

enum VisualParagraph {
    Label(f32),
    Prose { size: f32, substantial: bool },
}

fn visual_heading_paragraph(doc: &Document, paragraph: &Paragraph) -> Option<VisualParagraph> {
    let para = doc.styles.resolve_para(&paragraph.props);
    // A localized file keeps its own style ids, so the name identifies Title and Subtitle too.
    let is_title = |style: &wordcraft_doc::styles::Style| {
        matches!(style.id.as_str(), "Title" | "Subtitle") || ["Title", "Subtitle"].iter().any(|name| style.name.trim().eq_ignore_ascii_case(name))
    };
    let title_style =
        paragraph.props.style.as_deref().is_some_and(|id| matches!(id, "Title" | "Subtitle") || doc.styles.chain(id).into_iter().any(is_title));
    if title_style
        || para.outline_level.is_some()
        || para.numbering.is_some_and(|list| list.num != 0)
        || paragraph.props.list_item.is_some()
        || paragraph.objects.iter().any(|object| !object.is_marker() && !matches!(object, InlineObject::NoteRef { .. }))
    {
        return None;
    }
    // Measure visible text and formatting without zero-width markers or tracked deletions.
    let mut label = String::new();
    let mut chars = 0;
    let mut visible_chars = 0;
    let mut smallest = f32::INFINITY;
    let mut largest = 0.0_f32;
    let mut bold = true;
    for (range, props) in paragraph.run_ranges() {
        let style = doc.styles.resolve_char(paragraph.props.style.as_deref(), props);
        if style.hidden || props.del.is_some() {
            continue;
        }
        let text = paragraph.text.get(range)?;
        let complex = style.complex();
        // Only a possible short label needs its text retained.
        for ch in text.chars() {
            if ch == OBJ || (chars == 0 && ch.is_whitespace()) {
                continue;
            }
            if chars <= VISUAL_HEADING_LENGTH {
                chars += 1;
                label.push(ch);
            }
            if !ch.is_whitespace() {
                visible_chars = chars;
                // Measure what layout draws: complex-script text has its own size and weight, and
                // superscript and subscript text is smaller than its nominal size.
                let drawn = if style.uses_complex(ch) { &complex } else { &style };
                let size = drawn.draw_size();
                smallest = smallest.min(size);
                largest = largest.max(size);
                bold &= drawn.bold;
            }
        }
    }
    let substantial = visible_chars > VISUAL_HEADING_LENGTH;
    let label = label.trim();
    let short_prose = label.ends_with(SENTENCE_END) && label.split_whitespace().nth(1).is_some();
    if largest > 0.0 && (substantial || short_prose) {
        Some(VisualParagraph::Prose { size: largest, substantial })
    } else if bold && smallest.is_finite() && is_visual_heading_label(label) {
        Some(VisualParagraph::Label(smallest))
    } else {
        None
    }
}

impl Checker<'_> {
    /// A repeated label/prose pattern provides stronger evidence than a single prominent line.
    fn visual_headings(&mut self) {
        let doc = self.doc;
        let mut pending = None;
        let mut previous: Option<(usize, f32, bool)> = None;
        for (index, block) in doc.body.iter().enumerate() {
            match block.as_para().and_then(|para| visual_heading_paragraph(doc, para)) {
                Some(VisualParagraph::Label(size)) => {
                    if pending.replace((index, size)).is_some() {
                        previous = None;
                    }
                }
                Some(VisualParagraph::Prose { size: prose_size, substantial }) => {
                    let Some((at, size)) = pending.take() else { continue };
                    if !substantial || size < prose_size * 1.25 {
                        previous = None;
                        continue;
                    }
                    let matched = previous.filter(|&(_, last_size, _)| (size - last_size).abs() < 0.1);
                    if let Some((last, _, reported)) = matched {
                        if !reported {
                            self.visual_heading_at(last);
                        }
                        self.visual_heading_at(at);
                    }
                    previous = Some((at, size, matched.is_some()));
                }
                None => {
                    pending = None;
                    previous = None;
                }
            }
        }
    }

    fn visual_heading_at(&mut self, index: usize) {
        let pos = Pos::body(index, 0);
        self.push(json!({
            "kind": "warning", "rule": "visualHeading",
            "issue": "This line looks like a heading but is not in the document outline",
            "where": pos.path.0, "pos": pos,
            "fix": "Choose the appropriate heading level in Home › Styles",
        }));
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use wordcraft_doc::Document;
    use wordcraft_doc::props::Rgb;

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

    const PROSE: &str = "The class will read the chapter before the first meeting and bring one question for discussion.";

    fn heading_fixture(labels: &[&str]) -> Document {
        let text = labels.iter().flat_map(|label| [*label, PROSE]).collect::<Vec<_>>().join("\n");
        let mut doc = Document::from_text(&text);
        doc.core.title = "Course handout".into();
        doc
    }

    fn style_heading_labels(doc: &mut Document, labels: &[usize], size: f32) {
        use wordcraft_doc::{Path, StoryRef};

        for &index in labels {
            let p = doc.para_mut(StoryRef::Body, &Path::top(index)).unwrap();
            p.format(0, p.text.len(), &|props| {
                props.bold = Some(true);
                props.size = Some(size);
            })
            .unwrap();
        }
    }

    #[test]
    fn accessibility_reports_repeated_visual_heading_labels() {
        let mut doc = heading_fixture(&["Week one overview", "Reading list", "Assignment"]);
        style_heading_labels(&mut doc, &[0, 2, 4], 20.0);
        let mut s = Session::new(doc);
        let before = s.sel.clone();
        let report = s.run("file.accessibility", &json!({})).unwrap();
        let warnings: Vec<_> = report["issues"].as_array().unwrap().iter().filter(|i| i["rule"] == "visualHeading").collect();
        let positions: Vec<_> = warnings.iter().map(|i| i["pos"].clone()).collect();
        assert_eq!(positions, [0, 2, 4].map(|i| json!({"story": "body", "path": [i], "off": 0})));
        assert!(warnings.iter().all(|issue| issue["kind"] == "warning" && issue["action"].is_null()));
        assert_eq!(s.sel, before);
    }

    #[test]
    fn accessibility_visual_headings_distinguish_titles_prose_and_outline() {
        use wordcraft_doc::{Path, StoryRef};

        let mut real = heading_fixture(&["Week one overview", "Reading list"]);
        style_heading_labels(&mut real, &[0, 2], 20.0);
        for (index, level) in [(0, 0), (2, 2)] {
            let p = real.para_mut(StoryRef::Body, &Path::top(index)).unwrap();
            p.props.outline_level = Some(level);
        }
        assert_eq!(rules(&mut Session::new(real)), [("warning".into(), "headingOrder".into())]);

        let mut front = heading_fixture(&["Course handout", "A single callout"]);
        style_heading_labels(&mut front, &[0, 2], 20.0);
        front.para_mut(StoryRef::Body, &Path::top(0)).unwrap().props.style = Some("Title".into());
        let mut emphasis = heading_fixture(&["Important", "Check the figures"]);
        style_heading_labels(&mut emphasis, &[0, 2], 11.0);
        let mut inline = heading_fixture(&["Important note with a plain ending", "Another line with a plain ending"]);
        for index in [0, 2] {
            inline
                .para_mut(StoryRef::Body, &Path::top(index))
                .unwrap()
                .format(0, 5, &|props| {
                    props.bold = Some(true);
                    props.size = Some(20.0);
                })
                .unwrap();
        }
        for doc in [
            front,
            emphasis,
            inline,
            Document::from_text("Dear Alex,\nThank you for your help.\nMorgan"),
            Document::from_text(&[PROSE; 60].join("\n")),
        ] {
            assert!(!rules(&mut Session::new(doc)).iter().any(|(_, rule)| rule == "visualHeading"));
        }
    }

    fn visual_heading_paths(doc: Document) -> Vec<serde_json::Value> {
        let report = Session::new(doc).run("file.accessibility", &json!({})).unwrap();
        report["issues"].as_array().unwrap().iter().filter(|i| i["rule"] == "visualHeading").map(|i| i["where"].clone()).collect()
    }

    #[test]
    fn accessibility_visual_headings_ignore_bookmark_markers() {
        use std::sync::Arc;
        use wordcraft_doc::numbering::ListKind;
        use wordcraft_doc::para::OBJ;
        use wordcraft_doc::props::{CharProps, NumRef};
        use wordcraft_doc::{InlineObject, Path, StoryRef};

        let mut doc = heading_fixture(&["Week one overview", "Reading list"]);
        style_heading_labels(&mut doc, &[0, 2], 20.0);
        let expected = [json!([0]), json!([2])];
        assert_eq!(visual_heading_paths(doc.clone()), expected);

        let bookmark = |index| {
            let mut bookmarked = doc.clone();
            let p = bookmarked.para_mut(StoryRef::Body, &Path::top(index)).unwrap();
            let marker = CharProps { bold: Some(false), size: Some(72.0), ..Default::default() };
            p.insert_object(p.len(), InlineObject::BookmarkEnd { name: "Section".into() }, &marker).unwrap();
            p.insert_object(0, InlineObject::BookmarkStart { name: "Section".into() }, &marker).unwrap();
            bookmarked
        };
        for index in 0..4 {
            assert_eq!(visual_heading_paths(bookmark(index)), expected, "bookmark in paragraph {index}");
        }

        let mut drawn = bookmark(0);
        let p = drawn.para_mut(StoryRef::Body, &Path::top(0)).unwrap();
        let label = CharProps { bold: Some(true), size: Some(20.0), ..Default::default() };
        p.insert_object(OBJ.len_utf8(), InlineObject::Equation { linear: "x+y".into(), display: false, math: Default::default() }, &label).unwrap();
        assert!(visual_heading_paths(drawn).is_empty(), "a visible inline equation still interrupts the pattern");

        let mut title = bookmark(0);
        title.para_mut(StoryRef::Body, &Path::top(0)).unwrap().props.style = Some("Title".into());
        assert!(visual_heading_paths(title).is_empty(), "a bookmarked Title is still excluded");

        let mut continuation = bookmark(0);
        continuation.para_mut(StoryRef::Body, &Path::top(0)).unwrap().props.list_item = Some(0);
        assert!(visual_heading_paths(continuation).is_empty(), "a bookmarked list continuation is still excluded");

        let mut numbered = bookmark(0);
        let num = Arc::make_mut(&mut numbered.numbering).add_list(ListKind::Numbered);
        numbered.para_mut(StoryRef::Body, &Path::top(0)).unwrap().props.numbering = Some(NumRef { num, level: 0 });
        assert!(visual_heading_paths(numbered).is_empty(), "a bookmarked numbered list item is still excluded");
    }

    #[test]
    fn accessibility_keeps_warnings_when_tips_fill_the_report() {
        use wordcraft_doc::{Path, StoryRef};

        let mut doc = heading_fixture(&["Week one overview", "Reading list"]);
        style_heading_labels(&mut doc, &[0, 2], 20.0);
        let mut text = vec!["click here"; 1100].join("\n");
        text.push('\n');
        let tips = Document::from_text(&text);
        let offset = tips.body.len();
        doc.body.splice(0..0, tips.body.iter().cloned());
        for index in 0..offset {
            let p = doc.para_mut(StoryRef::Body, &Path::top(index)).unwrap();
            let len = p.text.len();
            p.format(0, len, &|props| props.link = Some("https://example.com".into())).unwrap();
        }
        let report = Session::new(doc).run("file.accessibility", &json!({})).unwrap();
        let issues = report["issues"].as_array().unwrap();
        assert!(issues.iter().filter(|i| i["rule"] == "visualHeading").count() >= 2);
        assert!(issues.iter().any(|i| i["rule"] == "linkText"));
        assert!(issues.len() <= super::MAX_ISSUES);
    }

    #[test]
    fn accessibility_visual_headings_follow_drawn_formatting_and_text() {
        use wordcraft_doc::props::VertAlign;
        use wordcraft_doc::{Path, StoryRef};

        let base = {
            let mut doc = heading_fixture(&["Week one overview", "Reading list"]);
            style_heading_labels(&mut doc, &[0, 2], 20.0);
            doc
        };
        let each = |doc: &Document, f: &dyn Fn(&mut wordcraft_doc::Paragraph)| {
            let mut doc = doc.clone();
            for index in [0, 2] {
                f(doc.para_mut(StoryRef::Body, &Path::top(index)).unwrap());
            }
            doc
        };
        let expected = vec![json!([0]), json!([2])];

        // A section break on prose, a footnote reference or a bookmark does not hide the labels.
        let mut sectioned = base.clone();
        sectioned.para_mut(StoryRef::Body, &Path::top(1)).unwrap().section = Some(Default::default());
        assert_eq!(visual_heading_paths(sectioned), expected);
        let mut noted = base.clone();
        let p = noted.para_mut(StoryRef::Body, &Path::top(1)).unwrap();
        let end = p.len();
        let note = wordcraft_doc::InlineObject::NoteRef { kind: wordcraft_doc::para::NoteKind::Footnote, id: 1, custom: String::new() };
        p.insert_object(end, note, &Default::default()).unwrap();
        assert_eq!(visual_heading_paths(noted), expected);

        // Page and column breaks, and sentence punctuation of other scripts, are not a label.
        for ch in ['\u{000C}', '\u{000E}'] {
            let mut doc = heading_fixture(&[&format!("Alpha{ch}Beta"), &format!("Gamma{ch}Delta")]);
            style_heading_labels(&mut doc, &[0, 2], 20.0);
            assert!(visual_heading_paths(doc).is_empty(), "{ch:?}");
        }
        let mut cjk = heading_fixture(&[
            "\u{4eca}\u{65e5}\u{306f}\u{6674}\u{308c}\u{3067}\u{3059}\u{3002}",
            "\u{660e}\u{65e5}\u{3082}\u{6674}\u{308c}\u{3067}\u{3059}\u{3002}",
        ]);
        style_heading_labels(&mut cjk, &[0, 2], 20.0);
        assert!(visual_heading_paths(cjk).is_empty());

        // Superscript labels are drawn at 0.65 of their size, too small to stand out.
        let small = each(&base, &|p| {
            let len = p.text.len();
            p.format(0, len, &|props| props.vert_align = Some(VertAlign::Superscript)).unwrap();
        });
        assert!(visual_heading_paths(small).is_empty());

        // Right-to-left labels are measured with their complex-script size and weight.
        let hebrew = |bold_cs: bool, size_cs: f32| {
            let mut doc = heading_fixture(&[
                "\u{5e9}\u{5dc}\u{5d5}\u{5dd} \u{5e2}\u{5d5}\u{5dc}\u{5dd}",
                "\u{5e4}\u{5e8}\u{5e7} \u{5e8}\u{5d0}\u{5e9}\u{5d5}\u{5df}",
            ]);
            for index in [0, 2] {
                let p = doc.para_mut(StoryRef::Body, &Path::top(index)).unwrap();
                let len = p.text.len();
                p.format(0, len, &|props| {
                    props.rtl = Some(true);
                    props.bold = Some(!bold_cs);
                    props.size = Some(if bold_cs { 11.0 } else { 20.0 });
                    props.bold_cs = Some(bold_cs);
                    props.size_cs = Some(size_cs);
                })
                .unwrap();
            }
            doc
        };
        assert_eq!(visual_heading_paths(hebrew(true, 20.0)), expected);
        assert!(visual_heading_paths(hebrew(false, 11.0)).is_empty());
    }

    #[test]
    fn accessibility_excludes_titles_by_style_name() {
        use std::sync::Arc;
        use wordcraft_doc::styles::Style;
        use wordcraft_doc::{Path, StoryRef};

        let mut doc = heading_fixture(&["Week one overview", "Reading list"]);
        style_heading_labels(&mut doc, &[0, 2], 20.0);
        Arc::make_mut(&mut doc.styles).styles.push(Style {
            id: "Titel".into(),
            name: "Title".into(),
            based_on: Some("Normal".into()),
            ..Default::default()
        });
        for index in [0, 2] {
            doc.para_mut(StoryRef::Body, &Path::top(index)).unwrap().props.style = Some("Titel".into());
        }
        assert!(visual_heading_paths(doc).is_empty());
    }

    #[test]
    fn accessibility_measures_labels_with_non_outline_styles() {
        use std::sync::Arc;
        use wordcraft_doc::{Path, StoryRef};

        let mut doc = heading_fixture(&["Week one overview", "Reading list"]);
        let mut body = doc.styles.get("Normal").unwrap().clone();
        body.id = "BodyText".into();
        body.name = "Body Text".into();
        body.based_on = Some("Normal".into());
        body.chr.size = Some(20.0);
        body.chr.bold = Some(true);
        Arc::make_mut(&mut doc.styles).styles.push(body);
        for index in [0, 2] {
            doc.para_mut(StoryRef::Body, &Path::top(index)).unwrap().props.style = Some("BodyText".into());
        }
        assert_eq!(visual_heading_paths(doc.clone()), [json!([0]), json!([2])]);

        for title_style in ["Title", "Subtitle"] {
            let mut front = doc.clone();
            front.para_mut(StoryRef::Body, &Path::top(0)).unwrap().props.style = Some(title_style.into());
            style_heading_labels(&mut front, &[0], 20.0);
            assert!(visual_heading_paths(front).is_empty(), "{title_style}");
        }
    }

    #[test]
    fn accessibility_excludes_titles_through_the_paragraph_style_chain() {
        use std::sync::Arc;
        use wordcraft_doc::styles::Style;
        use wordcraft_doc::{Path, StoryRef};

        let mut doc = heading_fixture(&["Week one overview", "Reading list"]);
        style_heading_labels(&mut doc, &[0, 2], 20.0);
        Arc::make_mut(&mut doc.styles).styles.extend(
            [
                ("CustomTitle", "Title"),
                ("SubtitleIntermediate", "Subtitle"),
                ("SubtitleLeaf", "SubtitleIntermediate"),
                ("OrdinaryCustom", "Normal"),
                ("RealOutlineCustom", "Heading1"),
                ("MissingParent", "NoSuchStyle"),
                ("LoopA", "LoopB"),
                ("LoopB", "LoopA"),
            ]
            .map(|(id, base)| Style { id: id.into(), name: id.into(), based_on: Some(base.into()), ..Default::default() }),
        );
        for (id, reports) in [
            ("CustomTitle", false),
            ("SubtitleLeaf", false),
            ("OrdinaryCustom", true),
            ("RealOutlineCustom", false),
            ("MissingParent", true),
            ("LoopA", true),
        ] {
            let mut variant = doc.clone();
            let left = variant.para_mut(StoryRef::Body, &Path::top(0)).unwrap();
            left.props.style = Some(id.into());
            let right = variant.para_mut(StoryRef::Body, &Path::top(2)).unwrap();
            right.props.style = Some(id.into());
            let expected = if reports { vec![json!([0]), json!([2])] } else { Vec::new() };
            assert_eq!(visual_heading_paths(variant), expected, "{id}");
        }
    }

    #[test]
    fn accessibility_compares_only_visible_heading_and_prose_runs() {
        use wordcraft_doc::{Path, StoryRef};

        let text = [".Week one overview!", PROSE, ".Reading list!", PROSE].join("\n");
        let mut doc = Document::from_text(&text);
        doc.revisions.push(wordcraft_doc::Revision::new(wordcraft_doc::RevisionKind::Delete, "Reviewer", ""));
        style_heading_labels(&mut doc, &[0, 2], 20.0);
        for index in [0, 2] {
            let p = doc.para_mut(StoryRef::Body, &Path::top(index)).unwrap();
            p.format(0, 1, &|run| {
                run.hidden = Some(true);
                run.bold = Some(false);
            })
            .unwrap();
            p.format(p.text.len() - 1, p.text.len(), &|run| {
                run.del = Some(0);
                run.bold = Some(false);
            })
            .unwrap();
        }
        for index in [1, 3] {
            let p = doc.para_mut(StoryRef::Body, &Path::top(index)).unwrap();
            p.format(0, 4, &|run| {
                run.del = Some(0);
                run.size = Some(72.0);
            })
            .unwrap();
            p.format(5, 8, &|run| {
                run.hidden = Some(true);
                run.size = Some(72.0);
            })
            .unwrap();
        }
        assert_eq!(visual_heading_paths(doc.clone()), [json!([0]), json!([2])]);

        let mut hidden = doc.clone();
        let prose = hidden.para_mut(StoryRef::Body, &Path::top(3)).unwrap();
        prose.format(0, prose.text.len(), &|run| run.hidden = Some(true)).unwrap();
        assert!(visual_heading_paths(hidden).is_empty(), "stored text cannot qualify as prose when hidden");

        let label = doc.para_mut(StoryRef::Body, &Path::top(2)).unwrap();
        label.format(1, 5, &|run| run.bold = Some(false)).unwrap();
        assert!(visual_heading_paths(doc).is_empty(), "a visible plain run defeats the label");
    }

    #[test]
    fn accessibility_groups_repeated_labels_across_multiple_prose_paragraphs() {
        let text = ["Week one overview", PROSE, "The discussion follows.", "Reading list", PROSE, PROSE, "Assignment", PROSE].join("\n");
        let mut doc = Document::from_text(&text);
        style_heading_labels(&mut doc, &[0, 3, 6], 20.0);
        assert_eq!(visual_heading_paths(doc), [json!([0]), json!([3]), json!([6])]);

        let text = ["Week one overview", PROSE, "", "Reading list", PROSE].join("\n");
        let mut interrupted = Document::from_text(&text);
        style_heading_labels(&mut interrupted, &[0, 3], 20.0);
        assert!(visual_heading_paths(interrupted).is_empty(), "blank paragraphs break the repeated pattern");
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
