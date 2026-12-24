use super::cross_refs::{caption_label, is_caption};
use super::render::entry;
use super::sources::bib_order;
use super::styles::style;
use super::{
    Block, CharProps, CmdError, CmdResult, Document, FieldCode, InlineObject, Paragraph, Path, Pos, Session, SortKey, StoryRef, TabAlign, TabLeader,
    TabStop, Value, delete_selection, heading_letter, p, sel_result, sort_key,
};
use crate::cmd::references::{page_at, page_formats, page_text};
use std::sync::Arc;
use wordcraft_doc::section::NumFormat;

/// The TOC field for `references.tableOfFigures` (ECMA-376 §17.16.5.68): `\c "<label>"` lists the
/// captions that label's SEQ field numbers, `\a "<label>"` lists them without their label and
/// number; `\h` turns entries into hyperlinks to their captions; `\n` leaves page numbers out
/// and `\p " "` puts them right after the text.
pub fn figures_instr(v: &Value) -> String {
    let label: String = p::str(v, "label").unwrap_or("Figure").chars().filter(|c| !matches!(c, '"' | '\\') && !c.is_control()).take(40).collect();
    let ident = seq_ident(&label);
    let ident = if ident.is_empty() { "Figure".to_string() } else { ident };
    let on = |k: &str| p::bool(v, k).unwrap_or(true);
    let mut s = format!("TOC \\{} \"{ident}\"", if on("includeLabel") { 'c' } else { 'a' });
    if on("hyperlinks") {
        s.push_str(" \\h");
    }
    if !on("pageNumbers") {
        s.push_str(" \\n");
    } else if !on("rightAlign") {
        s.push_str(" \\p \" \"");
    }
    s
}

/// The SEQ identifier of a caption label: Word joins a multi-word label with underscores.
fn seq_ident(label: &str) -> String {
    label.split_whitespace().collect::<Vec<_>>().join("_")
}

pub(super) fn table_of_figures(s: &mut Session, v: &Value) -> CmdResult {
    generated_list_with(s, &figures_instr(v), "", p::str(v, "tabLeader").map(crate::cmd::references::leader))?;
    sel_result(s)
}

/// Generated lists (BIBLIOGRAPHY, INDEX, table of figures, TOA): a heading paragraph holding
/// the field, then entry paragraphs marked with the "GeneratedEntry" style family.
pub(crate) fn generated_list(s: &mut Session, instr: &str, title: &str) -> Result<(), CmdError> {
    generated_list_with(s, instr, title, None)
}

/// [`generated_list`] whose entries take `leader`. The leader lives in the entries' tab stops (as
/// in a table of contents) and an update keeps the first entry's, so a placeholder entry carries
/// it through the rebuild, however the lists above it change.
fn generated_list_with(s: &mut Session, instr: &str, title: &str, leader: Option<TabLeader>) -> Result<(), CmdError> {
    let at = delete_selection(s)?;
    if at.story != StoryRef::Body || at.path.depth() > 0 {
        return Err(CmdError::Failed("lists go in the main text".into()));
    }
    let mut head = if title.is_empty() { Paragraph::new() } else { Paragraph::with_text(title, CharProps::default()).styled("Heading1") };
    let end = head.len();
    head.insert_object(
        end,
        InlineObject::Field { instr: instr.to_string(), result: String::new(), locked: false, dirty: false, code: false, form: String::new() },
        &CharProps::default(),
    )?;
    let i = if s.doc.para_at(&at).is_some_and(|p| p.is_empty()) { at.path.last() } else { s.doc.split_paragraph(&at)?.path.last() };
    s.doc.insert_block(StoryRef::Body, &Path::top(i), Block::Para(head))?;
    if let Some(leader) = leader {
        let mut seed = Paragraph::new().styled(ENTRY_STYLE);
        seed.props.tabs = Some(vec![TabStop { pos: 0.0, align: TabAlign::Right, leader }]);
        s.doc.insert_block(StoryRef::Body, &Path::top(i.saturating_add(1)), Block::Para(seed))?;
    }
    s.touch();
    update_generated(s)
}

/// Most paragraphs a list held as a field around its entries spans.
const MAX_WRAPPED: usize = 10_000;

