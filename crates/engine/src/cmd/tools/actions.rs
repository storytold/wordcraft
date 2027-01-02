use super::{Arc, CmdError, CmdResult, Document, Pos, Selection, Session, StoryRef, Value, delete_selection, json, p, sel_result};
use crate::cmd::insert::MAX_TABLE_ROWS;
use crate::cmd::mailings::{CsvLimits, MAX_TEXT_BYTES};
use wordcraft_doc::CharProps;
use wordcraft_doc::table::MAX_COLS;

const TABLE_LIMITS: CsvLimits = CsvLimits { fields: MAX_COLS, cells: MAX_TABLE_ROWS * MAX_COLS, text: MAX_TEXT_BYTES };

/// Options › Language › Set as default: only the saved default proofing language (what future
/// blank documents are written in), as Word's Set as Preferred. A setting, like `file.options`: the
/// document, the selection, the undo history and the modified flag are left alone.
pub(super) fn preferred_language(s: &mut Session, v: &Value) -> CmdResult {
    let t = p::str(v, "lang").ok_or_else(|| CmdError::Params("`lang` is required".into()))?;
    let l = wordcraft_proof::lang::normalize_tag(t)
        .ok_or_else(|| CmdError::Params(format!("`lang` must be a language tag such as pl-PL or en-US, not {t:?}")))?;
    s.prefs.default_language = Some(l.clone());
    Ok(json!({"preferred": l}))
}

/// Set Proofing Language: the selection's language and "do not check spelling or grammar",
/// or (`default`) the document's default and the saved language for future blank documents;
/// `detect` is the per-user detection preference.
/// Nothing at all sets US English, as before. `scope: "document"` sets it for every story.
pub(super) fn language(s: &mut Session, v: &Value) -> CmdResult {
    // Checked first, so a bad scope changes nothing (not even the detect preference).
    let whole_document = match v.get("scope") {
        None | Some(Value::Null) => false,
        Some(Value::String(t)) if t == "selection" => false,
        Some(Value::String(t)) if t == "document" => true,
        Some(other) => return Err(CmdError::Params(format!("`scope` must be \"selection\" or \"document\", not {other}"))),
    };
    // Protection leaves only its exceptions editable, so the whole document can't be one.
    if whole_document && let Some(mode) = s.doc.settings.protection.as_deref() {
        return Err(CmdError::Disabled(format!("review.language: stop protection ({mode}) before changing the whole document's proofing language")));
    }
    let lang = match p::str(v, "lang") {
        Some(t) => Some(
            wordcraft_proof::lang::normalize_tag(t)
                .ok_or_else(|| CmdError::Params(format!("`lang` must be a language tag such as pl-PL or en-US, not {t:?}")))?,
        ),
        None => None,
    };
    let no_proof = p::bool(v, "noProof");
    let detect = p::bool(v, "detect");
    if let Some(d) = detect {
        s.prefs.detect_language = d;
    }
    if p::bool(v, "default") == Some(true) {
        let l = lang.clone().ok_or_else(|| CmdError::Params("`default` needs `lang`".into()))?;
        Arc::make_mut(&mut s.doc.styles).default_chr.lang = Some(l.clone());
        // A Normal style that names its own language follows the new default.
        if let Some(n) = Arc::make_mut(&mut s.doc.styles).styles.iter_mut().find(|x| x.id == "Normal")
            && n.chr.lang.is_some()
        {
            n.chr.lang = Some(l);
        }
    }
    let lang = match (lang, no_proof, detect) {
        (None, None, None) => Some("en-US".to_string()),
        (l, ..) => l,
    };
    if lang.is_none() && no_proof.is_none() {
        return Ok(json!({"detect": s.prefs.detect_language}));
    }
    let change = |c: &mut CharProps| {
        if let Some(l) = &lang {
            c.lang = Some(l.clone());
        }
        if let Some(np) = no_proof {
            c.no_proof = Some(np);
        }
    };
    let result = if whole_document {
        let glossary_skipped = set_document_props(s, &change)?;
        // The same caret/selection result as the selection path (the selection is untouched).
        let mut r = sel_result(s)?;
        if let Some(m) = r.as_object_mut() {
            m.insert("scope".into(), json!("document"));
            if glossary_skipped {
                m.insert("glossarySkipped".into(), json!(true));
            }
        }
        r
    } else {
        crate::cmd::format::apply(s, &change)?
    };
    if p::bool(v, "default") == Some(true) {
        s.prefs.default_language = lang;
    }
    Ok(result)
}

