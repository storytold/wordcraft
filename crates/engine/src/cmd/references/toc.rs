use super::{
    Block, CharProps, CmdError, CmdResult, Counters, FieldCode, InlineObject, LevelSuffix, NumFormat, OBJ, Paragraph, Path, Pos, Selection, Session,
    StoryRef, TabAlign, TabLeader, TabStop, Value, delete_selection, p, page_at, page_formats, page_text, sel_result,
};
use crate::cmd::citations::leading_breaks;

/// A table-of-contents title is a heading, not document body: longer titles are rejected
/// instead of laying out megabytes of text (#3720).
pub(super) const MAX_TOC_TITLE: usize = 1024;

fn checked_title(v: &Value) -> Result<Option<&str>, CmdError> {
    let Some(title) = p::str(v, "title") else { return Ok(None) };
    if title.chars().count() > MAX_TOC_TITLE {
        return Err(CmdError::Params(format!("`title` is longer than {MAX_TOC_TITLE} characters")));
    }
    Ok(Some(title))
}

/// A level range such as `1-3` (or one level, `2`), clamped to 1–9.
pub fn level_range(s: &str) -> Option<(u8, u8)> {
    let mut it = s.split('-').map(|x| x.trim().parse::<u8>().ok());
    let a = it.next().flatten()?.clamp(1, 9);
    let b = match it.next() {
        Some(b) => b?.clamp(1, 9),
        None => a,
    };
    Some((a.min(b), a.max(b)))
}

/// The tab leader named in a command parameter.
pub fn leader(name: &str) -> TabLeader {
    match name {
        "none" => TabLeader::None,
        "hyphen" => TabLeader::Hyphen,
        "underscore" => TabLeader::Underscore,
        "middleDot" => TabLeader::MiddleDot,
        _ => TabLeader::Dot,
    }
}

/// The TOC field instruction for `references.toc`'s parameters (ECMA-376 §17.16.5.68): `\o`
/// heading styles, `\h` hyperlinks, `\z` hide tab and page numbers in Web view, `\u` outline
/// levels, `\f`/`\l` TC fields, `\n` without page numbers, `\p` separator, `\t` styles with levels.
pub fn toc_instr(v: &Value) -> String {
    let levels = p::u64(v, "levels").unwrap_or(3).clamp(1, 9);
    let on = |k: &str, d: bool| p::bool(v, k).unwrap_or(d);
    let mut s = String::from("TOC");
    if on("headingStyles", true) {
        s.push_str(&format!(" \\o \"1-{levels}\""));
    }
    if on("hyperlinks", true) {
        s.push_str(" \\h");
    }
    s.push_str(" \\z");
    if on("outlineLevels", true) {
        s.push_str(" \\u");
    }
    if on("tcFields", false) {
        s.push_str(&format!(" \\f \\l \"1-{levels}\""));
    }
    if !on("pageNumbers", true) {
        s.push_str(&format!(" \\n \"1-{levels}\""));
    } else if !on("rightAlign", true) {
        s.push_str(" \\p \" \"");
    }
    let clean = |n: &str| n.chars().filter(|c| !matches!(c, '"' | ',' | '\\')).take(64).collect::<String>().trim().to_string();
    let pairs: Vec<String> = match v.get("styleLevels") {
        Some(Value::Object(m)) => m
            .iter()
            .take(64)
            .filter_map(|(name, l)| Some((clean(name), l.as_u64()?.clamp(1, 9))))
            .filter(|(n, _)| !n.is_empty())
            .map(|(n, l)| format!("{n},{l}"))
            .collect(),
        _ => Vec::new(),
    };
    if !pairs.is_empty() {
        s.push_str(&format!(" \\t \"{}\"", pairs.join(",")));
    }
    s
}

/// A TOC entry: the paragraph it points at, its level (0-based), its text, and the leading page
/// breaks of that paragraph (its page is where the text after them lands).
struct TocEntry {
    path: Path,
    level: u8,
    text: String,
    lead: usize,
}

/// The headings of the body, in document order, as (body block, level 1–9, text, leading page
/// breaks): what Insert › Link › Place in This Document lists.
pub(crate) fn headings(s: &Session) -> Vec<(usize, u8, String, usize)> {
    let f = FieldCode::parse("TOC \\o \"1-9\" \\u");
    toc_entries(s, &f).into_iter().filter(|e| e.path.depth() == 0).map(|e| (e.path.last(), e.level.saturating_add(1), e.text, e.lead)).collect()
}

/// The heading level (1–9) of a built-in heading style.
pub(super) fn heading_style_level(p: &Paragraph) -> Option<u8> {
    p.props.style.as_deref()?.strip_prefix("Heading")?.trim().parse::<u8>().ok().filter(|l| (1..=9).contains(l))
}