/// A generated list (index, bibliography, table of figures or authorities) held as a complex
/// field that starts at body block `i` and runs over its entries: its field code and the block
/// it ends in. `None` for anything else (a TOC has its own update).
pub(in crate::cmd) fn wrapped_list(s: &Session, i: usize) -> Option<(String, usize, usize, usize)> {
    let p = s.doc.body.get(i)?.as_para()?;
    let (k, off, instr) = p.objects_with_offsets().enumerate().find_map(|(k, (off, o))| match o {
        InlineObject::FieldStart { instr, .. } => {
            let t = instr.trim_start();
            (t.starts_with("BIBLIOGRAPHY") || t.starts_with("INDEX") || t.starts_with("TOA") || figures_label(t).is_some())
                .then(|| (k, off, t.to_string()))
        }
        _ => None,
    })?;
    // Only when it starts the paragraph: text before it is the document's, not the list's.
    if !p.text.get(..off).is_some_and(|t| t.chars().all(|c| c.is_whitespace() || c == wordcraft_doc::para::OBJ)) {
        return None;
    }
    // Where it ends: the field end that closes it, nested fields counted from its own start (a
    // field before it in its paragraph, an empty `PAGE`…, closes before it and isn't it).
    let mut depth = 0usize;
    for (j, b) in s.doc.body.iter().enumerate().skip(i).take(MAX_WRAPPED) {
        let Some(q) = b.as_para() else { continue };
        for (at, o) in q.objects_with_offsets().skip(if j == i { k } else { 0 }) {
            match o {
                InlineObject::FieldStart { .. } => depth += 1,
                InlineObject::FieldEnd => {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        return Some((instr, off, j, at + wordcraft_doc::para::OBJ.len_utf8()));
                    }
                }
                _ => {}
            }
        }
    }
    None
}

pub(super) fn list_kind(p: &Paragraph) -> Option<String> {
    p.objects.iter().find_map(list_field)
}

/// The field code of `o` when it is a generated list's field.
fn list_field(o: &InlineObject) -> Option<String> {
    match o {
        InlineObject::Field { instr, .. } => {
            let t = instr.trim_start();
            (t.starts_with("BIBLIOGRAPHY") || t.starts_with("INDEX") || t.starts_with("TOA") || figures_label(t).is_some()).then(|| t.to_string())
        }
        _ => None,
    }
}

/// The caption label (SEQ identifier) a table-of-figures field lists, `\c` or `\a`.
fn figures_label(instr: &str) -> Option<String> {
    let f = FieldCode::parse(instr);
    if !f.is_table_of_figures() {
        return None;
    }
    Some(f.arg('c').or_else(|| f.arg('a')).map_or_else(|| "Figure".to_string(), seq_ident))
}

/// Whether `p` is a caption numbered by SEQ identifier `ident` (any case, as Word matches it). A
/// caption typed by hand, without a SEQ field, goes by its label.
fn captioned_as(doc: &Document, p: &Paragraph, ident: &str) -> bool {
    if !is_caption(doc, p) {
        return false;
    }
    let seq = p.objects.iter().find_map(|o| match o {
        InlineObject::Field { instr, .. } => Some(FieldCode::parse(instr)).filter(|f| f.name == "SEQ"),
        _ => None,
    });
    match seq {
        Some(f) => f.args.first().is_some_and(|id| id.eq_ignore_ascii_case(ident)),
        None => caption_label(p, &p.plain_text()).is_some_and(|l| seq_ident(&l).eq_ignore_ascii_case(ident)),
    }
}

/// A caption's text without its label and number (`\a`): what follows its SEQ field, or for a
/// caption typed by hand what follows the label and the number, less the separator.
fn caption_body(p: &Paragraph, label: &str) -> String {
    let seq_end = p.object_offsets().into_iter().find_map(|o| match p.object_at(o) {
        Some(InlineObject::Field { instr, .. }) if FieldCode::parse(instr).name == "SEQ" => Some(o + wordcraft_doc::para::OBJ.len_utf8()),
        _ => None,
    });
    let rest = match seq_end {
        Some(end) => {
            let mut k = 0;
            let mut rest = String::new();
            for (at, c) in p.text.char_indices() {
                if c == wordcraft_doc::para::OBJ {
                    if at >= end
                        && let Some(o) = p.objects.get(k)
                    {
                        rest.push_str(o.plain_text());
                    }
                    k += 1;
                } else if at >= end {
                    rest.push(c);
                }
            }
            rest
        }
        None => {
            let text = p.plain_text();
            // The label in any case, as captions are matched (ASCII case keeps the byte length).
            let start = text.trim_start();
            let after = start
                .get(..label.len())
                .filter(|head| head.eq_ignore_ascii_case(label))
                .and_then(|_| start.get(label.len()..))
                .unwrap_or(&text)
                .trim_start();
            // The number: the word after the label, when it starts with a digit.
            match after.find(char::is_whitespace) {
                Some(n) if after.starts_with(|c: char| c.is_ascii_digit()) => after[n..].to_string(),
                _ if after.starts_with(|c: char| c.is_ascii_digit()) => String::new(),
                _ => after.to_string(),
            }
        }
    };
    rest.trim_start_matches(|c: char| c.is_whitespace() || matches!(c, ':' | '.' | '-' | '\u{2013}' | '\u{2014}')).trim_end().to_string()
}

pub(super) const ENTRY_STYLE: &str = "ListEntry";

/// A result paragraph can share its style with a field header split out of an imported list.
pub(in crate::cmd) fn is_list_entry(p: &Paragraph) -> bool {
    p.props.style.as_deref() == Some(ENTRY_STYLE) && list_kind(p).is_none()
}

