use crate::cmd::table_formula::{FormulaBookmarks, evaluate_field_with_bookmarks};

use super::numbers::{body_bookmark_paths, para_numbers, ref_number};
use super::properties::{
    bookmark_ends_in_its_paragraph, bookmark_holds_equation, bookmark_text_at, count_text, date_picture, doc_property, doc_property_arg,
    new_property_value, set_summary_property, summary_property, text_result,
};
use super::toc::{heading_style_level, update_toc};
use super::{
    Block, CharProps, CmdError, CmdResult, FieldCode, InlineObject, NumFormat, Paragraph, Path, Pos, Selection, Session, StoryRef, Value, p,
    sel_result,
};

/// The `\*` format switch value for a caption's number format (OOXML names work too).
pub fn seq_format(name: &str) -> &'static str {
    match name {
        "alphabetic" | "lowerLetter" => "alphabetic",
        "ALPHABETIC" | "upperLetter" => "ALPHABETIC",
        "roman" | "lowerRoman" => "roman",
        "ROMAN" | "upperRoman" => "ROMAN",
        _ => "ARABIC",
    }
}

/// Separators Word offers between a chapter number and a caption number.
pub const CHAPTER_SEPARATORS: [&str; 5] = ["-", ".", ":", "\u{2014}", "\u{2013}"];

/// Insert a caption paragraph below (or above) the caret's paragraph, table or object: the label,
/// a chapter number (`STYLEREF n \s` and a separator) and a `SEQ label \* format \s n` number
/// (ECMA-376 §17.16.5.56, §17.16.5.59).
pub(super) fn caption(s: &mut Session, v: &Value) -> CmdResult {
    let placement = caption_placement(s, v);
    let text = p::str(v, "text").unwrap_or("");
    crate::cmd::para::ensure_builtin_style(s, "Caption");
    let (story, at) = insert_caption(&mut s.doc, &placement, caption_paragraph(v, text)?)?;
    update_seq(s)?;
    let off = s.doc.para(story, &at).map_or(0, |p| p.len());
    s.sel = Selection::caret(Pos { story, path: at, off });
    sel_result(s)
}

/// Number a prospective caption at its insertion site without changing the document or selection.
pub fn caption_preview(s: &Session, v: &Value) -> Result<String, CmdError> {
    let placement = caption_placement(s, v);
    let mut doc = s.doc.clone();
    let (story, at) = insert_caption(&mut doc, &placement, caption_paragraph(v, "")?)?;
    update_seq_in(&mut doc)?;
    Ok(doc.para(story, &at).map_or_else(String::new, Paragraph::plain_text))
}

fn caption_paragraph(v: &Value, text: &str) -> Result<Paragraph, CmdError> {
    let label: String = p::str(v, "label").unwrap_or("Figure").chars().filter(|c| !matches!(c, '"' | '\\') && !c.is_control()).take(40).collect();
    let label = if label.trim().is_empty() { "Figure".to_string() } else { label.trim().to_string() };
    // SEQ identifiers are one word: Word joins a multi-word label with underscores.
    let ident = label.split_whitespace().collect::<Vec<_>>().join("_");
    let format = seq_format(p::str(v, "format").unwrap_or("ARABIC"));
    let chapter = p::u64(v, "chapter").filter(|l| (1..=9).contains(l));
    let sep = p::str(v, "separator").and_then(|x| CHAPTER_SEPARATORS.iter().find(|s| **s == x)).copied().unwrap_or("-");
    let mut para = Paragraph::new().styled("Caption");
    let field = |instr: String| InlineObject::Field { instr, result: String::new(), locked: false, dirty: false, code: false, form: String::new() };
    if !p::bool(v, "excludeLabel").unwrap_or(false) {
        para.insert_text(0, &format!("{label} "), &CharProps::default())?;
    }
    let mut seq = format!("SEQ {ident} \\* {format}");
    if let Some(l) = chapter {
        para.insert_object(para.len(), field(format!("STYLEREF {l} \\s")), &CharProps::default())?;
        para.insert_text(para.len(), sep, &CharProps::default())?;
        seq.push_str(&format!(" \\s {l}"));
    }
    para.insert_object(para.len(), field(seq), &CharProps::default())?;
    if !text.is_empty() {
        para.insert_text(para.len(), &format!(": {text}"), &CharProps::default())?;
    }
    Ok(para)
}

fn caption_site(s: &Session, v: &Value) -> (StoryRef, Path) {
    // A selected picture, shape or chart: next to the paragraph holding it, in the same cell or
    // text box (#1230). Otherwise next to the caret's top-level block: a paragraph, or the whole
    // table it is in.
    let f = &s.sel.focus;
    let above = p::str(v, "position") == Some("above");
    let at = match crate::cmd::objects::object_selection(s) {
        Some((pos, _)) => {
            let k = pos.path.last();
            pos.path.with_last(if above { k } else { k.saturating_add(1) })
        }
        None => {
            let top = f.path.0.first().copied().unwrap_or(0) as usize;
            Path::top(if above { top } else { top.saturating_add(1) })
        }
    };
    (f.story, at)
}

#[derive(Clone)]
enum CaptionPlacement {
    Block { story: StoryRef, at: Path },
    InlinePictureAtStart { story: StoryRef, paragraph: Path, split_after: usize, above: bool },
}

fn caption_placement(s: &Session, v: &Value) -> CaptionPlacement {
    let above = p::str(v, "position") == Some("above");
    // The verified inline case is a selected picture at the start of a body paragraph. Keep the
    // existing placement for other objects and leave mid-paragraph semantics to a separate check.
    if let Some((pos, InlineObject::Image { float, .. })) = crate::cmd::objects::object_selection(s)
        && pos.story == StoryRef::Body
        && pos.path.depth() == 0
        && pos.off == 0
        && float.wrap == wordcraft_doc::para::Wrap::Inline
    {
        return CaptionPlacement::InlinePictureAtStart {
            story: pos.story,
            paragraph: pos.path,
            split_after: wordcraft_doc::para::OBJ.len_utf8(),
            above,
        };
    }
    let (story, at) = caption_site(s, v);
    CaptionPlacement::Block { story, at }
}