/// The entries a TOC field collects from the body, in document order: built-in heading styles
/// in the `\o` range, paragraphs with an outline level (`\u`), styles listed in `\t`, and TC
/// fields (`\f`, levels `\l`).
fn toc_entries(s: &Session, f: &FieldCode) -> Vec<TocEntry> {
    let o = f.has('o').then(|| f.arg('o').and_then(level_range).unwrap_or((1, 9)));
    let max = o.map(|r| r.1).unwrap_or(9);
    let styles: Vec<(String, u8)> = f
        .arg('t')
        .map(|t| {
            let parts: Vec<&str> = t.split([',', ';']).map(str::trim).collect();
            parts.chunks(2).filter_map(|c| Some((c.first()?.to_string(), c.get(1)?.parse::<u8>().ok()?.clamp(1, 9)))).collect()
        })
        .unwrap_or_default();
    let tc = f.has('f').then(|| f.arg('f').unwrap_or("").to_ascii_uppercase());
    let tc_levels = f.arg('l').and_then(level_range).unwrap_or((1, 9));
    let mut v: Vec<TocEntry> = Vec::new();
    // Every numbered paragraph advances the list counters, so an entry carries the number its
    // heading shows (`1.1`), followed by the level's separator, as Word writes it.
    let mut counters = Counters::default();
    // The paragraph before ended a section: the lists that start over there do (#7382).
    let mut section_ended = false;
    // Entries are taken as the body reads with its tracked changes accepted (#4535). Accepting a
    // deleted paragraph mark removes a paragraph left with nothing at all, so the next one keeps
    // its own properties; anything else left (text, a picture, a bookmark) takes the next paragraph
    // in, and the result keeps its properties. Before a table nothing can join.
    // The entry the paragraphs being joined add their text to: its index in `v`, number and text.
    let mut joined: Option<(usize, Option<String>, String)> = None;
    let mut joining = false;
    for path in s.doc.para_paths(StoryRef::Body) {
        if std::mem::take(&mut section_ended) {
            counters.section_break(&s.doc.numbering);
        }
        let Some(p) = s.doc.para(StoryRef::Body, &path) else { continue };
        // The TOC's own paragraphs are replaced on update, so they take nothing in.
        let toc_own = p.props.style.as_deref().is_some_and(|st| st.starts_with("TOC")) || toc_field(p).is_some();
        let joins = p.mark.del.is_some() && !toc_own && crate::cmd::has_next_para(s, StoryRef::Body, &path);
        // The section of the last paragraph joined is the one the result keeps.
        section_ended = p.section.is_some() && !joins;
        if std::mem::replace(&mut joining, joins) {
            // Joined into the paragraph before: no number, style or entry of its own.
            if let Some((_, _, text)) = joined.as_mut() {
                text.push_str(&p.final_text());
            }
            if !joins && let Some((at, number, text)) = joined.take() {
                match entry_text(number, &text) {
                    Some(text) => {
                        if let Some(e) = v.get_mut(at) {
                            e.text = text;
                        }
                    }
                    None if at < v.len() => {
                        v.remove(at);
                    }
                    None => {}
                }
            }
            tc_entries(p, &path, tc.as_deref(), tc_levels, &mut v);
            continue;
        }
        // The last paragraph of its container, with no section break, in a container that keeps
        // another paragraph: accepting its deleted mark removes it whole (`remove_trailing_para`).
        let trailing = p.mark.del.is_some()
            && p.section.is_none()
            && s.doc.block(StoryRef::Body, &path.with_last(path.last().saturating_add(1))).is_none()
            && s.doc.container(StoryRef::Body, &path).is_some_and(|c| c.iter().filter(|b| b.as_para().is_some()).count() > 1);
        if (joins || trailing) && p.runs.iter().all(|r| r.props.del.is_some()) && !is_left_alone_in_its_container(s, &path) {
            // Removed whole once accepted: it takes no number, so the headings after it keep theirs.
            joining = false;
            continue;
        }
        let number = p
            .props
            .numbering
            .or_else(|| s.doc.styles.resolve_para(&p.props).numbering)
            .filter(|n| n.num != 0)
            .and_then(|n| counters.next_label(&s.doc.numbering, n.num, n.level))
            .filter(|(label, def)| !label.is_empty() && !matches!(def.format, NumFormat::Bullet | NumFormat::None))
            .map(|(label, def)| match def.suffix {
                LevelSuffix::Tab => format!("{label}\t"),
                LevelSuffix::Space => format!("{label} "),
                LevelSuffix::Nothing => label,
            });
        let style = p.props.style.as_deref().unwrap_or("Normal");
        if style.starts_with("TOC") {
            continue;
        }
        let by_style =
            styles.iter().find(|(n, _)| s.doc.styles.get(style).is_some_and(|st| st.name.eq_ignore_ascii_case(n)) || n == style).map(|(_, l)| *l);
        // `Some(9)` direct outline level is body text: "Do Not Show in Table of Contents".
        let by_outline = f.has('u').then_some(p.props.outline_level).flatten().filter(|l| *l < 9).map(|l| l + 1).filter(|l| *l <= max);
        let hidden = f.has('u') && p.props.outline_level == Some(9);
        let by_heading = o.and_then(|(a, b)| {
            let l = heading_style_level(p).or_else(|| {
                s.doc
                    .styles
                    .resolve_para(&wordcraft_doc::ParaProps { style: p.props.style.clone(), ..Default::default() })
                    .outline_level
                    .map(|l| l + 1)
            })?;
            (a..=b).contains(&l).then_some(l)
        });
        if let Some(l) = by_style.or(by_outline).or(if hidden { None } else { by_heading }) {
            let lead = leading_breaks(&s.doc, &Pos::new(StoryRef::Body, path.clone(), 0));
            // The heading without its tracked-deleted text (#4535).
            if joins {
                // Its text is known once the paragraphs it takes in are; it keeps this place.
                joined = Some((v.len(), number, p.final_text()));
                v.push(TocEntry { path: path.clone(), level: l - 1, text: String::new(), lead });
            } else if let Some(text) = entry_text(number, &p.final_text()) {
                v.push(TocEntry { path: path.clone(), level: l - 1, text, lead });
            }
        }
        tc_entries(p, &path, tc.as_deref(), tc_levels, &mut v);
    }
    v
}

/// Whether the paragraph at `path`, whose text and mark are tracked-deleted, is the one paragraph
/// Accept All leaves in its container: it is the first paragraph there, and every block after it
/// is a paragraph deleted as a whole too, the last without a section break. Accept All goes from
/// the end, removing each of those but never the container's last paragraph, so the first one
/// stays, emptied, and keeps its number.
fn is_left_alone_in_its_container(s: &Session, path: &Path) -> bool {
    let Some(container) = s.doc.container(StoryRef::Body, path) else { return false };
    let at = path.last();
    if container.iter().take(at).any(|b| b.as_para().is_some()) {
        return false;
    }
    let mut after = container.iter().skip(at.saturating_add(1)).peekable();
    if after.peek().is_none() {
        return false;
    }
    while let Some(b) = after.next() {
        let Some(q) = b.as_para() else { return false };
        if q.mark.del.is_none() || !q.runs.iter().all(|r| r.props.del.is_some()) || (after.peek().is_none() && q.section.is_some()) {
            return false;
        }
    }
    true
}

/// An entry's text: the heading's text on one line after its number, or `None` when it has none.
fn entry_text(number: Option<String>, text: &str) -> Option<String> {
    let t = text.replace(['\u{000C}', '\n', '\t'], " ").trim().to_string();
    (!t.is_empty()).then(|| number.map_or_else(|| t.clone(), |n| format!("{n}{t}")))
}

/// The entries of the TC fields in `p` that the TOC's `\f` (`id`) and `\l` (`levels`) take.
fn tc_entries(p: &Paragraph, path: &Path, id: Option<&str>, levels: (u8, u8), v: &mut Vec<TocEntry>) {
    let Some(id) = id else { return };
    // A TC field in tracked-deleted text is gone once accepted, like the text (#4535).
    let deleted = p.deleted_ranges();
    for off in p.object_offsets() {
        if deleted.iter().any(|r| r.contains(&off)) {
            continue;
        }
        let Some(InlineObject::Field { instr, .. }) = p.object_at(off) else { continue };
        let c = FieldCode::parse(instr);
        if c.name != "TC" {
            continue;
        }
        let kind = c.arg('f').unwrap_or("C").to_ascii_uppercase();
        let l = c.arg('l').and_then(|l| l.trim().parse::<u8>().ok()).unwrap_or(1).clamp(1, 9);
        let text = c.args.first().map(|t| t.trim().to_string()).unwrap_or_default();
        if (id.is_empty() || id == kind) && (levels.0..=levels.1).contains(&l) && !text.is_empty() {
            v.push(TocEntry { path: path.clone(), level: l - 1, text, lead: off });
        }
    }
}

/// The TOC block range in the body: the paragraph holding the TOC field and the TOC entries after
/// it. A TOC with `\c` is a table of figures, kept by the generated lists.
pub(super) fn toc_range(s: &Session) -> Option<(usize, usize)> {
    let start = s.doc.body.iter().position(|b| b.as_para().is_some_and(|p| toc_field(p).is_some()))?;
    let mut end = start;
    while let Some(Block::Para(p)) = s.doc.body.get(end + 1).map(|b| &**b) {
        if p.props.style.as_deref().is_some_and(|st| st.starts_with("TOC") && st != "TOCHeading") {
            end += 1;
        } else {
            break;
        }
    }
    Some((start, end))
}

