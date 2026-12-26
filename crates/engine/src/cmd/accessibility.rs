//! The accessibility checker (Review › Check Accessibility): what makes the document hard to use with
//! a screen reader or hard to read, as `{"kind": "error|warning|tip", "rule", "issue", "where",
//! "pos"?, "select"?, "fix"?, "action"?}` items.
//!
//! `where` is the paragraph (or table) path; `pos` a place to put the caret there; `select` the
//! range that selects the object an issue is about; `action` a command (`{"label", "command",
//! "params"}`) that fixes it, run with the caret at `pos` (or the object selected). The rules and
//! their wording are our own; the contrast rule uses the WCAG 2 contrast ratio.

use std::collections::{BTreeMap, HashMap, HashSet};

use serde_json::{Value, json};
use wordcraft_doc::fill::Fill;
use wordcraft_doc::para::{COLUMN_BREAK, InlineObject, OBJ, PAGE_BREAK, ShapeKind};
use wordcraft_doc::props::{Rgb, TextColor, VMerge};
use wordcraft_doc::resolve::{ResolvedChar, ResolvedPara};
use wordcraft_doc::table::Table;
use wordcraft_doc::{Block, CharProps, Document, Paragraph, PartKind, Path, Pos, StoryRef};
use wordcraft_fonts::FontDb;
use wordcraft_layout::para::{
    ClKind, ObjectEnv, ObjectText, SymbolRun, bidi_levels, context_digit_dirs, draws_check_box, draws_something, drop_cap_format, is_mark,
    isolate_levels, left_out, object_texts, shaping_pieces,
};
use wordcraft_layout::{CellStyle, FieldCtx, HideDeleted, LayoutOptions, NumeralMode, Page, Placed};

/// Most issues reported (a hostile document can't make the report huge).
const MAX_ISSUES: usize = 500;
/// This many empty paragraphs in a row look like spacing made with Enter.
const BLANK_RUN: usize = 3;

/// The checker's findings for `doc` shown with Western digits ([`NumeralMode::Arabic`]) and field
/// results; see [`check_shown`].
pub fn check(doc: &Document) -> Vec<Value> {
    check_shown(doc, &Shown::default())
}

/// How the document is shown, as far as the checker's findings depend on it.
#[derive(Clone, Debug, PartialEq)]
pub struct Shown {
    /// How layout shows digits (File › Options › Numeral, resolved: never `System`).
    pub numeral: NumeralMode,
    /// View › Field Codes: fields show their codes, on field shading, in place of their results.
    pub field_codes: bool,
    /// Hidden text is drawn (Show/Hide ¶, or File › Options › Display › Hidden text), so it is
    /// read too.
    pub show_hidden: bool,
    /// Which tracked deletions layout leaves out, drawing nothing for them: every one in the
    /// final text (no markup, [`LayoutOptions::hide_deleted`]), the body's with revisions in
    /// balloons ([`LayoutOptions::deletions_in_balloons`]), else those Track Changes Options mark
    /// hidden ([`LayoutOptions::hide_marked`]).
    pub hide_deleted: bool,
    pub hide_marked: HideDeleted,
    pub deletions_in_balloons: bool,
    /// The document's file name and its full path, which FILENAME fields show; empty for none
    /// (the fields then show "Document1").
    pub filename: std::sync::Arc<str>,
    pub filepath: std::sync::Arc<str>,
}

impl Default for Shown {
    /// Western digits, field results, hidden text not drawn, deletions drawn (struck through, as
    /// markup shows them), no file name.
    fn default() -> Shown {
        Shown {
            numeral: NumeralMode::Arabic,
            field_codes: false,
            show_hidden: false,
            hide_deleted: false,
            hide_marked: HideDeleted::default(),
            deletions_in_balloons: false,
            filename: "".into(),
            filepath: "".into(),
        }
    }
}

impl Shown {
    /// Which tracked deletions in `story` layout leaves out ([`LayoutOptions::hides_deleted`]).
    fn hides_deleted(&self, story: StoryRef) -> HideDeleted {
        self.revision_options().hides_deleted(story)
    }

    /// The layout options that say which tracked deletions are left out, as the checker reads
    /// them: what the pages it reads are laid out with too ([`crate::Session::checker_pages`]).
    pub(crate) fn revision_options(&self) -> LayoutOptions {
        let Shown { hide_deleted, hide_marked, deletions_in_balloons, .. } = *self;
        LayoutOptions { hide_deleted, hide_marked, deletions_in_balloons, ..LayoutOptions::default() }
    }
}

/// The checker's findings for `doc`, errors first, then warnings, then tips, with the document
/// shown as `shown` says: a digit layout shows as an Arabic-Indic digit in a run with
/// complex-script text is drawn in the complex-script size, and a field shows its code or its
/// result. A field whose text depends on the page shows what layout's first pass gives it (page 1
/// of 1, saved STYLEREF results); see [`check_laid_out`].
pub fn check_shown(doc: &Document, shown: &Shown) -> Vec<Value> {
    check_laid_out(doc, shown, None)
}

/// [`check_shown`] with `pages`, the document laid out in pages as `shown` says: a field is judged
/// in each text layout draws for it there ([`drawn_field_texts`]), as its page gives it (a page
/// number in its section's format, page counts, a header's STYLEREF heading, in headers, footers
/// and the text boxes in them too).
pub fn check_laid_out(doc: &Document, shown: &Shown, pages: Option<&[Page]>) -> Vec<Value> {
    // The fields' context before pagination, as layout's first pass has it: the stored results,
    // page 1 of 1, the document's title, author and file name.
    let fields = FieldCtx {
        page: 1,
        pages: 1,
        section_pages: 1,
        section: 1,
        title: doc.core.title.as_str().into(),
        author: doc.core.creator.as_str().into(),
        filename: shown.filename.clone(),
        filepath: shown.filepath.clone(),
        ..Default::default()
    };
    let mut c = Checker {
        doc,
        numeral: shown.numeral,
        field_codes: shown.field_codes,
        show_hidden: shown.show_hidden,
        shown,
        fields,
        drawn_fields: pages.map(drawn_field_texts).unwrap_or_default(),
        issues: [Vec::new(), Vec::new(), Vec::new()],
    };
    c.document_language();
    c.run();
    c.visual_headings();
    let mut issues: Vec<Value> = c.issues.into_iter().flatten().collect();
    issues.truncate(MAX_ISSUES);
    issues
}

struct Checker<'a> {
    doc: &'a Document,
    /// How layout shows digits (resolved: never `System`).
    numeral: NumeralMode,
    /// View › Field Codes.
    field_codes: bool,
    /// Hidden text is drawn ([`Shown::show_hidden`]).
    show_hidden: bool,
    /// How the document is shown: which tracked deletions are left out ([`Shown::hides_deleted`]).
    shown: &'a Shown,
    /// What layout computes field results from ([`check_shown`]).
    fields: FieldCtx,
    /// The texts layout draws for objects in laid-out pages, by story, paragraph and offset
    /// ([`drawn_field_texts`]); empty without pages.
    drawn_fields: DrawnTexts,
    /// Findings by severity: errors, warnings, tips.
    issues: [Vec<Value>; 3],
}

/// Texts drawn for objects, by story, paragraph path and the object's offset, each distinct text
/// once.
type DrawnTexts = HashMap<(StoryRef, Path, usize), Vec<String>>;

/// The texts layout draws in `pages` for the objects that show text (field results, note marks,
/// `ParaLayout::shown`), on the pages' bodies, headers and footers, the text boxes on them
/// included: for a field, what it shows on each page it is drawn on. An object layout draws no
/// text for (an empty field result, `Builder::shape_atomic`'s marker) is drawn empty there: its
/// text is recorded as empty, not left out, so the checker doesn't judge its saved result.
fn drawn_field_texts(pages: &[Page]) -> DrawnTexts {
    let mut out = DrawnTexts::new();
    for page in pages {
        for items in [&page.items, &page.header, &page.footer] {
            collect_drawn_texts(items, &mut out);
        }
    }
    out
}

fn collect_drawn_texts(items: &[Placed], out: &mut DrawnTexts) {
    for item in items {
        match item {
            Placed::Lines { story, path, para, l0, l1, .. } => {
                // The text an object's clusters draw, by the object's offset, on these lines.
                let mut texts: Vec<(usize, String)> = Vec::new();
                for line in para.lines.get(*l0..*l1).into_iter().flatten() {
                    for k in line.c0..line.c1 {
                        let Some(cluster) = para.clusters.get(k) else { continue };
                        let text = match para.shown.binary_search_by_key(&k, |s| s.0) {
                            Ok(i) => para.shown.get(i).map_or("", |s| s.1.as_str()),
                            Err(_) if cluster.kind == ClKind::Marker => "",
                            Err(_) => continue,
                        };
                        match texts.last_mut() {
                            Some((off, drawn)) if *off == cluster.start => drawn.push_str(text),
                            _ => texts.push((cluster.start, text.to_owned())),
                        }
                    }
                }
                for (off, text) in texts {
                    let known = out.entry((*story, path.clone(), off)).or_default();
                    if !known.contains(&text) {
                        known.push(text);
                    }
                }
            }
            Placed::Clip { items, .. } => collect_drawn_texts(items, out),
            _ => {}
        }
    }
}

