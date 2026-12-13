use super::{
    Align, Block, Border, Borders, CharProps, CmdError, CmdResult, InlineObject, Paragraph, PartKind, Selection, Session, StoryRef, Table, Value,
    json, p, para_block,
};

fn slot_of(slot: wordcraft_layout::HfSlot, set: &wordcraft_doc::section::HeaderSet) -> Option<u32> {
    match slot {
        wordcraft_layout::HfSlot::First => set.first,
        wordcraft_layout::HfSlot::Even => set.even,
        wordcraft_layout::HfSlot::Default => set.default,
    }
}

fn slot_of_mut(slot: wordcraft_layout::HfSlot, set: &mut wordcraft_doc::section::HeaderSet) -> &mut Option<u32> {
    match slot {
        wordcraft_layout::HfSlot::First => &mut set.first,
        wordcraft_layout::HfSlot::Even => &mut set.even,
        wordcraft_layout::HfSlot::Default => &mut set.default,
    }
}

/// The header (or footer) shown on the caret's page/section (including an inherited one from an
/// earlier section), or a newly created one in the caret's section if none exists yet (#5855).
pub(super) fn shown_or_create_hf_part(s: &mut Session, header: bool) -> u32 {
    let sec = crate::cmd::page::hf_section_of_focus(s);
    let slot = {
        let layout = s.layout();
        let page = if s.sel.focus.story == StoryRef::Body { layout.page_of(&s.sel.focus) } else { Some(s.page_hint) };
        page.and_then(|pg| layout.pages.get(pg)).map(|pg| pg.hf_slot).unwrap_or_default()
    };
    let sections = s.doc.sections();
    if let Some(id) = sections
        .iter()
        .take(sec + 1)
        .rev()
        .find_map(|(_, sp)| slot_of(slot, if header { &sp.headers } else { &sp.footers }))
        .filter(|id| s.doc.parts.contains_key(id))
    {
        return id;
    }
    hf_part(s, header)
}

/// The header (or footer) of the caret's section in the slot the caret's page uses (first page,
/// even page or the default), made when there is none: with Different First Page on, a header
/// inserted on page 1 is the one page 1 shows (#2826).
pub(super) fn hf_part(s: &mut Session, header: bool) -> u32 {
    let block = crate::cmd::page::section_end_of_focus(s);
    let layout = s.layout();
    let page = if s.sel.focus.story == StoryRef::Body { layout.page_of(&s.sel.focus) } else { Some(s.page_hint) };
    let slot = page.and_then(|pg| layout.pages.get(pg)).map(|pg| pg.hf_slot).unwrap_or_default();
    let sect = s.doc.section_mut(block).clone();
    let existing = slot_of(slot, if header { &sect.headers } else { &sect.footers });
    if let Some(id) = existing.filter(|id| s.doc.parts.contains_key(id)) {
        return id;
    }
    let style = if header { "Header" } else { "Footer" };
    let id = s.doc.add_part(if header { PartKind::Header } else { PartKind::Footer }, vec![para_block(Paragraph::new().styled(style))]);
    let sect = s.doc.section_mut(block);
    *slot_of_mut(slot, if header { &mut sect.headers } else { &mut sect.footers }) = Some(id);
    id
}

/// Three independently editable cells spanning the section's text width.
fn three_column_hf(s: &Session, style: &str) -> wordcraft_doc::Blocks {
    let block = s.sel.focus.path.0.first().copied().unwrap_or(0) as usize;
    // The section `section_mut` would pick, read without making anything unique.
    let sections = s.doc.sections();
    let own = sections.iter().position(|(end, _)| block <= *end).filter(|i| i + 1 < sections.len()).and_then(|i| sections.get(i));
    let width = own.map_or_else(|| s.doc.last_section.text_width(), |(_, sec)| sec.text_width());
    let mut table = Table::new(1, 3, width);
    table.props.style = Some("TableNormal".into());
    table.props.width = Some(width);
    table.props.fixed = true;
    // Explicit nil borders also override borders inherited from the document's table style.
    table.props.borders = Some(Borders::all(Border::default()));
    for row in &mut table.rows {
        for (cell, align) in row.cells.iter_mut().zip([Align::Left, Align::Center, Align::Right]) {
            let mut para = Paragraph::new().styled(style);
            para.props.align = Some(align);
            cell.blocks = vec![para_block(para)];
        }
    }
    // Keep a trailing paragraph so the story can also be edited after the table.
    vec![std::sync::Arc::new(Block::Table(table)), para_block(Paragraph::new().styled(style))]
}