fn insert_caption(doc: &mut wordcraft_doc::Document, placement: &CaptionPlacement, mut caption: Paragraph) -> Result<(StoryRef, Path), CmdError> {
    match placement {
        CaptionPlacement::Block { story, at } => {
            doc.insert_block(*story, at, Block::Para(caption))?;
            Ok((*story, at.clone()))
        }
        CaptionPlacement::InlinePictureAtStart { story, paragraph, above: true, .. } => {
            caption.props.keep_next = Some(true);
            doc.insert_block(*story, paragraph, Block::Para(caption))?;
            Ok((*story, paragraph.clone()))
        }
        CaptionPlacement::InlinePictureAtStart { story, paragraph, split_after, above: false } => {
            let has_tail = doc.para(*story, paragraph).is_some_and(|p| p.len() > *split_after);
            // The tail continues this paragraph, so do not repeat its break before the picture.
            // Resolve first to cover a break inherited from the paragraph's style too.
            let tail_needs_page_break_override =
                has_tail && doc.para(*story, paragraph).is_some_and(|p| doc.styles.resolve_para(&p.props).page_break_before);
            // Likewise the tail is not a new list item: the split copies the numbering, which
            // would renumber every later item of the list.
            let tail_needs_numbering_override = has_tail
                && doc
                    .para(*story, paragraph)
                    .is_some_and(|p| p.props.numbering.or_else(|| doc.styles.resolve_para(&p.props).numbering).is_some_and(|n| n.num != 0));
            let at = if has_tail {
                doc.split_paragraph(&Pos { story: *story, path: paragraph.clone(), off: *split_after })?.path
            } else {
                paragraph.with_last(paragraph.last().saturating_add(1))
            };
            if tail_needs_page_break_override || tail_needs_numbering_override {
                let tail = doc.para_mut(*story, &at)?;
                if tail_needs_page_break_override {
                    tail.props.page_break_before = Some(false);
                }
                if tail_needs_numbering_override {
                    tail.props.numbering = Some(wordcraft_doc::props::NumRef { num: 0, level: 0 });
                }
                tail.touch();
            }
            let picture = doc.para_mut(*story, paragraph)?;
            picture.props.keep_next = Some(true);
            picture.touch();
            doc.insert_block(*story, &at, Block::Para(caption))?;
            Ok((*story, at))
        }
    }
}

/// Renumber the body's SEQ fields in document order, honouring `\* format`, `\s level` (restart
/// after each heading of that level), `\r n` (reset to n), `\c` (repeat) and `\h` (hide), and
/// fill body STYLEREF fields ([`wordcraft_layout::styleref`]): chapter numbers (`STYLEREF n \s`,
/// the last level-n heading's number, or its count when the heading isn't numbered) and the
/// text or number of the nearest paragraph of a style.
pub fn update_seq(s: &mut Session) -> Result<(), CmdError> {
    update_seq_in(&mut s.doc)
}

fn update_seq_in(doc: &mut wordcraft_doc::Document) -> Result<(), CmdError> {
    // Numbers first: a STYLEREF to a heading that holds a SEQ field shows its new number.
    let numbers = seq_results(doc);
    apply_results(doc, numbers)?;
    let refs = styleref_results(doc);
    apply_results(doc, refs)
}

/// A field's fresh result: its story and paragraph, its object index there and the text.
type FieldResult = (StoryRef, Path, usize, String);

/// The SEQ numbering so far while the document is walked in order.
#[derive(Default)]
struct SeqCount {
    /// How many headings of each level there have been (for `\s`).
    headings: [u32; 9],
    /// Per sequence: its number, and the heading count it was last restarted at.
    seq: std::collections::HashMap<String, (u32, u32)>,
    /// Text boxes already counted: a story shown twice, or inside itself, counts once.
    boxes: std::collections::HashSet<u32>,
    out: Vec<FieldResult>,
}

/// The fresh results of the unlocked SEQ fields in the body and in the text boxes anchored there
/// ([`update_seq`]). A text box's fields count where the box is anchored, before the fields after
/// the anchor in its paragraph and after those before it (measured in Word for Windows). A locked
/// SEQ keeps its result but still counts, `\r` included; a SEQ in a tracked deletion keeps its
/// result and doesn't count, with markup shown or not (measured in Word for Windows, exporting).
fn seq_results(doc: &wordcraft_doc::Document) -> Vec<FieldResult> {
    let mut count = SeqCount::default();
    for path in doc.para_paths(StoryRef::Body) {
        let Some(p) = doc.para(StoryRef::Body, &path) else { continue };
        if let Some(l) = heading_style_level(p)
            && let Some(k) = (l as usize).checked_sub(1)
            && let Some(n) = count.headings.get_mut(k)
        {
            *n = n.saturating_add(1);
        }
        count_seq(doc, StoryRef::Body, &path, p, &mut count);
    }
    count.out
}

/// Number the SEQ fields of paragraph `p` (at `path` in `story`) and of the text boxes anchored in it.
fn count_seq(doc: &wordcraft_doc::Document, story: StoryRef, path: &Path, p: &Paragraph, count: &mut SeqCount) {
    // The runs come in order and the objects by offset, so one cursor walks the deleted ranges.
    let mut deleted = p.deleted_ranges().into_iter().peekable();
    for (k, (off, o)) in p.objects_with_offsets().enumerate() {
        while deleted.next_if(|r| r.end <= off).is_some() {}
        let in_deletion = deleted.peek().is_some_and(|r| r.contains(&off));
        for id in o.text_boxes() {
            if count.boxes.insert(id) {
                let part = StoryRef::Part(id);
                for bp in doc.para_paths(part) {
                    if let Some(boxed) = doc.para(part, &bp) {
                        count_seq(doc, part, &bp, boxed, count);
                    }
                }
            }
        }
        let InlineObject::Field { instr, locked, .. } = o else { continue };
        let f = FieldCode::parse(instr);
        if f.name != "SEQ" || in_deletion {
            continue;
        }
        let Some(id) = f.args.first() else { continue };
        let restart = f.arg('s').and_then(|l| l.parse::<usize>().ok()).and_then(|l| l.checked_sub(1)).and_then(|l| count.headings.get(l)).copied();
        let n = count.seq.entry(id.clone()).or_insert((0, 0));
        if let Some(epoch) = restart
            && n.1 != epoch
        {
            *n = (0, epoch);
        }
        if let Some(r) = f.arg('r').and_then(|r| r.parse::<u32>().ok()) {
            n.0 = r;
        } else if !f.has('c') {
            n.0 = n.0.saturating_add(1);
        }
        if *locked {
            continue;
        }
        let fmt = wordcraft_layout::fields::format_switch(instr).unwrap_or_default();
        let r = if f.has('h') { String::new() } else { wordcraft_layout::fields::field_number(instr, fmt, n.0) };
        count.out.push((story, path.clone(), k, r));
    }
}