/// The TOC title Word's table keeps above a section break (#4041): the TOC field's paragraph at
/// `start` holds nothing but the field (Word's blank paragraph ending the title's one-column
/// section, which the field moves into), and a TOC Heading paragraph of its own sits just above
/// it. The title's block.
fn title_above_break(s: &Session, start: usize) -> Option<usize> {
    let field = s.doc.body.get(start)?.as_para()?;
    let blank = field.text.chars().all(|c| c == OBJ)
        && field.objects.iter().all(|o| match o {
            InlineObject::Field { instr, .. } => {
                let f = FieldCode::parse(instr);
                f.name == "TOC" && !f.is_table_of_figures()
            }
            InlineObject::BookmarkStart { .. } | InlineObject::BookmarkEnd { .. } | InlineObject::ControlEnd => true,
            _ => false,
        });
    if field.section.is_none() || !blank {
        return None;
    }
    let i = start.checked_sub(1)?;
    let title = s.doc.body.get(i)?.as_para()?;
    (title.props.style.as_deref() == Some("TOCHeading") && title.section.is_none() && toc_field(title).is_none()).then_some(i)
}

/// Removes the TOC blocks `start..=end` and returns where the TOC was. A field paragraph that ends
/// a section stays, emptied, so its section break isn't lost (#3889). A heading paragraph of its
/// own just above the field's paragraph (Word's tables start the field after their heading) goes
/// with the table. When that heading is above a section break that the field's otherwise blank
/// paragraph ends (Word's table over entries in columns), the blank paragraph and its break go
/// too, as Word's Remove Table of Contents takes everything in its control (#4041): the text
/// before then belongs to the section after.
pub(super) fn remove_toc(s: &mut Session, start: usize, end: usize) -> Result<usize, CmdError> {
    for i in (start + 1..=end).rev() {
        s.doc.remove_block(StoryRef::Body, &Path::top(i))?;
    }
    if let Some(title) = title_above_break(s, start) {
        s.doc.remove_block(StoryRef::Body, &Path::top(start))?;
        s.doc.remove_block(StoryRef::Body, &Path::top(title))?;
        return Ok(title);
    }
    let at = match s.doc.para_mut(StoryRef::Body, &Path::top(start)) {
        Ok(p) if p.section.is_some() => {
            *p = Paragraph { section: p.section.take(), ..Paragraph::new() };
            start + 1
        }
        _ => {
            s.doc.remove_block(StoryRef::Body, &Path::top(start))?;
            start
        }
    };
    let titled = start
        .checked_sub(1)
        .and_then(|i| s.doc.body.get(i))
        .and_then(|b| b.as_para())
        .is_some_and(|p| p.props.style.as_deref() == Some("TOCHeading") && p.section.is_none() && toc_field(p).is_none());
    if titled {
        s.doc.remove_block(StoryRef::Body, &Path::top(start - 1))?;
        return Ok(at - 1);
    }
    Ok(at)
}

/// The caret is in the table of contents (its heading or an entry), where Word's context menu
/// offers Update Field for the whole table.
pub fn caret_in_toc(s: &Session) -> bool {
    let at = &s.sel.focus;
    if at.story != StoryRef::Body || at.path.depth() != 0 {
        return false;
    }
    if toc_range(s).is_some_and(|(start, end)| (start..=end).contains(&at.path.last())) {
        return true;
    }
    // A saved or imported TOC is a range field spanning its entries until Update Table turns it
    // into the engine's TOC (#2182, a save and reopen; not the flow in the report). Only the
    // range Update Table would convert counts, so the menu never refreshes a different TOC.
    s.doc.field_ranges(StoryRef::Body).into_iter().find(|r| convertible_toc_range(s, r)).is_some_and(|r| {
        // The caret at the field's own marker (offset 0 of the first entry) and at the end of
        // the last entry belong to the range as well.
        (r.start.path.last()..=r.end.path.last()).contains(&at.path.last())
    })
}

/// The range field `range_toc_to_field` converts: an unlocked, top-level TOC (not a table of
/// figures) when the body has no engine TOC yet. Not one whose opening is in a tracked deletion
/// (a selection deleted under Track Changes): it is on its way out, for a reviewer to accept or
/// reject as it is, so Update Field and Remove Table of Contents leave it alone.
fn convertible_toc_range(s: &Session, r: &wordcraft_doc::FieldRange) -> bool {
    let field = FieldCode::parse(&r.instr);
    toc_range(s).is_none()
        && field.name == "TOC"
        && !field.is_table_of_figures()
        && r.depth == 0
        && !r.locked
        && r.start.path.depth() == 0
        && r.end.path.depth() == 0
        && s.doc.para_at(&r.start).is_some_and(|p| p.props_of_char(r.start.off).del.is_none())
}

/// Whether a content control has one of its markers in `a..b` and the other outside: removing
/// the paragraphs of `a..b` whole would leave that control with one marker.
fn control_straddles(s: &Session, a: &Pos, b: &Pos) -> bool {
    let inside = |p: &Pos| (&a.path, a.off) <= (&p.path, p.off) && (&p.path, p.off) < (&b.path, b.off);
    s.doc.control_ranges(StoryRef::Body).iter().any(|c| inside(&c.start) != inside(&c.end))
}

/// The paragraph a range TOC's field ends in, when the field opens in an earlier one: its mark
/// is after the field's end, so the paragraph is the document's, not part of the result.
struct Closing {
    props: wordcraft_doc::ParaProps,
    mark: CharProps,
    /// It holds nothing but the field's end (as Word lays a TOC out).
    bare: bool,
    /// It is `bare` and ends no section.
    alone: bool,
    /// It starts a page.
    breaks: bool,
}

fn closing_paragraph(s: &Session, r: &wordcraft_doc::FieldRange) -> Option<Closing> {
    let p = s.doc.para_at(&r.end).filter(|_| r.end.path != r.start.path)?;
    Some(Closing {
        props: p.props.clone(),
        mark: p.mark.clone(),
        bare: p.len() == OBJ.len_utf8(),
        alone: p.section.is_none() && p.len() == OBJ.len_utf8(),
        breaks: s.doc.styles.resolve_para(&p.props).page_break_before,
    })
}

