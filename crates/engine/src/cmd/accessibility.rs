//! The accessibility checker (Review › Check Accessibility): what makes the document hard to use with
//! a screen reader or hard to read, as `{"kind": "error|warning|tip", "rule", "issue", "where",
//! "pos"?, "select"?, "fix"?, "action"?}` items.
//!
//! `where` is the paragraph (or table) path; `pos` a place to put the caret there; `select` the
//! range that selects the object an issue is about; `action` a command (`{"label", "command",
//! "params"}`) that fixes it, run with the caret at `pos` (or the object selected). The rules and
//! their wording are our own; the contrast rule uses the WCAG 2 contrast ratio.

use std::collections::BTreeMap;

use serde_json::{Value, json};
use wordcraft_doc::fill::Fill;
use wordcraft_doc::para::{COLUMN_BREAK, InlineObject, NBSP, OBJ, PAGE_BREAK, ShapeKind};
use wordcraft_doc::props::{Rgb, TextColor, VMerge};
use wordcraft_doc::table::Table;
use wordcraft_doc::{Block, Document, Paragraph, PartKind, Path, Pos, StoryRef};

/// Most issues reported (a hostile document can't make the report huge).
const MAX_ISSUES: usize = 500;
/// This many empty paragraphs in a row look like spacing made with Enter.
const BLANK_RUN: usize = 3;

/// The checker's findings for `doc`, errors first, then warnings, then tips.
pub fn check(doc: &Document) -> Vec<Value> {
    let mut c = Checker { doc, issues: [Vec::new(), Vec::new(), Vec::new()], story_rank: BTreeMap::new() };
    c.document_language();
    c.run();
    c.visual_headings();
    let mut issues: Vec<Value> = c.issues.into_iter().flatten().collect();
    issues.truncate(MAX_ISSUES);
    issues
}

/// Order located findings by document reading order before the report cap is applied.
/// Positionless findings remain stable before located findings in their severity bucket.
fn issue_order(rank: &BTreeMap<StoryRef, usize>, a: &Value, b: &Value) -> std::cmp::Ordering {
    let pos = |issue: &Value| serde_json::from_value::<Pos>(issue.get("pos")?.clone()).ok();
    match (pos(a), pos(b)) {
        (Some(a), Some(b)) => (rank.get(&a.story), &a.path, a.off).cmp(&(rank.get(&b.story), &b.path, b.off)),
        (Some(_), None) => std::cmp::Ordering::Greater,
        (None, Some(_)) => std::cmp::Ordering::Less,
        (None, None) => std::cmp::Ordering::Equal,
    }
}

struct Checker<'a> {
    doc: &'a Document,
    /// Findings by severity: errors, warnings, tips.
    issues: [Vec<Value>; 3],
    story_rank: BTreeMap<StoryRef, usize>,
}

#[derive(Clone, Copy)]
enum TypedListMarker {
    Decimal(char, u16),
    Bullet(char),
}

impl TypedListMarker {
    fn followed_by(self, next: Self) -> bool {
        match (self, next) {
            (Self::Decimal(end, number), Self::Decimal(next_end, next_number)) => end == next_end && number + 1 == next_number,
            (Self::Bullet(bullet), Self::Bullet(next_bullet)) => bullet == next_bullet,
            _ => false,
        }
    }
}

fn typed_list_prefix(text: &str) -> Option<(TypedListMarker, usize)> {
    let separators = [' ', '\t', NBSP];
    let (token, content) = text.split_once(separators)?;
    let content = content.trim_start_matches(separators);
    let first = content.chars().next().filter(|c| c.is_alphabetic())?;
    let marker = match token {
        "-" => TypedListMarker::Bullet('-'),
        "*" => TypedListMarker::Bullet('*'),
        "•" => TypedListMarker::Bullet('•'),
        _ => {
            let end = token.chars().next_back().filter(|c| matches!(c, '.' | ')'))?;
            let digits = token.strip_suffix(end)?;
            if digits.len() > 3 || digits.starts_with('0') || !digits.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            TypedListMarker::Decimal(end, digits.parse().ok()?)
        }
    };
    Some((marker, text.len() - content.len() + first.len_utf8()))
}

fn typed_list_marker(doc: &Document, para: &Paragraph) -> Option<TypedListMarker> {
    let (marker, visible_prefix) = typed_list_prefix(&para.text)?;
    let props = doc.styles.resolve_para(&para.props);
    if props.numbering.is_some_and(|n| n.num != 0) || props.outline_level.is_some() || para.props.list_item.is_some() || para.section.is_some() {
        return None;
    }
    let mut off = 0;
    for run in &para.runs {
        if off >= visible_prefix {
            break;
        }
        if run.props.del.is_some() || doc.styles.resolve_char(para.props.style.as_deref(), &run.props).hidden {
            return None;
        }
        off += run.len;
    }
    Some(marker)
}

fn typed_list_starts(doc: &Document) -> impl Iterator<Item = usize> + '_ {
    let mut markers = doc.body.iter().map(|block| block.as_para().and_then(|p| typed_list_marker(doc, p)));
    let mut previous = markers.next().flatten();
    let mut continuing = false;
    markers.enumerate().filter_map(move |(index, marker)| {
        let linked = previous.zip(marker).is_some_and(|(prior, current)| prior.followed_by(current));
        let starts = linked && !continuing;
        previous = marker;
        continuing = linked;
        starts.then_some(index)
    })
}

fn at(story: StoryRef, path: &Path, off: usize) -> Pos {
    Pos { story, path: path.clone(), off }
}

/// Follow visible drawing members in document order, without traversing a hidden group's children.
/// Only a uniform opaque rectangle can provide a single contrast background.
fn visible_text_boxes(object: &InlineObject) -> impl Iterator<Item = (u32, Option<Rgb>)> {
    let mut root = Some(object);
    let mut pending = Vec::new();
    std::iter::from_fn(move || {
        loop {
            let object = root.take().or_else(|| pending.pop())?;
            if object.frame().is_some_and(|(_, _, float)| float.hidden) {
                continue;
            }
            if let InlineObject::Group { children, .. } = object {
                pending.extend(children.iter().rev().map(|child| &child.obj));
                continue;
            }
            let InlineObject::Shape { story: Some(id), kind, fill, effects, freeform, .. } = object else { continue };
            let color = match fill {
                Some(Fill::Solid { color, transparency })
                    if *transparency == 0.0
                        && matches!(kind, ShapeKind::TextBox | ShapeKind::Rectangle)
                        && effects.soft_edge.is_none()
                        && freeform.is_none() =>
                {
                    Some(*color)
                }
                _ => None,
            };
            return Some((*id, color));
        }
    })
}