/// The fresh results of the body's unlocked STYLEREF fields ([`update_seq`]), from the text
/// `doc` holds: the SEQ fields in the headings they find should already show their numbers.
fn styleref_results(doc: &wordcraft_doc::Document) -> Vec<FieldResult> {
    let mut out = Vec::new();
    // Built on the first STYLEREF.
    let mut styles: Option<wordcraft_layout::styleref::StyleIndex> = None;
    for path in doc.para_paths(StoryRef::Body) {
        let Some(p) = doc.para(StoryRef::Body, &path) else { continue };
        for (k, o) in p.objects.iter().enumerate() {
            let InlineObject::Field { instr, locked: false, .. } = o else { continue };
            if FieldCode::parse(instr).name != "STYLEREF" {
                continue;
            }
            let ix = styles.get_or_insert_with(|| wordcraft_layout::styleref::StyleIndex::build(doc));
            if let Some(i) = ix.index_of(&path) {
                out.push((StoryRef::Body, path.clone(), k, text_result(instr, ix.eval(instr, wordcraft_layout::styleref::At::Body(i)))));
            }
        }
    }
    out
}

/// What Word prints for a `REF` to a bookmark the document doesn't have.
pub const REFERENCE_NOT_FOUND: &str = "Error! Reference source not found.";

/// The fresh results of the body's unlocked REF fields as output shows them: the bookmark's
/// text, or Word's error when the document lacks the bookmark (measured in Word for Windows);
/// `\p` ("above" or "below") and the paragraph number switches `\r`, `\n` and `\w` keep the
/// stored result, and so does a REF to a bookmark that ends in a later paragraph: Word shows such
/// a bookmark's paragraphs as paragraphs of the result, which a field's one-paragraph result
/// can't hold (measured in Word for Windows). A REF to a bookmark holding an equation keeps it too:
/// a plain text result can't show the equation, only its linear source. A bookmark in a header,
/// footer, footnote, endnote, comment or text box is found too, and a REF to it shows that text as `stored` holds it, its
/// own fields not yet refreshed, as Word's output does (measured in Word for Windows). The
/// document's bookmarks are looked up once, and each bookmark's text read once, however many
/// fields refer to it. `error` is what a REF to a missing bookmark shows ([`REFERENCE_NOT_FOUND`]
/// in English).
fn ref_results(doc: &wordcraft_doc::Document, stored: &wordcraft_doc::Document, error: &str) -> Vec<FieldResult> {
    let mut out = Vec::new();
    let mut starts: std::collections::HashMap<String, Pos> = std::collections::HashMap::new();
    for (name, start) in doc.bookmarks().into_iter().chain(part_bookmarks(doc)) {
        // The first of two bookmarks with one name, as `bookmark_text` takes.
        starts.entry(name).or_insert(start);
    }
    // A bookmark's text, `None` when it ends in a later paragraph.
    let mut texts: std::collections::HashMap<String, Option<String>> = std::collections::HashMap::new();
    for path in doc.para_paths(StoryRef::Body) {
        let Some(p) = doc.para(StoryRef::Body, &path) else { continue };
        for (k, o) in p.objects.iter().enumerate() {
            let InlineObject::Field { instr, locked: false, .. } = o else { continue };
            // `\r`, `\n` and `\w` show the bookmarked paragraph's number, which isn't computed
            // here: those keep their stored result rather than print the paragraph's text.
            if wordcraft_layout::fields::field_name(instr) != "REF" || ['p', 'r', 'n', 'w'].iter().any(|&sw| has_switch(instr, sw)) {
                continue;
            }
            let f = FieldCode::parse(instr);
            let target = f.args.first().map(|s| s.split('\\').next().unwrap_or("").trim_matches('"')).unwrap_or("");
            let Some(start) = starts.get(target) else {
                out.push((StoryRef::Body, path.clone(), k, error.to_string()));
                continue;
            };
            let text = texts.entry(target.to_string()).or_insert_with(|| {
                let source = if start.story == StoryRef::Body { doc } else { stored };
                (bookmark_ends_in_its_paragraph(source, target, start) && !bookmark_holds_equation(source, target, start))
                    .then(|| bookmark_text_at(source, target, start))
                    .flatten()
            });
            if let Some(r) = text.clone() {
                out.push((StoryRef::Body, path.clone(), k, text_result(instr, r)));
            }
        }
    }
    out
}

/// What a REF to `target` showing `result` shows after an update: the bookmark's text, else the
/// value a SET field gave the name (the first of `sets` that has it). `None` keeps `result`: one to
/// a bookmark holding an equation does, as a plain text result can't hold the equation, only its
/// linear source.
fn updated_ref(doc: &wordcraft_doc::Document, target: &str, result: &str, sets: [&std::collections::HashMap<String, String>; 2]) -> Option<String> {
    let Some((_, start)) = doc.bookmarks().into_iter().find(|(n, _)| n == target) else {
        let key = target.to_lowercase();
        return sets.iter().find_map(|set| set.get(&key)).cloned();
    };
    if !result.is_empty() && bookmark_holds_equation(doc, target, &start) {
        return None;
    }
    bookmark_text_at(doc, target, &start)
}