pub(super) fn header_footer(s: &mut Session, v: &Value, header: bool) -> CmdResult {
    let id = hf_part(s, header);
    let style = if header { "Header" } else { "Footer" };
    if let Some(text) = p::str(v, "text") {
        let blocks = text.split('\n').map(|l| para_block(Paragraph::with_text(l, CharProps::default()).styled(style))).collect();
        s.doc.set_story(StoryRef::Part(id), blocks)?;
    } else if p::str(v, "preset") == Some("blankThree") {
        let blocks = three_column_hf(s, style);
        s.doc.set_story(StoryRef::Part(id), blocks)?;
    } else if let Some(preset) = p::str(v, "preset") {
        let mut para = Paragraph::new().styled(style);
        match preset {
            "title" => {
                para.insert_text(0, if s.doc.core.title.is_empty() { "[Document title]" } else { &s.doc.core.title }, &CharProps::default())?;
                para.props.align = Some(Align::Center);
            }
            "pageNumber" => {
                para.props.align = Some(Align::Center);
                para.insert_object(
                    0,
                    InlineObject::Field { instr: "PAGE".into(), result: "1".into(), locked: false, dirty: false, code: false, form: String::new() },
                    &CharProps::default(),
                )?;
            }
            _ => {
                para.insert_text(0, "[Type here]", &CharProps::default())?;
            }
        }
        s.doc.set_story(StoryRef::Part(id), vec![para_block(para)])?;
    }
    s.sel = Selection::caret(s.doc.start_of(StoryRef::Part(id)));
    Ok(json!({"story": id}))
}

/// Edit the header or footer shown on `page`, or at the caret's current body position.
pub(super) fn edit_hf(s: &mut Session, v: &Value, header: bool) -> CmdResult {
    let mut page = p::u64(v, "page").map(|page| usize::try_from(page).unwrap_or(usize::MAX));
    if page.is_none() && s.sel.focus.story == StoryRef::Body {
        // The caret's page: with Different First Page on, page 1 edits its own header (#2826).
        let focus = s.sel.focus.clone();
        page = s.layout().page_of(&focus);
    }
    let shown = match page {
        Some(page) => shown_hf(s, page, header)?,
        None => {
            // The caret's section's own, else the one it is linked to from a section before it, as
            // layout shows it (#3639): editing that one keeps the link.
            let section = crate::cmd::page::hf_section_of_focus(s);
            let sections = s.doc.sections();
            let set = sections.iter().take(section + 1).rev().find_map(|(_, sp)| if header { sp.headers.default } else { sp.footers.default });
            set.filter(|id| s.doc.parts.contains_key(id))
        }
    };
    let Some(id) = shown else {
        // None yet: made by the mutating command, so it is an undo step and protection applies.
        let cmd = if header { "insert.createHeader" } else { "insert.createFooter" };
        let params = page.map_or_else(|| json!({}), |page| json!({ "page": page }));
        return s.run(cmd, &params);
    };
    if let Some(page) = page {
        // The page's section is what section commands act on; the body position Close Header and
        // Footer returns to stays where it was (#3331).
        s.page_hint = page;
        let sec = s.layout().pages.get(page).map(|pg| pg.section);
        s.hf_section = sec.map(|sec| sec.min(s.doc.sections().len().saturating_sub(1)));
    }
    s.touch();
    s.sel = Selection::caret(s.doc.end_of(StoryRef::Part(id)));
    Ok(json!({"story": id}))
}