/// A TOC imported as a range field (`FieldStart`…`FieldEnd`: one without a TOC heading, or with
/// content around it the engine's TOC can't reproduce) becomes the engine's TOC before an update,
/// so Update Table refreshes it rather than adding a second one: an empty `TOC` field where the
/// range started, its old result gone, and the regenerated entries after that paragraph (text
/// that followed the range moves below them). Only an unlocked, top-level TOC that isn't inside
/// another range field, and only when the body has no engine TOC already.
///
/// Returns the range's shape when the field got a paragraph to itself (no heading or blank
/// paragraph above took it), for [`field_to_range_toc`] to put the range back around the new
/// entries: that paragraph would show as a blank line above them.
fn range_toc_to_field(s: &mut Session) -> Result<Option<RangeToc>, CmdError> {
    if toc_range(s).is_some() {
        return Ok(None);
    }
    let Some(r) = s.doc.field_ranges(StoryRef::Body).into_iter().find(|r| convertible_toc_range(s, r)) else {
        return Ok(None);
    };
    let Some(after_end) = r.end.off.checked_add(OBJ.len_utf8()) else { return Ok(None) };
    let end = Pos { off: after_end, ..r.end.clone() };
    let closing = closing_paragraph(s, &r);
    // The paragraph after the entries that holds nothing but the field's end (as Word lays a TOC
    // out): its mark is after the end, so it is the document's, not part of the result.
    let tail = closing.as_ref().filter(|c| c.alone).map(|c| Paragraph { props: c.props.clone(), mark: c.mark.clone(), ..Paragraph::new() });
    // A control that starts before the TOC and ends among its entries keeps its end (the
    // deletion leaves it where the range started), and so does one that ends after the field's
    // end in its paragraph. Not Word's TOC control (a building block) there: a save writes the
    // engine's TOC in one again.
    let before = |p: &Pos| (&p.path, p.off) < (&r.start.path, r.start.off);
    let keeps_end = control_straddles(s, &r.start, &end)
        || s.doc.control_ranges(StoryRef::Body).iter().any(|c| {
            c.end.path == r.end.path
                && c.end.off >= after_end
                && before(&c.start)
                && !matches!(c.control.kind, wordcraft_doc::ControlKind::Gallery { list: false, .. })
        });
    let props = s.doc.para_at(&r.start).map(|p| p.props_of_char(r.start.off).clone()).unwrap_or_default();
    let mut at = s.doc.delete_range(&r.start, &end)?;
    // A range that filled its own paragraphs right under a TOC heading (as Word and other writers
    // lay it out) leaves an empty paragraph behind, which would show as a blank line above the
    // entries. The field goes at the end of the heading instead, as `insert_toc` places it.
    let i = at.path.last();
    // Or one holding only the end of Word's TOC control, still styled as an entry: Update Table
    // would delete it with the old entries anyway.
    let leftover = |p: &Paragraph| {
        p.is_empty()
            || (p.objects.iter().all(|o| matches!(o, InlineObject::ControlEnd))
                && p.text.chars().all(|c| c == OBJ)
                && p.props.style.as_deref().is_some_and(|st| st.starts_with("TOC") && st != "TOCHeading"))
    };
    let adopted = at.path.depth() == 0
        && i > 0
        && !keeps_end
        && s.doc.para_at(&at).is_some_and(leftover)
        // The paragraph before may also be the empty one the writer leaves where the engine's TOC
        // field was (the field is saved opening in the first entry), so the next save and update
        // doesn't add a blank line each time (#2182). A blank line the user typed right above a
        // range TOC is reused the same way, so deleting it later deletes the TOC field. So is one
        // ending the section before, as above entries in columns (#3889).
        && s.doc.body.get(i - 1).and_then(|b| b.as_para()).is_some_and(|p| {
            p.props.style.as_deref() == Some("TOCHeading") || (p.is_empty() && p.objects.is_empty())
        });
    if adopted {
        s.doc.remove_block(StoryRef::Body, &at.path)?;
        let heading = Path::top(i - 1);
        let len = s.doc.para(StoryRef::Body, &heading).map_or(0, |p| p.len());
        at = Pos { story: StoryRef::Body, path: heading, off: len };
    }
    let field = InlineObject::Field {
        instr: r.instr.trim().to_string(),
        result: String::new(),
        locked: false,
        dirty: false,
        code: false,
        form: String::new(),
    };
    let after = s.doc.insert_object(&at, field, &props)?;
    if s.doc.para_at(&after).is_some_and(|p| after.off < p.len()) {
        let rest = s.doc.split_paragraph(&after)?;
        // What followed the field's end is in the closing paragraph, formatted as that one was:
        // left with the first entry's style it would be taken for an entry, and go at the update.
        if let Some(c) = closing {
            let p = s.doc.para_mut(StoryRef::Body, &rest.path)?;
            p.props = c.props;
            p.mark = c.mark;
            p.touch();
        }
    }
    s.clamp_selection();
    let own = !adopted && after.path.depth() == 0 && s.doc.para_at(&after).is_some_and(|p| p.len() == OBJ.len_utf8() && p.section.is_none());
    Ok(own.then_some(RangeToc { tail }))
}

/// A range TOC that [`range_toc_to_field`] gave a paragraph of its own: the paragraph that held
/// only its end, if it had one.
struct RangeToc {
    tail: Option<Paragraph>,
}

/// The TOC `range_toc_to_field` gave a paragraph of its own becomes the range field it was read
/// as, around its new entries: the field opens in the first entry and ends after the last (in
/// `range.tail`, the paragraph that held only its end, when it had one), and the field's own
/// paragraph, which would show as a blank line above the entries, goes (the first entry takes
/// its page break before). It is saved as it was read, without the content control and the
/// empty paragraph an engine TOC under a title that isn't a TOC heading is written with. A TOC
/// without entries keeps its field as it is.
///
/// The field's paragraph is body block `start` and its `entries` new entries follow it. Returns
/// whether the TOC is a range now: its entries are then blocks `start..start + entries`.
fn field_to_range_toc(s: &mut Session, range: RangeToc, start: usize, entries: usize) -> Result<bool, CmdError> {
    if entries == 0 {
        return Ok(false);
    }
    let Some(end) = start.checked_add(entries) else { return Ok(false) };
    let Some(holder) = s.doc.body.get(start).and_then(|b| b.as_para()).filter(|p| p.len() == OBJ.len_utf8() && p.section.is_none()) else {
        return Ok(false);
    };
    let Some(InlineObject::Field { instr, locked, dirty, .. }) = holder.object_at(0) else { return Ok(false) };
    let open = InlineObject::FieldStart { instr: instr.clone(), locked: *locked, dirty: *dirty };
    let props = holder.props_of_char(0).clone();
    // The first entry the range was read with started a page: so does the new first entry.
    // Read through its style, as the closing paragraph's is.
    let breaks = s.doc.styles.resolve_para(&holder.props).page_break_before;
    // The end first: it leaves the blocks before it where they are.
    match range.tail {
        Some(mut tail) => {
            tail.insert_object(0, InlineObject::FieldEnd, &props)?;
            s.doc.insert_block(StoryRef::Body, &Path::top(end + 1), Block::Para(tail))?;
        }
        None => {
            let last = s.doc.para_mut(StoryRef::Body, &Path::top(end))?;
            last.insert_object(last.len(), InlineObject::FieldEnd, &props)?;
        }
    }
    // Unless its own style starts the page already.
    let breaks = breaks && !s.doc.para(StoryRef::Body, &Path::top(start + 1)).is_some_and(|p| s.doc.styles.resolve_para(&p.props).page_break_before);
    let first = s.doc.para_mut(StoryRef::Body, &Path::top(start + 1))?;
    first.insert_object(0, open, &props)?;
    if breaks {
        first.props.page_break_before = Some(true);
    }
    s.doc.remove_block(StoryRef::Body, &Path::top(start))?;
    s.clamp_selection();
    Ok(true)
}

/// The first body block that goes with a range TOC filling its paragraphs from block `i`: what
/// [`range_toc_to_field`] takes above it, and [`remove_toc`] with the engine's TOC. A TOC heading
/// right above goes with the table; so does the blank paragraph a writer leaves where the field
/// was, and a TOC heading of its own above that one. Nothing further up does.
fn range_toc_top(s: &Session, i: usize) -> usize {
    let para = |j: usize| s.doc.body.get(j).and_then(|b| b.as_para());
    let Some((prev, p)) = i.checked_sub(1).and_then(|j| Some((j, para(j)?))) else { return i };
    if p.is_empty() && p.objects.is_empty() {
        let title = |t: &Paragraph| t.props.style.as_deref() == Some("TOCHeading") && t.section.is_none() && toc_field(t).is_none();
        return prev.checked_sub(1).filter(|j| para(*j).is_some_and(title)).unwrap_or(prev);
    }
    if p.props.style.as_deref() == Some("TOCHeading") { prev } else { i }
}