/// The bookmarks outside the body (headers, footers, notes, comments and text boxes), in story
/// order.
fn part_bookmarks(doc: &wordcraft_doc::Document) -> Vec<(String, Pos)> {
    let mut out = Vec::new();
    for id in doc.parts.keys() {
        let story = StoryRef::Part(*id);
        for path in doc.para_paths(story) {
            let Some(p) = doc.para(story, &path) else { continue };
            for (off, o) in p.objects_with_offsets() {
                if let InlineObject::BookmarkStart { name } = o {
                    out.push((name.clone(), Pos { story, path: path.clone(), off }));
                }
            }
        }
    }
    out
}

/// Put `results` into their fields, clearing `w:dirty` (a computed result is no longer stale:
/// Word's F9 clears it too).
fn apply_results(doc: &mut wordcraft_doc::Document, results: Vec<FieldResult>) -> Result<(), CmdError> {
    for (story, path, k, r) in results {
        let para = doc.para_mut(story, &path)?;
        if let Some(InlineObject::Field { result, dirty, .. }) = para.objects.get_mut(k) {
            *result = r;
            *dirty = false;
        }
        para.touch();
    }
    Ok(())
}

/// `results` less those its fields already show.
fn changed(doc: &wordcraft_doc::Document, mut results: Vec<FieldResult>) -> Vec<FieldResult> {
    results.retain(|(story, path, k, r)| {
        !matches!(doc.para(*story, path).and_then(|p| p.objects.get(*k)), Some(InlineObject::Field { result, .. }) if result == r)
    });
    results
}

/// The document as Word prints and exports it (PDF, print jobs, page images). Laying a document
/// out for output, Word fills in the body's unlocked SEQ, STYLEREF and REF fields, even with
/// "Update fields before printing" off, while NUMWORDS, FILENAME, the summary properties and
/// formulas keep their stored results (measured with Word for Windows, printing and exporting
/// fields whose stored results were wrong). The document itself keeps its stored results.
/// `None` when every such field already shows its fresh result, so nothing is copied then.
/// A `REF` to a missing bookmark shows Word's error in the interface language
/// ([`crate::set_reference_error`]).
pub fn output_fields(doc: &wordcraft_doc::Document) -> Option<wordcraft_doc::Document> {
    let error = crate::locale::reference_error();
    output_fields_with(doc, error.as_deref().unwrap_or(REFERENCE_NOT_FOUND))
}

/// [`output_fields`], with `ref_error` for a `REF` to a missing bookmark.
pub(crate) fn output_fields_with(doc: &wordcraft_doc::Document, ref_error: &str) -> Option<wordcraft_doc::Document> {
    // Numbers first, then the fields that read them: a STYLEREF to a heading holding a SEQ field,
    // and a REF to a bookmarked caption, show the new number.
    let seq = changed(doc, seq_results(doc));
    let mut out = (!seq.is_empty()).then(|| doc.clone());
    if let Some(d) = out.as_mut() {
        apply_results(d, seq).ok()?;
    }
    let styles = changed(out.as_ref().unwrap_or(doc), styleref_results(out.as_ref().unwrap_or(doc)));
    if !styles.is_empty() {
        apply_results(out.get_or_insert_with(|| doc.clone()), styles).ok()?;
    }
    let refs = changed(out.as_ref().unwrap_or(doc), ref_results(out.as_ref().unwrap_or(doc), doc, ref_error));
    if !refs.is_empty() {
        apply_results(out.get_or_insert_with(|| doc.clone()), refs).ok()?;
    }
    out
}

/// Whether `instr` has the one-letter switch `\sw`, also run together with another (`\p\h`).
fn has_switch(instr: &str, sw: char) -> bool {
    instr.split('\\').skip(1).any(|s| {
        let mut chars = s.chars();
        chars.next().is_some_and(|c| c.eq_ignore_ascii_case(&sw)) && chars.next().is_none_or(|c| !c.is_alphanumeric())
    })
}

/// Update fields of the story being edited, as Word's F9 does: dates, REF/PAGEREF, the document
/// information fields (TITLE, SUBJECT, AUTHOR, KEYWORDS, COMMENTS, LASTSAVEDBY, REVNUM, NUMWORDS,
/// NUMCHARS, FILENAME, DOCPROPERTY) in the body, or in the header, footer, note or text box the
/// caret is in (the body's fields stay as they are then). SEQ numbering, citations and TOC are
/// body-only, so they run only when the caret is in the body.
pub fn update_fields(s: &mut Session) -> Result<(), CmdError> {
    update_fields_in(s, false)
}

/// Each section's page number format (`w:pgNumType w:fmt`), by section index.
pub(crate) fn page_formats(s: &Session) -> Vec<NumFormat> {
    s.doc.sections().into_iter().map(|(_, sec)| sec.page_num_format).collect()
}

/// The page holding `pos` in `l`: its index in the layout, its number, and its section's page
/// number format (`formats` from [`page_formats`]). `None` when no page holds it.
pub(crate) fn page_at(l: &wordcraft_layout::DocLayout, formats: &[NumFormat], pos: &Pos) -> Option<(usize, u32, NumFormat)> {
    let c = l.caret(pos)?;
    let page = l.pages.get(c.page)?;
    Some((c.page, page.number, formats.get(page.section).copied().unwrap_or_default()))
}

/// A page number as the page's footer shows it (`ii` in a lowerRoman section), as the `PAGE`
/// and `PAGEREF` fields write it without a `\*` switch.
pub(crate) fn page_text(number: u32, fmt: NumFormat) -> String {
    wordcraft_layout::fields::field_number("", fmt, number)
}

/// The page number of the page holding `pos`, in its section's number format: what generated
/// lists (TOC, index, tables of figures and authorities) and page cross-references write. Page
/// "1" when no page holds it.
pub(crate) fn page_label(s: &mut Session, pos: &Pos) -> String {
    let formats = page_formats(s);
    let l = s.page_layout();
    page_at(&l, &formats, pos).map_or_else(|| "1".into(), |(_, n, fmt)| page_text(n, fmt))
}