/// Remove the first-page variant while it is being edited, keeping the other page variants.
pub(super) fn remove_first_hf(s: &mut Session, header: bool) -> Result<bool, CmdError> {
    let StoryRef::Part(story) = s.sel.focus.story else { return Ok(false) };
    let page = s.page_hint;
    let layout = s.layout();
    let Some(page) = layout.pages.get(page) else { return Ok(false) };
    let shown = if header { page.header_story } else { page.footer_story };
    if page.hf_slot != wordcraft_layout::HfSlot::First || shown != Some(story) {
        return Ok(false);
    }
    let index = page.section;
    let sections = s.doc.sections();
    let Some(&(end, _)) = sections.get(index) else { return Ok(false) };
    let last = index + 1 == sections.len();
    let inherits_first = sections[..index].iter().any(|(_, sec)| if header { sec.headers.first.is_some() } else { sec.footers.first.is_some() });
    // An absent slot would show the previous section's first-page story again.
    let replacement = if inherits_first {
        let (kind, style) = if header { (PartKind::Header, "Header") } else { (PartKind::Footer, "Footer") };
        Some(s.doc.try_add_part(kind, vec![para_block(Paragraph::new().styled(style))])?)
    } else {
        None
    };
    let section = if last { &mut s.doc.last_section } else { s.doc.section_mut(end) };
    let set = if header { &mut section.headers } else { &mut section.footers };
    set.first = replacement;
    s.sel = s.hf_return.take().unwrap_or_else(|| Selection::caret(s.doc.start_of(StoryRef::Body)));
    Ok(true)
}

/// The header (or footer) page `page` shows, if any; an error for a page that isn't there.
fn shown_hf(s: &mut Session, page: usize, header: bool) -> Result<Option<u32>, CmdError> {
    let layout = s.layout();
    let pg = layout.pages.get(page).ok_or_else(|| CmdError::Params(format!("no page {page}")))?;
    let shown = if header { pg.header_story } else { pg.footer_story };
    Ok(shown.filter(|id| s.doc.parts.contains_key(id)))
}

/// Create and edit a header or footer on `page`, or in the caret's section.
pub(super) fn create_hf(s: &mut Session, v: &Value, header: bool) -> CmdResult {
    let id = match p::u64(v, "page") {
        Some(page) => {
            let page = usize::try_from(page).unwrap_or(usize::MAX);
            let sec = s.layout().pages.get(page).map(|pg| pg.section).ok_or_else(|| CmdError::Params(format!("no page {page}")))?;
            s.page_hint = page;
            s.hf_section = Some(sec.min(s.doc.sections().len().saturating_sub(1)));
            page_hf_part(s, page, header)?
        }
        None => {
            let before = s.doc.parts.len();
            let id = hf_part(s, header);
            if s.doc.parts.len() > before {
                s.new_header_parts.push(id);
            }
            id
        }
    };
    s.sel = Selection::caret(s.doc.end_of(StoryRef::Part(id)));
    Ok(json!({"story": id}))
}

/// The header (or footer) page `page` shows; when it shows none, a new empty one in the slot the
/// page uses (first page, even page or the default), as Word creates on a double-click in the
/// empty header area (#960). It goes in the first section: sections link to the previous one by
/// default, so as in Word it shows on every page that uses that slot and has none of its own.
fn page_hf_part(s: &mut Session, page: usize, header: bool) -> Result<u32, CmdError> {
    if let Some(id) = shown_hf(s, page, header)? {
        return Ok(id);
    }
    let layout = s.layout();
    let slot = layout.pages.get(page).map(|pg| pg.hf_slot).unwrap_or_default();
    // The page shows none, so no section up to its own has this slot: the first section's is
    // inherited all the way to it.
    let block = s.doc.sections().first().map(|(end, _)| *end).unwrap_or(0);
    let style = if header { "Header" } else { "Footer" };
    let id = s.doc.add_part(if header { PartKind::Header } else { PartKind::Footer }, vec![para_block(Paragraph::new().styled(style))]);
    let sect = s.doc.section_mut(block);
    let set = if header { &mut sect.headers } else { &mut sect.footers };
    match slot {
        wordcraft_layout::HfSlot::First => set.first = Some(id),
        wordcraft_layout::HfSlot::Even => set.even = Some(id),
        wordcraft_layout::HfSlot::Default => set.default = Some(id),
    }
    s.new_header_parts.push(id);
    Ok(id)
}

/// The headers/footers made by `insert.createHeader`/`insert.createFooter` that are still empty
/// (one empty paragraph). The list keeps them after they are taken away, so one an undo brings
/// back is taken away again on the next close.
pub(super) fn new_empty_headers(s: &Session) -> Vec<u32> {
    s.new_header_parts
        .iter()
        .copied()
        .filter(|id| {
            s.doc.parts.get(id).is_some_and(|part| {
                matches!(part.kind, PartKind::Header | PartKind::Footer)
                    && part.blocks.len() == 1
                    && part.blocks.first().is_some_and(|b| matches!(&**b, Block::Para(p) if p.text.is_empty() && p.objects.is_empty()))
            })
        })
        .collect()
}