/// Replace direct proofing-language tags outside an explicit allowlist across the document.
/// Marker-only runs are not user text and are left untouched. Protection is checked before writes.
pub(super) fn cleanup_languages(s: &mut Session, v: &Value) -> CmdResult {
    let keep = p::str(v, "keep").ok_or_else(|| CmdError::Params("`keep` is required".into()))?;
    let keep = wordcraft_proof::lang::normalize_tag(keep).ok_or_else(|| CmdError::Params(format!("`keep` must be a language tag, not {keep:?}")))?;
    let allowed = v.get("allowed").and_then(Value::as_array).ok_or_else(|| CmdError::Params("`allowed` must be a list of language tags".into()))?;
    let mut allowed = allowed
        .iter()
        .map(|x| {
            let tag = x.as_str().ok_or_else(|| CmdError::Params("each allowed language must be a tag".into()))?;
            wordcraft_proof::lang::normalize_tag(tag).ok_or_else(|| CmdError::Params(format!("invalid allowed language {tag:?}")))
        })
        .collect::<Result<Vec<_>, _>>()?;
    allowed.push(keep.clone());
    if let Some(mode) = s.doc.settings.protection.as_deref() {
        return Err(CmdError::Disabled(format!("review.cleanupLanguages: stop protection ({mode}) before changing the document")));
    }
    let tracking = s.doc.settings.track_changes && s.prefs.markup.track_formatting;
    let outside = |tag: &str| !tag.eq_ignore_ascii_case(&keep) && !allowed.iter().any(|a| a.eq_ignore_ascii_case(tag));
    let props_need_change = |c: &CharProps| [&c.lang, &c.lang_bidi, &c.lang_ea].into_iter().flatten().any(|tag| outside(tag));
    if tracking {
        let special_blocks_need_change = |blocks: &wordcraft_doc::Blocks| cleanup_blocks_need_change(blocks, 0, &props_need_change);
        let mut special_story_needs_change = s.doc.glossary.iter().any(|entry| special_blocks_need_change(&entry.blocks));
        for separators in [&s.doc.footnote_separators, &s.doc.endnote_separators] {
            special_story_needs_change |= [&separators.separator, &separators.continuation_separator, &separators.continuation_notice]
                .into_iter()
                .flatten()
                .any(|blocks| special_blocks_need_change(blocks));
        }
        if special_story_needs_change {
            return Err(CmdError::Disabled(
                "review.cleanupLanguages: set Track Formatting off before changing glossary or note-separator languages".into(),
            ));
        }
    }
    if tracking && props_need_change(&s.doc.styles.default_chr) {
        return Err(CmdError::Disabled("review.cleanupLanguages: set Track Formatting off before changing the document default language".into()));
    }
    if tracking
        && s.doc.styles.styles.iter().any(|style| {
            style.table.as_ref().is_some_and(|table| {
                wordcraft_doc::styles::TablePart::ALL.into_iter().filter(|part| *part != wordcraft_doc::styles::TablePart::WholeTable).any(|part| {
                    let chr = table.part(part).chr;
                    props_need_change(&chr)
                })
            })
        })
    {
        return Err(CmdError::Disabled("review.cleanupLanguages: set Track Formatting off before changing conditional table-style languages".into()));
    }
    let mut changed = 0usize;
    let mut languages = std::collections::BTreeSet::new();
    let mut change = |c: &mut CharProps| {
        let mut run_changed = false;
        for slot in [&mut c.lang, &mut c.lang_bidi, &mut c.lang_ea] {
            if let Some(tag) = slot.as_deref().filter(|tag| outside(tag)) {
                languages.insert(tag.to_string());
                *slot = Some(keep.clone());
                run_changed = true;
            }
        }
        run_changed
    };
    let stories: Vec<StoryRef> = std::iter::once(StoryRef::Body).chain(s.doc.parts.keys().map(|k| StoryRef::Part(*k))).collect();
    for story in stories {
        for path in s.doc.para_paths(story) {
            let para = s.doc.para_mut(story, &path)?;
            changed += cleanup_paragraph(para, &mut change);
        }
    }
    for entry in &mut s.doc.glossary {
        changed += cleanup_blocks(&mut entry.blocks, 0, &mut change);
    }
    for separators in [&mut s.doc.footnote_separators, &mut s.doc.endnote_separators] {
        for blocks in [&mut separators.separator, &mut separators.continuation_separator, &mut separators.continuation_notice].into_iter().flatten() {
            changed += cleanup_blocks(blocks, 0, &mut change);
        }
    }
    let styles = std::sync::Arc::make_mut(&mut s.doc.styles);
    for style in &mut styles.styles {
        change(&mut style.chr);
        if let Some(table) = &mut style.table {
            for part in wordcraft_doc::styles::TablePart::ALL.into_iter().filter(|part| *part != wordcraft_doc::styles::TablePart::WholeTable) {
                let mut format = table.part(part);
                if change(&mut format.chr) {
                    table.set_part(part, format);
                }
            }
        }
    }
    change(&mut styles.default_chr);
    if let Some(pending) = s.pending.as_mut() {
        change(pending);
    }
    Ok(json!({"changedRuns": changed, "replacedLanguages": languages, "keptLanguage": keep}))
}