impl Checker<'_> {
    fn typed_list_warning(&mut self, path: &Path) {
        let pos = at(StoryRef::Body, path, 0);
        self.push(json!({"kind":"warning","rule":"typedList","issue":"These paragraphs look like a typed list","where":pos.path.0,"pos":pos,"fix":"Replace the typed markers with Bullets or Numbering (Home › Paragraph)"}));
    }

    fn document_language(&mut self) {
        let (_, defaults) = self.doc.styles.para_style_props("Normal");
        // OOXML can give the default separately for Latin, complex-script and East Asian text.
        if [defaults.lang.as_deref(), defaults.lang_bidi.as_deref(), defaults.lang_ea.as_deref()]
            .into_iter()
            .all(|tag| tag.is_none_or(|tag| tag.trim().is_empty()))
        {
            self.push(json!({
                "kind": "warning", "rule": "documentLanguage", "issue": "Document has no default proofing language",
                "fix": "Choose a default proofing language in Review > Language",
            }));
        }
    }

    /// Keep `v` unless the buffer is full of findings at least as severe: a more severe finding
    /// displaces the latest of the least severe ones.
    fn push(&mut self, v: Value) {
        let rank = match v["kind"].as_str() {
            Some("error") => 0,
            Some("warning") => 1,
            _ => 2,
        };
        if self.issues.iter().map(Vec::len).sum::<usize>() >= MAX_ISSUES * 2 {
            let worst_severity = self.issues.iter().rposition(|bucket| !bucket.is_empty());
            let Some(worst) = worst_severity.filter(|&w| {
                w > rank
                    || (w == rank
                        && rank == 1
                        && self.issues[w].last().is_some_and(|last| issue_order(&self.story_rank, last, &v) == std::cmp::Ordering::Greater))
            }) else {
                return;
            };
            self.issues[worst].pop();
        }
        let bucket = &mut self.issues[rank];
        if rank == 1 {
            let index = bucket.partition_point(|existing| issue_order(&self.story_rank, existing, &v) != std::cmp::Ordering::Greater);
            bucket.insert(index, v);
        } else {
            bucket.push(v);
        }
    }

    fn run(&mut self) {
        let mut fills = BTreeMap::new();
        let stories = self.doc.shown_stories_with_text_boxes(|object| {
            visible_text_boxes(object)
                .map(|(id, fill)| {
                    fills
                        .entry(id)
                        .and_modify(|known| {
                            if *known != fill {
                                *known = None;
                            }
                        })
                        .or_insert(fill);
                    id
                })
                .collect()
        });
        self.story_rank = stories.iter().copied().enumerate().map(|(i, story)| (story, i)).collect();
        let page = self.doc.settings.page_color.unwrap_or(Rgb::WHITE);
        for story in stories {
            // Linked text can span boxes with different fills. Use a shared story's fill only
            // if every visible anchor agrees and it has no continuation frame.
            let background = match story {
                StoryRef::Part(id) if self.doc.parts.get(&id).is_some_and(|p| p.kind == PartKind::TextBox && p.body.next.is_none()) => {
                    fills.get(&id).copied().flatten()
                }
                _ => None,
            };
            self.story(story, background.unwrap_or(page));
        }
        if self.doc.core.title.trim().is_empty() {
            self.push(json!({"kind": "tip", "rule": "docTitle", "issue": "Document has no title", "fix": "file.properties {title}"}));
        }
    }

    fn story(&mut self, story: StoryRef, background: Rgb) {
        let doc = self.doc;
        let mut last_level = None;
        let mut tables = Vec::new();
        let mut blank = Vec::new();
        let mut body_block = None;
        let mut typed = (story == StoryRef::Body).then(|| typed_list_starts(doc).peekable());
        for path in doc.para_paths(story) {
            let Some(p) = doc.para(story, &path) else { continue };
            let block = path.0.first().copied();
            if story == StoryRef::Body && body_block != block {
                self.report_tables(story, &mut tables);
                body_block = block;
                if let [index] = path.0.as_slice()
                    && typed.as_mut().is_some_and(|starts| starts.next_if_eq(&(*index as usize)).is_some())
                {
                    self.typed_list_warning(&path);
                }
            }
            if let Some((tp, _, _)) = path.cell()
                && !tables.contains(&tp)
            {
                tables.push(tp);
            }
            self.objects(story, &path, p);
            let rp = doc.styles.resolve_para(&p.props);
            if story == StoryRef::Body {
                self.body_structure(&path, p, rp.outline_level, &mut last_level, &mut blank);
            }
            self.links(story, &path, p);
            self.contrast(story, &path, p, rp.shading, background);
        }
        self.blank_run(&blank);
        self.report_tables(story, &mut tables);
    }

    fn report_tables(&mut self, story: StoryRef, tables: &mut Vec<Path>) {
        let doc = self.doc;
        for tp in tables.drain(..) {
            if let Some(t) = doc.table(story, &tp) {
                self.table(story, &tp, t);
            }
        }
    }

    fn body_structure(&mut self, path: &Path, p: &Paragraph, level: Option<u8>, last_level: &mut Option<u8>, blank: &mut Vec<Path>) {
        // Empty paragraphs in a row (top level, no section break): spacing made with Enter.
        let empty = path.0.len() == 1 && p.text.trim().is_empty() && p.section.is_none();
        let consecutive = blank.last().is_none_or(|b| b.last() + 1 == path.last());
        if !empty || !consecutive {
            self.blank_run(blank);
            blank.clear();
        }
        if empty {
            blank.push(path.clone());
        }
        if let Some(l) = level.filter(|_| !p.plain_text().trim().is_empty()) {
            if let Some(prev) = *last_level
                && l > prev + 1
            {
                self.push(json!({"kind": "warning", "rule": "headingOrder", "issue": format!("Heading level skipped (Heading {} after Heading {})", l + 1, prev + 1), "where": path.0, "pos": at(StoryRef::Body, path, 0), "fix": "Use the next heading level down, so the outline has no gaps"}));
            }
            *last_level = Some(l);
        }
    }

    fn blank_run(&mut self, blank: &[Path]) {
        if blank.len() >= BLANK_RUN
            && let Some(first) = blank.first()
        {
            self.push(json!({"kind": "tip", "rule": "blankParagraphs", "issue": format!("{} empty paragraphs in a row", blank.len()), "where": first.0, "pos": at(StoryRef::Body, first, 0), "fix": "Use Space Before/After (Layout › Paragraph) or a page break instead of empty paragraphs"}));
        }
    }

    /// Alt text and reading order of the drawings in paragraph `p`.
    fn objects(&mut self, story: StoryRef, path: &Path, p: &Paragraph) {
        for off in p.object_offsets() {
            let Some(o) = p.object_at(off).filter(|o| o.is_drawing()) else { continue };
            let pos = at(story, path, off);
            let select = json!({"anchor": pos, "focus": at(story, path, off + OBJ.len_utf8())});
            // Ink: every stroke is its own object, so asking about each would bury the report. A
            // hidden drawing isn't shown, so nobody reads it.
            if o.is_decorative() || o.ink().is_some() || o.frame().is_some_and(|(_, _, f)| f.hidden) {
                continue;
            }
            let titled = o.frame().is_some_and(|(_, _, f)| !f.alt.title.trim().is_empty());
            let description = o.alt_text().trim();
            let issue = if matches!(o, InlineObject::Image { ole: None, .. }) && looks_like_image_filename(description) {
                Some("Alternative text is a file name")
            } else if description.is_empty() && !titled && !self.speaks_for_itself(o) {
                Some(match o {
                    InlineObject::Graphic { .. } => "Chart or diagram has no alternative text",
                    _ => "Missing alternative text",
                })
            } else {
                None
            };
            if let Some(issue) = issue {
                self.push(json!({
                    "kind": "error", "rule": "altText", "issue": issue, "what": kind_of(o), "where": path.0, "pos": pos, "select": select,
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
    fn contrast(&mut self, story: StoryRef, path: &Path, p: &Paragraph, para_shading: Option<Rgb>, background: Rgb) {
        let doc = self.doc;
        let cell = path.cell().and_then(|(tp, r, c)| {
            let t = doc.table(story, &tp)?;
            t.rows.get(r).and_then(|row| row.cells.get(c)).and_then(|c| c.props.shading).or(t.props.shading)
        });
        let mut start = 0usize;
        for r in &p.runs {
            let text = p.text.get(start..start.saturating_add(r.len)).unwrap_or("");
            start = start.saturating_add(r.len);
            if text.trim().is_empty() || r.props.hidden == Some(true) {
                continue;
            }
            let rc = doc.styles.resolve_char(p.props.style.as_deref(), &r.props);
            let TextColor::Rgb(fg) = rc.color else { continue };
            let bg = rc.highlight.or(rc.shading).or(para_shading).or(cell).unwrap_or(background);
            let ratio = contrast_ratio(fg, bg);
            let large = rc.size >= 18.0 || (rc.bold && rc.size >= 14.0);
            let need = if large { 3.0 } else { 4.5 };
            if ratio < need {
                let kind = if ratio < 3.0 { "warning" } else { "tip" };
                self.push(json!({"kind": kind, "rule": "contrast", "issue": format!("Text is hard to read: contrast {:.1}:1, {need}:1 needed", ratio), "where": path.0, "pos": at(story, path, 0), "fix": "Use a darker or lighter text colour, or change the shading behind it"}));
                return;
            }
        }
    }

    fn table(&mut self, story: StoryRef, tp: &Path, t: &Table) {
        let cell_pos = |r: usize, c: usize| {
            let mut v = tp.0.clone();
            v.extend([r as u32, c as u32, 0]);
            at(story, &Path(v), 0)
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

/// Flag a bare image file name, while allowing descriptions that mention one.
fn looks_like_image_filename(description: &str) -> bool {
    let Some((stem, extension)) = description.rsplit_once('.') else { return false };
    stem.trim_start_matches('_').chars().next().is_some_and(char::is_alphanumeric)
        && stem.chars().all(|c| c.is_alphanumeric() || matches!(c, '_' | '-' | '.'))
        && matches!(
            extension.to_ascii_lowercase().as_str(),
            "avif" | "bmp" | "emf" | "gif" | "heic" | "heif" | "ico" | "jpeg" | "jpg" | "png" | "svg" | "tif" | "tiff" | "webp" | "wmf"
        )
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

impl Checker<'_> {
    /// A hyperlink can cross character-format runs, but a change of target ends it.
    fn links(&mut self, story: StoryRef, path: &Path, para: &Paragraph) {
        let mut end = 0;
        for runs in para.runs.chunk_by(|a, b| a.props.link == b.props.link) {
            let start = end;
            end += runs.iter().map(|run| run.len).sum::<usize>();
            if runs[0].props.link.is_none() || para.text.get(start..end).is_none_or(|text| !text.trim().eq_ignore_ascii_case("click here")) {
                continue;
            }
            if runs.iter().any(|r| r.props.del.is_some() || self.doc.styles.resolve_char(para.props.style.as_deref(), &r.props).hidden) {
                continue;
            }
            let anchor = Pos::new(story, path.clone(), start);
            let focus = Pos::new(story, path.clone(), end);
            self.push(json!({
                "kind": "tip", "rule": "linkText", "issue": "Link text \"click here\" isn't descriptive",
                "where": path.0, "pos": anchor, "select": {"anchor": anchor, "focus": focus},
            }));
        }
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
    text.chars().next().is_some_and(|c| c.is_alphabetic() || (c.is_numeric() && text.chars().any(char::is_alphabetic)))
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
    if title_style || para.outline_level.is_some() {
        return None;
    }
    let label_excluded = para.numbering.is_some_and(|list| list.num != 0)
        || paragraph.props.list_item.is_some()
        || paragraph.objects.iter().any(|object| !object.is_marker() && !matches!(object, InlineObject::NoteRef { .. }));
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
    } else if !label_excluded && bold && smallest.is_finite() && is_visual_heading_label(label) {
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
                    if !substantial {
                        continue;
                    }
                    let Some((at, size)) = pending.take() else { continue };
                    if size < prose_size * 1.25 {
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
    use wordcraft_doc::props::{Rgb, TextColor};
    use wordcraft_doc::table::Table;
    use wordcraft_doc::{CharProps, Document, Paragraph, PartKind, Path, StoryRef, para_block};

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
    fn picture_alt_text_reports_standalone_filenames_only() {
        use wordcraft_doc::para::{AltText, Float, InlineObject};
        use wordcraft_doc::{Path, StoryRef};

        let cases = [
            ("", "", false, false),
            ("IMG_2041.png", "", false, false),
            (" scanned-v2.JPEG ", "", false, false),
            ("Red square in the upper left", "", false, false),
            ("Map of the town reproduced from IMG_2041.png", "", false, false),
            ("X", "", false, false),
            ("picture", "", false, false),
            ("v2.1", "", false, false),
            ("", "Red square", false, false),
            ("DECORATIVE.png", "", true, false),
            ("HIDDEN.png", "", false, true),
            ("_DSC2041.JPG", "", false, false),
            ("__--.JPG", "", false, false),
        ];
        let body = cases.map(|_| "Drawing").join("\n");
        let mut doc = Document::from_text(&body);
        doc.core.title = "Accessibility fixture".into();
        for (index, (description, title, decorative, hidden)) in cases.into_iter().enumerate() {
            let picture = InlineObject::Image {
                media: "fixture.png".into(),
                w: 20.0,
                h: 20.0,
                alt: description.into(),
                float: Float { alt: AltText { title: title.into(), decorative, ..Default::default() }, hidden, ..Default::default() },
                crop: [0.0; 4],
                fx: Default::default(),
                ole: None,
            };
            let para = doc.para_mut(StoryRef::Body, &Path::top(index)).unwrap();
            para.insert_object(para.text.len(), picture, &Default::default()).unwrap();
        }
        let report = Session::new(doc).run("file.accessibility", &json!({})).unwrap();
        let issues: Vec<_> = report["issues"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|issue| issue["rule"] == "altText")
            .map(|issue| (&issue["where"], &issue["kind"], &issue["issue"]))
            .collect();
        assert_eq!(
            issues,
            [
                (&json!([0]), &json!("error"), &json!("Missing alternative text")),
                (&json!([1]), &json!("error"), &json!("Alternative text is a file name")),
                (&json!([2]), &json!("error"), &json!("Alternative text is a file name")),
                (&json!([11]), &json!("error"), &json!("Alternative text is a file name")),
            ]
        );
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
    fn accessibility_reports_numbered_visual_heading_labels() {
        let mut doc = heading_fixture(&["1. Week one overview", "2. Reading list", "3 Assignment"]);
        style_heading_labels(&mut doc, &[0, 2, 4], 20.0);
        assert_eq!(visual_heading_paths(doc), [0, 2, 4].map(|i| json!([i])));

        // Purely numeric labels (no alphabetic text) are not visual headings.
        let mut numbers_only = heading_fixture(&["123", "456"]);
        style_heading_labels(&mut numbers_only, &[0, 2], 20.0);
        assert!(visual_heading_paths(numbers_only).is_empty());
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
    fn accessibility_visual_headings_warn_over_illustrated_or_list_prose() {
        use std::sync::Arc;
        use wordcraft_doc::numbering::ListKind;
        use wordcraft_doc::para::{Float, InlineObject};
        use wordcraft_doc::props::{CharProps, NumRef};
        use wordcraft_doc::{Path, StoryRef};

        let mut illustrated = heading_fixture(&["Week one overview", "Reading list"]);
        style_heading_labels(&mut illustrated, &[0, 2], 20.0);
        for index in [1, 3] {
            let picture = InlineObject::Image {
                media: "fixture.png".into(),
                w: 20.0,
                h: 20.0,
                alt: "Illustration".into(),
                float: Float::default(),
                crop: [0.0; 4],
                fx: Default::default(),
                ole: None,
            };
            illustrated.para_mut(StoryRef::Body, &Path::top(index)).unwrap().insert_object(0, picture, &CharProps::default()).unwrap();
        }
        assert_eq!(visual_heading_paths(illustrated), [json!([0]), json!([2])]);

        let mut listed = heading_fixture(&["Week one overview", "Reading list"]);
        style_heading_labels(&mut listed, &[0, 2], 20.0);
        let num = Arc::make_mut(&mut listed.numbering).add_list(ListKind::Numbered);
        for index in [1, 3] {
            listed.para_mut(StoryRef::Body, &Path::top(index)).unwrap().props.numbering = Some(NumRef { num, level: 0 });
        }
        assert_eq!(visual_heading_paths(listed), [json!([0]), json!([2])]);
    }

    #[test]
    fn accessibility_visual_headings_survive_short_sentence_before_prose() {
        let text = ["Week one overview", "Welcome back to the course.", PROSE, "Reading list", "See the syllabus below.", PROSE].join("\n");
        let mut doc = Document::from_text(&text);
        style_heading_labels(&mut doc, &[0, 3], 20.0);
        assert_eq!(visual_heading_paths(doc), [json!([0]), json!([3])]);
    }

    #[test]
    fn accessibility_selects_exact_link_text_across_formatting_runs() {
        use wordcraft_doc::{CharProps, Path, StoryRef};

        let rows: &[&[(&str, Option<&str>, bool, bool)]] = &[
            &[("For readers who click here, see ", None, false, false), ("Course syllabus", Some("a"), false, false)],
            &[("Résumé – ", None, false, false), ("click here", Some("a"), false, false), (" for details.", None, false, false)],
            &[
                ("Å ", None, false, false),
                ("click here", Some("a"), false, false),
                (" and ", None, false, false),
                ("click here", Some("b"), false, false),
            ],
            &[("Résumé ", None, false, false), ("Click", Some("c"), true, false), (" HERE", Some("c"), false, false), (".", None, false, false)],
            &[("Reference URL: https://example.org/reading", None, false, false)],
            &[("https://example.org/reading", Some("b"), false, false)],
            &[("here", Some("b"), false, false), ("; ", None, false, false), ("Read more about the syllabus", Some("b"), false, false)],
            &[("Click here to read the course syllabus", Some("c"), false, false)],
            &[("click", Some("b"), false, false), (" here", Some("c"), false, false)],
            &[("The sign said click here yesterday.", None, false, false)],
            &[("Visible text ", None, false, false), ("click here", Some("a"), false, true)],
        ];
        let mut doc = Document::from_text(&"\n".repeat(rows.len() - 1));
        doc.core.title = "Links fixture".into();
        for (index, parts) in rows.iter().enumerate() {
            let para = doc.para_mut(StoryRef::Body, &Path::top(index)).unwrap();
            for &(text, target, bold, hidden) in *parts {
                let props = CharProps {
                    link: target.map(|t| format!("https://example.org/{t}")),
                    bold: bold.then_some(true),
                    hidden: hidden.then_some(true),
                    ..Default::default()
                };
                para.insert_text(para.text.len(), text, &props).unwrap();
            }
        }
        let mut s = Session::new(doc);
        let report = s.run("file.accessibility", &json!({})).unwrap();
        let issues: Vec<_> = report["issues"].as_array().unwrap().iter().filter(|i| i["rule"] == "linkText").collect();
        let expected = [(1, 13, 23, "click here"), (2, 3, 13, "click here"), (2, 18, 28, "click here"), (3, 9, 19, "Click HERE")];
        assert_eq!(issues.len(), expected.len(), "{issues:?}");
        for (issue, (path, start, end, label)) in issues.into_iter().zip(expected) {
            assert_eq!(issue["pos"], json!({"story": "body", "path": [path], "off": start}));
            assert_eq!(issue["select"]["anchor"], issue["pos"]);
            assert_eq!(issue["select"]["focus"], json!({"story": "body", "path": [path], "off": end}));
            s.run("select.range", &issue["select"]).unwrap();
            assert_eq!(s.selected_text(), label);
        }
    }

    #[test]
    fn accessibility_only_warns_when_all_default_language_slots_are_unset() {
        use std::sync::Arc;
        use wordcraft_doc::{Path, StoryRef};

        for (defaults, normal_lang, expected) in [
            ([None, None, None], None, true),
            ([Some("pt-BR"), None, None], None, false),
            ([None, None, None], Some("fr-FR"), false),
            ([None, Some("ar-SA"), None], None, false),
            ([None, None, Some("ja-JP")], None, false),
        ] {
            let mut doc = Document::from_text("Lisboa and São Paulo.");
            doc.core.title = "Course handout".into();
            let sheet = Arc::make_mut(&mut doc.styles);
            let [lang, bidi, east_asia] = defaults.map(|tag| tag.map(str::to_owned));
            sheet.default_chr.lang = lang;
            sheet.default_chr.lang_bidi = bidi;
            sheet.default_chr.lang_ea = east_asia;
            sheet.styles.iter_mut().find(|style| style.id == "Normal").unwrap().chr.lang = normal_lang.map(str::to_owned);
            let paragraph = doc.para_mut(StoryRef::Body, &Path::top(0)).unwrap();
            paragraph.format(0, "Lisboa".len(), &|props| props.lang = Some("pt-PT".into())).unwrap();

            let reopened = wordcraft_docx::read(&wordcraft_docx::write(&doc).unwrap()).unwrap();
            let mut session = Session::new(reopened);
            let styles = session.doc.styles.clone();
            let body = session.doc.body[0].clone();
            let report = session.run("file.accessibility", &json!({})).unwrap();
            let issue = report["issues"].as_array().unwrap().iter().find(|issue| issue["rule"] == "documentLanguage");
            assert_eq!(issue.is_some(), expected, "{defaults:?}, {normal_lang:?}");
            if let Some(issue) = issue {
                assert_eq!(issue["kind"], "warning");
                assert!(issue["action"].is_null());
            }
            assert_eq!(session.doc.body[0].as_para().unwrap().props_at(2).lang.as_deref(), Some("pt-PT"));
            assert!(Arc::ptr_eq(&styles, &session.doc.styles));
            assert!(Arc::ptr_eq(&body, &session.doc.body[0]));
        }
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

    fn add_drawing(s: &mut Session, story: StoryRef) {
        s.run("caret.set", &json!({"pos": s.doc.end_of(story)})).unwrap();
        s.run("insert.shape", &json!({"kind": "ellipse"})).unwrap();
    }

    #[test]
    fn accessibility_uses_real_stories_and_checks_shared_headers_once() {
        let mut s = Session::new(Document::from_text("Body\nSecond section"));
        s.doc.core.title = "T".into();
        let header = s.doc.add_part(PartKind::Header, vec![para_block(Paragraph::with_text("Header é ", Default::default()))]);
        let footer = s.doc.add_part(PartKind::Footer, vec![]);
        let unused = s.doc.add_part(PartKind::Header, vec![]);
        s.doc.last_section.headers.default = Some(header);
        s.doc.last_section.footers.default = Some(footer);
        s.doc.last_section.headers.even = Some(unused);
        let first = s.doc.last_section.clone();
        s.doc.para_mut(StoryRef::Body, &Path::top(0)).unwrap().section = Some(Box::new(first));
        add_drawing(&mut s, StoryRef::Part(unused));

        add_drawing(&mut s, StoryRef::Body);
        s.run("caret.set", &json!({"pos": s.doc.end_of(StoryRef::Body)})).unwrap();
        let note = s.run("references.footnote", &json!({"text": "Note body"})).unwrap()["id"].as_u64().unwrap() as u32;
        s.run("caret.set", &json!({"pos": s.doc.end_of(StoryRef::Body)})).unwrap();
        let endnote = s.run("references.endnote", &json!({"text": "Endnote body"})).unwrap()["id"].as_u64().unwrap() as u32;
        s.run("caret.set", &json!({"pos": s.doc.end_of(StoryRef::Body)})).unwrap();
        let text_box = s.run("insert.textBox", &json!({"text": "Box body"})).unwrap()["story"].as_u64().unwrap() as u32;
        let secondaries = [header, footer, note, endnote, text_box];
        for id in secondaries {
            add_drawing(&mut s, StoryRef::Part(id));
        }
        let header_story = StoryRef::Part(header);
        add_drawing(&mut s, header_story);
        s.run("object.altText", &json!({"text": "Described drawing"})).unwrap();
        add_drawing(&mut s, header_story);
        s.run("object.altText", &json!({"decorative": true})).unwrap();
        add_drawing(&mut s, header_story);
        s.doc.para_mut(header_story, &Path::top(0)).unwrap().objects.last_mut().unwrap().float_mut().unwrap().hidden = true;

        let report = s.run("file.accessibility", &json!({})).unwrap();
        let alt: Vec<_> = report["issues"].as_array().unwrap().iter().filter(|i| i["rule"] == "altText").collect();
        assert_eq!(alt.len(), 1 + secondaries.len());
        for story in std::iter::once(StoryRef::Body).chain(secondaries.into_iter().map(StoryRef::Part)) {
            let matches: Vec<_> = alt.iter().filter(|i| i["pos"]["story"] == json!(story)).collect();
            assert_eq!(matches.len(), 1, "{story:?}");
        }
        let finding = alt.into_iter().find(|i| i["pos"]["story"] == json!(header_story)).unwrap();
        assert_eq!(finding["pos"]["off"], "Header é ".len());
        let selection = s.run("select.range", &finding["select"]).unwrap();
        assert_eq!(selection["anchor"], finding["select"]["anchor"]);
        assert_eq!(selection["focus"], finding["select"]["focus"]);
        s.run(finding["action"]["command"].as_str().unwrap(), &finding["action"]["params"]).unwrap();
        let next = s.run("file.accessibility", &json!({})).unwrap();
        let remaining: Vec<_> = next["issues"].as_array().unwrap().iter().filter(|i| i["rule"] == "altText").collect();
        assert_eq!(remaining.len(), secondaries.len(), "the action only fixes the selected header object");
        assert!(remaining.iter().all(|i| i["pos"]["story"] != json!(header_story)));
    }

    fn add_text_box(s: &mut Session, into: StoryRef) -> u32 {
        s.run("caret.set", &json!({"pos": s.doc.end_of(into)})).unwrap();
        s.run("insert.textBox", &json!({"text": "Text in a box"})).unwrap()["story"].as_u64().unwrap() as u32
    }

    #[test]
    fn hidden_text_box_anchors_do_not_expose_nested_stories() {
        let mut s = Session::new(Document::from_text("Body"));
        let parent = add_text_box(&mut s, StoryRef::Body);
        // Nested text boxes can arrive in imported documents; the insertion command disallows making one.
        let nested_id = s.doc.add_part(PartKind::TextBox, vec![para_block(Paragraph::with_text("Nested text", Default::default()))]);
        let mut nested_box = s.doc.para(StoryRef::Body, &Path::top(0)).unwrap().objects.last().unwrap().clone();
        let wordcraft_doc::para::InlineObject::Shape { story, .. } = &mut nested_box else { panic!("text box shape") };
        *story = Some(nested_id);
        let at = s.doc.end_of(StoryRef::Part(parent));
        s.doc.insert_object(&at, nested_box, &CharProps::default()).unwrap();
        let nested = StoryRef::Part(nested_id);
        add_drawing(&mut s, nested);
        let owner = s.doc.para_mut(StoryRef::Body, &Path::top(0)).unwrap().objects.last_mut().unwrap();
        owner.float_mut().unwrap().hidden = true;
        let mut visible_owner = owner.clone();
        visible_owner.float_mut().unwrap().hidden = false;
        let nested_findings =
            |s: &Session| super::check(&s.doc).into_iter().filter(|i| i["rule"] == "altText" && i["pos"]["story"] == json!(nested)).count();
        assert_eq!(nested_findings(&s), 0, "the hidden parent is the only route");

        for _ in 0..2 {
            let at = s.doc.end_of(StoryRef::Body);
            s.doc.insert_object(&at, visible_owner.clone(), &CharProps::default()).unwrap();
        }
        assert_eq!(nested_findings(&s), 1, "shared visible routes reach the nested story once");
    }

    #[test]
    fn opaque_text_box_fill_is_the_contrast_fallback() {
        let mut s = Session::new(Document::from_text("Body"));
        let story = StoryRef::Part(add_text_box(&mut s, StoryRef::Body));
        let owner = s.doc.para_mut(StoryRef::Body, &Path::top(0)).unwrap().objects.last_mut().unwrap();
        let wordcraft_doc::para::InlineObject::Shape { fill, .. } = owner else { panic!("text box shape") };
        *fill = Some(wordcraft_doc::fill::Fill::solid(Rgb::BLACK));
        let path = Path::top(0);
        s.doc.para_mut(story, &path).unwrap().runs[0].props.color = Some(TextColor::Rgb(Rgb::WHITE));
        let contrast = |s: &Session| super::check(&s.doc).iter().any(|i| i["rule"] == "contrast" && i["pos"]["story"] == json!(story));
        assert!(!contrast(&s), "white text contrasts with the opaque black shape");

        s.doc.para_mut(story, &path).unwrap().props.shading = Some(Rgb::WHITE);
        assert!(contrast(&s), "paragraph shading overrides the shape fill");
        s.doc.para_mut(story, &path).unwrap().runs[0].props.shading = Some(Rgb::BLACK);
        assert!(!contrast(&s), "run shading still overrides paragraph shading");
    }

    #[test]
    fn secondary_story_tables_and_text_have_story_local_positions() {
        let mut doc = Document::from_text("Heading one\nHeading three");
        doc.core.title = "T".into();
        doc.para_mut(StoryRef::Body, &Path::top(0)).unwrap().props.outline_level = Some(0);
        doc.para_mut(StoryRef::Body, &Path::top(1)).unwrap().props.outline_level = Some(2);
        let make = |text: &str, level, props| {
            let mut p = Paragraph::with_text(text, props);
            p.props.outline_level = level;
            para_block(p)
        };
        let low_contrast_link =
            CharProps { color: Some(TextColor::Rgb(Rgb(0xbb, 0xbb, 0xbb))), link: Some("https://example.com".into()), ..Default::default() };
        let mut blocks = vec![make("Header heading one", Some(0), CharProps::default()), make("click here", Some(2), low_contrast_link)];
        blocks.extend((0..4).map(|_| para_block(Paragraph::new())));
        blocks.push(std::sync::Arc::new(wordcraft_doc::Block::Table(Table::new(2, 1, 80.0))));
        let header = doc.add_part(PartKind::Header, blocks);
        doc.last_section.headers.default = Some(header);
        let issues = super::check(&doc);
        let story = json!(StoryRef::Part(header));
        for rule in ["linkText", "contrast", "tableAltText", "tableHeader"] {
            let issue = issues.iter().find(|i| i["rule"] == rule).unwrap_or_else(|| panic!("{rule}: {issues:?}"));
            assert_eq!(issue["pos"]["story"], story, "{rule}");
        }
        let headings: Vec<_> = issues.iter().filter(|i| i["rule"] == "headingOrder").collect();
        assert_eq!(headings.len(), 1);
        assert_eq!(headings[0]["pos"]["story"], "body");
        assert!(!issues.iter().any(|i| i["rule"] == "blankParagraphs"));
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

    #[test]
    fn accessibility_places_typed_list_warnings_in_document_order() {
        use std::sync::Arc;
        use wordcraft_doc::Block;

        let mut doc = Document::from_text("1. Alpha\n2. Beta\nHeading one\nHeading three\nLow contrast");
        doc.core.title = "Warning order fixture".into();
        Arc::make_mut(&mut doc.styles).default_chr.lang = Some("en-US".into());
        doc.para_mut(StoryRef::Body, &Path::top(2)).unwrap().props.outline_level = Some(0);
        doc.para_mut(StoryRef::Body, &Path::top(3)).unwrap().props.outline_level = Some(2);
        doc.para_mut(StoryRef::Body, &Path::top(4)).unwrap().runs[0].props.color = Some(TextColor::Rgb(Rgb(0xcc, 0xcc, 0xcc)));
        doc.body.insert(0, Arc::new(Block::Table(Table::new(1, 1, 120.0))));
        doc.body.push(Arc::new(Block::Table(Table::new(1, 1, 120.0))));

        let report = Session::new(doc).run("file.accessibility", &json!({})).unwrap();
        let warnings: Vec<_> = report["issues"].as_array().unwrap().iter().filter(|issue| issue["kind"] == "warning").collect();
        let expected = [("tableAltText", 0), ("typedList", 1), ("headingOrder", 4), ("contrast", 5), ("tableAltText", 6)];
        assert_eq!(warnings.len(), expected.len());
        for (issue, (rule, path)) in warnings.into_iter().zip(expected) {
            assert_eq!(issue["kind"], "warning");
            assert_eq!(issue["rule"], rule);
            assert_eq!(issue["where"], json!([path]));
        }
    }

    #[test]
    fn accessibility_orders_typed_lists_and_visual_headings_by_location() {
        let mut doc = heading_fixture(&["Week one overview", "Reading list"]);
        doc.body.insert(4, para_block(Paragraph::with_text("1. First item", Default::default())));
        doc.body.insert(5, para_block(Paragraph::with_text("2. Second item", Default::default())));
        style_heading_labels(&mut doc, &[0, 2], 20.0);
        let issues = super::check(&doc);
        let located: Vec<_> = issues.iter().filter(|issue| ["visualHeading", "typedList"].contains(&issue["rule"].as_str().unwrap_or(""))).collect();
        assert_eq!(located.iter().map(|issue| issue["rule"].as_str().unwrap()).collect::<Vec<_>>(), ["visualHeading", "visualHeading", "typedList"]);
        assert_eq!(located[0]["where"], json!([0]));
        assert_eq!(located[1]["where"], json!([2]));
        assert_eq!(located[2]["where"], json!([4]));
    }

    #[test]
    fn accessibility_keeps_early_visual_heading_when_later_warnings_fill_cap() {
        use std::sync::Arc;
        let mut doc = heading_fixture(&["Week one overview", "Reading list"]);
        let styles = Arc::make_mut(&mut doc.styles);
        styles.default_chr.lang = None;
        styles.default_chr.lang_bidi = None;
        styles.default_chr.lang_ea = None;
        let normal = styles.styles.iter_mut().find(|style| style.id == "Normal").unwrap();
        normal.chr.lang = None;
        normal.chr.lang_bidi = None;
        normal.chr.lang_ea = None;
        let filler = super::MAX_ISSUES * 2 + 2;
        doc.body.extend((0..filler).map(|_| para_block(Paragraph::with_text("Low contrast", Default::default()))));
        style_heading_labels(&mut doc, &[0, 2], 20.0);
        for index in 4..4 + filler {
            doc.para_mut(StoryRef::Body, &Path::top(index)).unwrap().runs[0].props.color = Some(TextColor::Rgb(Rgb(0xcc, 0xcc, 0xcc)));
        }
        let issues = super::check(&doc);
        assert_eq!(issues.len(), super::MAX_ISSUES);
        assert_eq!(issues[0]["rule"], "documentLanguage");
        assert_eq!(issues[1]["rule"], "visualHeading");
        assert_eq!(issues[1]["where"], json!([0]));
        assert_eq!(issues[2]["rule"], "visualHeading");
        assert_eq!(issues[2]["where"], json!([2]));
        assert_eq!(issues.last().unwrap()["rule"], "contrast");
        assert_eq!(issues.last().unwrap()["where"], json!([500]));
    }

    #[test]
    fn accessibility_keeps_the_earliest_warnings_when_the_report_fills() {
        let warnings = super::MAX_ISSUES + 2;
        let text = String::from("1. Alpha\n2. Beta\n") + &"Low contrast\n".repeat(warnings);
        let mut doc = Document::from_text(&text);
        std::sync::Arc::make_mut(&mut doc.styles).default_chr.lang = Some("en-US".into());
        doc.core.title = "Equal severity cap fixture".into();
        for index in 2..warnings + 2 {
            doc.para_mut(StoryRef::Body, &Path::top(index)).unwrap().runs[0].props.color = Some(TextColor::Rgb(Rgb(0xcc, 0xcc, 0xcc)));
        }

        let report = Session::new(doc).run("file.accessibility", &json!({})).unwrap();
        let issues = report["issues"].as_array().unwrap();
        assert_eq!(issues.len(), super::MAX_ISSUES);
        assert!(issues.iter().all(|issue| issue["kind"] == "warning"));
        assert_eq!(issues[0]["rule"], "typedList");
        assert_eq!(issues[0]["where"], json!([0]));
        for (issue, path) in issues[1..].iter().zip(2..=super::MAX_ISSUES) {
            assert_eq!(issue["rule"], "contrast");
            assert_eq!(issue["where"], json!([path]));
        }
    }

    #[test]
    fn accessibility_admits_late_errors_and_typed_lists_when_tips_fill_the_report() {
        use wordcraft_doc::props::TextColor;
        use wordcraft_doc::{Path, Pos, StoryRef};

        let tips = 2 * super::MAX_ISSUES;
        let text = "Low contrast\n".repeat(tips) + "1. Alpha\n2. Beta\nRunning prose\n1. Gamma\n2. Delta\nFirst drawing\nSecond drawing";
        let mut doc = Document::from_text(&text);
        std::sync::Arc::make_mut(&mut doc.styles).default_chr.lang = Some("en-US".into());
        doc.core.title = "Report priority fixture".into();
        for i in 0..tips {
            let run = &mut doc.para_mut(StoryRef::Body, &Path::top(i)).unwrap().runs[0];
            run.props.color = Some(TextColor::Rgb(Rgb(0x77, 0x77, 0x77)));
            run.props.size = Some(11.0);
        }
        let mut s = Session::new(doc);
        for i in [tips + 5, tips + 6] {
            s.run("caret.set", &json!({"pos": Pos::body(i, 0)})).unwrap();
            s.run("insert.shape", &json!({"kind": "ellipse"})).unwrap();
        }

        let report = s.run("file.accessibility", &json!({})).unwrap();
        let issues = report["issues"].as_array().unwrap();
        assert_eq!(issues.len(), super::MAX_ISSUES);
        let priority =
            [("error", "altText", tips + 5), ("error", "altText", tips + 6), ("warning", "typedList", tips), ("warning", "typedList", tips + 3)];
        for (finding, (kind, rule, path)) in issues.iter().zip(priority) {
            assert_eq!(finding["kind"], kind);
            assert_eq!(finding["rule"], rule);
            assert_eq!(finding["where"], json!([path]));
        }
        for (path, tip) in issues[priority.len()..].iter().enumerate() {
            assert_eq!(tip["kind"], "tip");
            assert_eq!(tip["rule"], "contrast");
            assert_eq!(tip["where"], json!([path]));
        }
    }

    #[test]
    fn accessibility_warns_once_at_the_start_of_each_typed_list() {
        let paragraphs = [
            "Bring to the lab:",
            "1. Lab coat",
            "2. Safety glasses",
            "3. Notebook",
            "- Closed shoes",
            "- Long trousers",
            "• Pen",
            "• Marker",
            "* Paper",
            "* Tape",
            "1) First",
            "2) Second",
            "Running prose.",
            "4. Later",
            "5. Last",
        ];
        let mut doc = Document::from_text(&paragraphs.join("\n"));
        doc.core.title = "Lab supplies".into();
        let mut s = Session::new(doc);
        let before = s.sel.clone();
        let report = s.run("file.accessibility", &json!({})).unwrap();
        let findings: Vec<_> = report["issues"].as_array().unwrap().iter().filter(|i| i["rule"] == "typedList").collect();
        let starts: Vec<_> = findings.iter().map(|i| i["where"].clone()).collect();
        assert_eq!(starts, [json!([1]), json!([4]), json!([6]), json!([8]), json!([10]), json!([13])]);
        assert!(findings.iter().all(|i| i["kind"] == "warning" && i["action"].is_null()));
        assert_eq!(findings[0]["pos"], json!({"story": "body", "path": [1], "off": 0}));
        assert_eq!(s.sel, before);
    }

    #[test]
    fn accessibility_warns_for_typed_lists_with_nonbreaking_spaces() {
        use wordcraft_doc::{Path, StoryRef};

        let paragraphs = [
            "1.\u{00a0}Alpha",
            "2.\u{00a0}Beta",
            "Running prose.",
            "\u{2022}\u{00a0}Pen",
            "\u{2022}\u{00a0}Book",
            "Running prose.",
            "1.\u{00a0}Hidden",
            "2.\u{00a0}Visible",
        ];
        let mut doc = Document::from_text(&paragraphs.join("\n"));
        doc.core.title = "Typed list spacing".into();
        doc.para_mut(StoryRef::Body, &Path::top(6)).unwrap().format(2, 4, &|props| props.hidden = Some(true)).unwrap();

        let reopened = wordcraft_docx::read(&wordcraft_docx::write(&doc).unwrap()).unwrap();
        let report = Session::new(reopened).run("file.accessibility", &json!({})).unwrap();
        let starts: Vec<_> =
            report["issues"].as_array().unwrap().iter().filter(|issue| issue["rule"] == "typedList").map(|issue| issue["where"].clone()).collect();
        assert_eq!(starts, [json!([0]), json!([3])]);
    }

    #[test]
    fn accessibility_skips_other_numbered_text_and_real_lists() {
        use std::sync::Arc;
        use wordcraft_doc::numbering::ListKind;
        use wordcraft_doc::props::NumRef;
        use wordcraft_doc::{Path, StoryRef};

        let paragraphs = [
            "1. Real list",
            "2. Real nested list",
            "3. Real list again",
            "• Real bullet",
            "• Second real bullet",
            "1. Heading",
            "2. Heading",
            "Normal prose.",
            "2025. Revenue",
            "2026. Expenses",
            "-9 kg",
            "-8 kg",
            "- 9 kg",
            "- 8 kg",
            "1. Isolated heading",
            "Independent paragraph.",
            "2. New topic",
            "Independent paragraph.",
            "1. Nonconsecutive",
            "3. Different",
            "Independent paragraph.",
            "1. One",
            "2) Different style",
            "Independent paragraph.",
            "1. Hidden marker",
            "2. Visible marker",
        ];
        let mut doc = Document::from_text(&paragraphs.join("\n"));
        doc.core.title = "Controls".into();
        let numbered = Arc::make_mut(&mut doc.numbering).add_list(ListKind::Numbered);
        let bullets = Arc::make_mut(&mut doc.numbering).add_list(ListKind::Bullet);
        for (index, num, level) in [(0, numbered, 0), (1, numbered, 1), (2, numbered, 0), (3, bullets, 0), (4, bullets, 0)] {
            doc.para_mut(StoryRef::Body, &Path::top(index)).unwrap().props.numbering = Some(NumRef { num, level });
        }
        for index in [5, 6] {
            doc.para_mut(StoryRef::Body, &Path::top(index)).unwrap().props.outline_level = Some(0);
        }
        let hidden = doc.para_mut(StoryRef::Body, &Path::top(24)).unwrap();
        hidden.format(0, 2, &|props| props.hidden = Some(true)).unwrap();
        assert!(!rules(&mut Session::new(doc)).iter().any(|(_, rule)| rule == "typedList"));
    }
}