/// Rebuild every generated list.
pub fn update_generated(s: &mut Session) -> Result<(), CmdError> {
    let mut i = 0;
    let mut relocated_index_leader = None;
    let mut relocated_wrapped_sel: Option<(u64, Option<(usize, usize)>, Option<(usize, usize)>)> = None;
    while i < s.doc.body.len() {
        // A list held as a field around its entries (as Word and ODT files hold them): made the
        // field's own paragraph, as WordCraft inserts one, its old entries rebuilt below.
        // What follows its closing field end, and its first paragraph's properties and section
        // break, are the document's and stay.
        // (The field it is made: what comes before it in its paragraph may hold other fields.)
        let mut converted = None;
        let mut index_leader = None;
        let mut wrapped_anchor = None;
        let mut wrapped_focus = None;
        if let Some((instr, start, last, end)) = wrapped_list(s, i) {
            if instr.starts_with("INDEX") {
                index_leader = crate::cmd::index::wrapped_entry_leader(s, i, start, last, end);
            }
            wrapped_anchor = save_wrapped_entry_pos(&s.sel.anchor, i, start, last, end);
            wrapped_focus = save_wrapped_entry_pos(&s.sel.focus, i, start, last, end);
            // The entries between its first and last paragraphs go.
            for _ in i.saturating_add(1)..last {
                s.doc.remove_block(StoryRef::Body, &Path::top(i + 1))?;
                shift_sel_body_block(s, i + 1, -1);
            }
            // Its first paragraph keeps what comes before the field (bookmarks, other fields)
            // and the field; its last (or, ending in its first, the
            // same) loses what is up to and through the field end, and goes when nothing is left
            // of it and it ends no section.
            let first_end = if last > i {
                move_past_field_end(s, i + 1, end, i + 1);
                let q = s.doc.para_mut(StoryRef::Body, &Path::top(i + 1))?;
                q.delete(0, end)?;
                if q.is_empty() && q.section.is_none() {
                    s.doc.remove_block(StoryRef::Body, &Path::top(i + 1))?;
                    shift_sel_body_block(s, i + 1, -1);
                }
                s.doc.para_mut(StoryRef::Body, &Path::top(i))?.len()
            } else {
                end
            };
            let p = s.doc.para_mut(StoryRef::Body, &Path::top(i))?;
            p.delete(start, first_end)?;
            converted = Some(instr.trim_start().to_string());
            p.insert_object(
                start,
                InlineObject::Field { instr, result: String::new(), locked: false, dirty: false, code: false, form: String::new() },
                &Default::default(),
            )?;
            // What followed the field end in its own paragraph comes after the list, in a
            // paragraph of its own that takes the section break.
            let field = start + wordcraft_doc::para::OBJ.len_utf8();
            if p.len() > field {
                let rest = p.split_off(field)?;
                s.doc.insert_block(StoryRef::Body, &Path::top(i + 1), Block::Para(rest))?;
                shift_sel_body_block(s, i + 1, 1);
                move_past_field_end(s, i, end, i + 1);
            }
            // Another list's field before it would be the paragraph's list on later updates (and
            // have its shown list cleared with this one's): the list gets a paragraph of its own,
            // after it, and each is rebuilt in its turn.
            let p = s.doc.para_mut(StoryRef::Body, &Path::top(i))?;
            if p.objects_with_offsets().any(|(off, o)| off < start && list_field(o).is_some()) {
                let list = p.split_off(start)?;
                // Rebuilding the preceding list can shift the new paragraph's block index.
                if let Some(leader) = index_leader.take() {
                    relocated_index_leader = Some((list.rev, leader));
                }
                if wrapped_anchor.is_some() || wrapped_focus.is_some() {
                    relocated_wrapped_sel = Some((list.rev, wrapped_anchor.take(), wrapped_focus.take()));
                }
                s.doc.insert_block(StoryRef::Body, &Path::top(i + 1), Block::Para(list))?;
                shift_sel_body_block(s, i + 1, 1);
                converted = None;
            }
            s.touch();
        }
        let kind = converted.or_else(|| s.doc.body.get(i).and_then(|b| b.as_para()).and_then(list_kind));
        let Some(kind) = kind else {
            i += 1;
            continue;
        };
        add_entry_style(s);
        let (relocated_anchor, relocated_focus) = s
            .doc
            .body
            .get(i)
            .and_then(|b| b.as_para())
            .and_then(|p| relocated_wrapped_sel.take_if(|(rev, _, _)| *rev == p.rev))
            .map_or((None, None), |(_, a, f)| (a, f));
        let (wrapped_anchor, wrapped_focus) = (wrapped_anchor.or(relocated_anchor), wrapped_focus.or(relocated_focus));
        if kind.starts_with("INDEX") {
            let index_leader = index_leader.or_else(|| {
                let rev = s.doc.body.get(i)?.as_para()?.rev;
                relocated_index_leader.take_if(|(relocated, _)| *relocated == rev).map(|(_, leader)| leader)
            });
            let count = crate::cmd::index::rebuild_from(s, i, index_leader, kind)?;
            restore_entry_pos(&s.doc, &mut s.sel.anchor, wrapped_anchor, i, count);
            restore_entry_pos(&s.doc, &mut s.sel.focus, wrapped_focus, i, count);
            i += 1;
            continue;
        }
        // A table of figures from Word can hold the list it saved as the field's result, in the
        // field's own paragraph: the rebuilt entries replace it, keeping its leader.
        let mut saved_leader = None;
        if figures_label(&kind).is_some()
            && let Ok(p) = s.doc.para_mut(StoryRef::Body, &Path::top(i))
        {
            let leader = p.props.tabs.as_ref().and_then(|t| t.last()).map(|t| t.leader);
            let mut cleared = false;
            for o in &mut p.objects {
                if let InlineObject::Field { instr, result, .. } = o
                    && !result.is_empty()
                    && figures_label(instr).is_some()
                {
                    result.clear();
                    cleared = true;
                }
            }
            if cleared {
                saved_leader = leader;
                p.touch();
            }
        }
        // Remove old entries, keeping their tab leader.
        let leader = s
            .doc
            .body
            .get(i + 1)
            .and_then(|b| b.as_para())
            .filter(|p| is_list_entry(p))
            .and_then(|p| p.props.tabs.as_ref()?.last().map(|t| t.leader))
            .or(saved_leader)
            .unwrap_or(TabLeader::Dot);
        let old_count = s.doc.body[i + 1..].iter().take_while(|b| b.as_para().is_some_and(is_list_entry)).count();
        let saved_anchor = wrapped_anchor.or_else(|| save_entry_pos(&s.sel.anchor, i, old_count));
        let saved_focus = wrapped_focus.or_else(|| save_entry_pos(&s.sel.focus, i, old_count));
        for _ in 0..old_count {
            s.doc.remove_block(StoryRef::Body, &Path::top(i + 1))?;
            shift_sel_body_block(s, i + 1, -1);
        }
        // The pages are read from the layout: one kept from before the entries went (a contents
        // table updated just before leaves one) has every caption that many blocks further on.
        s.touch();
        let new_count = if figures_label(&kind).is_some() {
            rebuild_figures(s, i, leader, &kind)?
        } else {
            let lines = entries_for(s, &kind);
            let count = lines.len();
            let width = crate::cmd::page::sect(s).text_width();
            for (k, (text, hanging)) in lines.into_iter().enumerate() {
                let mut para = Paragraph::with_text(&text, CharProps::default()).styled(ENTRY_STYLE);
                if hanging {
                    para.props.indent_left = Some(36.0);
                    para.props.indent_first = Some(-36.0);
                }
                if text.contains('\t') {
                    para.props.tabs = Some(vec![TabStop { pos: width - 0.5, align: TabAlign::Right, leader }]);
                }
                s.doc.insert_block(StoryRef::Body, &Path::top(i + 1 + k), Block::Para(para))?;
                shift_sel_body_block(s, i + 1 + k, 1);
            }
            count
        };
        restore_entry_pos(&s.doc, &mut s.sel.anchor, saved_anchor, i, new_count);
        restore_entry_pos(&s.doc, &mut s.sel.focus, saved_focus, i, new_count);
        s.touch();
        i += 1;
    }
    s.touch();
    Ok(())
}