/// Whether a bounded off-story block tree contains a paragraph mark or text-bearing run whose
/// direct proofing language will change. Marker-only runs follow the same exclusion as stories.
fn cleanup_blocks_need_change(blocks: &wordcraft_doc::Blocks, depth: usize, needs_change: &dyn Fn(&CharProps) -> bool) -> bool {
    if depth > wordcraft_doc::PARA_WALK_DEPTH {
        return false;
    }
    blocks.iter().any(|block| match block.as_ref() {
        wordcraft_doc::Block::Para(para) => {
            needs_change(&para.mark) || {
                let mut start = 0usize;
                para.runs.iter().any(|run| {
                    let end = start + run.len;
                    let has_text = para.text.get(start..end).is_some_and(|text| text.chars().any(|c| c != '\u{fffc}'));
                    start = end;
                    has_text && needs_change(&run.props)
                })
            }
        }
        wordcraft_doc::Block::Table(table) => {
            table.rows.iter().any(|row| row.cells.iter().any(|cell| cleanup_blocks_need_change(&cell.blocks, depth + 1, needs_change)))
        }
    })
}

/// Apply the cleanup policy to one paragraph, shared by ordinary stories and special block trees.
fn cleanup_paragraph(para: &mut wordcraft_doc::Paragraph, change: &mut dyn FnMut(&mut CharProps) -> bool) -> usize {
    let mut changed_runs = 0;
    let mut paragraph_changed = false;
    let mut start = 0usize;
    for run in &mut para.runs {
        let end = start + run.len;
        let has_text = para.text.get(start..end).is_some_and(|text| text.chars().any(|c| c != '\u{fffc}'));
        start = end;
        if has_text && change(&mut run.props) {
            changed_runs += 1;
            paragraph_changed = true;
        }
    }
    if change(&mut para.mark) || paragraph_changed {
        para.touch();
    }
    changed_runs
}

/// Mutate the same bounded off-story block trees. Only changed text-bearing runs contribute to
/// `changedRuns`; paragraph marks are changed but are not runs, matching normal-story reporting.
fn cleanup_blocks(blocks: &mut wordcraft_doc::Blocks, depth: usize, change: &mut dyn FnMut(&mut CharProps) -> bool) -> usize {
    if depth > wordcraft_doc::PARA_WALK_DEPTH {
        return 0;
    }
    let mut changed_runs = 0;
    for block in blocks {
        match Arc::make_mut(block) {
            wordcraft_doc::Block::Para(para) => changed_runs += cleanup_paragraph(para, change),
            wordcraft_doc::Block::Table(table) => {
                for row in &mut table.rows {
                    for cell in &mut row.cells {
                        changed_runs += cleanup_blocks(&mut cell.blocks, depth + 1, change);
                    }
                }
            }
        }
    }
    changed_runs
}