/// What the style of table `tp` in `story` of `doc` gives its cells, resolved once into `styles`;
/// `None` when there is no such table.
fn cell_style<'m, 'd>(
    styles: &'m mut HashMap<Path, Option<CellStyle<'d>>>,
    (doc, story): (&'d Document, StoryRef),
    tp: Path,
) -> Option<&'m CellStyle<'d>> {
    styles.entry(tp).or_insert_with_key(|tp| doc.table(story, tp).map(|t| CellStyle::new(doc, t))).as_ref()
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
            let Some(worst) = self.issues.iter().rposition(|bucket| !bucket.is_empty()).filter(|&w| w > rank) else { return };
            self.issues[worst].pop();
        }
        self.issues[rank].push(v);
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
        let mut seen_tables = HashSet::new();
        let mut blank = Vec::new();
        // What each table's style gives its cells, resolved once per table, and only for a table
        // with text to judge.
        let mut cell_styles: HashMap<Path, Option<CellStyle>> = HashMap::new();
        for path in doc.para_paths(story) {
            let Some(p) = doc.para(story, &path) else { continue };
            let in_cell = path.cell();
            if let Some((tp, _, _)) = &in_cell
                && !seen_tables.contains(tp)
            {
                seen_tables.insert(tp.clone());
                tables.push(tp.clone());
            }
            let in_cell = in_cell.filter(|_| !p.text.is_empty());
            // Layout paints a cell's fill under everything in it, a nested table included: a cell
            // with no fill (its own, its table style's or its table's) shows the fill of the
            // cell its table is in.
            let fill = std::iter::successors(in_cell.clone(), |(tp, _, _)| tp.cell())
                .find_map(|(tp, r, c)| cell_style(&mut cell_styles, (doc, story), tp).and_then(|s| s.fill(r, c).or(s.table().props.shading)));
            let cell = in_cell.and_then(|(tp, r, c)| cell_style(&mut cell_styles, (doc, story), tp).map(|s| (s, r, c)));
            self.objects(story, &path, p);
            let rp = doc.styles.resolve_para(&p.props);
            if story == StoryRef::Body {
                self.body_structure(&path, p, rp.outline_level, &mut last_level, &mut blank);
            }
            self.links(story, &path, p);
            self.contrast(story, &path, p, cell, fill.unwrap_or(background));
        }
        self.blank_run(&blank);
        for tp in tables {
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

    /// Text whose colour is too close to what it's drawn on (WCAG 2: 4.5:1, 3:1 for large text):
    /// each run's own text, and the text its objects draw; and a check box drawn in a colour too
    /// close to it ([`check_box_issue`]). `cell` is the table cell `p` is in: what its table's
    /// style gives the table's cells, and its row and column. `behind` is what the paragraph is
    /// drawn on: its cell's fill, else the fill of a cell its table is in, else the page or text
    /// box.
    fn contrast(&mut self, story: StoryRef, path: &Path, p: &Paragraph, cell: Option<(&CellStyle, usize, usize)>, behind: Rgb) {
        if p.text.is_empty() {
            return;
        }
        let doc = self.doc;
        // Text in a table cell is formatted by its table style too, as layout lays it out.
        let table_text = cell.and_then(|(s, r, c)| s.text(r, c));
        let table_chr = table_text.as_ref().map(|t| &t.chr);
        let rp = doc.styles.resolve_para_in(&p.props, table_text.as_ref().map(|t| &t.para));
        // Below a run's own highlight or shading, text is drawn on the paragraph's shading (its
        // table style's included), else on what is behind the paragraph.
        let under = rp.shading.unwrap_or(behind);
        let hide_deleted = self.shown.hides_deleted(story);
        // The bidi levels of the paragraph's text, as layout computes them (`layout_para`): an
        // object's text is laid out in the direction around it, and Numeral › Context shows a
        // digit as Hindi by the levels around it.
        let levels = bidi_levels(&p.text, rp.bidi);
        let digit_levels: &[u8] = if self.numeral == NumeralMode::Context { &levels } else { &[] };
        let objects: Vec<(usize, &InlineObject)> = p.objects_with_offsets().collect();
        let mut start = 0usize;
        for r in &p.runs {
            let range = start..start.saturating_add(r.len);
            start = range.end;
            let rc = doc.styles.resolve_char_in(p.props.style.as_deref(), table_chr, &r.props);
            // Layout leaves out hidden text unless it is shown, and the tracked deletions it hides
            // (`para::left_out`): neither they nor the objects in them are drawn.
            if left_out(doc, &rc, self.show_hidden, hide_deleted) {
                continue;
            }
            // A run that draws nothing (zero-width spaces, bidi marks) has no colour to read.
            let own = self.drawn_large_run(p, &rp, digit_levels, &rc, range.clone());
            let in_run = &objects[objects.partition_point(|(off, _)| *off < range.start)..objects.partition_point(|(off, _)| *off < range.end)];
            let drawn = self.drawn_objects((story, path), in_run, &levels, (&rc, &r.props, (p.props.style.as_deref(), table_chr)));
            let mut texts = own.map(|large| (&rc, large)).into_iter().chain(drawn.iter().map(|(rc, large)| (rc, *large)));
            let pos = at(story, path, 0);
            let issue = texts
                .find_map(|(rc, large)| contrast_issue(rc, large, under, pos.clone()))
                .or_else(|| if in_run.iter().any(|(_, o)| draws_check_box(o, self.field_codes)) { check_box_issue(&rc, under, pos) } else { None });
            if let Some(issue) = issue {
                self.push(issue);
                return;
            }
        }
    }

    /// The text the objects `objects` (at their offsets) in a run draw (`para::object_texts`),
    /// each with the formatting it is drawn in and whether it is all large text
    /// ([`Checker::drawn_large_text`]); an equation's glyphs each in its own colour, size and
    /// weight ([`equation_texts`]). `run` is the run's formatting and its direct formatting, and
    /// the paragraph's style and table style text formatting it is resolved in; `levels` the
    /// paragraph's bidi levels. Text an object draws is laid out on its own: as an isolate
    /// (`para::isolate_levels`), or with no bidi levels, as a ruby's annotation is. A field that
    /// shows one text is judged in each text layout draws for it on the pages, when the checker
    /// has them ([`check_laid_out`]): what it shows can depend on the page it is drawn on.
    fn drawn_objects(
        &self,
        (story, path): (StoryRef, &Path),
        objects: &[(usize, &InlineObject)],
        levels: &[u8],
        (rc, props, (style, table_chr)): (&ResolvedChar, &CharProps, (Option<&str>, Option<&CharProps>)),
    ) -> Vec<(ResolvedChar, bool)> {
        let doc = self.doc;
        let resolve = |c: &CharProps| doc.styles.resolve_char_in(style, table_chr, c);
        let env = ObjectEnv { doc, fields: &self.fields, field_codes: self.field_codes, numeral: self.numeral };
        let mut out = Vec::new();
        for &(off, o) in objects {
            if let InlineObject::Equation { linear, display, math } = o {
                out.extend(equation_texts(doc, rc, (linear, *display, math)));
                continue;
            }
            let around = levels.get(off).is_some_and(|l| l % 2 == 1);
            let mut texts = object_texts(o, rc, (props, &resolve), env, around);
            if let ([only], true, Some(drawn)) =
                (texts.as_slice(), matches!(o, InlineObject::Field { .. }), self.drawn_fields.get(&(story, path.clone(), off)))
            {
                let drawn: Vec<ObjectText> = drawn.iter().map(|text| ObjectText { text: text.clone(), ..only.clone() }).collect();
                texts = drawn;
            }
            for t in texts {
                let own_levels = if self.numeral == NumeralMode::Context && t.isolate { isolate_levels(&t.text, around) } else { Vec::new() };
                let context = if own_levels.is_empty() { Vec::new() } else { context_digit_dirs(&t.text, &own_levels, 0) };
                if let Some(large) = self.drawn_large_text(&t.format, &t.text, &context) {
                    out.push((t.format, large));
                }
            }
        }
        out
    }

    /// Whether `text`, formatted `rc`, is all large text as layout draws it ([`drawn_large`]),
    /// each character taken as layout shows it (`Builder::segment_keys`): a symbol font's
    /// characters as their symbols, digits as the numeral setting shows them, by `context`
    /// (`para::context_digit_dirs`, empty unless digits follow their context). `None` when it
    /// draws nothing.
    fn drawn_large_text(&self, rc: &ResolvedChar, text: &str, context: &[bool]) -> Option<bool> {
        let numeral = self.numeral;
        let sym = SymbolRun::of_run(self.doc, rc);
        let shown = |i: usize, c: char| numeral.map(sym.map_or(c, |s| s.show(FontDb::global(), c)), context.get(i).copied().unwrap_or(false));
        text.char_indices().any(|(i, c)| draws_something(shown(i, c))).then(|| drawn_large(rc, text, shown))
    }

    /// Whether the run `range` of `p`, formatted `rc`, is all large text as layout draws it
    /// ([`drawn_large`]); `None` when it draws nothing. Layout shapes the run in pieces
    /// (`para::shaping_pieces`: between tabs, breaks and objects), each on its own: a piece's
    /// characters are complex script only beside complex-script text in that piece, and
    /// Numeral › Context looks for a digit's neighbours within it; a drop cap letter is a piece of
    /// its own, drawn in `para::drop_cap_format`. Each character is taken as layout shows it
    /// ([`Checker::drawn_large_text`]). `rp` is the paragraph's formatting and `levels` its
    /// text's bidi levels (empty unless the digits follow their context). The objects between
    /// the pieces are judged on their own ([`Checker::drawn_objects`]).
    fn drawn_large_run(&self, p: &Paragraph, rp: &ResolvedPara, levels: &[u8], rc: &ResolvedChar, range: std::ops::Range<usize>) -> Option<bool> {
        let (mut drawn, mut large) = (false, true);
        for (piece, drop_cap) in shaping_pieces(p, rp, range) {
            let Some(text) = p.text.get(piece.clone()) else { continue };
            // A drop cap letter is drawn in a format of its own: larger, maybe in another font.
            let big;
            let rc = if drop_cap {
                big = drop_cap_format(rc, rp);
                &big
            } else {
                rc
            };
            let context = if levels.is_empty() { Vec::new() } else { context_digit_dirs(text, levels, piece.start) };
            if let Some(l) = self.drawn_large_text(rc, text, &context) {
                drawn = true;
                large &= l;
            }
        }
        drawn.then_some(large)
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

/// The contrast finding, placed at `pos`, for text formatted `rc` drawn on its own highlight or
/// shading, else on `under`: `large` text needs 3:1, other text 4.5:1. `None` when it reads well
/// enough, or its colour is automatic (drawn to contrast with what is behind it).
fn contrast_issue(rc: &ResolvedChar, large: bool, under: Rgb, pos: Pos) -> Option<Value> {
    let TextColor::Rgb(fg) = rc.color else { return None };
    let bg = rc.highlight.or(rc.shading).unwrap_or(under);
    let ratio = contrast_ratio(fg, bg);
    let need = if large { 3.0 } else { 4.5 };
    (ratio < need).then(|| {
        let kind = if ratio < 3.0 { "warning" } else { "tip" };
        json!({"kind": kind, "rule": "contrast", "issue": format!("Text is hard to read: contrast {:.1}:1, {need}:1 needed", ratio), "where": pos.path.0, "pos": pos, "fix": "Use a darker or lighter text colour, or change the shading behind it"})
    })
}

/// The contrast finding, placed at `pos`, for a legacy check box in a run formatted `rc`
/// (`display::check_box`): a square, and an X when checked, drawn in the run's colour, automatic
/// colour as black whatever is behind it, on the run's own highlight or shading, else on `under`.
/// It isn't text: like any control it needs 3:1 (WCAG 2, non-text contrast), at any size.
fn check_box_issue(rc: &ResolvedChar, under: Rgb, pos: Pos) -> Option<Value> {
    let fg = wordcraft_layout::display::text_color(&rc.color, None);
    let bg = rc.highlight.or(rc.shading).unwrap_or(under);
    let ratio = contrast_ratio(fg, bg);
    (ratio < 3.0).then(|| {
        json!({"kind": "warning", "rule": "contrast", "issue": format!("Check box is hard to see: contrast {:.1}:1, 3:1 needed", ratio), "where": pos.path.0, "pos": pos, "fix": "Use a darker or lighter colour for it, or change the shading behind it"})
    })
}

/// The glyphs an equation (`linear`, on a line of its own when `display`) in a run formatted `rc`
/// draws, as `math::layout_equation` lays them out, each in the formatting it is drawn in (`rc`
/// in the glyph's colour: automatic colour is drawn black, `math::equation_color`, whatever is
/// behind it) and whether it is large text
/// (WCAG 2: 18 pt, or 14 pt drawn bold, [`MItem::drawn_bold`]) at its own size, smaller in scripts
/// and limits. Glyphs of characters that draw nothing (`para::draws_something`) have no colour
/// to read; a glyph picked by id (a stretched delimiter) is drawn.
///
/// [`MItem::drawn_bold`]: wordcraft_layout::math::MItem::drawn_bold
fn equation_texts(doc: &Document, rc: &ResolvedChar, (linear, display, math): (&str, bool, &wordcraft_doc::math::Math)) -> Vec<(ResolvedChar, bool)> {
    use wordcraft_layout::math::MItem;
    let props = doc.settings.math.clone().unwrap_or_default();
    // Only the width wrapping takes from the line: the glyphs' sizes don't depend on it.
    let ml = wordcraft_layout::math::layout_equation(math, linear, rc, display, 1e5, &props, &mut 0);
    ml.items
        .iter()
        .filter_map(|item| match item {
            MItem::Glyphs { size, color, glyphs, text, .. } if !glyphs.is_empty() && (text.is_empty() || text.chars().any(draws_something)) => {
                let mut format = rc.clone();
                format.color = TextColor::Rgb(*color);
                Some((format, *size >= 18.0 || (item.drawn_bold() && *size >= 14.0)))
            }
            _ => None,
        })
        .collect()
}

/// Whether every character of `text`, a run formatted `rc`, is large text (WCAG 2: 18 pt, or 14 pt
/// bold) at the size and weight the layout draws it with (`para::builder`, `segment_keys` and
/// `style`): complex-script characters (Arabic, Hebrew, Indic, Thai, Lao, every character of an
/// `rtl`/`cs` run) in the complex-script size and bold; superscript and subscript at their smaller
/// size; lowercase letters, the space and the ideographic space in Small Caps at a further 80%. A
/// character is judged as layout shows it (`shown`, by byte offset in `text`): a symbol-font run
/// (Wingdings…) by its symbols (`para::SymbolRun`), digits as the numeral setting shows them. As
/// in layout, a character is complex script only in a run with complex-script text stored, so a
/// digit shown in Arabic-Indic form is drawn in the complex-script size beside Arabic text but
/// not alone. A mark goes with the character it is typed after, even one that draws nothing, by
/// layout's rule (`para::is_mark`, bidi class NSM or BN): a spacing vowel sign such as U+093E is
/// drawn as a character of its own. Characters that draw nothing (`para::draws_something`:
/// spaces, U+061C, zero-width characters…) have no size to judge. A run mixing these is judged
/// by its smallest text, which is what is hardest to read.
fn drawn_large(rc: &ResolvedChar, text: &str, shown: impl Fn(usize, char) -> char) -> bool {
    let cs = rc.complex();
    let any_complex = text.chars().any(|c| rc.uses_complex(c));
    // Complex script and small capitals of the character the marks after it belong to.
    let mut base: Option<(bool, bool)> = None;
    text.char_indices().all(|(i, c)| {
        let c = shown(i, c);
        let (complex, small) = match base {
            Some(k) if is_mark(c) => k,
            _ => (any_complex && rc.uses_complex(c), rc.small_caps && !rc.caps && (c.is_lowercase() || c == ' ' || c == '\u{3000}')),
        };
        base = Some((complex, small));
        if !draws_something(c) {
            return true;
        }
        let f = if complex { &cs } else { rc };
        let size = if small { (f.draw_size() * 0.8 * 2.0).round() / 2.0 } else { f.draw_size() };
        size >= 18.0 || (f.bold && size >= 14.0)
    })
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

    /// #888888 text (about 3.5:1 on white: enough for large text, not for normal text) with
    /// direct formatting `c`.
    fn grey(c: CharProps) -> CharProps {
        CharProps { color: Some(TextColor::Rgb(Rgb(0x88, 0x88, 0x88))), ..c }
    }

    /// Which of the paragraphs, each holding one run of text with the formatting given, the
    /// contrast rule reports, by index.
    fn contrast_texts(runs: &[(&str, CharProps)]) -> Vec<usize> {
        let mut d = Document::from_text("Intro");
        d.core.title = "T".into();
        for (text, run) in runs {
            d.body.push(para_block(Paragraph::with_text(text, run.clone())));
        }
        let issues = super::check(&d);
        let mut reported: Vec<usize> =
            issues.iter().filter(|i| i["rule"] == "contrast").filter_map(|i| i["where"][0].as_u64()).map(|w| w as usize - 1).collect();
        reported.sort_unstable();
        reported
    }

    /// Small Caps draws lowercase letters at 80% of the size: in 20 pt Small Caps, lowercase is
    /// drawn at 16 pt and needs 4.5:1, while capitals and digits stay 20 pt. Superscript is drawn
    /// smaller too.
    #[test]
    fn contrast_uses_the_small_caps_size_of_lowercase_text() {
        let sc = grey(CharProps { size: Some(20.0), small_caps: Some(true), ..Default::default() });
        let sup = grey(CharProps { size: Some(20.0), vert_align: Some(wordcraft_doc::props::VertAlign::Superscript), ..Default::default() });
        let runs = [("text", sc.clone()), ("TEXT", sc.clone()), ("Text", sc.clone()), ("2026", sc), ("TEXT", sup)];
        assert_eq!(contrast_texts(&runs), [0, 2, 4]);
        // All Caps draws every letter as a full capital.
        let caps = grey(CharProps { size: Some(20.0), small_caps: Some(true), caps: Some(true), ..Default::default() });
        let runs = [("text", caps.clone()), ("TEXT", caps.clone()), ("Text", caps.clone()), ("2026", caps)];
        assert_eq!(contrast_texts(&runs), Vec::<usize>::new());
    }

    /// Complex-script text (Hebrew, Thai, any text of an `rtl` or `cs` run) is drawn in the
    /// complex-script size and bold: 20 pt with an 11 pt complex-script size makes Hebrew and
    /// Thai normal text, and a run mixing Latin and Thai is judged by its Thai.
    #[test]
    fn contrast_uses_the_complex_script_size_and_bold() {
        let big = grey(CharProps { size: Some(20.0), size_cs: Some(11.0), ..Default::default() });
        let runs = [("שלום", big.clone()), ("สวัสดี", big.clone()), ("Some text", big.clone()), ("Some สวัสดี", big)];
        assert_eq!(contrast_texts(&runs), [0, 1, 3]);
        // 14 pt bold is large, but not where the complex-script bold is off.
        let bold = CharProps { size: Some(14.0), size_cs: Some(14.0), bold: Some(true), bold_cs: Some(false), ..Default::default() };
        let runs = [
            ("Some text", grey(bold.clone())),
            ("สวัสดี", grey(bold.clone())),
            ("Some text", grey(CharProps { rtl: Some(true), ..bold.clone() })),
            ("Some text", grey(CharProps { cs: Some(true), ..bold })),
        ];
        assert_eq!(contrast_texts(&runs), [1, 2, 3]);
    }

    /// Only a mark layout keeps with the character before it (bidi class NSM or BN) takes that
    /// character's size: the Devanagari vowel sign U+093E after a Latin letter is drawn as
    /// complex script, 11 pt here, while a combining acute or a Hebrew point stays 20 pt.
    #[test]
    fn contrast_gives_a_mark_its_letters_size_as_layout_does() {
        let big = grey(CharProps { size: Some(20.0), size_cs: Some(11.0), ..Default::default() });
        let runs = [("a\u{93e}", big.clone()), ("a\u{301}", big.clone()), ("a\u{5b0}", big)];
        assert_eq!(contrast_texts(&runs), [0]);
    }

    /// Small Caps draws the space and the ideographic space at the small size, and a mark after
    /// one is drawn at that size too: in 20 pt Small Caps, the acute of "A \u{301}" is 16 pt. A
    /// no-break space keeps the full size, and a space alone is never judged.
    #[test]
    fn contrast_gives_a_mark_after_a_small_caps_space_the_small_size() {
        let sc = grey(CharProps { size: Some(20.0), small_caps: Some(true), ..Default::default() });
        let runs = [("A \u{301}", sc.clone()), ("A\u{3000}\u{301}", sc.clone()), ("A\u{a0}\u{301}", sc.clone()), ("A B", sc)];
        assert_eq!(contrast_texts(&runs), [0, 1]);
    }

    /// A character layout draws nothing for (U+061C, the Arabic letter mark) has no size to judge,
    /// though a mark after it still takes its complex-script size: 20 pt with an 11 pt
    /// complex-script size. A run of such characters alone has nothing to read.
    #[test]
    fn contrast_skips_characters_that_draw_nothing() {
        let big = grey(CharProps { size: Some(20.0), size_cs: Some(11.0), ..Default::default() });
        let runs = [("A\u{61c}", big.clone()), ("A\u{200b}B", big.clone()), ("A\u{61c}\u{301}", big)];
        assert_eq!(contrast_texts(&runs), [2]);
        // #DDDDDD is below 3:1 on white, a warning for any text that is drawn.
        let faint = CharProps { color: Some(TextColor::Rgb(Rgb(0xDD, 0xDD, 0xDD))), ..Default::default() };
        assert_eq!(contrast_texts(&[("\u{200b}\u{61c}", faint.clone()), ("A", faint)]), [1]);
    }

    /// Small Caps shrinks the lowercase letters layout draws: a Wingdings "l" is drawn as its
    /// symbol (U+26AB) where Wingdings is missing or lacks the letter, and keeps the full size;
    /// only an installed Wingdings that has the letter itself draws a small "l".
    #[test]
    fn contrast_judges_symbol_font_text_by_the_character_drawn() {
        let sc = grey(CharProps { size: Some(20.0), small_caps: Some(true), font: Some("Wingdings".into()), ..Default::default() });
        let r = wordcraft_fonts::word::resolve("Wingdings", false, false);
        let draws_the_letter = !r.substituted && r.face.covers('l');
        let expected: Vec<usize> = if draws_the_letter { vec![0] } else { vec![] };
        assert_eq!(contrast_texts(&[("l", sc)]), expected);
    }

    /// Each way layout shows a symbol font, whatever fonts the machine has: the font's
    /// resolution is given, as `Builder` gets it from `wordcraft_fonts::word::resolve`, with a
    /// stand-in face that has the letters. In 20 pt Small Caps, a missing Wingdings draws "l" as
    /// its symbol (U+26AB, or U+25CF where no face has it) at the full size; a missing Symbol
    /// draws µ (U+00B5, a lowercase letter) as ∝ (U+221D) at the full size and "l" as λ, a
    /// lowercase letter, at 16 pt. An installed face that has the letters draws them as stored.
    #[test]
    fn contrast_follows_each_symbol_font_path() {
        let face = wordcraft_fonts::word::resolve(wordcraft_fonts::FALLBACK_FAMILY, false, false).face;
        assert!(face.covers('l') && face.covers('\u{b5}'), "the stand-in face has the letters");
        let resolved =
            |substituted| wordcraft_fonts::word::Resolved { face, synth_bold: false, synth_italic: false, substituted, substituted_core: None };
        let large = |font: &str, text: &str, substituted: bool| {
            let props = CharProps { size: Some(20.0), small_caps: Some(true), font: Some(font.into()), ..Default::default() };
            let rc = Document::new().styles.resolve_char(None, &props);
            let sym = wordcraft_layout::para::SymbolRun::of(&rc.font, &resolved(substituted));
            assert!(sym.is_some(), "{font} is a symbol font");
            super::drawn_large(&rc, text, |_, c| sym.map_or(c, |s| s.show(wordcraft_fonts::FontDb::global(), c)))
        };
        assert!(large("Wingdings", "l", true), "missing Wingdings: the symbol, full size");
        assert!(large("Symbol", "\u{b5}", true), "missing Symbol: ∝, full size");
        assert!(!large("Symbol", "l", true), "missing Symbol: λ, a small capital");
        assert!(!large("Wingdings", "l", false), "installed with the letter: a small capital");
        assert!(!large("Symbol", "\u{b5}", false), "installed with the letter: a small capital");
    }

    /// Hindi digits (File › Options › Numeral) beside Arabic text are drawn in the complex-script
    /// size, as the Arabic is: 11 pt text with a 20 pt complex-script size is large there, while
    /// Western digits stay 11 pt. Numeral › Context shows these digits, after Arabic, as Hindi
    /// too; digits in a run of their own stay at the run's size.
    #[test]
    fn contrast_uses_the_size_digits_are_drawn_at_by_the_numeral_setting() {
        let mut d = Document::from_text("Intro");
        d.core.title = "T".into();
        let cs = grey(CharProps { size: Some(11.0), size_cs: Some(20.0), ..Default::default() });
        d.body.push(para_block(Paragraph::with_text("\u{628} 12", cs.clone())));
        d.body.push(para_block(Paragraph::with_text("12", cs)));
        let reported = |numeral| {
            let issues = super::check_shown(&d, &super::Shown { numeral, ..Default::default() });
            let mut w: Vec<u64> = issues.iter().filter(|i| i["rule"] == "contrast").filter_map(|i| i["where"][0].as_u64()).collect();
            w.sort_unstable();
            w
        };
        use wordcraft_layout::NumeralMode;
        assert_eq!(reported(NumeralMode::Arabic), [1, 2]);
        assert_eq!(reported(NumeralMode::Hindi), [2]);
        assert_eq!(reported(NumeralMode::Context), [2]);
        // The pane's findings follow the setting.
        let mut s = Session::new(d);
        let contrast = |s: &mut Session| s.accessibility_findings().iter().filter(|i| i["rule"] == "contrast").count();
        assert_eq!(contrast(&mut s), 2);
        s.run("view.numeral", &json!({"value": "hindi"})).unwrap();
        assert_eq!(contrast(&mut s), 1);
    }

    /// Layout shapes a run in pieces between tabs, breaks and objects, each on its own: a digit
    /// shown as Hindi is complex script only beside complex-script text in its piece, and
    /// Numeral › Context looks for its neighbours there. 11 pt text with a 20 pt complex-script
    /// size: after a tab, the digits of "\u{628}\t12" are drawn at 11 pt, as is the 2 of
    /// "\u{628}\t2\u{915}" in Context, whose only neighbour in its piece is left to right.
    #[test]
    fn contrast_judges_each_piece_of_a_run_on_its_own() {
        use wordcraft_layout::NumeralMode;
        let reported = |texts: &[&str], numeral| {
            let mut d = Document::from_text("Intro");
            d.core.title = "T".into();
            let cs = grey(CharProps { size: Some(11.0), size_cs: Some(20.0), ..Default::default() });
            for text in texts {
                d.body.push(para_block(Paragraph::with_text(text, cs.clone())));
            }
            let mut w: Vec<u64> = super::check_shown(&d, &super::Shown { numeral, ..Default::default() })
                .iter()
                .filter(|i| i["rule"] == "contrast")
                .filter_map(|i| i["where"][0].as_u64())
                .collect();
            w.sort_unstable();
            w
        };
        assert_eq!(reported(&["\u{628} 12", "\u{628}\t12"], NumeralMode::Hindi), [2]);
        assert_eq!(reported(&["\u{628} 2\u{915}", "\u{628}\t2\u{915}"], NumeralMode::Context), [2]);
    }

    /// Text in a table cell is formatted by the table style as layout draws it: its size and
    /// hidden text, and its paragraph direction, which Numeral › Context reads: "\u{60c}12\u{915}"
    /// (11 pt, 20 pt complex script) in a right-to-left paragraph shows its digits as Hindi, at
    /// 20 pt; left to right they stay Western, at 11 pt.
    #[test]
    fn contrast_uses_the_table_style_formatting_of_a_cell() {
        use wordcraft_doc::{Block, Style, StyleKind, Table};
        use wordcraft_layout::NumeralMode;
        let reported = |style: Style, text: &str, run: CharProps| {
            let mut d = Document::from_text("Intro");
            d.core.title = "T".into();
            let mut t = Table::new(1, 1, 400.0);
            t.props.style = Some(style.id.clone());
            t.rows[0].cells[0].blocks = vec![para_block(Paragraph::with_text(text, run))];
            d.body.push(std::sync::Arc::new(Block::Table(t)));
            std::sync::Arc::make_mut(&mut d.styles).upsert(style);
            super::check_shown(&d, &super::Shown { numeral: NumeralMode::Context, ..Default::default() }).iter().any(|i| i["rule"] == "contrast")
        };
        let table_style = |id: &str| Style { id: id.into(), name: id.into(), kind: StyleKind::Table, ..Default::default() };
        let cs = grey(CharProps { size: Some(11.0), size_cs: Some(20.0), ..Default::default() });
        let mut rtl = table_style("RtlGrid");
        rtl.para.bidi = Some(true);
        assert!(!reported(rtl, "\u{60c}12\u{915}", cs.clone()), "right to left by the table style: Hindi digits");
        assert!(reported(table_style("Grid"), "\u{60c}12\u{915}", cs), "left to right: Western digits");
        let mut big = table_style("BigGrid");
        big.chr.size = Some(20.0);
        assert!(!reported(big, "Some text", grey(CharProps::default())), "20 pt by the table style");
        let mut hidden = table_style("HiddenGrid");
        hidden.chr.hidden = Some(true);
        let faint = CharProps { color: Some(TextColor::Rgb(Rgb(0xDD, 0xDD, 0xDD))), ..Default::default() };
        assert!(!reported(hidden, "Some text", faint), "hidden by the table style");
    }

    /// A drop cap letter is drawn as tall as the lines it drops through, at the size layout
    /// gives it: three lines of 10 pt text make it large text, so grey on its own run it needs
    /// 3:1, while the same letter without the drop cap is 10 pt and needs 4.5:1.
    #[test]
    fn contrast_judges_a_drop_cap_at_the_size_it_is_drawn() {
        let mut d = Document::from_text("Intro");
        d.core.title = "T".into();
        for drop in [Some(3), None] {
            let mut p = Paragraph::with_text("Abc", CharProps { size: Some(10.0), ..Default::default() });
            p.props.drop_cap = drop;
            d.body.push(para_block(p));
            let i = d.body.len() - 1;
            d.format_range(&wordcraft_doc::Pos::body(i, 0), &wordcraft_doc::Pos::body(i, 1), &|c| {
                c.color = Some(TextColor::Rgb(Rgb(0x88, 0x88, 0x88)))
            })
            .unwrap();
        }
        let mut w: Vec<u64> = super::check(&d).iter().filter(|i| i["rule"] == "contrast").filter_map(|i| i["where"][0].as_u64()).collect();
        w.sort_unstable();
        assert_eq!(w, [2]);
    }

    /// Text in a table cell is drawn on the table style's shading, as layout paints it: white
    /// text from the style reads well on the style's black paragraph shading, or on its black
    /// cell fill; the cell's own white shading covers the style's fill.
    #[test]
    fn contrast_reads_the_table_style_shading_behind_the_text() {
        use wordcraft_doc::styles::TableStyleParts;
        use wordcraft_doc::{Block, Style, StyleKind};
        let reported = |style: Style, cell_shading: Option<Rgb>| {
            let mut d = Document::from_text("Intro");
            d.core.title = "T".into();
            let mut t = Table::new(1, 1, 400.0);
            t.props.style = Some(style.id.clone());
            t.rows[0].cells[0].props.shading = cell_shading;
            t.rows[0].cells[0].blocks = vec![para_block(Paragraph::with_text("Some text", CharProps::default()))];
            d.body.push(std::sync::Arc::new(Block::Table(t)));
            std::sync::Arc::make_mut(&mut d.styles).upsert(style);
            super::check(&d).iter().any(|i| i["rule"] == "contrast")
        };
        let white_text = |id: &str| {
            let mut s = Style { id: id.into(), name: id.into(), kind: StyleKind::Table, ..Default::default() };
            s.chr.color = Some(TextColor::Rgb(Rgb::WHITE));
            s
        };
        let mut shaded = white_text("ShadedGrid");
        shaded.para.shading = Some(Rgb::BLACK);
        assert!(!reported(shaded, None), "white on the style's paragraph shading");
        let mut filled = white_text("FilledGrid");
        filled.table = Some(TableStyleParts { fill: Some(Rgb::BLACK), ..Default::default() });
        assert!(!reported(filled.clone(), None), "white on the style's cell fill");
        assert!(reported(filled, Some(Rgb::WHITE)), "the cell's own shading over the style's fill");
        assert!(reported(white_text("PlainGrid"), None), "white on the white page");
    }

    /// A Symbol run of a no-break space alone draws what layout shows for it: the euro sign
    /// where Symbol is missing, the private-use glyph of an installed Symbol without U+00A0. It
    /// is judged then; only where the installed Symbol draws the space itself is nothing drawn.
    #[test]
    fn contrast_judges_a_symbol_no_break_space_by_what_is_drawn() {
        let run = grey(CharProps { size: Some(11.0), font: Some("Symbol".into()), ..Default::default() });
        let d = Document::new();
        let rc = d.styles.resolve_char(None, &run);
        let sym = wordcraft_layout::para::SymbolRun::of_run(&d, &rc).expect("Symbol is a symbol font");
        let shown = sym.show(wordcraft_fonts::FontDb::global(), '\u{a0}');
        let expected: Vec<usize> = if wordcraft_layout::para::draws_something(shown) { vec![0] } else { vec![] };
        assert_eq!(contrast_texts(&[("\u{a0}", run)]), expected, "drawn as {shown:?}");
    }

    /// Text an inline object draws is judged in the formatting it is drawn in, as layout shows
    /// it: in grey 11 pt runs of their own, a locked PAGEREF's saved result, another field's
    /// result, a note reference's mark, an opaque object's text and a ruby's base text. In a
    /// grey 20 pt run, large text, a field showing its code is drawn on grey field shading, and a
    /// ruby's 10 pt annotation is normal text. A bookmark draws nothing.
    #[test]
    fn contrast_judges_text_drawn_by_inline_objects() {
        use wordcraft_doc::para::{InlineObject, NoteKind};
        let field = |instr: &str, result: &str, locked: bool, code: bool| InlineObject::Field {
            instr: instr.into(),
            result: result.into(),
            locked,
            dirty: false,
            code,
            form: String::new(),
        };
        let ruby = |base: &str| InlineObject::Ruby {
            base: base.into(),
            ruby: "\u{304b}\u{3093}\u{3058}".into(),
            align: Default::default(),
            size: 10.0,
            raise: 20.0,
            base_size: 20.0,
            lang: String::new(),
            props: Box::default(),
        };
        let small = grey(CharProps { size: Some(11.0), ..Default::default() });
        let large = grey(CharProps { size: Some(20.0), ..Default::default() });
        let objects = [
            (field("PAGEREF _Toc1 \\h", "12", true, false), &small),
            (field("REF x", "Some text", false, false), &small),
            (InlineObject::NoteRef { kind: NoteKind::Footnote, id: 99, custom: "*".into() }, &small),
            (InlineObject::Opaque { format: "x".into(), xml: String::new(), text: "Some text".into() }, &small),
            (ruby("\u{6f22}\u{5b57}"), &small),
            (InlineObject::BookmarkStart { name: "x".into() }, &small),
            (field("REF x", "Some text", false, false), &large),
            (field("REF x", "Some text", false, true), &large),
            (ruby("\u{6f22}\u{5b57}"), &large),
        ];
        let mut d = Document::from_text("Intro");
        d.core.title = "T".into();
        for (o, run) in objects {
            let mut p = Paragraph::with_text("", run.clone());
            p.insert_object(0, o, run).unwrap();
            d.body.push(para_block(p));
        }
        let mut w: Vec<u64> = super::check(&d).iter().filter(|i| i["rule"] == "contrast").filter_map(|i| i["where"][0].as_u64()).collect();
        w.sort_unstable();
        assert_eq!(w, [1, 2, 3, 4, 5, 8, 9]);
    }

    /// An equation is judged by the sizes its glyphs are drawn at: in a grey 20 pt run, "x+y" is
    /// large text, while the 2 of "x^2", a smaller superscript, is not. With View › Field Codes,
    /// a field draws its code on grey field shading in place of its result.
    #[test]
    fn contrast_judges_equations_and_field_codes_as_drawn() {
        use wordcraft_doc::para::InlineObject;
        let run = grey(CharProps { size: Some(20.0), ..Default::default() });
        let eq = |linear: &str| InlineObject::Equation { linear: linear.into(), display: false, math: Default::default() };
        let field =
            InlineObject::Field { instr: "REF x".into(), result: "Some text".into(), locked: false, dirty: false, code: false, form: String::new() };
        let mut d = Document::from_text("Intro");
        d.core.title = "T".into();
        for o in [eq("x+y"), eq("x^2"), field] {
            let mut p = Paragraph::with_text("", run.clone());
            p.insert_object(0, o, &run).unwrap();
            d.body.push(para_block(p));
        }
        let reported = |field_codes| {
            let shown = super::Shown { field_codes, ..Default::default() };
            let mut w: Vec<u64> =
                super::check_shown(&d, &shown).iter().filter(|i| i["rule"] == "contrast").filter_map(|i| i["where"][0].as_u64()).collect();
            w.sort_unstable();
            w
        };
        assert_eq!(reported(false), [2]);
        assert_eq!(reported(true), [2, 3]);
        // The pane's findings follow the setting.
        let mut s = Session::new(d);
        let contrast = |s: &mut Session| s.accessibility_findings().iter().filter(|i| i["rule"] == "contrast").count();
        assert_eq!(contrast(&mut s), 1);
        s.view.field_codes = true;
        assert_eq!(contrast(&mut s), 2);
    }

    /// The paragraphs, each holding one object in a run formatted `run`, that the contrast rule
    /// reports with the document shown as `shown`, by index.
    fn contrast_objects(run: &CharProps, objects: Vec<wordcraft_doc::para::InlineObject>, shown: &super::Shown) -> Vec<usize> {
        let mut d = Document::from_text("Intro");
        d.core.title = "T".into();
        for o in objects {
            let mut p = Paragraph::with_text("", run.clone());
            p.insert_object(0, o, run).unwrap();
            d.body.push(para_block(p));
        }
        let mut w: Vec<usize> = super::check_shown(&d, shown)
            .iter()
            .filter(|i| i["rule"] == "contrast")
            .filter_map(|i| i["where"][0].as_u64())
            .map(|w| w as usize - 1)
            .collect();
        w.sort_unstable();
        w
    }

    /// An equation of `nodes`.
    fn equation(nodes: Vec<wordcraft_doc::math::MNode>) -> wordcraft_doc::para::InlineObject {
        let math = wordcraft_doc::math::Math { nodes, ..Default::default() };
        wordcraft_doc::para::InlineObject::Equation { linear: String::new(), display: false, math }
    }

    /// Hidden text is drawn, and read, while Show/Hide ¶ (or Options › Display › Hidden text)
    /// shows it: a grey 11 pt hidden run is reported then, and not otherwise.
    #[test]
    fn contrast_judges_hidden_text_while_it_is_shown() {
        let mut d = Document::from_text("Intro");
        d.core.title = "T".into();
        d.body.push(para_block(Paragraph::with_text("Some text", grey(CharProps { hidden: Some(true), ..Default::default() }))));
        let reported =
            |show_hidden| super::check_shown(&d, &super::Shown { show_hidden, ..Default::default() }).iter().any(|i| i["rule"] == "contrast");
        assert!(!reported(false), "hidden text isn't drawn");
        assert!(reported(true), "shown hidden text is drawn");
        // The pane's findings follow Show/Hide ¶ and the option.
        let mut s = Session::new(d);
        let contrast = |s: &mut Session| s.accessibility_findings().iter().filter(|i| i["rule"] == "contrast").count();
        assert_eq!(contrast(&mut s), 0);
        s.view.marks = true;
        assert_eq!(contrast(&mut s), 1);
        s.view.marks = false;
        s.prefs.marks.hidden = true;
        assert_eq!(contrast(&mut s), 1);
    }

    /// A FILENAME field with no saved result shows the document's file name, as layout draws it:
    /// in grey 20 pt Small Caps, "REPORT.DOCX" is all capitals, large text; "Document1", shown
    /// without a file name, has 16 pt small capitals.
    #[test]
    fn contrast_reads_the_file_name_a_filename_field_shows() {
        use wordcraft_doc::para::InlineObject;
        let run = grey(CharProps { size: Some(20.0), small_caps: Some(true), ..Default::default() });
        let field =
            || InlineObject::Field { instr: "FILENAME".into(), result: String::new(), locked: false, dirty: false, code: false, form: String::new() };
        let named = super::Shown { filename: "REPORT.DOCX".into(), filepath: "C:\\DOCS\\REPORT.DOCX".into(), ..Default::default() };
        assert_eq!(contrast_objects(&run, vec![field()], &named), Vec::<usize>::new(), "REPORT.DOCX");
        assert_eq!(contrast_objects(&run, vec![field()], &super::Shown::default()), [0], "Document1");
        // The pane reads the session's file name.
        let mut d = Document::from_text("Intro");
        d.core.title = "T".into();
        let mut p = Paragraph::with_text("", run.clone());
        p.insert_object(0, field(), &run).unwrap();
        d.body.push(para_block(p));
        let mut s = Session::new(d);
        let contrast = |s: &mut Session| s.accessibility_findings().iter().filter(|i| i["rule"] == "contrast").count();
        s.file_name = Some("document.docx".into());
        assert_eq!(contrast(&mut s), 1);
        s.file_name = Some("REPORT.DOCX".into());
        assert_eq!(contrast(&mut s), 0);
    }

    /// Each glyph of an equation is judged in the colour it is drawn in, at its size: in a grey
    /// 20 pt run, a black 11 pt "y" beside a grey 20 pt "x" reads well; a grey 11 pt "y" doesn't.
    #[test]
    fn contrast_judges_each_equation_glyph_in_its_own_colour() {
        use wordcraft_doc::math::{MNode, MRun};
        let run = grey(CharProps { size: Some(20.0), ..Default::default() });
        let small = |color| MNode::Run(MRun { text: "y".into(), size: Some(11.0), color, ..Default::default() });
        let equations =
            vec![equation(vec![MNode::Run(MRun::new("x")), small(Some(Rgb::BLACK))]), equation(vec![MNode::Run(MRun::new("x")), small(None)])];
        assert_eq!(contrast_objects(&run, equations, &super::Shown::default()), [1]);
    }

    /// A character an equation draws nothing for (U+200C) has no size to judge: in a grey 20 pt
    /// run, an 11 pt U+200C beside a 20 pt "x" leaves large text, and an equation of nothing
    /// else has nothing to read, even in a faint colour.
    #[test]
    fn contrast_skips_equation_glyphs_that_draw_nothing() {
        use wordcraft_doc::math::{MNode, MRun};
        let run = grey(CharProps { size: Some(20.0), ..Default::default() });
        let small = |text: &str| MNode::Run(MRun { text: text.into(), size: Some(11.0), ..Default::default() });
        let equations = vec![equation(vec![MNode::Run(MRun::new("x")), small("\u{200c}")]), equation(vec![MNode::Run(MRun::new("x")), small("z")])];
        assert_eq!(contrast_objects(&run, equations, &super::Shown::default()), [1]);
        let faint = CharProps { color: Some(TextColor::Rgb(Rgb(0xDD, 0xDD, 0xDD))), ..Default::default() };
        let equations = vec![equation(vec![MNode::Run(MRun::new("\u{200c}"))]), equation(vec![MNode::Run(MRun::new("x"))])];
        assert_eq!(contrast_objects(&faint, equations, &super::Shown::default()), [1]);
    }

    /// An equation's glyph drawn bold is large text from 14 pt, however it is made bold: a bold
    /// math letter (𝐱, U+1D431, where the math font has it), normal text in a font's own bold
    /// face, or emboldened. A plain 14 pt "x" is normal text.
    #[test]
    fn contrast_takes_the_weight_an_equation_glyph_is_drawn_in() {
        use wordcraft_doc::math::{MNode, MRun, MSty};
        let run = grey(CharProps { size: Some(14.0), ..Default::default() });
        let font = Document::new().styles.resolve_char(None, &run).font;
        let (math_face, _) = wordcraft_fonts::math::resolve_math("Cambria Math");
        let math_bold = math_face.covers('\u{1d431}');
        let text_bold = wordcraft_fonts::word::resolve(&font, true, false);
        let normal_bold = text_bold.synth_bold || text_bold.face.get().weight >= 600.0;
        let equations = vec![
            equation(vec![MNode::Run(MRun { text: "x".into(), sty: Some(MSty::Bold), ..Default::default() })]),
            equation(vec![MNode::Run(MRun { text: "x".into(), sty: Some(MSty::Bold), nor: true, ..Default::default() })]),
            equation(vec![MNode::Run(MRun::new("x"))]),
        ];
        let expected: Vec<usize> = [(0, !math_bold), (1, !normal_bold), (2, true)].into_iter().filter(|(_, r)| *r).map(|(i, _)| i).collect();
        assert_eq!(contrast_objects(&run, equations, &super::Shown::default()), expected, "math bold {math_bold}, {font} bold {normal_bold}");
    }

    /// A ruby's annotation is shaped on its own, with no bidi levels, so Numeral › Context shows
    /// its digits as Western digits, as layout does, at the annotation's Latin size and weight:
    /// "\u{61c}1" at 16 pt bold (not bold complex script) is large text; "\u{628}12" at 14 pt,
    /// bold only in complex script, has 14 pt regular digits.
    #[test]
    fn contrast_judges_a_ruby_annotation_as_layout_shapes_it() {
        use wordcraft_doc::para::InlineObject;
        use wordcraft_layout::NumeralMode;
        let ruby = |text: &str, size: f32| InlineObject::Ruby {
            base: "\u{6f22}\u{5b57}".into(),
            ruby: text.into(),
            align: Default::default(),
            size,
            raise: 20.0,
            base_size: 20.0,
            lang: String::new(),
            props: Box::default(),
        };
        let context = super::Shown { numeral: NumeralMode::Context, ..Default::default() };
        let bold = grey(CharProps { size: Some(20.0), bold: Some(true), bold_cs: Some(false), ..Default::default() });
        assert_eq!(contrast_objects(&bold, vec![ruby("\u{61c}1", 16.0)], &context), Vec::<usize>::new(), "a bold Western 1");
        let bold_cs = grey(CharProps { size: Some(20.0), bold: Some(false), bold_cs: Some(true), ..Default::default() });
        assert_eq!(contrast_objects(&bold_cs, vec![ruby("\u{628}12", 14.0)], &context), [0], "regular Western 12");
    }

    /// The pane's findings follow the fonts: a font added or removed changes what is drawn
    /// (which face a symbol font's text is shown in, how wide an enclosure's text is), so the
    /// checker runs again, as layout does. A change of the fonts' generation with no edit stands
    /// in for one here, over a document changed behind the session's back; system fallback is
    /// on in this process already, so turning it on again only moves the generation.
    #[test]
    fn accessibility_findings_follow_font_changes() {
        let mut d = Document::from_text("Intro");
        d.core.title = "T".into();
        d.body.push(para_block(Paragraph::with_text("Some text", grey(CharProps::default()))));
        let mut s = Session::new(d);
        let contrast = |s: &mut Session| s.accessibility_findings().iter().filter(|i| i["rule"] == "contrast").count();
        assert_eq!(contrast(&mut s), 1);
        s.doc.body.pop();
        assert_eq!(contrast(&mut s), 1, "no edit, no new findings");
        wordcraft_fonts::FontDb::global().set_system_fallback(true);
        assert_eq!(contrast(&mut s), 0, "the fonts changed");
    }

    /// Text in a nested table's cell with no fill of its own is drawn on the fill of the cell
    /// around its table, as layout paints it: white text there reads on the outer cell's black.
    /// The inner cell's own shading, or the paragraph's, still covers that fill.
    #[test]
    fn contrast_reads_the_enclosing_cells_fill_behind_a_nested_table() {
        use wordcraft_doc::Block;
        let reported = |inner_cell: Option<Rgb>, para: Option<Rgb>| {
            let mut d = Document::from_text("Intro");
            d.core.title = "T".into();
            let mut p = Paragraph::with_text("Some text", CharProps { color: Some(TextColor::Rgb(Rgb::WHITE)), ..Default::default() });
            p.props.shading = para;
            let mut inner = Table::new(1, 1, 200.0);
            inner.rows[0].cells[0].props.shading = inner_cell;
            inner.rows[0].cells[0].blocks = vec![para_block(p)];
            let mut outer = Table::new(1, 1, 400.0);
            outer.rows[0].cells[0].props.shading = Some(Rgb::BLACK);
            outer.rows[0].cells[0].blocks = vec![std::sync::Arc::new(Block::Table(inner)), para_block(Paragraph::new())];
            d.body.push(std::sync::Arc::new(Block::Table(outer)));
            super::check(&d).iter().any(|i| i["rule"] == "contrast")
        };
        assert!(!reported(None, None), "white on the outer cell's black");
        assert!(reported(Some(Rgb::WHITE), None), "the inner cell's own white shading");
        assert!(reported(None, Some(Rgb::WHITE)), "the paragraph's white shading");
    }

    /// Layout leaves tracked deletions out with markup off (No Markup), hidden or not, whether
    /// or not hidden text is shown: grey 11 pt deleted runs, one of them hidden, are drawn and
    /// reported with Show/Hide ¶ on while markup is shown, and neither is with markup off.
    #[test]
    fn contrast_skips_deletions_layout_leaves_out() {
        let mut d = Document::from_text("Intro");
        d.core.title = "T".into();
        d.body.push(para_block(Paragraph::with_text("Some text", grey(CharProps { hidden: Some(true), del: Some(0), ..Default::default() }))));
        d.body.push(para_block(Paragraph::with_text("Some text", grey(CharProps { del: Some(0), ..Default::default() }))));
        let mut s = Session::new(d);
        let reported = |s: &mut Session| {
            let mut w: Vec<u64> =
                s.accessibility_findings().iter().filter(|i| i["rule"] == "contrast").filter_map(|i| i["where"][0].as_u64()).collect();
            w.sort_unstable();
            w
        };
        s.view.marks = true;
        assert_eq!(reported(&mut s), [1, 2], "markup shows the deletions");
        s.view.show_markup = false;
        assert_eq!(reported(&mut s), Vec::<u64>::new(), "no markup: the deletions aren't drawn");
    }

    /// A legacy check box draws a square (and its X) in its run's colour, automatic colour as
    /// black (`display::check_box`). It isn't text: it needs 3:1 against what is behind it,
    /// whatever its size. In 11 pt runs, #BBBBBB on white (1.9:1) is reported, #888888 (3.5:1,
    /// too little for 11 pt text) is not, and an automatic-colour box on black shading is black on
    /// black. With View › Field Codes it shows its code, judged as text.
    #[test]
    fn contrast_judges_a_check_box_as_a_control() {
        use wordcraft_doc::para::InlineObject;
        let form = r#"<w:ffData><w:name w:val="Box"/><w:checkBox><w:sizeAuto/></w:checkBox></w:ffData>"#;
        let check_box = || InlineObject::Field {
            instr: "FORMCHECKBOX".into(),
            result: String::new(),
            locked: false,
            dirty: false,
            code: false,
            form: form.into(),
        };
        let faint = CharProps { color: Some(TextColor::Rgb(Rgb(0xBB, 0xBB, 0xBB))), size: Some(11.0), ..Default::default() };
        let small = grey(CharProps { size: Some(11.0), ..Default::default() });
        let auto_on_black = CharProps { size: Some(11.0), shading: Some(Rgb::BLACK), ..Default::default() };
        let shown = super::Shown::default();
        assert_eq!(contrast_objects(&faint, vec![check_box()], &shown), [0], "#BBBBBB");
        assert_eq!(contrast_objects(&small, vec![check_box()], &shown), Vec::<usize>::new(), "#888888");
        assert_eq!(contrast_objects(&auto_on_black, vec![check_box()], &shown), [0], "black on black");
        let codes = super::Shown { field_codes: true, ..Default::default() };
        assert_eq!(contrast_objects(&small, vec![check_box()], &codes), [0], "its code, as text");
        let mut d = Document::from_text("Intro");
        d.core.title = "T".into();
        let mut p = Paragraph::with_text("", faint.clone());
        p.insert_object(0, check_box(), &faint).unwrap();
        d.body.push(para_block(p));
        let issues: Vec<_> = super::check(&d).into_iter().filter(|i| i["rule"] == "contrast").collect();
        assert_eq!(issues.len(), 1);
        assert_eq!(issues[0]["issue"], "Check box is hard to see: contrast 1.9:1, 3:1 needed");
        assert_eq!(issues[0]["kind"], "warning");
    }

    /// An equation is drawn in its glyphs' colours, automatic colour as black whatever is
    /// behind it (`math::equation_color`): an automatic-colour equation on black shading is
    /// black on black, as is a black run in it. Ordinary text in automatic colour is drawn white
    /// there, and reads.
    #[test]
    fn contrast_judges_an_automatic_colour_equation_as_drawn() {
        use wordcraft_doc::math::{MNode, MRun};
        let on_black = CharProps { size: Some(20.0), shading: Some(Rgb::BLACK), ..Default::default() };
        let black = MNode::Run(MRun { text: "y".into(), color: Some(Rgb::BLACK), ..Default::default() });
        let equations = vec![equation(vec![MNode::Run(MRun::new("x"))]), equation(vec![black])];
        assert_eq!(contrast_objects(&on_black, equations, &super::Shown::default()), [0, 1]);
        assert_eq!(contrast_texts(&[("Some text", on_black)]), Vec::<usize>::new());
    }

    /// A STYLEREF field in a header shows, on each page, that page's heading, as layout draws it,
    /// not its saved result: in grey 20 pt Small Caps, a heading "REPORT" is all capitals, large
    /// text, where the saved "old" would be 16 pt small capitals. A heading "report" is drawn in
    /// small capitals, and reported.
    #[test]
    fn contrast_reads_the_heading_a_header_styleref_shows() {
        use wordcraft_doc::para::InlineObject;
        let reported = |heading: &str| {
            let mut d = Document::from_text(heading);
            d.core.title = "T".into();
            d.para_mut(StoryRef::Body, &Path::top(0)).unwrap().props.style = Some("Heading1".into());
            let run = grey(CharProps { size: Some(20.0), small_caps: Some(true), ..Default::default() });
            let field = InlineObject::Field {
                instr: "STYLEREF \"Heading 1\"".into(),
                result: "old".into(),
                locked: false,
                dirty: false,
                code: false,
                form: String::new(),
            };
            let mut p = Paragraph::with_text("", run.clone());
            p.insert_object(0, field, &run).unwrap();
            let header = d.add_part(PartKind::Header, vec![para_block(p)]);
            d.last_section.headers.default = Some(header);
            let mut s = Session::new(d);
            s.accessibility_findings().iter().any(|i| i["rule"] == "contrast" && i["pos"]["story"] == json!(StoryRef::Part(header)))
        };
        assert!(!reported("REPORT"), "REPORT");
        assert!(reported("report"), "report");
    }

    /// A PAGE field shows the page's number in its section's format, as layout draws it on that
    /// page, in the body and in a footer: with lowercase Roman page numbers, grey 20 pt Small
    /// Caps draws "i" as a 16 pt small capital, and is reported; with Arabic numbers "1" is large
    /// text.
    #[test]
    fn contrast_reads_the_page_numbers_layout_draws() {
        use wordcraft_doc::para::InlineObject;
        use wordcraft_doc::section::NumFormat;
        let reported = |format: NumFormat, view: wordcraft_layout::ViewMode| {
            let mut d = Document::from_text("Intro");
            d.core.title = "T".into();
            d.last_section.page_num_format = format;
            let run = grey(CharProps { size: Some(20.0), small_caps: Some(true), ..Default::default() });
            let page = || {
                let field =
                    InlineObject::Field { instr: "PAGE".into(), result: "1".into(), locked: false, dirty: false, code: false, form: String::new() };
                let mut p = Paragraph::with_text("", run.clone());
                p.insert_object(0, field, &run).unwrap();
                para_block(p)
            };
            d.body.push(page());
            let footer = d.add_part(PartKind::Footer, vec![page()]);
            d.last_section.footers.default = Some(footer);
            let mut s = Session::new(d);
            s.view.mode = view;
            s.layout();
            let issues = s.accessibility_findings().to_vec();
            let found = |story: StoryRef| issues.iter().any(|i| i["rule"] == "contrast" && i["pos"]["story"] == json!(story));
            (found(StoryRef::Body), found(StoryRef::Part(footer)))
        };
        // In Web Layout too the checker reads the pages as Print Layout draws them.
        for view in [wordcraft_layout::ViewMode::Print, wordcraft_layout::ViewMode::Web] {
            assert_eq!(reported(NumFormat::LowerRoman, view), (true, true), "i, {view:?}");
            assert_eq!(reported(NumFormat::Decimal, view), (false, false), "1, {view:?}");
        }
    }

    /// In a view other than Print Layout, the pages the checker reads are laid out apart from the
    /// view's own layout: after the check, the view's layout is still the one cached, and the
    /// pages are still cached for the next check.
    #[test]
    fn accessibility_pages_leave_the_views_layout_cached() {
        let mut s = Session::new(page_field_document());
        s.view.mode = wordcraft_layout::ViewMode::Web;
        let shown = s.accessibility_shown();
        let view = s.layout();
        let pages = s.checker_pages(&shown);
        assert!(std::sync::Arc::ptr_eq(&view, &s.layout()), "the view's layout stays cached");
        assert!(std::sync::Arc::ptr_eq(&pages, &s.checker_pages(&shown)), "so do the checker's pages");
        assert!(!std::sync::Arc::ptr_eq(&view, &pages));
        s.view.mode = wordcraft_layout::ViewMode::Print;
        let shown = s.accessibility_shown();
        assert!(std::sync::Arc::ptr_eq(&s.layout(), &s.checker_pages(&shown)), "Print Layout: the layout shown");
    }

    /// A document with a PAGE field in the body, so the checker reads the pages.
    fn page_field_document() -> Document {
        let mut d = Document::from_text("Intro");
        d.core.title = "T".into();
        let field = wordcraft_doc::para::InlineObject::Field {
            instr: "PAGE".into(),
            result: "1".into(),
            locked: false,
            dirty: false,
            code: false,
            form: String::new(),
        };
        let mut p = Paragraph::new();
        p.insert_object(0, field, &CharProps::default()).unwrap();
        d.body.push(para_block(p));
        d
    }

    /// The checker's pages are dropped whenever the view's layout is ([`Session::relayout`]: the
    /// file renamed, fonts changed), and laid out again for other fonts: in Web Layout, a grey
    /// 20 pt Small Caps FILENAME field shows "report.docx" in 16 pt small capitals, reported;
    /// renamed "REPORT.DOCX", with no edit, it is all capitals, large text, as the pages show it.
    #[test]
    fn accessibility_pages_are_laid_out_again_with_the_views_layout() {
        use wordcraft_doc::para::InlineObject;
        let mut d = page_field_document();
        let run = grey(CharProps { size: Some(20.0), small_caps: Some(true), ..Default::default() });
        let field =
            InlineObject::Field { instr: "FILENAME".into(), result: String::new(), locked: false, dirty: false, code: false, form: String::new() };
        let mut p = Paragraph::with_text("", run.clone());
        p.insert_object(0, field, &run).unwrap();
        d.body.push(para_block(p));
        let mut s = Session::new(d);
        s.view.mode = wordcraft_layout::ViewMode::Web;
        s.file_name = Some("report.docx".into());
        let contrast = |s: &mut Session| s.accessibility_findings().iter().filter(|i| i["rule"] == "contrast").count();
        assert_eq!(contrast(&mut s), 1, "report.docx");
        let rev = s.rev();
        s.run("file.rename", &json!({"name": "REPORT.DOCX"})).unwrap();
        assert_eq!(s.rev(), rev, "a rename is no edit");
        assert_eq!(contrast(&mut s), 0, "REPORT.DOCX");
        // The pages are kept until the view's layout is dropped, or the fonts change.
        let shown = s.accessibility_shown();
        let pages = s.checker_pages(&shown);
        assert!(std::sync::Arc::ptr_eq(&pages, &s.checker_pages(&shown)));
        s.relayout();
        let again = s.checker_pages(&shown);
        assert!(!std::sync::Arc::ptr_eq(&pages, &again), "relayout drops them");
        // System fallback is on in this process already: turning it on again moves the generation.
        wordcraft_fonts::FontDb::global().set_system_fallback(true);
        assert!(!std::sync::Arc::ptr_eq(&again, &s.checker_pages(&shown)), "other fonts lay them out again");
    }

    /// The pages the checker reads page numbers and counts from leave out the tracked deletions
    /// the rest of the report leaves out, and only those: with revisions in balloons, Print
    /// Layout takes a long deletion out of the text, but Web Layout shows it inline, and the
    /// checker judges it there, so NUMPAGES counts the pages the deletion fills.
    #[test]
    fn accessibility_pages_keep_the_deletions_the_report_reads() {
        use wordcraft_doc::para::InlineObject;
        let mut d = Document::from_text(&format!("{}\nEnd", "Deleted words fill the page. ".repeat(250)));
        d.core.title = "T".into();
        let field =
            InlineObject::Field { instr: "NUMPAGES".into(), result: "1".into(), locked: false, dirty: false, code: false, form: String::new() };
        d.para_mut(StoryRef::Body, &Path::top(1)).unwrap().insert_object(3, field, &CharProps::default()).unwrap();
        let mut s = Session::new(d);
        s.author = "Ana".into();
        s.run("review.trackChanges", &json!({"value": true})).unwrap();
        let len = s.doc.para(StoryRef::Body, &Path::top(0)).unwrap().text.len();
        s.run("select.range", &json!({"anchor": {"block": 0, "off": 0}, "focus": {"block": 0, "off": len}})).unwrap();
        s.run("text.delete", &json!({})).unwrap();
        s.run("review.trackingOptions", &json!({"balloons": "revisions"})).unwrap();
        let numpages = |l: &wordcraft_layout::DocLayout| super::drawn_field_texts(&l.pages).get(&(StoryRef::Body, Path::top(1), 3)).cloned();
        assert!(s.revisions_in_balloons());
        assert_eq!(numpages(&s.layout()), Some(vec!["1".to_owned()]), "Print Layout: the deletion is in a balloon");
        s.view.mode = wordcraft_layout::ViewMode::Web;
        let shown = s.accessibility_shown();
        assert!(!shown.deletions_in_balloons, "Web Layout shows deletions inline");
        let pages = s.checker_pages(&shown);
        assert!(pages.pages.len() > 1, "the deletion fills a page");
        assert_eq!(numpages(&pages), Some(vec![pages.pages.len().to_string()]), "counted with the deletion in the text");
    }

    /// A field layout draws empty on the pages draws nothing to read, whatever its saved result:
    /// a header STYLEREF under an empty Heading 1 shows nothing, so its saved "old", 16 pt small
    /// capitals in grey 20 pt Small Caps, isn't judged.
    #[test]
    fn contrast_skips_a_field_layout_draws_empty() {
        use wordcraft_doc::para::InlineObject;
        let mut d = Document::from_text("");
        d.core.title = "T".into();
        d.para_mut(StoryRef::Body, &Path::top(0)).unwrap().props.style = Some("Heading1".into());
        let run = grey(CharProps { size: Some(20.0), small_caps: Some(true), ..Default::default() });
        let field = InlineObject::Field {
            instr: "STYLEREF \"Heading 1\"".into(),
            result: "old".into(),
            locked: false,
            dirty: false,
            code: false,
            form: String::new(),
        };
        let mut p = Paragraph::with_text("", run.clone());
        p.insert_object(0, field, &run).unwrap();
        let header = d.add_part(PartKind::Header, vec![para_block(p)]);
        d.last_section.headers.default = Some(header);
        let mut s = Session::new(d);
        let shown = s.accessibility_shown();
        let pages = s.checker_pages(&shown);
        let drawn = super::drawn_field_texts(&pages.pages);
        assert_eq!(drawn.get(&(StoryRef::Part(header), Path::top(0), 0)), Some(&vec![String::new()]), "drawn empty: {drawn:?}");
        assert!(!s.accessibility_findings().iter().any(|i| i["rule"] == "contrast"));
    }

    /// A text box in a header is drawn on each page with the header, and its fields show what
    /// that page gives them: a STYLEREF field in it shows the page's heading, "REPORT", large
    /// text in grey 20 pt Small Caps, not its saved result "old". A heading "report" is drawn in
    /// small capitals, and reported.
    #[test]
    fn contrast_reads_the_heading_a_styleref_shows_in_a_header_text_box() {
        assert!(!header_text_box_reported("REPORT"), "REPORT");
        assert!(header_text_box_reported("report"), "report");
    }

    /// Whether the contrast rule reports a STYLEREF field in a text box in a header, the saved
    /// result "old" in grey 20 pt Small Caps, under a heading `heading`.
    fn header_text_box_reported(heading: &str) -> bool {
        use wordcraft_doc::para::InlineObject;
        // A text box shape, as Insert › Text Box makes it.
        let mut maker = Session::new(Document::from_text("Body"));
        add_text_box(&mut maker, StoryRef::Body);
        let mut shape = maker.doc.para(StoryRef::Body, &Path::top(0)).unwrap().objects.last().unwrap().clone();
        let mut d = Document::from_text(heading);
        d.core.title = "T".into();
        d.para_mut(StoryRef::Body, &Path::top(0)).unwrap().props.style = Some("Heading1".into());
        let run = grey(CharProps { size: Some(20.0), small_caps: Some(true), ..Default::default() });
        let field = InlineObject::Field {
            instr: "STYLEREF \"Heading 1\"".into(),
            result: "old".into(),
            locked: false,
            dirty: false,
            code: false,
            form: String::new(),
        };
        let mut p = Paragraph::with_text("", run.clone());
        p.insert_object(0, field, &run).unwrap();
        let text_box = d.add_part(PartKind::TextBox, vec![para_block(p)]);
        let InlineObject::Shape { story, .. } = &mut shape else { panic!("text box shape") };
        *story = Some(text_box);
        let header = d.add_part(PartKind::Header, vec![para_block(Paragraph::new())]);
        d.last_section.headers.default = Some(header);
        let at = d.end_of(StoryRef::Part(header));
        d.insert_object(&at, shape, &CharProps::default()).unwrap();
        let mut s = Session::new(d);
        s.accessibility_findings().iter().any(|i| i["rule"] == "contrast" && i["pos"]["story"] == json!(StoryRef::Part(text_box)))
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
}