/// Add the style generated list entries take, if the document doesn't have it yet. Only when a
/// list is there: a new style changes the formatting every paragraph is laid out with, so the
/// layout cache starts over (and the saved file would gain a style it doesn't use).
fn add_entry_style(s: &mut Session) {
    if s.doc.styles.get(ENTRY_STYLE).is_none() {
        Arc::make_mut(&mut s.doc.styles).upsert(wordcraft_doc::Style {
            id: ENTRY_STYLE.into(),
            name: "List Entry".into(),
            kind: wordcraft_doc::StyleKind::Paragraph,
            based_on: Some("Normal".into()),
            para: wordcraft_doc::ParaProps { space_after: Some(4.0), ..Default::default() },
            hidden: true,
            ..Default::default()
        });
    }
}

/// The page holding `pos`: its index in the layout (to order and deduplicate by) and its number
/// in its section's format (`ii`), as the list writes it. Page "1" (index 0) when no page holds it.
fn page_of(s: &mut Session, formats: &[NumFormat], pos: &Pos) -> (usize, String) {
    let l = s.page_layout();
    page_at(&l, formats, pos).map_or_else(|| (0, "1".into()), |(i, n, fmt)| (i, page_text(n, fmt)))
}

/// Shift `s.sel` when a top-level body block is inserted (`delta = 1`) or removed (`delta = -1`)
/// at `at`, so carets in paragraphs below keep their block path across list rebuilds.
pub(in crate::cmd) fn shift_sel_body_block(s: &mut Session, at: usize, delta: isize) {
    let shift = |p: &mut Pos| {
        if p.story == StoryRef::Body
            && let Some(top) = p.path.0.first_mut()
        {
            let idx = *top as usize;
            if (delta > 0 && idx >= at) || (delta < 0 && idx > at) {
                *top = u32::try_from(idx.saturating_add_signed(delta)).unwrap_or(u32::MAX);
            }
        }
    };
    shift(&mut s.sel.anchor);
    shift(&mut s.sel.focus);
}