/// Apply `f` to the character formatting of every story of the document (Language dialog, "Apply
/// to the whole document"): text and paragraph marks of the body, headers, footers, notes,
/// comments, text boxes (all `Document::parts`), table cells, and the glossary's building blocks.
/// The selection is untouched; formatting waiting for typing follows.
///
/// Glossary blocks are left alone while Track Changes and Track Formatting are both on: tracked
/// formatting (`fmt_revisions::record`) compares only the body and the parts, so a glossary change
/// would be an untracked edit. So those blocks keep their old language while tracking; the caller
/// reports it (`glossarySkipped`). Returns whether the glossary was skipped.
fn set_document_props(s: &mut Session, f: &dyn Fn(&mut CharProps)) -> Result<bool, CmdError> {
    let stories: Vec<StoryRef> = std::iter::once(StoryRef::Body).chain(s.doc.parts.keys().map(|k| StoryRef::Part(*k))).collect();
    for story in stories {
        for path in s.doc.para_paths(story) {
            let para = s.doc.para_mut(story, &path)?;
            let len = para.len();
            para.format(0, len, f)?;
            f(&mut para.mark);
            para.touch();
        }
    }
    let skipped = s.doc.settings.track_changes && s.prefs.markup.track_formatting;
    if !skipped {
        for block in &mut s.doc.glossary {
            format_blocks(&mut block.blocks, f, 0);
        }
    }
    if let Some(pend) = s.pending.as_mut() {
        f(pend);
    }
    Ok(skipped)
}

/// [`set_document_props`] for a block list outside any story (depth-limited like `para_paths`).
fn format_blocks(blocks: &mut wordcraft_doc::Blocks, f: &dyn Fn(&mut CharProps), depth: usize) {
    if depth > wordcraft_doc::PARA_WALK_DEPTH {
        return;
    }
    for blk in blocks.iter_mut() {
        match Arc::make_mut(blk) {
            wordcraft_doc::Block::Para(p) => {
                let len = p.len();
                // A range inside the paragraph can't fail; the mark is formatted regardless.
                let _ = p.format(0, len, f);
                f(&mut p.mark);
                p.touch();
            }
            wordcraft_doc::Block::Table(t) => {
                for row in &mut t.rows {
                    for cell in &mut row.cells {
                        format_blocks(&mut cell.blocks, f, depth + 1);
                    }
                }
            }
        }
    }
}

pub(super) fn macros(s: &mut Session, v: &Value) -> CmdResult {
    if let Some(d) = v.get("define") {
        let name = d.get("name").and_then(Value::as_str).unwrap_or("Macro").to_string();
        let steps: Vec<(String, Value)> = d
            .get("steps")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter().filter_map(|st| Some((st.get("command")?.as_str()?.to_string(), st.get("params").cloned().unwrap_or(json!({}))))).collect()
            })
            .unwrap_or_default();
        s.macros.insert(name, steps);
    }
    if let Some(n) = p::str(v, "delete") {
        s.macros.remove(n);
    }
    if let Some(n) = p::str(v, "run") {
        let steps = s.macros.get(n).cloned().ok_or_else(|| CmdError::Params(format!("no macro `{n}`")))?;
        let mut completed = 0;
        let open_at_start = s.documents();
        let start = open_at_start.iter().find(|d| d.active).map(|d| d.id);
        let open_before: Vec<u64> = open_at_start.iter().map(|d| d.id).collect();
        for (index, (id, params)) in steps.iter().take(10_000).enumerate() {
            if id == "tools.macros" {
                continue;
            }
            s.run(id, params).map_err(|error| {
                // A failed step has already dropped its own queue: what is left is the earlier
                // steps' Normal template changes, which a failed macro never writes.
                let unsaved =
                    if s.pending_template.is_empty() { "" } else { " (the default formatting changes of the completed steps were not saved)" };
                // The failed macro closes the documents its earlier steps opened, with their
                // unsaved edits and undo history; the document it started in keeps its edits.
                // That cleanup runs only while the starting document is still open (a step that
                // closed or replaced it leaves the new documents open), so say it only then.
                let closed = if start.is_some_and(|id| s.is_open(id)) && s.documents().iter().any(|d| !open_before.contains(&d.id)) {
                    " (the documents the completed steps opened are closed again, with their unsaved edits)"
                } else {
                    ""
                };
                CmdError::Failed(format!("Macro `{n}` stopped at step {} ({completed} completed): {error}{unsaved}{closed}", index + 1))
            })?;
            completed += 1;
        }
        return Ok(json!({"ran": n, "steps": steps.len()}));
    }
    Ok(Value::Object(
        s.macros.iter().map(|(k, v)| (k.clone(), json!(v.iter().map(|(c, p)| json!({"command": c, "params": p})).collect::<Vec<_>>()))).collect(),
    ))
}