/// What Remove Table of Contents says when it refuses a range TOC under Track Changes.
const TRACKED_REMOVAL_REFUSED: &str = "The table of contents can't be removed while Track Changes is on: its removal can't be recorded as a tracked change. Nothing was changed. Turn off Track Changes to remove it.";

/// Removes the TOC held as a range field (the one [`range_toc_to_field`] converts), and returns
/// whether there was one. Only what is between the field's markers goes: text before its start
/// in the first paragraph and after its end in the last is the document's, and so is a paragraph
/// after the end that merely has an entry's style. A range that fills its paragraphs goes as the
/// engine's TOC does, with the paragraph it leaves empty and a TOC heading above it.
///
/// The paragraph the field ends in is the document's too (its mark is after the end). When the
/// range takes the whole first paragraph, what is left has the closing paragraph's formatting,
/// not an entry's; and a closing paragraph that starts a page stays, emptied, so the text below
/// stays on its page. A content control with one marker in the TOC and one outside keeps both:
/// then no paragraph is removed whole. A control that can't be edited refuses the command, as
/// it refuses Delete: what is checked is what goes, the blocks above the range included
/// ([`range_toc_top`]), and no heading further up goes with it. So does a control that can't be
/// deleted, kept on a table among the entries, or on its rows or cells: it would go with the
/// table. And so does a control that the table going would leave with one end (one that opens on
/// the table and closes in a paragraph, or the other way): nothing is removed then.
///
/// A section break is the document's where it is on a mark the TOC doesn't hold: the closing
/// paragraph's stays, once, on that paragraph emptied, and so does one on a paragraph above that
/// goes with the table (but the blank one under a TOC heading, [`title_above_break`]). A break
/// among the entries goes with them, as when they are selected and deleted.
///
/// Under Track Changes the command is refused, before anything changes, and the error says why
/// and that the document is as it was. The removal can't be recorded there as a change that is
/// safe to review: Accept and Reject on a selection resolve the part of a change that is
/// selected, in one paragraph as well, and part of the deletion of a range field takes one of its
/// markers and leaves the other. It is never removed untracked instead: a reviewer would not see
/// that the table went.
pub(super) fn remove_range_toc(s: &mut Session) -> Result<bool, CmdError> {
    let Some(r) = s.doc.field_ranges(StoryRef::Body).into_iter().find(|r| convertible_toc_range(s, r)) else {
        return Ok(false);
    };
    let Some(after_end) = r.end.off.checked_add(OBJ.len_utf8()) else { return Ok(false) };
    let end = Pos { off: after_end, ..r.end.clone() };
    if s.doc.settings.track_changes {
        return Err(CmdError::Failed(TRACKED_REMOVAL_REFUSED.into()));
    }
    let closing = closing_paragraph(s, &r);
    let fills = r.start.off == 0 && s.doc.para_at(&r.end).is_some_and(|p| after_end >= p.len());
    // Whole paragraphs go when the range fills its own: from `top`, with what is above it.
    let first = r.start.path.last();
    let top = range_toc_top(s, first);
    let from = Pos { story: StoryRef::Body, path: Path::top(top), off: 0 };
    let whole = fills && !control_straddles(s, &r.start, &end) && !control_straddles(s, &from, &end);
    // The check is of what the chosen way deletes, before anything changes.
    let checked = if whole { &from } else { &r.start };
    crate::cmd::controls::check_delete(s, checked, &end)?;
    crate::cmd::controls::check_delete_wraps(s, checked, &end, true)?;
    let balanced = !s.doc.has_unbalanced_controls();
    // The paragraphs of the range become one, at block `first`: what is left of the first, then
    // of the closing one, with the closing one's section break.
    let at = s.doc.delete_range(&r.start, &end)?;
    // A control with one end on a table among the entries and the other in a paragraph, or on
    // another table, lost the first with that table. The command fails, and the session puts the
    // document back as it was.
    if balanced && s.doc.has_unbalanced_controls() {
        let msg = "This table of contents can't be removed: a content control on a table in it would lose one of its ends.";
        s.status = msg.to_string();
        return Err(CmdError::Failed(msg.to_string()));
    }
    // Nothing is left in that paragraph but a control marker the deletion kept, if any: then it
    // stays as it is.
    if whole && s.doc.para_at(&at).is_some_and(|p| p.is_empty() && p.objects.is_empty()) {
        // The closing paragraph stays, emptied, when it ends a section or starts a page: both
        // are the document's. With its own formatting when it held nothing but the field's end;
        // a last entry's would have it taken for an entry, and removed at the next update.
        let bare = closing.filter(|c| c.bare);
        let starts_page = bare.as_ref().is_some_and(|c| c.breaks);
        let left = s.doc.para_mut(StoryRef::Body, &Path::top(first))?;
        let section = left.section.take();
        if section.is_some() || starts_page {
            let (props, mark) = bare.map(|c| (c.props, c.mark)).unwrap_or_default();
            *left = Paragraph { props, mark, section, ..Paragraph::new() };
        } else {
            s.doc.remove_block(StoryRef::Body, &Path::top(first))?;
        }
        // What goes above it: a paragraph that ends a section stays, emptied, with its break,
        // unless it is the blank one under the table's own heading.
        let under_title = top.checked_add(2) == Some(first);
        for i in (top..first).rev() {
            let p = s.doc.para_mut(StoryRef::Body, &Path::top(i))?;
            if p.section.is_some() && !under_title {
                *p = Paragraph { section: p.section.take(), ..Paragraph::new() };
            } else {
                s.doc.remove_block(StoryRef::Body, &Path::top(i))?;
            }
        }
    } else if let Some(c) = closing {
        // The join kept the first paragraph's formatting. Nothing of that paragraph is left
        // when the field opened it; otherwise the two stay apart at a page break.
        let rest = if r.start.off == 0 {
            Some(at.path)
        } else if c.breaks {
            Some(s.doc.split_paragraph(&at)?.path)
        } else {
            None
        };
        if let Some(path) = rest {
            let p = s.doc.para_mut(StoryRef::Body, &path)?;
            p.props = c.props;
            p.mark = c.mark;
            p.touch();
        }
    }
    s.clamp_selection();
    Ok(true)
}

/// The page number `page` in place of `old` in the entry at body block `i`, where
/// [`regenerate_toc`] wrote it: the result of the entry's `PAGEREF` field, or the text at its
/// end (before the end of a range field closing in that entry).
fn renumber_entry(s: &mut Session, i: usize, old: &str, page: &str) -> Result<(), CmdError> {
    if old == page {
        return Ok(());
    }
    let p = s.doc.para_mut(StoryRef::Body, &Path::top(i))?;
    if let Some(result) = p.objects.iter_mut().find_map(|o| match o {
        InlineObject::Field { instr, result, .. } if FieldCode::parse(instr).name == "PAGEREF" => Some(result),
        _ => None,
    }) {
        *result = page.to_string();
        p.touch();
        return Ok(());
    }
    let closed = p.len().checked_sub(OBJ.len_utf8()).is_some_and(|off| matches!(p.object_at(off), Some(InlineObject::FieldEnd)));
    let to = p.len() - if closed { OBJ.len_utf8() } else { 0 };
    let Some(from) = to.checked_sub(old.len()).filter(|from| p.text.get(*from..to) == Some(old)) else { return Ok(()) };
    let props = p.props_of_char(from).clone();
    p.delete(from, to)?;
    p.insert_text(from, page, &props)?;
    Ok(())
}