/// Where `PAGEREF` reads bookmark `name` (starting at `pos`): a hidden `_Ref` bookmark from the
/// start of a heading that starts with page breaks reads the page its text is on, as when its
/// cross-reference was inserted.
fn bookmark_page_pos(doc: &wordcraft_doc::Document, name: &str, pos: Pos) -> Pos {
    if pos.off == 0 && name.starts_with("_Ref") {
        let off = crate::cmd::citations::leading_breaks(doc, &pos);
        return Pos { off, ..pos };
    }
    pos
}

/// [`update_fields`], or with `all` the whole document: the body (with SEQ, citations and TOC) and
/// every part story, wherever the caret is (what printing needs).
pub fn update_fields_in(s: &mut Session, all: bool) -> Result<(), CmdError> {
    let caret_story = s.sel.focus.story;
    let in_body = all || caret_story == StoryRef::Body;
    if in_body {
        update_seq(s)?;
    }
    // The pages below are laid out with what changed so far (the new numbers, the field just
    // inserted), and as a revision of their own: a refused command must not leave them cached.
    s.touch();
    let mut pages: std::collections::HashMap<String, (u32, NumFormat)> = Default::default();
    let formats = page_formats(s);
    let marks = s.doc.bookmarks();
    for (name, pos) in marks {
        let pos = bookmark_page_pos(&s.doc, &name, pos);
        let l = s.page_layout();
        let page_info = page_at(&l, &formats, &pos).map_or((1, NumFormat::Decimal), |(_, n, fmt)| (n, fmt));
        pages.entry(name).or_insert(page_info);
    }
    let stories: Vec<StoryRef> =
        if all { std::iter::once(StoryRef::Body).chain(s.doc.parts.keys().map(|k| StoryRef::Part(*k))).collect() } else { vec![caret_story] };
    // The document properties as the fields read and set them (`SUBJECT "New subject"`): a field
    // after one that sets a property shows the new value.
    let mut core = s.doc.core.clone();
    // Build each body lookup once, only when a supported numeric REF needs it.
    let mut numbers = None;
    let mut bookmark_paths = None;
    let formula_bookmarks = FormulaBookmarks::default();
    let paths: Vec<(StoryRef, Path)> = stories.into_iter().flat_map(|st| s.doc.para_paths(st).into_iter().map(move |p| (st, p))).collect();
    // SET <name> "<text>" (ECMA-376 §17.16.5.58): the values it gives, which REF <name> shows; a
    // REF before the SET shows the last value set, as Word's bookmark does after an update.
    let last_set = set_values(s, &paths);
    let mut set: std::collections::HashMap<String, String> = Default::default();
    for (story, path) in paths {
        let Some(p) = s.doc.para(story, &path) else { continue };
        if !p.objects.iter().any(|o| matches!(o, InlineObject::Field { .. })) {
            continue;
        }
        let mut updates: Vec<(usize, String)> = Vec::new();
        for (k, o) in p.objects.iter().enumerate() {
            let InlineObject::Field { instr, result, locked: false, .. } = o else { continue };
            // A table formula reads the cells around its own cell again.
            if instr.trim_start().starts_with('=') {
                if let Some((tp, r, c)) = path.cell()
                    && let Some(t) = s.doc.table(story, &tp)
                {
                    let default_lang = crate::cmd::default_lang(s);
                    let text = match evaluate_field_with_bookmarks(t, Some(&s.doc), default_lang.as_deref(), r, c, instr, &formula_bookmarks) {
                        Ok(text) => text,
                        Err(e) => format!("!{e}"),
                    };
                    updates.push((k, text));
                }
                continue;
            }
            let name = wordcraft_layout::fields::field_name(instr);
            match name.as_str() {
                "DATE" | "TIME" | "CREATEDATE" | "SAVEDATE" | "PRINTDATE" => {
                    let lang = field_lang(&s.doc, p, k);
                    let pic = date_picture(instr).unwrap_or_else(|| default_picture(&name, lang.as_deref()));
                    let created = s.doc.core.created.trim();
                    // CREATEDATE shows when the document was created (ECMA-376 §17.16.5.11). A new
                    // document, never saved, has no creation date yet and saving stamps now. A
                    // file opened without one, or with one that can't be read, keeps any result
                    // it already has; when inserted with none, it shows today's date (the date
                    // a save would stamp).
                    let text = if name == "CREATEDATE"
                        && let Some((unix, offset)) = created_at(created)
                    {
                        crate::cmd::insert::format_date_at_in(&pic, lang.as_deref(), unix, offset)
                    } else if name != "CREATEDATE" || result.is_empty() || (created.is_empty() && s.path.is_none()) {
                        crate::cmd::insert::format_date_in(&pic, lang.as_deref())
                    } else {
                        continue;
                    };
                    updates.push((k, text_result(instr, text)));
                }
                "REF" | "PAGEREF" => {
                    let f = FieldCode::parse(instr);
                    let target = f.args.first().map(|s| s.split('\\').next().unwrap_or("").trim_matches('"')).unwrap_or("");
                    let r = if name == "REF" {
                        if has_switch(instr, 'p') {
                            None
                        } else if let Some(sw) = ['w', 'r', 'n'].into_iter().find(|c| has_switch(instr, *c)) {
                            if has_switch(instr, 'd') || has_switch(instr, 't') {
                                continue; // Preserve cached results for unsupported delimiter/text switches.
                            }
                            let numbers = numbers.get_or_insert_with(|| para_numbers(&s.doc));
                            let from = (story == StoryRef::Body).then_some(&path);
                            let paths = bookmark_paths.get_or_insert_with(|| body_bookmark_paths(&s.doc));
                            paths.get(target).and_then(|tp| ref_number(numbers, tp, from, sw))
                        } else {
                            updated_ref(&s.doc, target, result, [&set, &last_set])
                        }
                    } else if !has_switch(instr, 'p') {
                        pages.get(target).map(|(num, page_fmt)| {
                            let fmt = wordcraft_layout::fields::format_switch(instr).unwrap_or(*page_fmt);
                            wordcraft_layout::fields::field_number(instr, fmt, *num)
                        })
                    } else {
                        None
                    };
                    if let Some(r) = r {
                        updates.push((k, if name == "REF" { text_result(instr, r) } else { r }));
                    }
                }
                // A value given a name (the layout draws nothing for it; its result stays).
                "SET" => {
                    if let Some((n, v)) = set_args(instr)
                        && set.len() < MAX_SET
                    {
                        set.insert(n, v);
                    }
                }
                // The summary properties; a quoted text after the name replaces the property.
                "TITLE" | "SUBJECT" | "AUTHOR" | "KEYWORDS" | "COMMENTS" => {
                    if let Some(v) = new_property_value(instr) {
                        set_summary_property(&mut core, &name, v);
                    }
                    updates.push((k, text_result(instr, summary_property(&core, &name).to_string())));
                }
                "LASTSAVEDBY" => updates.push((k, text_result(instr, core.last_modified_by.clone()))),
                // The user's name and initials (File › Options › General); a quoted text after
                // the name is shown instead.
                "USERNAME" | "USERINITIALS" => {
                    let v = match new_property_value(instr) {
                        Some(v) => v.to_string(),
                        None if name == "USERNAME" => s.author.clone(),
                        None => s.user_initials(),
                    };
                    updates.push((k, text_result(instr, v)));
                }
                "NUMWORDS" => updates.push((k, count_text(instr, s.doc.word_count()))),
                "NUMCHARS" => {
                    let chars = s.doc.plain_text(StoryRef::Body).chars().filter(|c| !c.is_whitespace()).count();
                    updates.push((k, count_text(instr, chars)));
                }
                "REVNUM" => updates.push((k, count_text(instr, core.revision as usize))),
                // DOCPROPERTY <name>: a custom property first, then a built-in one (#1798).
                "DOCPROPERTY" => {
                    if let Some(name) = doc_property_arg(instr)
                        && let Some(v) = doc_property(&s.doc, &core, &name)
                    {
                        updates.push((k, text_result(instr, v)));
                    }
                }
                "FILENAME" => {
                    let (fn_name, fn_path) = s.resolved_filenames();
                    let text = if has_switch(instr, 'p') { fn_path } else { fn_name };
                    updates.push((k, text_result(instr, text)));
                }
                _ => {}
            }
        }
        if core != s.doc.core {
            s.doc.core.clone_from(&core);
        }
        if updates.is_empty() {
            continue;
        }
        let para = s.doc.para_mut(story, &path)?;
        for (k, r) in updates {
            if let Some(InlineObject::Field { result, dirty, .. }) = para.objects.get_mut(k) {
                // A computed result is no longer stale: Word's F9 clears `w:dirty` too.
                *result = r;
                *dirty = false;
            }
        }
        para.touch();
    }
    if !in_body {
        return Ok(());
    }
    // The contents table first, so the generated lists read their pages with it at its new
    // length, and again after them, for the headings that new citations and lists move.
    update_toc(s)?;
    crate::cmd::citations::update_citations(s)?;
    update_toc(s)
}