/// The document as saved: without the headers/footers just made and still empty, so an unwritten
/// one is never saved (`None` when there are none, to save the document as it is).
pub(crate) fn saved_copy(s: &Session) -> Option<wordcraft_doc::Document> {
    let ids = new_empty_headers(s);
    if ids.is_empty() {
        return None;
    }
    let mut doc = s.doc.clone();
    strip_headers(&mut doc, &ids).then_some(doc)
}

/// Takes headers/footers `ids` out of the document and every section that refers to them;
/// whether anything was taken away.
pub(crate) fn strip_headers(doc: &mut wordcraft_doc::Document, ids: &[u32]) -> bool {
    if ids.is_empty() {
        return false;
    }
    let id_set: std::collections::HashSet<u32> = ids.iter().copied().collect();
    let has_any = |sec: &wordcraft_doc::section::SectionProps| -> bool {
        [sec.headers.default, sec.headers.first, sec.headers.even, sec.footers.default, sec.footers.first, sec.footers.even]
            .into_iter()
            .flatten()
            .any(|id| id_set.contains(&id))
    };
    let clear = |set: &mut wordcraft_doc::section::HeaderSet| -> bool {
        let mut changed = false;
        for slot in [&mut set.default, &mut set.first, &mut set.even] {
            if slot.is_some_and(|id| id_set.contains(&id)) {
                *slot = None;
                changed = true;
            }
        }
        changed
    };
    clear(&mut doc.last_section.headers);
    clear(&mut doc.last_section.footers);
    for path in doc.para_paths(StoryRef::Body) {
        if doc.para(StoryRef::Body, &path).and_then(|p| p.section.as_deref()).is_some_and(has_any)
            && let Ok(p) = doc.para_mut(StoryRef::Body, &path)
            && let Some(sec) = p.section.as_mut()
        {
            let headers_changed = clear(&mut sec.headers);
            let footers_changed = clear(&mut sec.footers);
            if headers_changed || footers_changed {
                p.touch();
            }
        }
    }
    let mut any = false;
    for id in &id_set {
        any |= doc.parts.remove(id).is_some();
    }
    any
}

/// Custom XML part storing which `doc.last_section` header/footer slots (`0..6`) Compare marked
/// for removal on Accept All when the original final section was deleted (#6276). Stored via
/// `Document::passthrough` (the same OPC customXml mechanism used by `fit_state`) so it survives
/// DOCX round-trip without adding model fields or touching unrelated user metadata, and cleared
/// when Accept All / Reject All resolves the document.
const REMOVED_FINAL_HF_PART: &str = "customxml/wordcraft_compare_final_hf.xml";
const REMOVED_FINAL_HF_EMBEDDED: &str = "wordcraft:embedded.parts";
const REMOVED_FINAL_HF_ROOTS: &str = "wordcraft:customXml.roots";
const REMOVED_FINAL_HF_REL: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships/customXml";
const REMOVED_FINAL_HF_KIND: &str = "wordcraft-compare-final-hf-v1";
const REMOVED_FINAL_HF_TAG: &str = "wordcraftCompareFinalHf";
const REMOVED_FINAL_HF_OPEN: &str =
    r#"<?xml version="1.0" encoding="UTF-8"?><wordcraftCompareFinalHf xmlns="urn:wordcraft:compare" kind="wordcraft-compare-final-hf-v1">"#;
const REMOVED_FINAL_HF_CLOSE: &str = "</wordcraftCompareFinalHf>";

#[derive(serde::Serialize, serde::Deserialize)]
struct RemovedFinalHfRecord {
    author: String,
    date: String,
    slots: Vec<u8>,
}

fn xml_escape_text(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            _ => out.push(ch),
        }
    }
    out
}

fn xml_unescape_text(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(amp) = rest.find('&') {
        out.push_str(rest.get(..amp).unwrap_or_default());
        let after = rest.get(amp..).unwrap_or_default();
        if let Some(tail) = after.strip_prefix("&amp;") {
            out.push('&');
            rest = tail;
        } else if let Some(tail) = after.strip_prefix("&lt;") {
            out.push('<');
            rest = tail;
        } else if let Some(tail) = after.strip_prefix("&gt;") {
            out.push('>');
            rest = tail;
        } else if let Some(tail) = after.strip_prefix("&quot;") {
            out.push('"');
            rest = tail;
        } else if let Some(tail) = after.strip_prefix("&apos;") {
            out.push('\'');
            rest = tail;
        } else {
            out.push('&');
            rest = after.get(1..).unwrap_or_default();
        }
    }
    out.push_str(rest);
    out
}