/// Insert › Quick Parts and AutoText: this session's building blocks, and the document's own
/// (`Document::glossary`, kept in its file) in `gallery`. A name is looked up in the session's
/// first, then in the document's (`gallery` first).
pub(super) fn quick_parts(s: &mut Session, v: &Value, gallery: &str) -> CmdResult {
    let in_document = p::str(v, "in") == Some("document");
    if let Some(name) = p::str(v, "save") {
        let (a, b) = s.sel.ordered();
        if a == b {
            return Err(CmdError::Params("select the content to save".into()));
        }
        let mut frag = s.doc.copy_range(&a, &b);
        if in_document {
            if name.trim().is_empty() {
                return Err(CmdError::Params("a building block needs a name".into()));
            }
            let blocks: wordcraft_doc::Blocks = frag.blocks.into_iter().map(Arc::new).collect();
            match s.doc.glossary.iter_mut().find(|e| e.name == name && e.gallery == gallery) {
                Some(e) => e.blocks = blocks,
                None => s.doc.glossary.push(wordcraft_doc::BuildingBlock {
                    name: name.to_string(),
                    gallery: gallery.to_string(),
                    category: "General".into(),
                    blocks,
                    ..Default::default()
                }),
            }
        } else {
            frag.record_radio_origin(s.document_id());
            s.building_blocks.insert(name.to_string(), frag);
        }
    }
    if let Some(name) = p::str(v, "delete")
        && (in_document || s.building_blocks.remove(name).is_none())
        && let Some(i) = document_entry(&s.doc, name, gallery)
    {
        s.doc.glossary.remove(i);
    }
    if let Some(name) = p::str(v, "insert") {
        let frag = match s.building_blocks.get(name) {
            Some(f) => {
                let mut frag = f.clone();
                s.remap_pasted_radio_forms(&mut frag)?;
                frag
            }
            None => {
                let e = document_entry(&s.doc, name, gallery).and_then(|i| s.doc.glossary.get(i));
                let e = e.ok_or_else(|| CmdError::Params(format!("no Quick Part `{name}`")))?;
                let blocks: Vec<_> = e.blocks.iter().map(|b| (**b).clone()).collect();
                let media = s.doc.media_of_blocks(&blocks);
                wordcraft_doc::edit::Fragment::new(blocks, Default::default(), media)
            }
        };
        let at = delete_selection(s)?;
        let end = s.doc.insert_fragment(&at, &frag)?;
        s.sel = Selection::caret(end);
    }
    let document: Vec<&str> = s.doc.glossary.iter().filter(|e| e.gallery == gallery).map(|e| e.name.as_str()).collect();
    let mut parts: Vec<&str> = s.building_blocks.keys().map(String::as_str).collect();
    let mut seen: std::collections::HashSet<&str> = parts.iter().copied().collect();
    parts.extend(document.iter().copied().filter(|n| seen.insert(n)));
    Ok(json!({"parts": parts, "document": document}))
}

/// The index of the document's building block `name`, in `gallery` if there is one there.
fn document_entry(doc: &Document, name: &str, gallery: &str) -> Option<usize> {
    let g = &doc.glossary;
    g.iter().position(|e| e.name == name && e.gallery == gallery).or_else(|| g.iter().position(|e| e.name == name))
}

pub(super) fn hf_nav(s: &mut Session, dir: i32) -> CmdResult {
    let StoryRef::Part(cur) = s.sel.focus.story else { return Err(CmdError::Disabled("edit a header or footer first".into())) };
    let mut ids: Vec<u32> = Vec::new();
    for (_, sect) in s.doc.sections() {
        for id in [sect.headers.default, sect.headers.first, sect.headers.even, sect.footers.default, sect.footers.first, sect.footers.even]
            .into_iter()
            .flatten()
        {
            if !ids.contains(&id) {
                ids.push(id);
            }
        }
    }
    let i = ids.iter().position(|x| *x == cur).unwrap_or(0) as i32;
    let n = ids.len().max(1) as i32;
    let next = ids.get(((i + dir).rem_euclid(n)) as usize).copied().unwrap_or(cur);
    s.sel = Selection::caret(s.doc.start_of(StoryRef::Part(next)));
    sel_result(s)
}