/// Moves the selection's ends in body block `from` past byte `end`, where a wrapped list's field
/// ended, with the text there: it is now at the start of body block `to`.
fn move_past_field_end(s: &mut Session, from: usize, end: usize, to: usize) {
    for pos in [&mut s.sel.anchor, &mut s.sel.focus] {
        if pos.story == StoryRef::Body && pos.path == Path::top(from) && pos.off > end {
            *pos = Pos { story: StoryRef::Body, path: Path::top(to), off: pos.off - end };
        }
    }
}

/// If `pos` is inside the wrapped list entries spanning `first..=last` (between `start` and
/// `end`), returns `(entry_index, off)` so it can be restored after the wrapped list is rebuilt.
fn save_wrapped_entry_pos(pos: &Pos, first: usize, start: usize, last: usize, end: usize) -> Option<(usize, usize)> {
    if pos.story != StoryRef::Body {
        return None;
    }
    let idx = *pos.path.0.first()? as usize;
    let text_start = start + wordcraft_doc::para::OBJ.len_utf8();
    if idx == first && pos.off >= start && (last > first || pos.off <= end) {
        return Some((0, pos.off.saturating_sub(text_start)));
    }
    if last > first && idx > first && idx < last {
        return Some((idx - first, pos.off));
    }
    if last > first && idx == last && pos.off <= end {
        return Some((last - first, pos.off));
    }
    None
}

/// If `pos` is inside the contiguous list entries starting at `list_block + 1` (of length
/// `old_count`), returns `(entry_index, off)` so it can be restored after the rebuild.
pub(in crate::cmd) fn save_entry_pos(pos: &Pos, list_block: usize, old_count: usize) -> Option<(usize, usize)> {
    if pos.story == StoryRef::Body
        && let Some(&top) = pos.path.0.first()
    {
        let idx = top as usize;
        if idx > list_block && idx <= list_block + old_count {
            return Some((idx - (list_block + 1), pos.off));
        }
    }
    None
}

/// Restores a selection endpoint saved by `save_entry_pos` into the rebuilt list entries
/// (or the list field paragraph if `new_count == 0`), clamping both entry index and offset.
pub(in crate::cmd) fn restore_entry_pos(
    doc: &wordcraft_doc::Document,
    pos: &mut Pos,
    saved: Option<(usize, usize)>,
    list_block: usize,
    new_count: usize,
) {
    let Some((entry_idx, off)) = saved else { return };
    let target_idx = if new_count > 0 { list_block + 1 + entry_idx.min(new_count - 1) } else { list_block };
    let path = Path::top(target_idx);
    let clamped_off = doc.para(StoryRef::Body, &path).map_or(0, |p| p.text.floor_char_boundary(off.min(p.len())));
    *pos = Pos { story: StoryRef::Body, path, off: clamped_off };
}

/// Rebuilds a table of figures (`TOC \c` or `TOC \a`) at body block `list_block`.
/// When `\h` is set, bookmarks each caption with `_Toc…`, links the entry text to it, and writes
/// a `PAGEREF … \h` page-number field using two layout passes so entries below update accurately.
fn rebuild_figures(s: &mut Session, list_block: usize, leader: TabLeader, kind: &str) -> Result<usize, CmdError> {
    let Some(ident) = figures_label(kind) else { return Ok(0) };
    let f = FieldCode::parse(kind);
    let bare = f.has('a');
    let label_text = ident.replace('_', " ");
    let mut entries: Vec<(Path, String, usize)> = Vec::new();
    for path in s.doc.para_paths(StoryRef::Body) {
        let Some(p) = s.doc.para(StoryRef::Body, &path) else { continue };
        if captioned_as(&s.doc, p, &ident) {
            let raw = if bare { caption_body(p, &label_text) } else { p.plain_text() };
            let text = raw.replace(['\u{000C}', '\n', '\t'], " ").trim().to_string();
            if !text.is_empty() {
                let lead = super::leading_breaks(&s.doc, &Pos { story: StoryRef::Body, path: path.clone(), off: 0 });
                entries.push((path, text, lead));
            }
        }
    }
    if entries.is_empty() {
        return Ok(0);
    }
    let bookmarks: Vec<Option<String>> = if f.has('h') {
        let mut out = Vec::with_capacity(entries.len());
        for (path, _, lead) in &entries {
            out.push(Some(crate::cmd::references::bookmark_heading(s, path, *lead)?));
        }
        out
    } else {
        vec![None; entries.len()]
    };
    let show_page = !f.has('n');
    let sep = f.arg('p').unwrap_or("\t");
    let width = crate::cmd::page::sect(s).text_width();
    let formats = page_formats(s);
    let passes = if show_page { 2 } else { 1 };
    for pass in 0..passes {
        s.touch();
        let l = s.page_layout();
        if pass == 1 {
            for _ in 0..entries.len() {
                s.doc.remove_block(StoryRef::Body, &Path::top(list_block + 1))?;
                shift_sel_body_block(s, list_block + 1, -1);
            }
        }
        let shift = if pass == 0 { 0 } else { entries.len() };
        for (k, (path, text, lead)) in entries.iter().enumerate() {
            let mut target = path.clone();
            if let Some(top) = target.0.first_mut()
                && (*top as usize) > list_block
            {
                *top = top.saturating_add(u32::try_from(shift).unwrap_or(u32::MAX));
            }
            let page = if show_page {
                page_at(&l, &formats, &Pos { story: StoryRef::Body, path: target, off: *lead })
                    .map_or_else(|| "1".into(), |(_, n, fmt)| page_text(n, fmt))
            } else {
                String::new()
            };
            let mut para = crate::cmd::references::linked_entry_para(text.clone(), sep, &page, show_page, bookmarks[k].as_deref(), ENTRY_STYLE)?;
            if show_page && sep.contains('\t') {
                para.props.tabs = Some(vec![TabStop { pos: width - 0.5, align: TabAlign::Right, leader }]);
            }
            s.doc.insert_block(StoryRef::Body, &Path::top(list_block + 1 + k), Block::Para(para))?;
            shift_sel_body_block(s, list_block + 1 + k, 1);
        }
    }
    s.touch();
    Ok(entries.len())
}