fn append_manifest_line(doc: &mut wordcraft_doc::Document, key: &str, line: &str) {
    let updated = match doc.passthrough.get(key) {
        Some(existing) => {
            let mut text = String::from_utf8_lossy(existing).into_owned();
            if text.lines().any(|l| l.split('\t').any(|f| f.eq_ignore_ascii_case(REMOVED_FINAL_HF_PART))) {
                return;
            }
            if !text.is_empty() && !text.ends_with('\n') {
                text.push('\n');
            }
            text.push_str(line);
            text
        }
        None => line.to_string(),
    };
    doc.passthrough.insert(key.into(), std::sync::Arc::new(updated.into_bytes()));
}

fn remove_manifest_lines(doc: &mut wordcraft_doc::Document, key: &str) {
    let Some(existing) = doc.passthrough.get(key) else { return };
    let text = String::from_utf8_lossy(existing);
    let mut kept = String::new();
    for line in text.lines() {
        if !line.split('\t').any(|f| f.eq_ignore_ascii_case(REMOVED_FINAL_HF_PART)) {
            kept.push_str(line);
            kept.push('\n');
        }
    }
    if kept.is_empty() {
        doc.passthrough.remove(key);
    } else {
        doc.passthrough.insert(key.into(), std::sync::Arc::new(kept.into_bytes()));
    }
}

/// Clears any Compare final-section header/footer slot-removal record from `doc.passthrough`.
pub(crate) fn clear_removed_final_hf_slots(doc: &mut wordcraft_doc::Document) {
    let keys: Vec<String> = doc.passthrough.keys().filter(|k| k.eq_ignore_ascii_case(REMOVED_FINAL_HF_PART)).cloned().collect();
    for key in keys {
        doc.passthrough.remove(&key);
    }
    remove_manifest_lines(doc, REMOVED_FINAL_HF_EMBEDDED);
    remove_manifest_lines(doc, REMOVED_FINAL_HF_ROOTS);
}

/// Records which `doc.last_section` header/footer slots (`0..6`) Compare marked for removal under
/// revision key `(author, date)`. Replaces any prior record and clears it when no slots are set.
pub(crate) fn set_removed_final_hf_slots(doc: &mut wordcraft_doc::Document, author: &str, date: &str, slots: [bool; 6]) {
    clear_removed_final_hf_slots(doc);
    let slot_indices: Vec<u8> = slots.iter().enumerate().filter_map(|(i, &on)| on.then_some(i as u8)).collect();
    if slot_indices.is_empty() {
        return;
    }
    let rec = RemovedFinalHfRecord { author: author.to_string(), date: date.to_string(), slots: slot_indices };
    let Ok(json) = serde_json::to_string(&rec) else { return };
    let xml = format!("{REMOVED_FINAL_HF_OPEN}{}{REMOVED_FINAL_HF_CLOSE}", xml_escape_text(&json));
    doc.passthrough.insert(REMOVED_FINAL_HF_PART.into(), std::sync::Arc::new(xml.into_bytes()));
    append_manifest_line(doc, REMOVED_FINAL_HF_EMBEDDED, &format!("P\t{REMOVED_FINAL_HF_PART}\tapplication/xml\n"));
    append_manifest_line(doc, REMOVED_FINAL_HF_ROOTS, &format!("D\t{REMOVED_FINAL_HF_REL}\t{REMOVED_FINAL_HF_PART}\n"));
}