/// The most ranges `select.similar` returns; `runs` still counts every match.
const MAX_SIMILAR_RANGES: usize = 500;

/// Until separate selections are supported, select only the first match. Return the first
/// [`MAX_SIMILAR_RANGES`] ranges so a caller can act on the matches without selecting the
/// differently formatted text between; `truncated` says when more matches were left out.
pub(super) fn select_similar(s: &mut Session, _: &Value) -> CmdResult {
    let f = s.sel.ordered().0;
    let target = s.doc.para_at(&f).map(|p| p.props_of_char(f.off).clone()).unwrap_or_default();
    let mut ranges = Vec::new();
    for path in s.doc.para_paths(f.story) {
        let Some(p) = s.doc.para(f.story, &path) else { continue };
        for (r, c) in p.run_ranges() {
            if *c == target {
                ranges.push(Selection {
                    anchor: Pos { story: f.story, path: path.clone(), off: r.start },
                    focus: Pos { story: f.story, path: path.clone(), off: r.end },
                });
            }
        }
    }
    let runs = ranges.len();
    if let Some(first) = ranges.first() {
        s.sel = first.clone();
        // The same corners can belong to an old column or table-cell selection.
        s.column = None;
        s.column_mode = false;
        s.pending = None;
    }
    if runs > 1 {
        s.status = format!("Selected the first of {runs} runs with similar formatting; the others are not selected.");
    }
    let truncated = runs > MAX_SIMILAR_RANGES;
    ranges.truncate(MAX_SIMILAR_RANGES);
    Ok(json!({"runs": runs, "ranges": ranges, "truncated": truncated}))
}

/// Tools › Customize Keyboard: read and change the custom keyboard shortcuts (the session's
/// [`craft_keymap::Overrides`] over the registry's keys). Without params it opens the dialog; with
/// any, it only does what they ask (no dialog).
pub(super) fn customize_keyboard(s: &mut Session, v: &Value) -> CmdResult {
    let reg = s.registry.clone();
    let mut keymap = crate::keymap::registry_keymap(&reg, s.keymap());
    let mut out = serde_json::Map::new();
    let asked = keyboard_changes(&mut keymap, &reg, v, &mut out);
    // Each part is a request of its own: what the parts before a failing one changed stays.
    *s.keymap_mut() = keymap.overrides().clone();
    let asked = asked?;
    out.insert("custom".into(), serde_json::to_value(s.keymap()).unwrap_or(Value::Null));
    if !asked {
        s.push_ui_request(json!({"open": "customizeKeyboard"}));
    }
    Ok(Value::Object(out))
}

/// The parts of a `tools.customizeKeyboard` call, applied to `keymap` in order, with their results
/// in `out`. Returns whether any part was asked for.
fn keyboard_changes(
    keymap: &mut craft_keymap::Keymap,
    reg: &crate::Registry,
    v: &Value,
    out: &mut serde_json::Map<String, Value>,
) -> Result<bool, CmdError> {
    use craft_keymap::{AssignError, Binding, Chord, CommandRef, Policy, Scope};
    let not_a_key = |key: &str| CmdError::Params(format!("`{key}` isn't a key (e.g. Mod+Shift+K, Alt+F7, F2)"));
    let pair = |x: &Value| -> Result<(CommandRef, Binding), CmdError> {
        let key = p::req_str(x, "key")?;
        let binding = Binding::parse(key).map_err(|_| not_a_key(key))?;
        Ok((CommandRef::new(p::req_str(x, "command")?), binding))
    };
    let mut asked = false;
    if p::bool(v, "reset") == Some(true) {
        asked = true;
        keymap.reset_all();
    }
    if let Some(a) = v.get("assign") {
        asked = true;
        let (command, binding) = pair(a)?;
        let assigned = keymap.assign(&command, binding, Policy::Steal).map_err(|e| match e {
            AssignError::UnknownCommand => CmdError::Params(format!("unknown command `{}`", command.id)),
            e => CmdError::Params(e.to_string()),
        })?;
        out.insert("replaced".into(), json!(assigned.taken_from.first().map(|h| h.command.id.as_str())));
    }
    if let Some(r) = v.get("remove") {
        asked = true;
        let (command, binding) = pair(r)?;
        out.insert("removed".into(), json!(keymap.remove(&command, &binding)));
    }
    if let Some(id) = p::str(v, "command") {
        asked = true;
        if reg.get(id).is_none() {
            return Err(CmdError::Params(format!("unknown command `{id}`")));
        }
        let keys: Vec<String> = keymap.bindings(&CommandRef::new(id)).iter().map(|b| b.text(&Scope::app())).collect();
        out.insert("keys".into(), json!(keys));
    }
    if let Some(key) = p::str(v, "key") {
        asked = true;
        let chord = Chord::parse(key).map_err(|_| not_a_key(key))?;
        out.insert("assignedTo".into(), json!(keymap.holder(&chord).map(|c| c.id)));
        out.insert("key".into(), json!(chord.portable()));
    }
    Ok(asked)
}