/// Entry lines (text, hanging indent) for a generated list.
fn entries_for(s: &mut Session, kind: &str) -> Vec<(String, bool)> {
    if kind.starts_with("BIBLIOGRAPHY") {
        let st = style(&s.bib_style);
        return bib_order(&s.doc, st, crate::cmd::default_lang(s))
            .into_iter()
            .enumerate()
            .filter_map(|(k, i)| s.doc.sources.get(i).map(|x| (entry(x, st.name, k.saturating_add(1)), !st.numbered())))
            .collect();
    }
    // Collect marks with positions.
    let mut marks: Vec<(String, Pos)> = Vec::new();
    for path in s.doc.para_paths(StoryRef::Body) {
        let Some(p) = s.doc.para(StoryRef::Body, &path) else { continue };
        for off in p.object_offsets() {
            if let Some(InlineObject::Field { instr, .. }) = p.object_at(off) {
                let t = instr.trim_start();
                let want = if kind.starts_with("INDEX") { "XE" } else { "TA" };
                if t.starts_with(want) {
                    let e = t.split('"').nth(1).unwrap_or("").to_string();
                    marks.push((e, Pos { story: StoryRef::Body, path: path.clone(), off }));
                }
            }
        }
    }
    let mut with_pages: Vec<(String, (usize, String))> = marks.into_iter().map(|(e, _)| (e, (0, String::new()))).collect();
    // Pages (layout once).
    let positions: Vec<Pos> = {
        let mut v = Vec::new();
        for path in s.doc.para_paths(StoryRef::Body) {
            let Some(p) = s.doc.para(StoryRef::Body, &path) else { continue };
            for off in p.object_offsets() {
                if let Some(InlineObject::Field { instr, .. }) = p.object_at(off) {
                    let want = if kind.starts_with("INDEX") { "XE" } else { "TA" };
                    if instr.trim_start().starts_with(want) {
                        v.push(Pos { story: StoryRef::Body, path: path.clone(), off });
                    }
                }
            }
        }
        v
    };
    let formats = page_formats(s);
    for (i, pos) in positions.iter().enumerate() {
        let pg = page_of(s, &formats, pos);
        if let Some(x) = with_pages.get_mut(i) {
            x.1 = pg;
        }
    }
    // Index / TOA: group by entry, sort, list pages.
    let lang = crate::cmd::default_lang(s);
    // Each page once, in page order (by its place in the layout, not its label: `ii` before `1`).
    let mut grouped: std::collections::BTreeMap<(SortKey, String), Vec<(usize, String)>> = Default::default();
    for (e, p) in with_pages {
        let pages = grouped.entry((sort_key(&e, lang.as_deref()), e)).or_default();
        if !pages.iter().any(|(i, _)| *i == p.0) {
            pages.push(p);
        }
    }
    let mut out = Vec::new();
    let mut letter = None;
    for ((_, e), pages) in grouped {
        let first = heading_letter(&e, lang.as_deref());
        if kind.starts_with("INDEX") && first != letter {
            letter = first.clone();
            if let Some(l) = first {
                out.push((l, false));
            }
        }
        let list = pages.iter().map(|(_, label)| label.as_str()).collect::<Vec<_>>().join(", ");
        out.push(if kind.starts_with("INDEX") { (format!("{e}, {list}"), true) } else { (format!("{e}\t{list}"), false) });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A field before a list's in its paragraph (an empty `PAGE`) closes first: the list still
    /// ends at its own field end, paragraphs below, not in its first paragraph.
    #[test]
    fn a_wrapped_list_ends_at_its_own_field_end() {
        let mut d = Document::from_text("Old one\nOld two\nAfter");
        let props = CharProps::default();
        if let Ok(p) = d.para_mut(StoryRef::Body, &Path::top(0)) {
            p.insert_object(0, InlineObject::FieldStart { instr: "BIBLIOGRAPHY".into(), locked: false, dirty: false }, &props).unwrap();
            p.insert_object(0, InlineObject::FieldEnd, &props).unwrap();
            p.insert_object(0, InlineObject::FieldStart { instr: "PAGE".into(), locked: false, dirty: false }, &props).unwrap();
        }
        if let Ok(p) = d.para_mut(StoryRef::Body, &Path::top(1)) {
            let n = p.len();
            p.insert_object(n, InlineObject::FieldEnd, &props).unwrap();
        }
        let s = Session::new(d);
        assert_eq!(wrapped_list(&s, 0).map(|(instr, _, last, _)| (instr, last)), Some(("BIBLIOGRAPHY".to_string(), 1)));
    }

    /// A wrapped list as a session holds it: the field starting paragraph `first`'s text, ending
    /// in paragraph `last` at byte `at`.
    fn wrapped(text: &str, first: usize, last: usize, at: usize) -> Session {
        let mut d = Document::from_text(text);
        let props = CharProps::default();
        if let Ok(p) = d.para_mut(StoryRef::Body, &Path::top(last)) {
            p.insert_object(at, InlineObject::FieldEnd, &props).unwrap();
        }
        if let Ok(p) = d.para_mut(StoryRef::Body, &Path::top(first)) {
            p.insert_object(0, InlineObject::FieldStart { instr: "BIBLIOGRAPHY".into(), locked: false, dirty: false }, &props).unwrap();
        }
        Session::new(d)
    }

    fn texts(s: &Session) -> Vec<String> {
        s.doc.body.iter().filter_map(|b| b.as_para()).map(|p| p.plain_text()).collect()
    }

    /// What follows a wrapped list's closing field end, in its last paragraph or in its only one,
    /// stays, after the list; the last paragraph's section break stays too.
    #[test]
    fn what_follows_a_wrapped_lists_end_stays() {
        // Ending in a later paragraph, with text after the end and a section break.
        let mut s = wrapped("Old one\nOld two\nOld three. After\nBelow", 0, 2, "Old three.".len());
        if let Ok(p) = s.doc.para_mut(StoryRef::Body, &Path::top(2)) {
            p.section = Some(Box::default());
        }
        if let Ok(p) = s.doc.para_mut(StoryRef::Body, &Path::top(0)) {
            p.props.indent_left = Some(9.0);
        }
        update_generated(&mut s).unwrap();
        let t = texts(&s);
        assert!(t.iter().all(|t| !t.contains("Old")), "{t:?}");
        assert!(t.iter().any(|t| t == " After"), "{t:?}");
        assert_eq!(t.last().map(String::as_str), Some("Below"));
        let after = s.doc.body.iter().filter_map(|b| b.as_para()).find(|p| p.plain_text() == " After");
        assert!(after.is_some_and(|p| p.section.is_some()), "the section break went");
        let first = s.doc.body.first().and_then(|b| b.as_para());
        assert!(first.is_some_and(|p| p.props.indent_left == Some(9.0) && list_kind(p).is_some()), "{first:?}");
        // An empty last paragraph without a section break goes.
        let mut s = wrapped("Old one\nOld two\nBelow", 0, 1, "Old two".len());
        update_generated(&mut s).unwrap();
        // (The field's paragraph shows nothing: there are no sources to list.)
        assert_eq!(texts(&s), ["", "Below"]);
        // Ending in its own paragraph: what follows comes after the list.
        let mut s = wrapped("Old entry. Then this\nBelow", 0, 0, "Old entry.".len());
        update_generated(&mut s).unwrap();
        let t = texts(&s);
        assert!(t.first().is_some_and(|t| !t.contains("Old")), "{t:?}");
        assert_eq!(t.get(1).map(String::as_str), Some(" Then this"), "{t:?}");
        assert_eq!(t.last().map(String::as_str), Some("Below"));
    }

    /// What comes before a wrapped list's field in its first paragraph (a bookmark, an empty
    /// `PAGE` field) stays there, before the rebuilt list's field.
    #[test]
    fn what_comes_before_a_wrapped_lists_field_stays() {
        let mut s = wrapped("Old one\nOld two\nBelow", 0, 1, "Old two".len());
        let props = CharProps::default();
        if let Ok(p) = s.doc.para_mut(StoryRef::Body, &Path::top(0)) {
            p.insert_object(0, InlineObject::FieldEnd, &props).unwrap();
            p.insert_object(0, InlineObject::FieldStart { instr: "PAGE".into(), locked: false, dirty: false }, &props).unwrap();
            p.insert_object(0, InlineObject::BookmarkStart { name: "Sources".into() }, &props).unwrap();
        }
        update_generated(&mut s).unwrap();
        let first = s.doc.body.first().and_then(|b| b.as_para());
        let kinds: Vec<&str> = first
            .map(|p| {
                p.objects
                    .iter()
                    .map(|o| match o {
                        InlineObject::BookmarkStart { .. } => "bookmark",
                        InlineObject::FieldStart { instr, .. } if instr == "PAGE" => "page",
                        InlineObject::FieldEnd => "end",
                        InlineObject::Field { instr, .. } if instr.starts_with("BIBLIOGRAPHY") => "list",
                        _ => "other",
                    })
                    .collect()
            })
            .unwrap_or_default();
        assert_eq!(kinds, ["bookmark", "page", "end", "list"]);
        assert_eq!(texts(&s), ["", "Below"]);
    }

    /// A list field before a wrapped list's field in its paragraph doesn't take its place: the
    /// wrapped list is the one rebuilt.
    #[test]
    fn a_wrapped_list_is_rebuilt_as_itself_after_another_list_field() {
        let mut s = wrapped("Old one\nOld two\nBelow", 0, 1, "Old two".len());
        s.doc.sources.push(wordcraft_doc::Source { tag: "a".into(), kind: "book".into(), title: "Listed Source".into(), ..Default::default() });
        let index =
            InlineObject::Field { instr: "INDEX".into(), result: String::new(), locked: false, dirty: false, code: false, form: String::new() };
        if let Ok(p) = s.doc.para_mut(StoryRef::Body, &Path::top(0)) {
            p.insert_object(0, index, &CharProps::default()).unwrap();
        }
        // Updated again, each list stays itself.
        for _ in 0..2 {
            update_generated(&mut s).unwrap();
            let t = texts(&s);
            assert_eq!(t.iter().filter(|t| t.contains("Listed Source")).count(), 1, "the bibliography was rebuilt: {t:?}");
            let lists: Vec<Option<String>> = s.doc.body.iter().filter_map(|b| b.as_para()).filter_map(list_kind).map(Some).collect();
            assert_eq!(lists, [Some("INDEX".to_string()), Some("BIBLIOGRAPHY".to_string())]);
        }
    }

    #[test]
    fn a_wrapped_index_keeps_its_leader_when_split_from_a_bibliography() {
        let old_entry = "Old entry\t1";
        let mut s = wrapped("Old entry\t1\n\nKilns are hot.", 0, 0, old_entry.len());
        s.run("select.text", &serde_json::json!({"text": "Kilns"})).unwrap();
        s.run("references.markEntry", &serde_json::json!({})).unwrap();
        s.doc.sources.push(wordcraft_doc::Source { tag: "a".into(), kind: "book".into(), title: "Listed Source".into(), ..Default::default() });

        let props = CharProps::default();
        let instr = "INDEX \\e \"\t\"";
        let p = s.doc.para_mut(StoryRef::Body, &Path::top(0)).unwrap();
        p.objects[0] = InlineObject::FieldStart { instr: instr.into(), locked: false, dirty: false };
        p.insert_object(
            0,
            InlineObject::Field {
                instr: "BIBLIOGRAPHY".into(),
                result: String::new(),
                locked: false,
                dirty: false,
                code: false,
                form: String::new(),
            },
            &props,
        )
        .unwrap();
        p.props.style = Some(ENTRY_STYLE.into());
        p.props.tabs = Some(vec![TabStop { pos: 120.0, align: TabAlign::Right, leader: TabLeader::Hyphen }]);
        let p = s.doc.para_mut(StoryRef::Body, &Path::top(1)).unwrap();
        // A separate INDEX with the same instruction has no prior result and must get the default.
        p.insert_object(
            0,
            InlineObject::Field { instr: instr.into(), result: String::new(), locked: false, dirty: false, code: false, form: String::new() },
            &props,
        )
        .unwrap();
        s.touch();
        let (_, start, last, end) = wrapped_list(&s, 0).unwrap();
        assert_eq!(crate::cmd::index::wrapped_entry_leader(&mut s, 0, start, last, end), Some(TabLeader::Hyphen));

        for _ in 0..2 {
            update_generated(&mut s).unwrap();
            let paras: Vec<_> = s.doc.body.iter().filter_map(|b| b.as_para()).collect();
            assert_eq!(list_kind(paras[0]).as_deref(), Some("BIBLIOGRAPHY"));
            assert!(paras[1].plain_text().contains("Listed Source"), "the bibliography inserts an entry before the relocated index");
            for (header, leader) in [(2, TabLeader::Hyphen), (4, TabLeader::Dot)] {
                assert_eq!(list_kind(paras[header]).as_deref(), Some(instr));
                assert_eq!(paras[header + 1].plain_text(), "Kilns\t1");
                assert_eq!(paras[header + 1].props.tabs.as_ref().unwrap()[0].leader, leader);
            }
        }
    }
}
