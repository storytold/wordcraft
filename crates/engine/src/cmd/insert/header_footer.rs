use super::{
    Align, Block, Border, Borders, CharProps, CmdError, CmdResult, InlineObject, Paragraph, PartKind, Selection, Session, StoryRef, Table, Value,
    json, p, para_block,
};

/// The header/footer part id for `slot` in `set`.
pub(crate) fn slot_of(slot: wordcraft_layout::HfSlot, set: &wordcraft_doc::section::HeaderSet) -> Option<u32> {
    match slot {
        wordcraft_layout::HfSlot::First => set.first,
        wordcraft_layout::HfSlot::Even => set.even,
        wordcraft_layout::HfSlot::Default => set.default,
    }
}

/// Mutable reference to the header/footer part id for `slot` in `set`.
pub(crate) fn slot_of_mut(slot: wordcraft_layout::HfSlot, set: &mut wordcraft_doc::section::HeaderSet) -> &mut Option<u32> {
    match slot {
        wordcraft_layout::HfSlot::First => &mut set.first,
        wordcraft_layout::HfSlot::Even => &mut set.even,
        wordcraft_layout::HfSlot::Default => &mut set.default,
    }
}

/// The header or footer part that section `si` inherits from earlier sections for `slot`.
/// For an even slot, falls back to the resolved default header/footer (own section or preceding)
/// if no preceding section defines an even header/footer, matching layout's `even.or(default)`.
pub(crate) fn inherited_hf_part(doc: &wordcraft_doc::Document, si: usize, header: bool, slot: wordcraft_layout::HfSlot) -> Option<u32> {
    let sections = doc.sections();
    let resolve_preceding = |target_slot: wordcraft_layout::HfSlot| {
        for prev_i in (0..si).rev() {
            if let Some((_, sp)) = sections.get(prev_i) {
                let set = if header { &sp.headers } else { &sp.footers };
                if let Some(id) = slot_of(target_slot, set).filter(|id| doc.parts.contains_key(id)) {
                    return Some(id);
                }
            }
        }
        None
    };

    if slot == wordcraft_layout::HfSlot::Even {
        resolve_preceding(wordcraft_layout::HfSlot::Even).or_else(|| {
            // If no preceding section defines even, fall back to resolved default (own section or preceding)
            for prev_i in (0..=si).rev() {
                if let Some((_, sp)) = sections.get(prev_i) {
                    let set = if header { &sp.headers } else { &sp.footers };
                    if let Some(id) = set.default.filter(|id| doc.parts.contains_key(id)) {
                        return Some(id);
                    }
                }
            }
            None
        })
    } else {
        resolve_preceding(slot)
    }
}