/// `tools.search`: the commands whose label, location or id hold every word of `query`, or,
/// with no query, the Search box (`ui_requests` → the UI's command search).
pub(super) fn search_commands(s: &mut Session, v: &Value) -> CmdResult {
    let Some(query) = p::str(v, "query") else {
        s.push_ui_request(json!({"open": "commands"}));
        return Ok(json!({"matches": []}));
    };
    let words: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
    let matches: Vec<Value> = if words.is_empty() {
        Vec::new()
    } else {
        s.registry
            .all()
            .iter()
            .filter(|c| {
                let hay = format!("{} {} {}", c.label, c.location, c.id).to_lowercase();
                words.iter().all(|w| hay.contains(w.as_str()))
            })
            .take(50)
            .map(|c| json!({"id": c.id, "label": c.label, "location": c.location, "shortcut": c.shortcut}))
            .collect()
    };
    Ok(json!({"matches": matches}))
}

/// Tools › Customize Ribbon: read and change the ribbon's tabs, custom groups and the Quick Access
/// Toolbar ([`crate::RibbonLayout`]). Without params it opens the dialog; with any, it only does
/// what they ask (no dialog).
pub(super) fn customize_ribbon(s: &mut Session, v: &Value) -> CmdResult {
    let reg = s.registry.clone();
    let l = &mut s.ribbon;
    let e = CmdError::Params;
    let str_of = |x: &Value, k: &str| x.get(k).and_then(Value::as_str).map(str::to_string);
    let req = |x: &Value, k: &str| p::req_str(x, k).map(str::to_string);
    let by = |x: &Value| x.get("by").and_then(Value::as_i64).ok_or_else(|| e("`by` (integer, e.g. -1 or 1) is required".into()));
    let mut out = serde_json::Map::new();
    let mut asked = false;
    if let Some(x) = v.get("layout") {
        asked = true;
        *l = crate::RibbonLayout::from_value(x);
        l.retain_known(&reg);
    }
    if let Some(r) = v.get("reset") {
        asked = true;
        match (r.as_bool(), r.as_str()) {
            (Some(true), _) => *l = crate::RibbonLayout::default(),
            (_, Some("ribbon")) => l.reset_ribbon(),
            (_, Some("qat")) => l.reset_qat(),
            _ => return Err(e("`reset` is true, \"ribbon\" or \"qat\"".into())),
        }
    }
    for (key, hidden) in [("hide", true), ("show", false)] {
        if let Some(tab) = p::str(v, key) {
            asked = true;
            l.set_hidden(tab, hidden).map_err(e)?;
        }
    }
    if let Some(x) = v.get("newTab") {
        asked = true;
        let name = l.new_tab(str_of(x, "name").as_deref(), str_of(x, "after").as_deref()).map_err(e)?;
        out.insert("tab".into(), json!(name));
    }
    if let Some(x) = v.get("newGroup") {
        asked = true;
        let name = l.new_group(&req(x, "tab")?, str_of(x, "name").as_deref()).map_err(e)?;
        out.insert("group".into(), json!(name));
    }
    if let Some(x) = v.get("add") {
        asked = true;
        let added = l.add(&reg, &req(x, "tab")?, &req(x, "group")?, &req(x, "command")?, str_of(x, "after").as_deref()).map_err(e)?;
        out.insert("added".into(), json!(added));
    }
    if let Some(x) = v.get("remove") {
        asked = true;
        l.remove(&req(x, "tab")?, str_of(x, "group").as_deref(), str_of(x, "command").as_deref()).map_err(e)?;
    }
    if let Some(x) = v.get("rename") {
        asked = true;
        let name = l.rename(&req(x, "tab")?, str_of(x, "group").as_deref(), &req(x, "to")?).map_err(e)?;
        out.insert("name".into(), json!(name));
    }
    if let Some(x) = v.get("move") {
        asked = true;
        l.move_by(&req(x, "tab")?, str_of(x, "group").as_deref(), str_of(x, "command").as_deref(), by(x)?).map_err(e)?;
    }
    if let Some(id) = p::str(v, "qatAdd") {
        asked = true;
        out.insert("added".into(), json!(l.qat_add(&reg, id, None).map_err(e)?));
    }
    if let Some(id) = p::str(v, "qatRemove") {
        asked = true;
        out.insert("removed".into(), json!(l.qat_remove(id)));
    }
    if let Some(x) = v.get("qatMove") {
        asked = true;
        l.qat_move(&req(x, "command")?, by(x)?).map_err(e)?;
    }
    out.insert("tabs".into(), serde_json::to_value(l.tabs().as_ref()).unwrap_or(Value::Null));
    out.insert("qat".into(), json!(l.qat()));
    if !asked {
        s.push_ui_request(json!({"open": "customizeRibbon"}));
    }
    Ok(Value::Object(out))
}