/// A tracked DOCX result is ordinary text between two markers. F9 replaces its
/// old insertions and deletions (#9878), keeping the visible result's formatting.
/// Leave structural content, moves and independently revised formatting alone.
fn page_result_props(doc: &wordcraft_doc::Document, field: &wordcraft_doc::FieldRange, text: &str) -> Option<CharProps> {
    let p = doc.para_at(&field.start)?;
    let start = field.start.off + wordcraft_doc::para::OBJ.len_utf8();
    let end = field.end.off;
    if start == end || p.text.get(start..end)?.chars().any(|c| c == wordcraft_doc::para::OBJ || c.is_control()) {
        return None;
    }
    for off in [field.start.off, end] {
        let props = p.props_of_char(off);
        if props.ins.is_some() || props.del.is_some() || props.fmt_change.is_some() {
            return None;
        }
    }
    let mut visible = None;
    let mut revised = false;
    for (_, props) in p.run_ranges().filter(|(r, _)| r.start < end && r.end > start) {
        if props.fmt_change.is_some() || doc.move_name(props.ins).is_some() || doc.move_name(props.del).is_some() {
            return None;
        }
        revised |= props.ins.is_some() || props.del.is_some();
        if props.del.is_none() {
            let mut plain = props.clone();
            plain.ins = None;
            if visible.get_or_insert_with(|| plain.clone()) != &plain {
                return None;
            }
        }
    }
    if !revised && p.text.get(start..end) == Some(text) && matches!(p.object_at(field.start.off), Some(InlineObject::FieldStart { dirty: false, .. }))
    {
        return None;
    }
    visible
}

/// Mark only the temporary range list. Controls may start or end on a table
/// rather than a paragraph marker, and a wrap can cover several rows or cells.
fn protect_page_ranges(blocks: &wordcraft_doc::Blocks, fields: &mut [wordcraft_doc::FieldRange], level: usize) {
    use wordcraft_doc::FieldRange;
    use wordcraft_doc::control::{ControlEvent, ControlWrap, control_events, pair_events};

    fn at(fields: &mut [FieldRange], index: usize, n: usize) -> &mut [FieldRange] {
        let start = fields.partition_point(|f| (f.start.path.0[index] as usize) < n);
        let count = fields[start..].partition_point(|f| f.start.path.0[index] as usize == n);
        &mut fields[start..start + count]
    }

    fn wrapped(stack: &mut Vec<bool>, wrap: &ControlWrap) -> bool {
        for control in &wrap.open {
            stack.push(stack.last() == Some(&true) || !control.lock.can_edit());
        }
        let locked = stack.last() == Some(&true);
        stack.truncate(stack.len().saturating_sub(wrap.close as usize));
        locked
    }

    if fields.is_empty() {
        return;
    }
    let events = control_events(blocks);
    for (open, close, _) in pair_events(&events).0 {
        let ControlEvent::Open { block, off, control } = &events[open] else { continue };
        if !control.lock.can_edit() {
            let key = |f: &FieldRange| (f.start.path.0[level] as usize, f.start.off);
            let start = fields.partition_point(|f| key(f) < (*block, off.unwrap_or(0)));
            let end = fields.partition_point(|f| key(f) <= (events[close].block(), events[close].off().unwrap_or(usize::MAX)));
            for f in &mut fields[start..end] {
                f.locked = true;
            }
        }
    }
    for (i, block) in blocks.iter().enumerate() {
        let Block::Table(t) = &**block else { continue };
        let within = at(fields, level, i);
        if within.is_empty() {
            continue;
        }
        let mut rows = Vec::new();
        for (r, row) in t.rows.iter().enumerate() {
            let row_locked = wrapped(&mut rows, &row.controls);
            let row_fields = at(within, level + 1, r);
            if row_fields.is_empty() {
                continue;
            }
            let mut cells = Vec::new();
            for (c, cell) in row.cells.iter().enumerate() {
                let cell_fields = at(row_fields, level + 2, c);
                if row_locked || wrapped(&mut cells, &cell.controls) {
                    for f in cell_fields {
                        f.locked = true;
                    }
                } else {
                    protect_page_ranges(&cell.blocks, cell_fields, level + 3);
                }
            }
        }
    }
}