/// Toggle or set whether the current section's header or footer is linked to previous.
pub(crate) fn link_to_previous(s: &mut Session, v: &Value) -> CmdResult {
    let si = crate::cmd::page::section_index_for_hf(s);
    if si == 0 {
        return Err(CmdError::Disabled("first section cannot link to previous".into()));
    }

    let header = match p::bool(v, "footer") {
        Some(f) => !f,
        None => match s.sel.focus.story {
            StoryRef::Part(id) => s.doc.parts.get(&id).map(|p| !matches!(p.kind, PartKind::Footer)).unwrap_or(true),
            _ => true,
        },
    };

    let slot = {
        let layout = s.layout();
        let page = if s.sel.focus.story == StoryRef::Body { layout.page_of(&s.sel.focus).unwrap_or(s.page_hint) } else { s.page_hint };
        layout.pages.get(page).map(|pg| pg.hf_slot).unwrap_or(wordcraft_layout::HfSlot::Default)
    };

    let currently_linked = s.doc.sections().get(si).is_none_or(|(_, sect)| {
        let set = if header { &sect.headers } else { &sect.footers };
        slot_of(slot, set).is_none()
    });

    let target_linked = p::bool(v, "linked").unwrap_or(!currently_linked);
    if target_linked == currently_linked {
        return Ok(json!({"linked": currently_linked, "section": si, "header": header}));
    }

    if target_linked {
        let sect = s.doc.section_mut_at(si);
        let set = if header { &mut sect.headers } else { &mut sect.footers };
        *slot_of_mut(slot, set) = None;

        let inherited_id = inherited_hf_part(&s.doc, si, header, slot);
        if matches!(s.sel.focus.story, StoryRef::Part(_)) {
            if let Some(id) = inherited_id {
                s.sel = Selection::caret(s.doc.end_of(StoryRef::Part(id)));
            } else {
                let back = s.hf_return.take();
                s.sel = back.unwrap_or_else(|| Selection::caret(s.doc.start_of(StoryRef::Body)));
            }
        }
        s.touch();
        Ok(json!({"linked": true, "section": si, "header": header}))
    } else {
        let inherited_id = inherited_hf_part(&s.doc, si, header, slot);

        let style = if header { "Header" } else { "Footer" };
        let inh_blocks = inherited_id.and_then(|inh_id| s.doc.parts.get(&inh_id).map(|p| p.blocks.clone()));
        let blocks = if let Some(inh_blocks) = inh_blocks {
            s.doc.clone_blocks_with_text_boxes(&inh_blocks)
        } else {
            vec![para_block(Paragraph::new().styled(style))]
        };

        let kind = if header { PartKind::Header } else { PartKind::Footer };
        let new_id = s.doc.add_part(kind, blocks);
        // Unlinked parts are intentional section overrides; clear any stale tracking entry if `add_part` reused an id.
        s.new_header_parts.retain(|id| *id != new_id);

        let sect = s.doc.section_mut_at(si);
        let set = if header { &mut sect.headers } else { &mut sect.footers };
        *slot_of_mut(slot, set) = Some(new_id);

        if matches!(s.sel.focus.story, StoryRef::Part(_)) {
            s.sel = Selection::caret(s.doc.end_of(StoryRef::Part(new_id)));
        }
        s.touch();
        Ok(json!({"linked": false, "section": si, "header": header, "story": new_id}))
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
    let si = crate::cmd::page::section_index_for_hf(s);
    let layout = s.layout();
    let page = if s.sel.focus.story == StoryRef::Body { layout.page_of(&s.sel.focus) } else { Some(s.page_hint) };
    let slot = page.and_then(|pg| layout.pages.get(pg)).map(|pg| pg.hf_slot).unwrap_or_default();
    let sections = s.doc.sections();
    let own_slot = sections.get(si).and_then(|(_, sp)| {
        let set = if header { &sp.headers } else { &sp.footers };
        slot_of(slot, set)
    });

    if let Some(id) = own_slot {
        if s.doc.parts.contains_key(&id) {
            return id;
        }
        let style = if header { "Header" } else { "Footer" };
        let new_id = s.doc.add_part(if header { PartKind::Header } else { PartKind::Footer }, vec![para_block(Paragraph::new().styled(style))]);
        let sect = s.doc.section_mut_at(si);
        *slot_of_mut(slot, if header { &mut sect.headers } else { &mut sect.footers }) = Some(new_id);
        return new_id;
    }

    if !matches!(s.sel.focus.story, StoryRef::Part(_))
        && let Some(id) = inherited_hf_part(&s.doc, si, header, slot)
    {
        return id;
    }

    // No preceding section defines one either: when editing from an existing header/footer story,
    // attach to current section; otherwise create in section 0 so all linked sections inherit it (#4847).
    let style = if header { "Header" } else { "Footer" };
    let id = s.doc.add_part(if header { PartKind::Header } else { PartKind::Footer }, vec![para_block(Paragraph::new().styled(style))]);
    let target_si = if matches!(s.sel.focus.story, StoryRef::Part(_)) { si } else { 0 };
    let sect = s.doc.section_mut_at(target_si);
    *slot_of_mut(slot, if header { &mut sect.headers } else { &mut sect.footers }) = Some(id);
    id
}

/// Three independently editable cells spanning the section's text width.
fn three_column_hf(s: &Session, style: &str) -> wordcraft_doc::Blocks {
    let si = crate::cmd::page::section_index_for_hf(s);
    // The section `section_mut` would pick, read without making anything unique.
    let sections = s.doc.sections();
    let own = sections.get(si);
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

/// Insert or populate a header or footer with standard presets or custom text.
pub(super) fn header_footer(s: &mut Session, v: &Value, header: bool) -> CmdResult {
    let focus = s.sel.focus.clone();
    if focus.story == StoryRef::Body
        && let Some(pg) = s.layout().page_of(&focus)
    {
        s.page_hint = pg;
    }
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

/// Edit the header or footer shown on a page (or the caret's section), creating it if missing.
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
            let si = crate::cmd::page::section_index_for_hf(s);
            let slot = s.current_layout().and_then(|l| l.pages.get(s.page_hint).map(|pg| pg.hf_slot)).unwrap_or_default();
            let sections = s.doc.sections();
            let resolve_slot = |target_slot: wordcraft_layout::HfSlot| {
                for prev_i in (0..=si).rev() {
                    if let Some((_, sp)) = sections.get(prev_i) {
                        let set = if header { &sp.headers } else { &sp.footers };
                        let id = match target_slot {
                            wordcraft_layout::HfSlot::First => set.first,
                            wordcraft_layout::HfSlot::Even => set.even,
                            wordcraft_layout::HfSlot::Default => set.default,
                        };
                        if let Some(id) = id.filter(|id| s.doc.parts.contains_key(id)) {
                            return Some(id);
                        }
                    }
                }
                None
            };
            if slot == wordcraft_layout::HfSlot::Even {
                resolve_slot(wordcraft_layout::HfSlot::Even).or_else(|| resolve_slot(wordcraft_layout::HfSlot::Default))
            } else {
                resolve_slot(slot)
            }
        }
    };
    if let Some(page) = page {
        s.page_hint = page;
    }
    let Some(id) = shown else {
        // None yet: made by the mutating command, so it is an undo step and protection applies.
        let cmd = if header { "insert.createHeader" } else { "insert.createFooter" };
        let params = page.map_or_else(|| json!({}), |page| json!({ "page": page }));
        return s.run(cmd, &params);
    };
    if let Some(page) = page {
        // The page's section is what section commands act on; the body position Close Header and
        // Footer returns to stays where it was (#3331).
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

/// Create a new header or footer part for the current or specified page and move the caret into it.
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
            let focus = s.sel.focus.clone();
            if focus.story == StoryRef::Body
                && let Some(pg) = s.layout().page_of(&focus)
            {
                s.page_hint = pg;
            }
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
pub(super) fn strip_headers(doc: &mut wordcraft_doc::Document, ids: &[u32]) -> bool {
    if ids.is_empty() {
        return false;
    }
    let clear = |set: &mut wordcraft_doc::section::HeaderSet| {
        for slot in [&mut set.default, &mut set.first, &mut set.even] {
            if slot.is_some_and(|id| ids.contains(&id)) {
                *slot = None;
            }
        }
    };
    clear(&mut doc.last_section.headers);
    clear(&mut doc.last_section.footers);
    for path in doc.para_paths(StoryRef::Body) {
        if doc.para(StoryRef::Body, &path).is_some_and(|p| p.section.is_some())
            && let Ok(p) = doc.para_mut(StoryRef::Body, &path)
            && let Some(sec) = p.section.as_mut()
        {
            clear(&mut sec.headers);
            clear(&mut sec.footers);
        }
    }
    let mut any = false;
    for id in ids {
        any |= doc.parts.remove(id).is_some();
    }
    any
}