/// The TOC field instruction in `p` (not a table of figures).
fn toc_field(p: &Paragraph) -> Option<String> {
    p.objects.iter().find_map(|o| match o {
        InlineObject::Field { instr, .. } => {
            let f = FieldCode::parse(instr);
            (f.name == "TOC" && !f.is_table_of_figures()).then(|| instr.clone())
        }
        _ => None,
    })
}

/// The first cached number-separator tab formatting at each TOC level.
pub(super) fn cached_toc_tabs(s: &Session) -> Vec<(String, Vec<TabStop>)> {
    let span = toc_range(s).map(|(start, end)| (start.saturating_add(1), end)).or_else(|| {
        s.doc.field_ranges(StoryRef::Body).into_iter().find_map(|r| {
            let f = FieldCode::parse(&r.instr);
            (r.depth == 0 && !r.locked && r.start.path.depth() == 0 && r.end.path.depth() == 0 && f.name == "TOC" && !f.is_table_of_figures())
                .then_some((r.start.path.last(), r.end.path.last()))
        })
    });
    let Some(blocks) = span.and_then(|(start, end)| s.doc.body.get(start..=end)) else { return Vec::new() };
    let mut tabs: Vec<(String, Vec<TabStop>)> = Vec::new();
    for p in blocks.iter().filter_map(|b| b.as_para()) {
        let Some(style) = &p.props.style else { continue };
        let Some(direct) = &p.props.tabs else { continue };
        if !direct.iter().any(|t| matches!(t.align, TabAlign::Left | TabAlign::Center | TabAlign::Decimal)) {
            continue;
        }
        if !style.starts_with("TOC") || style == "TOCHeading" || tabs.iter().any(|(id, _)| id == style) {
            continue;
        }
        tabs.push((style.clone(), direct.clone()));
    }
    tabs
}

pub(super) fn insert_toc(s: &mut Session, v: &Value) -> CmdResult {
    let title = checked_title(v)?.unwrap_or("Contents").to_string();
    // Only a refresh can run with tracking. Insertion and replacement change whole
    // paragraphs and bookmarks that Reject All cannot restore. Refuse replacement
    // before converting any imported range field, and insertion before deleting text.
    let replace = v.as_object().is_some_and(|m| !m.is_empty());
    let untracked = || CmdError::Disabled("Inserting or replacing a table of contents is unavailable while Track Changes is on".into());
    if replace && s.doc.settings.track_changes {
        return Err(untracked());
    }
    let tabs = cached_toc_tabs(s);
    // `{}` updates the table there, a range TOC as itself.
    if !replace && (toc_range(s).is_some() || s.doc.field_ranges(StoryRef::Body).iter().any(|r| convertible_toc_range(s, r))) {
        regenerate_toc(s, None, &tabs)?;
        return sel_result(s);
    }
    range_toc_to_field(s)?;
    // Replacing a table puts the new one where the old one was, in place of an empty paragraph.
    let mut placeholder = false;
    let at = match toc_range(s) {
        // Settings replace it where it is.
        // Word's table with its title above a section break (entries in columns): replacing it
        // keeps that layout, as Word's Insert Table of Contents does (#4041). The title stays
        // above the break (retitled when a title is given), the field takes the new settings in
        // its paragraph ending the title's section, and the new entries follow in their columns.
        Some((start, _)) if title_above_break(s, start).is_some() => {
            replace_toc_above_break(s, v, start, &tabs)?;
            caret_after_toc(s)?;
            return sel_result(s);
        }
        Some((start, end)) => {
            let start = remove_toc(s, start, end)?;
            s.doc.insert_block(StoryRef::Body, &Path::top(start), Block::Para(Paragraph::new()))?;
            placeholder = true;
            s.sel = Selection::caret(Pos { story: StoryRef::Body, path: Path::top(start), off: 0 });
            s.sel.focus.clone()
        }
        None if s.doc.settings.track_changes => return Err(untracked()),
        None => delete_selection(s)?,
    };
    if at.story != StoryRef::Body || at.path.depth() > 0 {
        return Err(CmdError::Failed("a table of contents goes in the main text".into()));
    }
    // Title paragraph carrying the TOC field marker.
    crate::cmd::para::ensure_builtin_style(s, "TOCHeading");
    let mut head = Paragraph::with_text(&title, CharProps::default()).styled("TOCHeading");
    head.insert_object(
        head.len(),
        InlineObject::Field { instr: toc_instr(v), result: String::new(), locked: false, dirty: false, code: false, form: String::new() },
        &CharProps::default(),
    )?;
    let i = if s.doc.para_at(&at).is_some_and(|p| p.is_empty()) {
        if placeholder {
            s.doc.remove_block(StoryRef::Body, &at.path)?;
        }
        at.path.last()
    } else if at.off == 0 {
        at.path.last()
    } else {
        s.doc.split_paragraph(&at)?.path.last()
    };
    s.doc.insert_block(StoryRef::Body, &Path::top(i), Block::Para(head))?;
    let leader = leader(p::str(v, "tabLeader").unwrap_or("dot"));
    regenerate_toc(s, Some(leader), &tabs)?;
    caret_after_toc(s)?;
    sel_result(s)
}

/// Like Word, the caret lands in the paragraph right after the table, ready to keep typing — not
/// inside the table's own title or entries, where typing (or Enter) would corrupt them. When a
/// table (or nothing) follows, or another generated list's title/field paragraph starts there, a
/// paragraph is added first, and the entries are rebuilt so their page numbers count it.
fn caret_after_toc(s: &mut Session) -> Result<(), CmdError> {
    if let Some((_, end)) = toc_range(s) {
        let after = end + 1;
        let next = s.doc.body.get(after);
        let starts_list = next.and_then(|b| b.as_para()).is_some_and(crate::cmd::citations::starts_generated_list)
            || crate::cmd::citations::wrapped_list(s, after).is_some();
        if starts_list || !next.is_some_and(|b| b.as_para().is_some()) {
            s.doc.insert_block(StoryRef::Body, &Path::top(after), Block::Para(Paragraph::new()))?;
            // Rebuilt as they now are (their leader and tabs), only the page numbers can change.
            let tabs = cached_toc_tabs(s);
            regenerate_toc(s, None, &tabs)?;
        }
        if let Some((_, end)) = toc_range(s) {
            // Past the markers the paragraph starts with (a heading's `_Toc` bookmark, which its
            // entry links to): Delete there takes the first character, not the bookmark.
            let off = s.doc.body.get(end + 1).and_then(|b| b.as_para()).map_or(0, |p| {
                let mut off = 0;
                for (at, o) in p.objects_with_offsets() {
                    if at != off || !o.is_marker() {
                        break;
                    }
                    off += OBJ.len_utf8();
                }
                off
            });
            s.sel = Selection::caret(Pos { story: StoryRef::Body, path: Path::top(end + 1), off });
        }
    }
    s.clamp_selection();
    Ok(())
}