/// Locate a tracked page range at its first visible (not deleted) result
/// character, falling back to just after its start marker. `FieldStart` is a
/// zero-width marker that stays on a preceding display equation's line even
/// when the visible result wraps onto the next page.
fn page_range_pos(doc: &wordcraft_doc::Document, field: &wordcraft_doc::FieldRange) -> Pos {
    let start = field.start.off + wordcraft_doc::para::OBJ.len_utf8();
    let end = field.end.off;
    let off = doc
        .para_at(&field.start)
        .filter(|_| start < end)
        .and_then(|p| p.run_ranges().find_map(|(r, props)| (r.start < end && r.end > start && props.del.is_none()).then_some(r.start.max(start))))
        .unwrap_or(start);
    Pos { off, ..field.start.clone() }
}

pub(super) fn update_page_ranges(s: &mut Session) -> Result<bool, CmdError> {
    use wordcraft_layout::fields::{FieldCtx, field_name, field_text};

    let body = StoryRef::Body;
    if s.doc.settings.protection.as_deref() == Some("trackedChanges") {
        return Ok(false);
    }
    let mut updated = false;
    // A changed result can move the following fields onto another page. Stop
    // when the results settle, bounding the work if pagination oscillates.
    for _ in 0..3 {
        let mut fields = s.doc.field_ranges(body);
        // Ranges are sorted by start. The nesting depth resets inside each
        // cell, so also skip tables enclosed by an outer field.
        let mut outer_end = None;
        fields.retain(|f| {
            if outer_end.as_ref().is_some_and(|end| f.start < *end) {
                return false;
            }
            outer_end = Some(f.end.clone());
            !f.locked
                && f.start.path == f.end.path
                && !f.instr.trim_start().starts_with('=')
                && matches!(field_name(&f.instr).as_str(), "PAGE" | "NUMPAGES")
        });
        if fields.is_empty() {
            break;
        }
        protect_page_ranges(&s.doc.body, &mut fields, 0);
        // Continuous sections can share a page but use different number formats.
        let formats: Vec<_> = s.doc.sections().into_iter().map(|(end, sec)| (end, sec.page_num_format)).collect();
        s.touch();
        let layout = s.page_layout();
        let pages = layout.pages.len() as u32;
        let mut changed = false;
        // Work backwards to keep the layout positions and byte offsets valid.
        for field in fields.into_iter().rev().filter(|f| !f.locked) {
            let pos = page_range_pos(&s.doc, &field);
            let Some(page) = layout.caret(&pos).and_then(|c| layout.pages.get(c.page)) else { continue };
            let Some(&block) = field.start.path.0.first() else { continue };
            let section = formats.partition_point(|(end, _)| *end < block as usize);
            let Some(&(_, page_format)) = formats.get(section) else { continue };
            let ctx = FieldCtx { page: page.number, page_format, pages, ..Default::default() };
            let (text, _) = field_text(&field.instr, "", &ctx);
            let Some(props) = page_result_props(&s.doc, &field, &text) else { continue };
            let start = field.start.off + wordcraft_doc::para::OBJ.len_utf8();
            let end = field.end.off;
            let p = s.doc.para_mut(body, &field.start.path)?;
            changed = true;
            p.delete(start, end)?;
            let len = p.insert_text(start, &text, &props)?;
            if let Some(InlineObject::FieldStart { dirty, .. }) = p.object_at_mut(field.start.off) {
                *dirty = false;
            }
            for pos in [&mut s.sel.anchor, &mut s.sel.focus] {
                if pos.story == body && pos.path == field.start.path && pos.off > start {
                    pos.off = start + len + pos.off.saturating_sub(end);
                }
            }
        }
        if !changed {
            break;
        }
        updated = true;
    }
    Ok(updated)
}

/// Refresh every unlocked `DATE` and `TIME` field to now, as Word does whenever it shows,
/// prints or exports a document: a letter written from a template carries today's date, not the
/// date the template was last saved (#1672).
///
/// Only those two. `CREATEDATE`, `SAVEDATE` and `PRINTDATE` record when something happened and
/// are not "now"; `REF`, `PAGEREF`, `TOC` and citations are refreshed on an explicit update
/// (`fields.updateAll`) and not on open, again as Word does. A field carrying `w:fldLock` keeps
/// its stored result, which is what the lock is for.
pub fn refresh_date_fields(doc: &mut wordcraft_doc::Document) {
    refresh_stored_fields(doc, false);
}

/// A new document has no creation stamp yet. Show the date that saving it would stamp, as
/// Update Field does. Read existing summary values without executing fields that set them.
/// The template reader has already refreshed DATE and TIME.
pub(crate) fn refresh_template_fields(doc: &mut wordcraft_doc::Document) {
    refresh_stored_fields(doc, true);
}