/// The rows of an `insert.spreadsheet` call: `values` (a rectangular array of cells) or `csv`.
pub(super) fn spreadsheet_rows(v: &Value) -> Result<Vec<Vec<String>>, CmdError> {
    // The CSV fallback is for an absent `values`; an explicit null is a malformed argument.
    let Some(values) = v.get("values") else {
        let rows = crate::cmd::mailings::parse_csv(p::str(v, "csv").unwrap_or("A,B,C\n1,2,3\n4,5,6"), &TABLE_LIMITS)
            .map_err(|e| CmdError::Failed(format!("{e}; a table holds at most {MAX_TABLE_ROWS} rows of {MAX_COLS} columns")))?;
        // A table holds so many rows: a longer list would lose its records quietly, because
        // the table the command inserts is shorter than the list.
        if rows.len() > MAX_TABLE_ROWS {
            return Err(CmdError::Failed(format!("a table holds at most {MAX_TABLE_ROWS} rows")));
        }
        return Ok(rows);
    };
    let list = values.as_array().ok_or_else(|| CmdError::Params("`values` must be an array of rows".into()))?;
    if list.is_empty() || list.len() > 1000 {
        return Err(CmdError::Params("`values` needs 1 to 1000 rows".into()));
    }
    let mut rows: Vec<Vec<String>> = Vec::with_capacity(list.len());
    for (r, row) in list.iter().enumerate() {
        let cells = row.as_array().ok_or_else(|| CmdError::Params(format!("`values` row {} is not an array", r + 1)))?;
        if cells.is_empty() || cells.len() > 63 {
            return Err(CmdError::Params(format!("`values` row {} needs 1 to 63 cells", r + 1)));
        }
        if rows.first().is_some_and(|f| f.len() != cells.len()) {
            return Err(CmdError::Params(format!(
                "`values` row {} has {} cells, row 1 has {}",
                r + 1,
                cells.len(),
                rows.first().map_or(0, Vec::len)
            )));
        }
        let mut out = Vec::with_capacity(cells.len());
        for cell in cells {
            out.push(match cell {
                Value::String(x) => x.clone(),
                Value::Number(x) => x.to_string(),
                Value::Bool(x) => x.to_string(),
                Value::Null => String::new(),
                _ => return Err(CmdError::Params(format!("`values` row {} holds a cell that is not text, a number, a boolean or null", r + 1))),
            });
        }
        rows.push(out);
    }
    Ok(rows)
}