/// Replaces a TOC whose title sits above the section break its field's paragraph ends
/// (`title_above_break`): the field takes `v`'s settings, the title `v`'s `title` if one is given
/// (otherwise it is kept, as Word's Insert Table of Contents keeps it), and the entries are rebuilt.
fn replace_toc_above_break(s: &mut Session, v: &Value, start: usize, tabs: &[(String, Vec<TabStop>)]) -> Result<(), CmdError> {
    let new_title = checked_title(v)?;
    let instr = toc_instr(v);
    let field = s.doc.para_mut(StoryRef::Body, &Path::top(start))?;
    for o in &mut field.objects {
        if let InlineObject::Field { instr: old, result, dirty, .. } = o {
            let f = FieldCode::parse(old);
            if f.name == "TOC" && !f.is_table_of_figures() {
                old.clone_from(&instr);
                result.clear();
                *dirty = false;
            }
        }
    }
    field.touch();
    if let (Some(title), Some(i)) = (new_title, start.checked_sub(1)) {
        let old = s.doc.para_mut(StoryRef::Body, &Path::top(i))?;
        let mut head = Paragraph::with_text(title, old.props_of_char(0).clone());
        head.props = old.props.clone();
        head.mark = old.mark.clone();
        *old = head;
    }
    let leader = leader(p::str(v, "tabLeader").unwrap_or("dot"));
    regenerate_toc(s, Some(leader), tabs)?;
    s.clamp_selection();
    Ok(())
}

/// A hidden `_Toc` bookmark around the heading at body block `i` (after its leading page breaks),
/// reusing one already there; its name.
pub(crate) fn toc_bookmark(s: &mut Session, i: usize, lead: usize) -> Result<String, CmdError> {
    bookmark_heading(s, &Path::top(i), lead)
}

fn bookmark_heading(s: &mut Session, path: &Path, lead: usize) -> Result<String, CmdError> {
    const MARK: usize = wordcraft_doc::para::OBJ.len_utf8();
    let para = s.doc.para(StoryRef::Body, path).ok_or_else(|| CmdError::Failed("heading is gone".into()))?;
    // Other marks (a cross-reference's `_Ref`, a comment) may come before the `_Toc` one.
    // A PAGEREF reads the page where the bookmark starts, so skip marks before the break.
    let old = crate::cmd::citations::start_marks(para).find_map(|(off, o)| match o {
        InlineObject::BookmarkStart { name } if off >= lead && name.starts_with("_Toc") => Some(name.clone()),
        _ => None,
    });
    if let Some(name) = old {
        return Ok(name);
    }
    let next =
        s.doc.bookmarks().iter().filter_map(|(n, _)| n.strip_prefix("_Toc").and_then(|d| d.parse::<u64>().ok())).max().unwrap_or(0).saturating_add(1);
    let name = format!("_Toc{next:09}");
    let end = para.len();
    let props = CharProps::default();
    let pos = |off| Pos { story: StoryRef::Body, path: path.clone(), off };
    s.doc.insert_object(&pos(end), InlineObject::BookmarkEnd { name: name.clone() }, &props)?;
    s.doc.insert_object(&pos(lead), InlineObject::BookmarkStart { name: name.clone() }, &props)?;
    // The caret in that paragraph stays on the same text.
    let shift = |p: &mut Pos| {
        if p.story == StoryRef::Body && &p.path == path {
            if p.off > end {
                p.off = p.off.saturating_add(2 * MARK);
            } else if p.off >= lead && p.off > 0 {
                p.off = p.off.saturating_add(MARK);
            }
        }
    };
    shift(&mut s.sel.anchor);
    shift(&mut s.sel.focus);
    Ok(name)
}

/// Regenerate the TOC entries with page numbers (two layout passes: entries change pagination).
pub fn update_toc(s: &mut Session) -> Result<(), CmdError> {
    let tabs = cached_toc_tabs(s);
    regenerate_toc(s, None, &tabs)
}

/// Rebuild the entries the TOC field's switches ask for. The tab leader is `leader`, or the one
/// the entries had (Word keeps it in the entries' tab stops, not in the field).
fn regenerate_toc(s: &mut Session, leader: Option<TabLeader>, tabs: &[(String, Vec<TabStop>)]) -> Result<(), CmdError> {
    let mut range = range_toc_to_field(s)?;
    let Some((start, end)) = toc_range(s) else { return Ok(()) };
    let Some(instr) = s.doc.body.get(start).and_then(|b| b.as_para()).and_then(toc_field) else { return Ok(()) };
    // A TOC field imported with an inline placeholder/cached result must have its result cleared so
    // that the engine's TOC shape matches `toc_span` and the DOCX writer spans the field across entries.
    if let Ok(p) = s.doc.para_mut(StoryRef::Body, &Path::top(start)) {
        for o in &mut p.objects {
            if let InlineObject::Field { instr, result, .. } = o {
                let f = FieldCode::parse(instr);
                if f.name == "TOC" && !f.is_table_of_figures() {
                    result.clear();
                }
            }
        }
        p.touch();
    }
    let f = FieldCode::parse(&instr);
    // The page numbers' leader, from the first entry with a right stop: a level without page
    // numbers (`\n`) ends with its number's left stop instead.
    let leader = leader.unwrap_or_else(|| {
        (start + 1..=end)
            .filter_map(|i| s.doc.body.get(i)?.as_para())
            .find_map(|p| p.props.tabs.as_ref()?.iter().rev().find(|t| matches!(t.align, TabAlign::Right)).map(|t| t.leader))
            .unwrap_or(TabLeader::Dot)
    });
    for i in (start + 1..=end).rev() {
        s.doc.remove_block(StoryRef::Body, &Path::top(i))?;
    }
    // The column width of the TOC's own section, not the caret's: after Select All the caret sits
    // at the end of the document, possibly in a wider (landscape) section. In columns, the first
    // column's, as Word does (#3889); after a field paragraph ending a section, the next section's.
    let after_break = s.doc.body.get(start).and_then(|b| b.as_para()).is_some_and(|p| p.section.is_some());
    let section = s.doc.section_index_of(start + usize::from(after_break));
    let column = |x: &wordcraft_doc::SectionProps| x.column_boxes().first().map_or(x.text_width(), |(_, w)| *w);
    let width = s.doc.sections().get(section).map_or_else(|| column(&crate::cmd::page::sect(s)), |(_, x)| column(x));
    let entries = toc_entries(s, &f);
    for level in entries.iter().map(|e| e.level + 1).collect::<std::collections::BTreeSet<_>>() {
        crate::cmd::para::ensure_builtin_style(s, &format!("TOC{level}"));
    }
    let links: Vec<Option<String>> = if f.has('h') {
        let mut v = Vec::new();
        for e in &entries {
            // TC fields link to their paragraph's start.
            let lead = leading_breaks(&s.doc, &Pos::new(StoryRef::Body, e.path.clone(), 0));
            v.push(Some(format!("#{}", bookmark_heading(s, &e.path, lead)?)));
        }
        v
    } else {
        vec![None; entries.len()]
    };
    let no_pages = f.has('n').then(|| f.arg('n').and_then(level_range).unwrap_or((1, 9)));
    let sep = f.arg('p').map(str::to_string).unwrap_or_else(|| "\t".into());
    let formats = page_formats(s);
    let blocks = s.doc.body.len();
    // Pass 0's numbers, which pass 1 replaces in place in a range.
    let mut pages: Vec<String> = Vec::new();
    let mut ranged = false;
    for pass in 0..2 {
        // A range TOC is a range again before pass 1, which numbers it as it will stay: the
        // field's own paragraph gone and the one closing the range back, which moves the
        // headings below when it starts a page.
        if pass == 1
            && let Some(range) = range.take()
        {
            ranged = field_to_range_toc(s, range, start, entries.len())?;
        }
        // Pass 1 lays out with the entries in place, so headings below the TOC sit further down
        // (by `entries.len()` blocks in the engine's TOC) and their pages account for the TOC's
        // own length.
        s.touch();
        let l = s.page_layout();
        let shift = s.doc.body.len().saturating_sub(blocks);
        if pass == 1 && !ranged {
            // Replace the page numbers now that the entries exist.
            for _ in 0..entries.len() {
                s.doc.remove_block(StoryRef::Body, &Path::top(start + 1))?;
            }
        }
        for (k, e) in entries.iter().enumerate() {
            let mut target = e.path.clone();
            if let Some(top) = target.0.first_mut()
                && (*top as usize) > start
            {
                *top = top.saturating_add(u32::try_from(shift).unwrap_or(u32::MAX));
            }
            let page = page_at(&l, &formats, &Pos { story: StoryRef::Body, path: target, off: e.lead })
                .map_or_else(|| "1".into(), |(_, n, fmt)| page_text(n, fmt));
            let show_page = no_pages.is_none_or(|(a, b)| !(a..=b).contains(&(e.level + 1)));
            if ranged {
                if let Some(old) = pages.get(k).filter(|_| show_page) {
                    renumber_entry(s, start + k, old, &page)?;
                }
                continue;
            }
            let link = links.get(k).cloned().flatten();
            // With a bookmark to point at, the page number is a `PAGEREF` field, as Word writes
            // it, so updating it in Word follows the heading to its new page.
            let pageref = link.as_deref().and_then(|l| l.strip_prefix('#')).filter(|_| show_page).map(|b| format!("PAGEREF {b} \\h"));
            let text = match (show_page, &pageref) {
                (true, None) => format!("{}{sep}{page}", e.text),
                (true, Some(_)) => format!("{}{sep}", e.text),
                (false, _) => e.text.clone(),
            };
            let props = CharProps { link, ..Default::default() };
            let mut para = Paragraph::with_text(&text, props.clone()).styled(&format!("TOC{}", e.level + 1));
            if let Some(instr) = pageref {
                let field = InlineObject::Field { instr, result: page.clone(), locked: false, dirty: false, code: false, form: String::new() };
                para.insert_object(para.len(), field, &props)?;
            }
            para.mark = CharProps::default();
            if e.text.contains('\t') {
                let cached = tabs.iter().find(|(style, _)| Some(style) == para.props.style.as_ref()).map(|(_, tabs)| tabs.clone());
                para.props.tabs = number_tab(s, &para.props, cached.as_deref().unwrap_or_default(), &e.text, width - 0.5).or(cached);
            }
            if show_page && sep.contains('\t') {
                let right = TabStop { pos: width - 0.5, align: TabAlign::Right, leader };
                para.props.tabs = Some(entry_tabs(s, &para.props, &e.text, right));
            }
            s.doc.insert_block(StoryRef::Body, &Path::top(start + 1 + k), Block::Para(para))?;
            if pass == 0 {
                pages.push(page);
            }
        }
    }
    s.touch();
    Ok(())
}