fn refresh_stored_fields(doc: &mut wordcraft_doc::Document, from_template: bool) {
    let stories: Vec<StoryRef> = std::iter::once(StoryRef::Body).chain(doc.parts.keys().copied().map(StoryRef::Part)).collect();
    for story in stories {
        for path in doc.para_paths(story) {
            let Some(p) = doc.para(story, &path) else { continue };
            let mut updates: Vec<(usize, String)> = Vec::new();
            for (k, o) in p.objects.iter().enumerate() {
                let InlineObject::Field { instr, locked: false, .. } = o else { continue };
                let name = wordcraft_layout::fields::field_name(instr);
                let text = match name.as_str() {
                    "DATE" | "TIME" if !from_template => current_date_text(doc, p, k, instr, &name),
                    "CREATEDATE" if from_template => current_date_text(doc, p, k, instr, &name),
                    "DOCPROPERTY" if from_template => {
                        let Some(property) = doc_property_arg(instr) else { continue };
                        if !matches!(
                            property.to_ascii_lowercase().as_str(),
                            "author" | "creator" | "title" | "subject" | "keywords" | "comments" | "description"
                        ) {
                            continue;
                        }
                        let Some(value) = doc_property(doc, &doc.core, &property).filter(|v| !v.is_empty()) else { continue };
                        value
                    }
                    "TITLE" | "SUBJECT" | "AUTHOR" | "KEYWORDS" | "COMMENTS" if from_template => {
                        let value = summary_property(&doc.core, &name);
                        if value.is_empty() || new_property_value(instr).is_some() {
                            continue;
                        }
                        value.to_owned()
                    }
                    _ => continue,
                };
                updates.push((k, text_result(instr, text)));
            }
            if updates.is_empty() {
                continue;
            }
            let Ok(para) = doc.para_mut(story, &path) else { continue };
            for (k, r) in updates {
                if let Some(InlineObject::Field { result, dirty, .. }) = para.objects.get_mut(k) {
                    *result = r;
                    *dirty = false;
                }
            }
            para.touch();
        }
    }
}

fn current_date_text(doc: &wordcraft_doc::Document, p: &Paragraph, k: usize, instr: &str, name: &str) -> String {
    let lang = field_lang(doc, p, k);
    let pic = date_picture(instr).unwrap_or_else(|| default_picture(name, lang.as_deref()));
    crate::cmd::insert::format_date_in(&pic, lang.as_deref())
}

/// Resolve a field object's language through the paragraph and document defaults.
fn field_lang(doc: &wordcraft_doc::Document, p: &wordcraft_doc::Paragraph, k: usize) -> Option<String> {
    let off = p.object_offsets().get(k).copied()?;
    doc.styles.resolve_char(p.props.style.as_deref(), p.props_of_char(off)).lang
}

/// A core-properties creation date as seconds since the epoch and the UTC offset to show it at:
/// an instant (`2019-05-05T12:00:00Z`, any offset or fraction, or without the seconds,
/// `2019-05-05T12:00Z`, as W3CDTF allows) at the local offset, or a calendar date (`2019-05-05`)
/// at its own midnight, whatever the time zone. `None` for another form or a date before 1970.
fn created_at(stamp: &str) -> Option<(u64, i64)> {
    let instant = chrono::DateTime::parse_from_rfc3339(stamp).ok().or_else(|| {
        // `%:z` takes `+01:00` but not `Z`.
        let utc = stamp.strip_suffix(['Z', 'z']).map(|t| format!("{t}+00:00"));
        chrono::DateTime::parse_from_str(utc.as_deref().unwrap_or(stamp), "%Y-%m-%dT%H:%M%:z").ok()
    });
    if let Some(t) = instant {
        let unix = u64::try_from(t.timestamp()).ok()?;
        return Some((unix, crate::cmd::local_offset_secs(unix)));
    }
    let day = chrono::NaiveDate::parse_from_str(stamp, "%Y-%m-%d").ok()?;
    Some((u64::try_from(day.and_hms_opt(0, 0, 0)?.and_utc().timestamp()).ok()?, 0))
}

/// Word's default date or time picture when a field instruction carries no `\@` picture switch.
fn default_picture(name: &str, lang: Option<&str>) -> String {
    let us_english = lang.is_none_or(|tag| matches!(tag.trim().to_ascii_lowercase().as_str(), "" | "en" | "en-us" | "en_us"));
    match name {
        "TIME" => crate::cmd::insert::default_time_picture(lang).into(),
        "CREATEDATE" | "SAVEDATE" if us_english => "M/d/yy h:mm:ss am/pm".into(),
        _ => crate::cmd::insert::default_date_picture(lang).into(),
    }
}

/// Most names SET fields give values.
const MAX_SET: usize = 10_000;

/// A SET field's name (lower case: names are a bookmark's, which ignore case) and value.
fn set_args(instr: &str) -> Option<(String, String)> {
    let f = FieldCode::parse(instr);
    let name = f.args.first().map(|n| n.trim()).filter(|n| !n.is_empty() && n.chars().count() <= 40)?;
    let value: String = f.args.get(1..).map(|v| v.join(" ")).unwrap_or_default().chars().take(MAX_SET).collect();
    Some((name.to_lowercase(), value))
}

/// The value each name has after the last SET giving it one, in the stories at `paths`.
fn set_values(s: &Session, paths: &[(StoryRef, Path)]) -> std::collections::HashMap<String, String> {
    let mut out = std::collections::HashMap::new();
    for (story, path) in paths {
        let Some(p) = s.doc.para(*story, path) else { continue };
        for o in &p.objects {
            if let InlineObject::Field { instr, .. } = o
                && wordcraft_layout::fields::field_name(instr) == "SET"
                && let Some((n, v)) = set_args(instr)
                && out.len() < MAX_SET
            {
                out.insert(n, v);
            }
        }
    }
    out
}

#[cfg(test)]
mod picture_tests {
    use super::default_picture;

    #[test]
    fn us_timestamp_defaults_include_seconds() {
        for field in ["SAVEDATE", "CREATEDATE"] {
            let picture = default_picture(field, Some("en-US"));
            let shown = crate::cmd::insert::format_date_parts(&picture, 2026, 12, 20, (5, 0, 0), 0);
            assert_eq!(shown, "12/20/26 5:00:00 AM", "{field}");
        }
        assert_eq!(default_picture("DATE", Some("en-US")), "M/d/yyyy");
        assert_eq!(default_picture("TIME", Some("en-US")), "h:mm am/pm");
        assert_eq!(default_picture("CREATEDATE", Some("de-DE")), "dd.MM.yyyy");
    }
}