/// Reads the Compare final-section header/footer slot-removal record from `doc.passthrough`, if
/// present and well-formed, returning `((author, date), slots_mask)`.
pub(crate) fn removed_final_hf_slots(doc: &wordcraft_doc::Document) -> Option<((String, String), [bool; 6])> {
    let bytes = doc.passthrough.iter().find(|(k, _)| k.eq_ignore_ascii_case(REMOVED_FINAL_HF_PART)).map(|(_, v)| v)?;
    let xml = std::str::from_utf8(bytes).ok()?;
    let open_start = xml.find(&format!("<{REMOVED_FINAL_HF_TAG}"))?;
    let after_open = xml.get(open_start..)?;
    let open_end = after_open.find('>')?;
    let open_tag = after_open.get(..open_end)?;
    if !open_tag.contains(REMOVED_FINAL_HF_KIND) {
        return None;
    }
    let body = after_open.get(open_end + 1..)?;
    let close_start = body.find(REMOVED_FINAL_HF_CLOSE)?;
    let json = xml_unescape_text(body.get(..close_start)?);
    let rec: RemovedFinalHfRecord = serde_json::from_str(&json).ok()?;
    let mut slots = [false; 6];
    for idx in rec.slots {
        if let Some(flag) = slots.get_mut(idx as usize) {
            *flag = true;
        }
    }
    Some(((rec.author, rec.date), slots))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use wordcraft_doc::section::{HeaderSet, SectionProps};
    use wordcraft_doc::{Block, Document, Paragraph, PartKind, para_block};

    /// #6276 CR4 finding 5: `strip_headers` uses O(1) membership lookup over a large reference
    /// set (10k header/footer parts), clears both header and footer slots on each matching section
    /// paragraph, and leaves unrelated section paragraphs untouched.
    #[test]
    fn strip_headers_clears_both_header_and_footer_sets_at_10k_refs_without_touching_unrelated() {
        let mut doc = Document::new();
        doc.body.clear();

        let keep_hdr = doc.add_part(PartKind::Header, vec![para_block(Paragraph::with_text("Keep H", Default::default()))]);
        let keep_ftr = doc.add_part(PartKind::Footer, vec![para_block(Paragraph::with_text("Keep F", Default::default()))]);
        let mut keep_para = Paragraph::new();
        keep_para.section = Some(Box::new(SectionProps {
            headers: HeaderSet { default: Some(keep_hdr), ..Default::default() },
            footers: HeaderSet { default: Some(keep_ftr), ..Default::default() },
            ..SectionProps::default()
        }));
        let keep_arc = Arc::new(Block::Para(keep_para));
        doc.body.push(Arc::clone(&keep_arc));

        const SECTIONS: usize = 5_000;
        let mut to_strip = Vec::with_capacity(SECTIONS * 2 + 2);
        for _ in 0..SECTIONS {
            let hid = doc.add_part(PartKind::Header, vec![para_block(Paragraph::new())]);
            let fid = doc.add_part(PartKind::Footer, vec![para_block(Paragraph::new())]);
            to_strip.push(hid);
            to_strip.push(fid);
            let mut p = Paragraph::new();
            p.section = Some(Box::new(SectionProps {
                headers: HeaderSet { default: Some(hid), ..Default::default() },
                footers: HeaderSet { default: Some(fid), ..Default::default() },
                ..SectionProps::default()
            }));
            doc.body.push(Arc::new(Block::Para(p)));
        }
        let last_h = doc.add_part(PartKind::Header, vec![para_block(Paragraph::new())]);
        let last_f = doc.add_part(PartKind::Footer, vec![para_block(Paragraph::new())]);
        to_strip.push(last_h);
        to_strip.push(last_f);
        doc.last_section.headers.default = Some(last_h);
        doc.last_section.footers.default = Some(last_f);

        assert!(strip_headers(&mut doc, &to_strip));
        assert!(Arc::ptr_eq(&doc.body[0], &keep_arc), "unrelated section paragraph is not cloned or touched");
        assert_eq!(doc.body[0].as_para().unwrap().section.as_ref().unwrap().headers.default, Some(keep_hdr));
        assert_eq!(doc.body[0].as_para().unwrap().section.as_ref().unwrap().footers.default, Some(keep_ftr));
        for blk in &doc.body[1..] {
            let sec = blk.as_para().unwrap().section.as_ref().unwrap();
            assert_eq!(sec.headers, HeaderSet::default(), "all stripped headers cleared");
            assert_eq!(sec.footers, HeaderSet::default(), "all stripped footers cleared");
        }
        assert_eq!(doc.last_section.headers, HeaderSet::default());
        assert_eq!(doc.last_section.footers, HeaderSet::default());
        assert_eq!(doc.parts.len(), 2, "only kept header and footer remain");
        assert!(doc.parts.contains_key(&keep_hdr) && doc.parts.contains_key(&keep_ftr));
    }
}