/// The tab stops of a numbered entry (`1.1<tab>Title`) whose number's tab has no stop to go to
/// before the page-number stop at `limit`, neither in `direct` (the cached entry's stops) nor in
/// its style, nor a hanging indent past the number: `direct` and a left stop 11 pt past the
/// number. Without one the title goes to the page-number stop and the page number wraps
/// (#4185). The 11 pt is
/// measured from a Word-written TOC (a bench fixture): its 50 numbered level-2 entries have a
/// left stop at indent + number width + 220 twips, one per number width ("4.1" and "4.10" each
/// get their own), with the number in 10 pt Arial, so the gap is not an em of the number's font.
fn number_tab(s: &Session, props: &wordcraft_doc::ParaProps, direct: &[TabStop], text: &str, limit: f32) -> Option<Vec<TabStop>> {
    // Resolved with `direct`, as layout resolves the entry: a direct stop (a Clear too) replaces
    // the style's stop at its place, and Clear stops are gone.
    let para = wordcraft_doc::ParaProps { style: props.style.clone(), tabs: Some(direct.to_vec()), ..Default::default() };
    let style = s.doc.styles.resolve_para(&para);
    let number = text.split('\t').next()?;
    let c = s.doc.styles.resolve_char(props.style.as_deref(), &CharProps::default());
    let face = wordcraft_fonts::word::resolve(&c.font, c.bold, c.italic).face;
    // As layout measures it: kerned only when the run's kerning covers its size, advances at the
    // character scale, plus the character spacing after every character.
    let kern_off = [wordcraft_fonts::feature_value(b"kern", 0)];
    let features = if c.kerned() { &[][..] } else { &kern_off[..] };
    let k = c.size / face.upem.max(1.0) as f32 * c.scale / 100.0;
    let advances: f32 = wordcraft_fonts::shape(&face, number, features, |c| c).iter().map(|g| g.x_advance as f32 * k).sum();
    let spacing = c.spacing * wordcraft_doc::cluster::cluster_starts(number).len() as f32;
    let end = style.indent_left + style.indent_first + advances + spacing;
    let usable = |t: &TabStop| matches!(t.align, TabAlign::Left | TabAlign::Center | TabAlign::Decimal) && t.pos > end && t.pos < limit;
    // A hanging indent's implicit stop serves while the number ends before it.
    let hanging = (style.indent_first < 0.0).then_some(TabStop { pos: style.indent_left, align: TabAlign::Left, leader: TabLeader::None });
    if style.tabs.iter().chain(&hanging).any(usable) {
        return None;
    }
    let mut tabs = direct.to_vec();
    tabs.push(TabStop { pos: end + 11.0, align: TabAlign::Left, leader: TabLeader::None });
    Some(tabs)
}

/// The tab stops of a TOC entry: the right-aligned stop for its page number, and, when the
/// entry text itself has no tab, Clear stops for the left, centre and decimal stops its style
/// sets before that. Those stops are for a number set off by a tab (`1.1<tab>Title`); with the
/// number set off by a space, or no number, a short entry's page tab would stop at one of them
/// (without the leader), and so would the tab on the last line of an entry that wraps.
fn entry_tabs(s: &Session, props: &wordcraft_doc::ParaProps, text: &str, right: TabStop) -> Vec<TabStop> {
    let mut tabs = props.tabs.clone().unwrap_or_default();
    tabs.retain(|t| t.pos < right.pos - 0.5 && !matches!(t.align, TabAlign::Right | TabAlign::Bar));
    if !text.contains('\t') {
        let style = s.doc.styles.resolve_para(&wordcraft_doc::ParaProps { style: props.style.clone(), ..Default::default() });
        for t in style.tabs {
            if t.pos < right.pos - 0.5 && !matches!(t.align, TabAlign::Right | TabAlign::Bar) {
                tabs.push(TabStop { pos: t.pos, align: TabAlign::Clear, leader: TabLeader::None });
            }
        }
    }
    tabs.push(right);
    tabs
}
