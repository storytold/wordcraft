//! Two cleanup macros ported from the user's Word VBA template:
//! `tools.cleanUnusedStyles` removes unused custom styles ("ghost" styles), and
//! `tools.selectAllTables` selects every table in the document at once. Both mirror the VBA
//! semantics conservatively: built-in styles and anything still referenced stay, and the table
//! selection uses the same disjoint `ColumnBlock.segments` representation as `styles.selectAll`
//! so the body text between tables is never part of the selection.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use serde_json::{Value, json};
use wordcraft_doc::{Block, Path, Pos, StoryRef, StyleKind};
use wordcraft_layout::styleref;

use crate::{CmdError, CmdResult, CommandSpec, ColumnBlock, Selection, Session, cmd::references::FieldCode};

/// Field targets are names, not style ids. Keep them distinguishable from direct references so a
/// paragraph using style id `ProjectHeading` cannot make an unrelated style renamed to that same
/// display name look used (#10127 round-9 review).
/// A candidate carries both its id and display name so bulk removal can filter by id and report
/// the captured name without rescanning the stylesheet for every deletion (#10127 review).
struct StyleCandidate {
    id: String,
    name: String,
}

/// Shared guard for the command spec and handler. Putting it in `.when(...)` makes dispatch refuse
/// the command before macro recording or command discovery marks it enabled; the handler keeps the
/// same check for direct calls. Preview deliberately has no guard and stays read-only available.
fn cleanup_protection_reason(s: &Session) -> Option<&'static str> {
    if !crate::cmd::protect::enforced(&s.doc) {
        return None;
    }
    if s.doc.settings.protect_formatting {
        return Some("formatting is restricted: stop protection before cleaning unused styles");
    }
    if s.doc.settings.protection.as_deref() == Some("trackedChanges") {
        // Style deletion removes the definition before the formatting recorder can compare it,
        // so Review would have no revision to accept or reject.
        return Some("tracked changes are enforced: stop protection before cleaning unused styles");
    }
    // An editable exception permits local edits, but not deletion of a style definition: the
    // protected post-check requires every existing definition to remain unchanged. Refuse up
    // front in every editing-restricted mode instead of failing the post-check after the delete.
    if crate::cmd::protect::editing_restricted(&s.doc) {
        return Some("editing is restricted: stop protection before cleaning unused styles");
    }
    None
}

pub fn specs() -> Vec<CommandSpec> {
    vec![
        CommandSpec::new("tools.cleanUnusedStyles", "Clean Unused Styles", "View › Macros", clean_unused_styles)
            .when(cleanup_protection_reason)
            .params("{keep?: [styleId], delete?: [styleId]} → {before, after, deleted, kept, protected, failed, deletedStyles}"),
        CommandSpec::new("tools.previewUnusedStyles", "Preview Unused Styles", "View › Macros", preview_unused_styles)
            .params("{} → {candidates: [{id, name}], kept, protected}")
            .pure(),
        CommandSpec::new("tools.selectAllTables", "Select All Tables", "View › Macros", select_all_tables)
            .params("{} → {count, tables}")
            .pure(),
    ]
}

/// Stories to scan: body plus every part (headers, footers, notes, text boxes, …).
fn stories(s: &Session) -> Vec<StoryRef> {
    std::iter::once(StoryRef::Body).chain(s.doc.parts.keys().map(|k| StoryRef::Part(*k))).collect()
}

/// Style ids held in run properties (a content control's `w:sdtPr/w:rPr`, or its inline
/// `ControlStart`). A style named only there is still used by the saved control.
fn collect_run_props_style(props: Option<&wordcraft_doc::props::CharProps>, used: &mut BTreeSet<String>) {
    let Some(mut props) = props else { return };
    // A native document can nest saved revisions (`old.fmtChange.old.style`). Native save writes
    // every saved style verbatim, so follow the whole chain, not just the first old link
    // (#10127 current-head review).
    for _ in 0..64 {
        if let Some(id) = &props.style {
            used.insert(id.clone());
        }
        let Some(next) = props.fmt_change.as_ref() else { break };
        props = &next.old;
    }
}

/// Style ids held in paragraph properties, following every saved `fmtChange.old` link. Native
/// documents can nest revisions two levels deep; a scan that stops at the first `old` record
/// offers a style for deletion while the saved document still names it (#10127 current-head
/// review).
fn collect_para_props_style(props: Option<&wordcraft_doc::props::ParaProps>, used: &mut BTreeSet<String>) {
    let Some(mut props) = props else { return };
    for _ in 0..64 {
        if let Some(id) = &props.style {
            used.insert(id.clone());
        }
        let Some(next) = props.fmt_change.as_ref() else { break };
        props = &next.old;
    }
}

fn collect_table_props_style(props: Option<&wordcraft_doc::props::TableProps>, used: &mut BTreeSet<String>) {
    let Some(mut props) = props else { return };
    for _ in 0..64 {
        if let Some(id) = &props.style {
            used.insert(id.clone());
        }
        let Some(next) = props.fmt_change.as_ref() else { break };
        props = &next.old;
    }
}

/// A content control's `w:sdtEndPr/w:rPr/w:rStyle` can name a style that appears nowhere in the
/// typed run properties. Native save writes that XML verbatim, so cleanup must keep the style it
/// names (#10127 current-head review).
fn decode_xml_attr(raw: &str) -> String {
    // Native XML stores `&` as `&amp;`; comparing the raw attribute text against the decoded
    // style id misses definitions whose id contains an entity (#10127 current-head review).
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(pos) = rest.find('&') {
        out.push_str(&rest[..pos]);
        rest = &rest[pos..];
        // An entity ends at the next `;` or `&`, whichever comes first. Searching for a
        // semicolon anywhere later makes N ampersands before one semicolon rescan the same
        // suffix N times (quadratic on a hostile native attribute) (#10127 round-9 review).
        let Some(next) = rest[1..].find(|c| c == '&' || c == ';') else { break };
        let end = next + 1;
        if rest.as_bytes()[end] == b'&' {
            out.push('&');
            rest = &rest[1..];
            continue;
        }
        let entity = &rest[1..end];
        let decoded = match entity {
            "amp" => Some('&'), "lt" => Some('<'), "gt" => Some('>'),
            "quot" => Some('\"'), "apos" => Some('\''),
            _ => entity.strip_prefix('#').and_then(|n| {
                let n = if let Some(hex) = n.strip_prefix('x').or_else(|| n.strip_prefix('X')) {
                    u32::from_str_radix(hex, 16).ok()
                } else { n.parse::<u32>().ok() };
                n.and_then(char::from_u32)
            }),
        };
        if let Some(c) = decoded {
            out.push(c);
            rest = &rest[end + 1..];
        } else {
            out.push('&');
            rest = &rest[1..];
        }
    }
    out.push_str(rest);
    out
}

/// The index of a tag's closing `>`: the first one outside a quoted attribute value, so a
/// style id such as `A>B` stored in an attribute does not truncate the tag and lose the
/// reference (#10131 review).
fn tag_close(xml: &str) -> Option<usize> {
    let mut in_quote = false;
    let mut quote = ' ';
    for (i, c) in xml.char_indices() {
        if in_quote {
            if c == quote {
                in_quote = false;
            }
        } else if c == '"' || c == '\'' {
            in_quote = true;
            quote = c;
        } else if c == '>' {
            return Some(i);
        }
    }
    None
}

fn collect_end_pr_styles(xml: &str, used: &mut BTreeSet<String>) {
    let mut rest = xml;
    while let Some(pos) = rest.find("rStyle") {
        rest = &rest[pos + 6..];
        let Some(gt) = tag_close(rest) else { break };
        let tag = &rest[..gt];
        // Both quote styles are valid XML; reading only double-quoted `w:val` drops a style
        // named in a single-quoted attribute (#10127 current-head review).
        'attr: for key in ["w:val", "val"] {
            if let Some(i) = tag.find(key) {
                let after = &tag[i + key.len()..];
                let after = after.trim_start();
                let Some(eq) = after.strip_prefix('=') else { continue };
                let mut after = eq.trim_start();
                let Some(quote) = after.chars().next() else { continue };
                if quote != '\"' && quote != '\'' { continue }
                after = &after[quote.len_utf8()..];
                if let Some(end) = after.find(quote) {
                    used.insert(decode_xml_attr(&after[..end]));
                    break 'attr;
                }
            }
        }
        rest = &rest[gt + 1..];
    }
}

fn collect_control_style(c: &wordcraft_doc::control::ContentControl, used: &mut BTreeSet<String>) {
    collect_run_props_style(c.run_props.as_ref(), used);
    // `rprXml` is the saved `w:sdtPr/w:rPr`; the typed props may be absent for a native control,
    // so both must be scanned or native save writes a dangling id (#10127 current-head review).
    collect_end_pr_styles(&c.rpr_xml, used);
    collect_end_pr_styles(&c.end_pr_xml, used);
}

fn collect_control_styles(wrap: &wordcraft_doc::control::ControlWrap, used: &mut BTreeSet<String>) {
    for c in &wrap.open {
        collect_control_style(c, used);
    }
}

/// Collect every paragraph/character/table style id actually referenced by content. Walks nested
/// tables recursively, like the VBA `ScanStory` walking `rng.Paragraphs`.
/// Walk one block: paragraphs (including runs, marks and objects) and nested table cells.
fn walk_block(b: &wordcraft_doc::Block, used: &mut BTreeSet<String>, field_names: &mut BTreeSet<String>) {
    match b {
            Block::Para(p) => {
                for o in &p.objects {
                    match o {
                        wordcraft_doc::InlineObject::ControlStart { control, .. } => {
                            collect_control_style(control, used);
                        }
                        // A phonetic guide's ruby text carries its own character style;
                        // deleting it would silently change how the ruby is drawn.
                        wordcraft_doc::InlineObject::Ruby { props, .. } => {
                            collect_run_props_style(Some(props.as_ref()), used);
                        }
                        // A STYLEREF field can name a style in a header before any
                        // paragraph uses it; the saved instruction still depends on it.
                        wordcraft_doc::InlineObject::Field { instr, .. } => {
                            let fc = FieldCode::parse(instr);
                            // Use the same parser as layout: quoted names stay whole and unquoted
                            // multi-word names are joined, so `STYLEREF Chapter Title` keeps the
                            // `Chapter Title` definition (#10127 round-9 review).
                            if fc.name.eq_ignore_ascii_case("STYLEREF") {
                                let name = styleref::parse(instr).style;
                                if !name.is_empty() {
                                    // Field targets are names, not style ids. Keep them in their
                                    // own collection: a real id beginning with the marker must
                                    // never be reinterpreted as a field's style name.
                                    field_names.insert(name);
                                }
                            }
                        }
                        _ => {}
                    }
                }
                collect_para_props_style(Some(&p.props), used);
                // Deleting a paragraph's text keeps its mark formatting; that style is
                // still used for paragraph metrics even when no run refers to it.
                collect_run_props_style(Some(&p.mark), used);
                // Follow the whole saved chain for runs too: native save writes every
                // `fmtChange.old.style`, including a second-level one, even when no live run
                // uses it (#10127 round-9 review).
                for r in &p.runs {
                    collect_run_props_style(Some(&r.props), used);
                }
            }
            Block::Table(t) => {
                collect_control_styles(&t.controls, used);
                collect_table_props_style(Some(&t.props), used);
                for row in &t.rows {
                    collect_control_styles(&row.controls, used);
                    for cell in &row.cells {
                        collect_control_styles(&cell.controls, used);
                        walk_blocks(&cell.blocks, used, field_names);
                    }
                }
            }
    }
}

fn walk_blocks(blocks: &wordcraft_doc::Blocks, used: &mut BTreeSet<String>, field_names: &mut BTreeSet<String>) {
    for b in blocks {
        walk_block(&**b, used, field_names);
    }
}

/// A `Fragment` owns plain `Block`s; document stories and text-box parts store `Arc<Block>`s.
fn walk_fragment_blocks(blocks: &[wordcraft_doc::Block], used: &mut BTreeSet<String>, field_names: &mut BTreeSet<String>) {
    for b in blocks {
        walk_block(b, used, field_names);
    }
}

/// A saved fragment can reintroduce its style ids on a later Paste or Quick Parts insertion.
fn collect_fragment_styles(f: &wordcraft_doc::edit::Fragment, used: &mut BTreeSet<String>, field_names: &mut BTreeSet<String>) {
    walk_fragment_blocks(&f.blocks, used, field_names);
    for part in f.parts.values() {
        walk_blocks(&part.blocks, used, field_names);
    }
}

pub(crate) fn collect_used_styles(s: &Session) -> BTreeSet<String> {
    let mut used = BTreeSet::new();
    let mut field_names = BTreeSet::new();
    // The stylesheet's document defaults name styles even when no run or paragraph uses them.
    // Native save writes `defaultChr.style` / `defaultPara.style` verbatim, so deleting their
    // definitions leaves dangling ids (#10127 full-review finding 4901852844).
    collect_run_props_style(Some(&s.doc.styles.default_chr), &mut used);
    // `defaultPara` can carry a pending format change too; its old style id is written verbatim
    // on native save, so it must be kept just like `defaultChr.fmtChange.old.style`
    // (#10127 full-review finding 4902428231).
    collect_para_props_style(Some(&s.doc.styles.default_para), &mut used);
    for story in stories(s) {
        if let Some(blocks) = s.doc.story(story) {
            walk_blocks(blocks, &mut used, &mut field_names);
        }
    }
    // A character style picked with a collapsed caret lives only in `s.pending` until the next
    // typed run. Cleanup must keep it or that run would name a definition that no longer exists.
    collect_run_props_style(s.pending.as_ref(), &mut used);
    // Quick Parts and custom note separators are stored outside `doc.parts`. A style can be
    // referenced only there, so skipping these blocks would delete a definition that saved
    // content still uses.
    for entry in &s.doc.glossary {
        if !entry.style.is_empty() {
            used.insert(entry.style.clone());
        }
        walk_blocks(&entry.blocks, &mut used, &mut field_names);
    }
    // Session Quick Parts (`insert.quickParts` without `"in":"document"`) and stored clipboard
    // fragments can reintroduce a style id on a later insertion even after all live text moved
    // off it. Scan their blocks and text-box parts with the same walker (#10127 review).
    for f in s.building_blocks.values() {
        collect_fragment_styles(f, &mut used, &mut field_names);
    }
    if let Some(f) = &s.clipboard {
        collect_fragment_styles(f, &mut used, &mut field_names);
    }
    for item in s.clip_history.items() {
        collect_fragment_styles(&item.fragment, &mut used, &mut field_names);
    }
    for sep in [&s.doc.footnote_separators, &s.doc.endnote_separators] {
        for blocks in [&sep.separator, &sep.continuation_separator, &sep.continuation_notice]
            .into_iter().flatten()
        {
            walk_blocks(blocks, &mut used, &mut field_names);
        }
    }
    // Numbering levels can reference styles for list labels (abstract levels and per-num
    // overrides). Layout resolves those styles, so cleanup must not delete them.
    for a in &s.doc.numbering.abstracts {
        for lvl in &a.levels {
            // A level's label formatting can name a style only in fmtChange.old while its live
            // chr.style is unset. Native save writes the old id verbatim, so collect both current
            // and old ids with the shared helper (#10127 review). Keep the level's paragraph style.
            collect_run_props_style(Some(&lvl.chr), &mut used);
            if let Some(id) = &lvl.style {
                used.insert(id.clone());
            }
        }
    }
    for n in &s.doc.numbering.nums {
        for (_, lvl) in &n.level_overrides {
            // Same old-id gap applies to the per-num level overrides (#10127 review).
            collect_run_props_style(Some(&lvl.chr), &mut used);
            if let Some(id) = &lvl.style {
                used.insert(id.clone());
            }
        }
    }
    // Resolve only field-name references. Direct paragraph/run/table references were inserted as
    // ids and must not be reinterpreted as another style's display name (#10127 round-9 review).
    // Field names are collected separately, so an id that itself starts with the marker is still
    // an id (#10127 full-review finding 4897523217).
    // Build one lower-cased id/name index and resolve every STYLEREF target against it, matching
    // layout's `StyleIndex::target`. A nested scan of the stylesheet per field target is quadratic
    // (8000 targets x 8000 styles = 64M) and runs in both preview and cleanup before approval
    // filtering (#10127 full-review finding 4900813700).
    let mut styleref_index: HashMap<String, String> = HashMap::new();
    for st in &s.doc.styles.styles {
        styleref_index.entry(st.name.to_lowercase()).or_insert_with(|| st.id.clone());
        styleref_index.insert(st.id.to_lowercase(), st.id.clone());
    }
    for name in field_names {
        // Layout resolves a numeric STYLEREF to the stylesheet definition named `heading N`
        // (or an id `HeadingN`), not to the literal id `1`. Cleanup must retain that same
        // definition or it would delete a style a saved field still targets (#10127 review).
        if let Ok(level) = name.trim().parse::<u8>() {
            // Every successfully parsed numeric target is resolved here, before the name lookup.
            // Layout resolves 1-9 to `heading N` and returns no target for out-of-range numbers;
            // falling through would retain an unrelated custom style merely named `10` even when
            // the caller explicitly approves its id (#10127 full-review finding 4901852846).
            if (1..=9).contains(&level) {
                let id = styleref_index.get(&format!("heading {level}"))
                    .or_else(|| styleref_index.get(&format!("heading{level}")))
                    .cloned()
                    .unwrap_or_else(|| format!("Heading{level}"));
                used.insert(id);
            }
            continue;
        }
        // Layout lower-cases the target and looks it up by id or display name; mirror that so a
        // field target keeps exactly the definition layout will resolve (#10127 review).
        if let Some(id) = styleref_index.get(&name.to_lowercase()) {
            used.insert(id.clone());
        }
    }
    // `insert.link` always assigns the exact `Hyperlink` id without restoring the definition. A
    // native document can carry a non-builtin `Hyperlink` style with no existing links; deleting
    // it here would leave the next inserted link pointing at a missing style (#10127 full-review
    // finding 4900813702). Other custom character styles stay eligible.
    used.insert("Hyperlink".to_string());
    // `insert.header` / `insert.footer` assign the exact `Header` / `Footer` id without restoring
    // the definition. A native document can carry a custom, non-default definition with no header
    // yet; deleting it makes the next inserted header resolve as Normal (#10127 review). Keep the
    // exact ids as implicit references, as with `Hyperlink`; unrelated custom styles stay eligible.
    used.insert("Header".to_string());
    used.insert("Footer".to_string());
    // Insert Caption / Insert Table of Contents install these exact ids when the document has no
    // definition yet, but reuse an existing custom, non-default one. A native document can carry
    // such a definition with no caption/TOC inserted; deleting it here would make the first
    // inserted caption/TOC fall back to the built-in formatting. Keep the exact ids as implicit
    // references (#10127 full-review finding 4901852850).
    used.insert("Caption".to_string());
    used.insert("TOCHeading".to_string());
    // `insert.coverPage` assigns these exact ids without restoring their definitions. A custom,
    // unused Title/Subtitle would otherwise be deleted and the inserted cover page would fall
    // back to Normal formatting (#10127 current-head review).
    used.insert("Title".to_string());
    used.insert("Subtitle".to_string());
    // `insert.signatureLine` assigns this exact id, so keep a custom definition with no signature
    // yet (#10127 current-head review).
    used.insert("NoSpacing".to_string());
    // TOC generation installs `TOC{level}` (levels 1..=9) for every heading level it sees, but
    // reuse a document's own non-default definition when present. Cleanup removing a custom TOC1
    // makes the first generated TOC fall back to the built-in style instead of the document's
    // formatting. Retain the exact entry-style ids as implicit references (#10127 review).
    for level in 1..=9u8 {
        used.insert(format!("TOC{level}"));
    }
    // The bibliography generator reuses an existing `ListEntry` definition and applies it to the
    // generated entry paragraphs; without one it installs the stock definition. Cleanup must not
    // delete a custom, currently unused copy or the first bibliography loses the document's
    // formatting (#10127 current-head review). Other custom styles remain eligible.
    used.insert("ListEntry".to_string());
    // `para.heading1/2/3` look the exact id up without installing a missing built-in (the full
    // `para.headingN` family is registered for 1..=3 in cmd/para.rs). A custom, unused Heading2
    // with no built-in copy left would make the shortcut fail with `no style Heading2`. Keep these
    // shortcut ids as implicit roots like Hyperlink/Header/Footer; other custom styles stay eligible.
    // Outline demotion also reuses the exact `Heading{n}` id for every level 1..=9: `ensure_heading_style`
    // only installs a built-in when the id is absent, so deleting an unused custom Heading4 makes a
    // later demotion fall back to the built-in instead of the document's own formatting (#10127
    // review). Retain the whole Heading1..Heading9 id family as implicit roots.
    for level in 1..=9u8 {
        used.insert(format!("Heading{level}"));
    }
    // `list.apply` / the Bullets and Numbering commands assign the exact `ListParagraph` id to a
    // Normal paragraph without restoring the definition. A native document with that custom style
    // but no list yet would otherwise lose it here and fall back to Normal formatting on the
    // first list created after cleanup (#10127 review, finding 4901600246).
    used.insert("ListParagraph".to_string());
    // Insert Footnote / Insert Endnote assign these exact ids without restoring definitions. A
    // native document with no notes can carry custom, non-builtin definitions that cleanup would
    // remove, leaving the first inserted note unresolved (#10127 review, finding 4901600252).
    used.insert("FootnoteText".to_string());
    used.insert("FootnoteReference".to_string());
    used.insert("EndnoteText".to_string());
    used.insert("EndnoteReference".to_string());
    // Line numbering renders through a character style that no run may name. Layout resolves it
    // by exact id or display name, so keep the definition layout would actually use, including a
    // localized one such as `Zeilennummer` (#10127 current-head review).
    // Match layout's lookup exactly: the canonical id wins regardless of stylesheet order, then
    // a case-insensitive display-name match restricted to character styles. A localized id with
    // the built-in name (e.g. `Zeilennummer`) must survive cleanup (#10127 current-head review).
    let line_number_id = s.doc.styles.get("LineNumber").map(|st| st.id.clone())
        .or_else(|| s.doc.styles.styles.iter()
            .find(|st| st.kind == StyleKind::Character && st.name.eq_ignore_ascii_case("line number"))
            .map(|st| st.id.clone()));
    if let Some(id) = line_number_id {
        used.insert(id);
    }
    // A plain-text content control renders its placeholder in the style selected by display name
    // (case-insensitive), which can be a custom id rather than `PlaceholderText` itself. Keeping
    // only the literal id would delete the definition the next inserted control resolves
    // (#10127 current-head review).
    if let Some(st) = s.doc.styles.styles.iter()
        .find(|st| st.kind == StyleKind::Character && st.name.eq_ignore_ascii_case("Placeholder Text"))
    {
        used.insert(st.id.clone());
    }
    // If there is no placeholder definition yet, inserting the first plain-text control creates
    // `PlaceholderText` based on `DefaultParagraphFont` without recreating the base. Keep that
    // base so the new style still inherits its formatting (#10127 round-9 review). The control
    // resolves its style by display name, so only a definition named "Placeholder Text" counts as
    // already present: an id-only `PlaceholderText` with a different name is a deletion candidate
    // and would leave the new control without a base (#10127 local-review follow-up).
    let has_placeholder = s.doc.styles.styles.iter()
        .any(|st| st.kind == StyleKind::Character && st.name.eq_ignore_ascii_case("Placeholder Text"));
    if !has_placeholder && let Some(st) = s.doc.styles.get("DefaultParagraphFont") {
        used.insert(st.id.clone());
    }
    // Copy Formatting and the active format painter hold a paragraph/character style that no
    // paragraph may use any more: applying the buffer later would name a deleted definition.
    collect_run_props_style(s.copied_format.as_ref().map(|(c, _)| c), &mut used);
    if let Some((_, Some(para))) = &s.copied_format
        && let Some(id) = &para.style
    {
        used.insert(id.clone());
    }
    if let Some((c, para, _)) = &s.painter {
        collect_run_props_style(Some(c), &mut used);
        if let Some(para) = para
            && let Some(id) = &para.style
        {
            used.insert(id.clone());
        }
    }
    used
}

/// Character-property style ids referenced by a style, including every conditional-format region
/// of a table style (`headerChr`, band regions, corner regions, …). Native save writes the retained
/// table style verbatim, so a style named only there must survive cleanup (#10127 full-review
/// finding 4901852854). Dependencies of table styles being removed are excluded by the caller.
fn style_char_deps(st: &wordcraft_doc::styles::Style) -> Vec<String> {
    // A retained definition can name a dependency in its live char/paragraph properties or in the
    // pre-change properties of an unresolved fmtChange. Native save writes both verbatim, so
    // collect current and old ids exactly like the content region scan does; a definition being
    // deleted is skipped by both callers and must not keep its own dependencies alive (#10127
    // review).
    let mut out = Vec::new();
    let mut direct = BTreeSet::new();
    collect_run_props_style(Some(&st.chr), &mut direct);
    out.extend(direct);
    {
        let mut ids = BTreeSet::new();
        collect_para_props_style(Some(&st.para), &mut ids);
        out.extend(ids);
    }
    if let Some(table) = &st.table {
        for part in wordcraft_doc::styles::TablePart::ALL {
            // A retained region can carry a style only in fmtChange.old with the live chr.style
            // unset. Native save writes that id verbatim, so collect current and old ids from the
            // region's character properties (#10127 review). Dependencies are seeded only from
            // definitions that survive (both callers skip candidates in the delete set).
            let mut ids = BTreeSet::new();
            collect_run_props_style(Some(&table.part(part).chr), &mut ids);
            out.extend(ids);
        }
        // The stored `regions` map can hold a character style that `part(part)` does not expose:
        // it takes paragraph marks from a different field. Native save still writes the map
        // entry, so deleting its style would leave a dangling id (#10127 current-head review).
        for region in table.regions.values() {
            let mut ids = BTreeSet::new();
            collect_run_props_style(Some(&region.chr), &mut ids);
            out.extend(ids);
        }
    }
    out
}

/// Style ids named by a retained style's unresolved formatting revisions. Like
/// [`style_char_deps`] for live properties, this follows both the current style id and a nested
/// `fmtChange.old.style` in each revision's pre-change props: a native document can store a
/// dependency only at that depth, and a native save writes it verbatim, so deleting its target
/// would leave a dangling id (#10127 review, finding 4903777256).
fn style_change_deps(st: &wordcraft_doc::styles::Style) -> Vec<String> {
    let mut out = Vec::new();
    let mut direct = BTreeSet::new();
    if let Some(change) = &st.para_change {
        {
            let mut ids = BTreeSet::new();
            collect_para_props_style(Some(&change.old), &mut ids);
            out.extend(ids);
        }
    }
    if let Some(change) = &st.chr_change {
        collect_run_props_style(Some(&change.old), &mut direct);
    }
    out.extend(direct);
    out
}

/// Strip the linked-style twin suffix (`X Char`, `X 字符`, `X字符`) as the VBA `StripTwin` does.
fn strip_twin(name: &str) -> &str {
    let mut out = name;
    loop {
        if let Some(v) = out.strip_suffix(" Char") {
            out = v;
        } else if let Some(v) = out.strip_suffix(" 字符") {
            out = v;
        } else if let Some(v) = out.strip_suffix("字符") {
            out = v;
        } else {
            return out;
        }
    }
}

/// One lookup per style display name, built once per cleanup plan. Exact ids are still checked
/// before names by callers; the name map preserves `StyleSheet::find`'s first-definition rule for
/// duplicate display names (#10127 round-9 review).
struct StyleIndex {
    names: BTreeMap<String, String>,
}

impl StyleIndex {
    fn new(s: &Session) -> Self {
        let mut names = BTreeMap::new();
        for st in &s.doc.styles.styles {
            names.entry(st.name.to_ascii_lowercase()).or_insert_with(|| st.id.clone());
        }
        Self { names }
    }

    fn id_for_name(&self, name: &str) -> Option<&str> {
        self.names.get(&name.to_ascii_lowercase()).map(String::as_str)
    }
}

/// Whether a style's linked twin is in use (VBA `TwinInUse`). The document's own naming uses
/// `id`/`name` with `linked` references, so check both the explicit link and the suffix forms.
fn twin_in_use(s: &Session, index: &StyleIndex, id: &str, name: &str, used: &BTreeSet<String>) -> bool {
    let base = strip_twin(name);
    if base != name {
        return used.contains(base) || index.id_for_name(base).is_some_and(|id| used.contains(id));
    }
    if s.doc.styles.get(id).and_then(|st| st.linked.as_deref()).is_some_and(|l| used.contains(l)) {
        return true;
    }
    [" Char", " 字符", "字符"].iter().any(|suffix| {
        let twin = format!("{base}{suffix}");
        // An exact id wins over a display-name twin, even when that exact definition is unused.
        // Only fall back to the first display-name match when no definition owns the exact id
        // (#10127 round-10 review).
        if s.doc.styles.get(&twin).is_some() {
            used.contains(&twin)
        } else {
            index.id_for_name(&twin).is_some_and(|id| used.contains(id))
        }
    })
}

/// Styles that would be deleted, plus the kept/protected summary, before anything is removed.
/// `keep` holds style ids the user unticked in the preview dialog; they stay for this run.
fn deletion_plan(
    s: &Session,
    keep: &BTreeSet<String>,
    approved: Option<&BTreeSet<String>>,
) -> (Vec<StyleCandidate>, Vec<String>, BTreeSet<String>) {
    let used = collect_used_styles(s);
    let index = StyleIndex::new(s);
    // Count ids once: a per-candidate scan was quadratic with thousands of custom styles.
    let mut id_counts: BTreeMap<&str, usize> = BTreeMap::new();
    for st in &s.doc.styles.styles {
        *id_counts.entry(st.id.as_str()).or_default() += 1;
    }
    let mut to_delete: Vec<StyleCandidate> = Vec::new();
    let mut kept: Vec<String> = Vec::new();

    // Classify: built-ins and referenced custom styles stay; unused custom styles go.
    // A .docx may mark a built-in table style custom (`w:customStyle="1"`); recognise it by
    // id/name as `table.deleteStyle` does, so cleanup never removes the style new tables take.
    for st in &s.doc.styles.styles {
        // Native JSON can mark Normal custom while paragraphs still resolve through it. Keep it
        // as an implicit root independently of the `builtin` flag (#10127 round-10 review).
        if st.id.eq_ignore_ascii_case("Normal") || st.name.eq_ignore_ascii_case("Normal") {
            kept.push(format!("{}（隐式根）", st.name));
            continue;
        }
        // A document can designate its own localized style as the default for its kind
        // (`w:default`, builtin=false). Deleting it loses that designation on the next
        // native save even when no table names it explicitly (#10127 review, cleanup_tools.rs:376).
        if st.default {
            kept.push(format!("{}（文档默认）", st.name));
            continue;
        }
        if st.builtin || (st.kind == StyleKind::Table && super::table_style::is_builtin_table_style(st)) {
            continue;
        }
        // A duplicated id is ambiguous: `get` and `remove` both select the first definition, so
        // deleting by this id could remove a built-in or another style the user did not target.
        if id_counts.get(st.id.as_str()).copied().unwrap_or(0) > 1 {
            kept.push(format!("{}（ID 重复）", st.name));
            continue;
        }
        let by_id = used.contains(&st.id) || index.id_for_name(&st.name).is_some_and(|id| used.contains(id));
        if by_id {
            kept.push(st.name.clone());
            continue;
        }
        // An unresolved formatting revision lives on the style definition. Deleting the style
        // deletes the revision too, leaving no way to accept or reject it (#10127 round-8 review).
        if st.para_change.is_some() || st.chr_change.is_some() {
            kept.push(format!("{}（修订未处理）", st.name));
            continue;
        }
        // A linked twin that is still used is kept to avoid deleting only half of a pair.
        if twin_in_use(s, &index, &st.id, &st.name, &used) {
            kept.push(format!("{}（孪生在用）", st.name));
            continue;
        }
        // A style whose twin name is not the base name is a twin itself: keep it as VBA does.
        if strip_twin(&st.name) != st.name {
            kept.push(format!("{}（使用中）", st.name));
            continue;
        }
        to_delete.push(StyleCandidate { id: st.id.clone(), name: st.name.clone() });
    }

    // Unticked in the preview dialog: keep this time but still let it protect its parents.
    if !keep.is_empty() {
        let mut remaining = Vec::new();
        for candidate in to_delete {
            if keep.contains(&candidate.id) {
                kept.push(format!("{}（手动保留）", candidate.name));
            } else {
                remaining.push(candidate);
            }
        }
        to_delete = remaining;
    }

    // The dialog sends the exact IDs it reviewed. Filter before protection: an unapproved style
    // is retained, so its parents must be protected even if they were otherwise unused.
    if let Some(approved) = approved {
        to_delete.retain(|candidate| approved.contains(&candidate.id));
    }

    // Protect every dependency of every style that stays (VBA step 3). A retained style may
    // reach an unused style through `next` or `linked`, not only through `based_on`; the visited
    // set terminates cycles.
    let deleting: BTreeSet<&str> = to_delete.iter().map(|candidate| candidate.id.as_str()).collect();
    let mut protected: BTreeSet<String> = BTreeSet::new();
    let mut pending: Vec<String> = Vec::new();
    for st in &s.doc.styles.styles {
        if deleting.contains(st.id.as_str()) {
            continue;
        }
        pending.extend([st.based_on.clone(), st.next.clone(), st.linked.clone()].into_iter().flatten());
        // A retained definition can point at another style through its live character/paragraph
        // properties or a table conditional-format region even when no content uses that style.
        // Native save writes the retained definition verbatim, so dropping the referenced style
        // leaves a dangling id (#10127 review, findings 4901600257 / 4901852854). Only retained
        // styles seed this pass: a style being removed must not keep its own dependencies alive.
        pending.extend(style_char_deps(st));
        // An unresolved style revision stores the pre-change properties, which can name a style
        // that nothing else references. Rejecting the revision restores those properties, so the
        // saved id must survive cleanup or the style would point at a missing definition (#10127
        // full-review finding 4900813705).
        pending.extend(style_change_deps(st));
    }
    // An exact-id index keeps a long retained chain linear instead of rescanning the whole
    // stylesheet for every dependency (#10127 review).
    let by_id: HashMap<&str, &wordcraft_doc::Style> =
        s.doc.styles.styles.iter().map(|st| (st.id.as_str(), st)).collect();
    while let Some(id) = pending.pop() {
        if !protected.insert(id.clone()) {
            continue;
        }
        if let Some(st) = by_id.get(id.as_str()) {
            pending.extend([st.based_on.clone(), st.next.clone(), st.linked.clone()].into_iter().flatten());
            pending.extend(style_char_deps(st));
            pending.extend([
                st.para_change.as_ref().and_then(|ch| ch.old.style.clone()),
                st.chr_change.as_ref().and_then(|ch| ch.old.style.clone()),
            ].into_iter().flatten());
        }
    }
    let mut final_list = Vec::new();
    for candidate in to_delete {
        if protected.contains(&candidate.id) {
            kept.push(format!("{}（被继承）", candidate.name));
        } else {
            final_list.push(candidate);
        }
    }
    (final_list, kept, protected)
}

/// Read-only preview for the UI: the candidate list the user may untick. Nothing is removed.
fn preview_unused_styles(s: &mut Session, _v: &Value) -> CmdResult {
    let (planned, kept, protected) = deletion_plan(s, &BTreeSet::new(), None);
    let candidates: Vec<Value> = planned
        .iter()
        .map(|candidate| json!({"id": candidate.id, "name": candidate.name}))
        .collect();
    Ok(json!({"candidates": candidates, "kept": kept.len(), "protected": protected.len()}))
}

fn clean_unused_styles(s: &mut Session, v: &Value) -> CmdResult {
    // Deleting a style is a formatting change. Formatting-only protection stores mode `none`,
    // where the session's post-check is disabled, and enforced Track Changes cannot record a
    // definition deletion, so both are refused up front; the read-only preview stays available
    // (#10127 review).
    if let Some(why) = cleanup_protection_reason(s) {
        return Err(CmdError::Disabled(why.into()));
    }
    // Dispatch forwards whatever params it got. An array such as `[{"delete":["GhostA"]}]` has
    // no `keep`/`delete` keys, so `v.get` below would see neither and plan an unrestricted cleanup
    // that deletes every candidate. Require an object so only `{}` means "clean everything".
    if v.is_null() {
        // A missing/null payload is the ordinary no-argument call and stays unrestricted.
    } else if !v.is_object() {
        return Err(CmdError::Params("expected an object with optional keep/delete arrays".into()));
    } else {
        // An unknown key must fail, not silently bypass the approval filter. A typo such as
        // `{"delet":["GhostA"]}` would otherwise find no `delete` allowlist and plan an
        // unrestricted cleanup, removing every candidate instead of the one style named
        // (#10127 review). `confirmed` is consumed by dispatch; keep/delete are the options
        // this handler reads. `{}` and the no-argument call stay unrestricted as before.
        if let Some(obj) = v.as_object() {
            for key in obj.keys() {
                if !matches!(key.as_str(), "confirmed" | "keep" | "delete") {
                    return Err(CmdError::Params(format!("unknown cleanup option `{key}`")));
                }
            }
        }
    }
    let before = s.doc.styles.styles.len();
    // A malformed keep list must not silently become "keep nothing": `{"keep":"Foo"}` would
    // otherwise delete Foo and every other candidate, the opposite of the caller's intent.
    let keep: BTreeSet<String> = match v.get("keep") {
        Some(value) => {
            let array = value.as_array().ok_or_else(|| {
                CmdError::Params("`keep` must be an array of style ids".into())
            })?;
            array
                .iter()
                .map(|item| {
                    item.as_str().map(str::to_string).ok_or_else(|| {
                        CmdError::Params("`keep` entries must be style ids".into())
                    })
                })
                .collect::<Result<BTreeSet<String>, CmdError>>()?
        }
        None => BTreeSet::new(),
    };
    // The dialog sends the exact IDs the user reviewed. Only those may be removed; a style that
    // became unused after the preview must not be deleted without approval. The filter runs
    // inside `deletion_plan` so unapproved styles retain their dependencies.
    // A malformed allowlist must not silently become "no allowlist": `{"delete":"GhostA"}` would
    // otherwise delete every candidate, including the one the caller tried to name.
    let approved = match v.get("delete") {
        Some(value) => {
            let array = value.as_array().ok_or_else(|| {
                CmdError::Params("`delete` must be an array of style ids".into())
            })?;
            let ids = array
                .iter()
                .map(|item| {
                    item.as_str().map(str::to_string).ok_or_else(|| {
                        CmdError::Params("`delete` entries must be style ids".into())
                    })
                })
                .collect::<Result<BTreeSet<String>, CmdError>>()?;
            Some(ids)
        }
        None => None,
    };
    let (final_list, kept, protected) = deletion_plan(s, &keep, approved.as_ref());

    // Remove all planned styles in one pass. Calling `StyleSheet::remove` once per style rescans
    // every remaining definition for link repairs; with thousands of unused styles that becomes
    // quadratic. Build the rebase map first, retain once, then repair links once (#10127 review).
    let styles = std::sync::Arc::make_mut(&mut s.doc.styles);
    let removing: BTreeSet<&str> = final_list.iter().map(|candidate| candidate.id.as_str()).collect();
    let deleted_names: Vec<String> = final_list.iter().map(|candidate| candidate.name.clone()).collect();
    let mut rebases: BTreeMap<String, Option<String>> = BTreeMap::new();
    for st in &styles.styles {
        if removing.contains(st.id.as_str()) {
            rebases.insert(st.id.clone(), st.based_on.clone());
        }
    }
    let before_styles = styles.styles.len();
    styles.styles.retain(|st| !removing.contains(st.id.as_str()));
    let deleted = before_styles - styles.styles.len();
    let failed = final_list.len().saturating_sub(deleted);
    for st in &mut styles.styles {
        if let Some(base) = st.based_on.as_deref()
            && let Some(rebase) = rebases.get(base)
        {
            st.based_on = rebase.clone().filter(|id| *id != st.id);
        }
        if st.next.as_deref().is_some_and(|id| removing.contains(id)) {
            st.next = None;
        }
        if st.linked.as_deref().is_some_and(|id| removing.contains(id)) {
            st.linked = None;
        }
    }
    let after = styles.styles.len();
    s.status = format!("Unused styles cleaned: {deleted} removed, {after} left");
    Ok(json!({
        "before": before,
        "after": after,
        "deleted": deleted,
        "kept": kept.len(),
        "protected": protected.len(),
        "failed": failed,
        "deletedStyles": deleted_names,
    }))
}

/// Collect the paragraph ranges of every table cell, in document order, as disjoint segments.
fn table_segments(s: &Session) -> Vec<(Pos, Pos)> {
    /// Recurse a table's cells, emitting one segment per paragraph inside it. Body paragraphs
    /// outside tables (including Word's mandatory paragraph after a table) are not selected.
    fn table_paragraphs(story: StoryRef, table_path: &[u32], blocks: &wordcraft_doc::Blocks, out: &mut Vec<(Pos, Pos)>) {
        for (i, b) in blocks.iter().enumerate() {
            let mut path = table_path.to_vec();
            path.push(i as u32);
            match &**b {
                Block::Para(p) => {
                    out.push((
                        Pos { story, path: Path(path.clone()), off: 0 },
                        Pos { story, path: Path(path), off: p.len() },
                    ));
                }
                Block::Table(t) => {
                    for (r, row) in t.rows.iter().enumerate() {
                        for (c, cell) in row.cells.iter().enumerate() {
                            let mut inner = path.clone();
                            inner.extend([r as u32, c as u32]);
                            table_paragraphs(story, &inner, &cell.blocks, out);
                        }
                    }
                }
            }
        }
    }
    let mut out = Vec::new();
    for story in s.doc.shown_stories() {
        if let Some(blocks) = s.doc.story(story) {
            for (i, b) in blocks.iter().enumerate() {
                if let Block::Table(t) = &**b {
                    for (r, row) in t.rows.iter().enumerate() {
                        for (c, cell) in row.cells.iter().enumerate() {
                            let inner = vec![i as u32, r as u32, c as u32];
                            table_paragraphs(story, &inner, &cell.blocks, &mut out);
                        }
                    }
                }
            }
        }
    }
    out
}

/// Count top-level and nested table blocks in document order, keeping the story each path
/// belongs to: body and a header both start at path `[0]`, so a bare path cannot be resolved.
/// A table only counts when it contributes at least one cell paragraph: a native JSON table
/// with `rows: []` has no segment, so reporting it would inflate `count` beyond the actual
/// selection (#10127 review, cleanup_tools.rs:627).
fn table_paths(s: &Session) -> Vec<(StoryRef, Path)> {
    /// Whether this table (including nested tables in its cells) has a paragraph to select.
    fn contributes(t: &wordcraft_doc::Table) -> bool {
        for row in &t.rows {
            for cell in &row.cells {
                for b in &cell.blocks {
                    if matches!(&**b, Block::Para(_)) {
                        return true;
                    }
                    if let Block::Table(inner) = &**b {
                        if contributes(inner) {
                            return true;
                        }
                    }
                }
            }
        }
        false
    }
    fn walk(blocks: &wordcraft_doc::Blocks, prefix: &[u32], out: &mut Vec<Path>) {
        for (i, b) in blocks.iter().enumerate() {
            let mut path = prefix.to_vec();
            path.push(i as u32);
            if let Block::Table(t) = &**b {
                if contributes(t) {
                    out.push(Path(path.clone()));
                }
                for (r, row) in t.rows.iter().enumerate() {
                    for (c, cell) in row.cells.iter().enumerate() {
                        let mut inner = path.clone();
                        inner.extend([r as u32, c as u32]);
                        walk(&cell.blocks, &inner, out);
                    }
                }
            }
        }
    }
    let mut out = Vec::new();
    for story in s.doc.shown_stories() {
        if let Some(blocks) = s.doc.story(story) {
            let mut local = Vec::new();
            walk(blocks, &[], &mut local);
            out.extend(local.into_iter().map(|p| (story, p)));
        }
    }
    out
}

fn select_all_tables(s: &mut Session, _v: &Value) -> CmdResult {
    let tables = table_paths(s);
    let segments = table_segments(s);
    // Fail before touching the selection: a recorded macro replaying this command followed by a
    // formatting step must not silently format whatever selection was left over from recording.
    let (Some((first, _)), Some((_, last))) = (segments.first(), segments.last()) else {
        return Err(CmdError::Failed("there are no tables to select".into()));
    };
    // A new table selection supersedes any equation edit: leaving it active would make the next
    // Backspace end the equation and move the caret instead of editing the selected cells (#10127
    // review). Reached only after the no-tables check, so a failed selection keeps the equation.
    s.math = None;
    s.column = None;
    // A navigated revision target is for the Accept/Reject that follows Next Change. A new table
    // selection supersedes it; with a one-cell table the endpoints can be unchanged, so the
    // finalizer in `run` keeps it. Clear it here, after the no-tables check so a failed selection
    // preserves the target (#10127 review).
    s.review_target = None;
    // Extra picked objects (select.addObject) are keyed to the old selection; with unchanged
    // endpoints the command is pure so `run` keeps them. Clear them on success (#10127 review).
    s.also_selected.clear();
    // A picked canvas member is keyed to the old selection. When the table selection reuses the
    // same text endpoints (a one-cell table whose only content is a canvas), finalization would
    // keep that pick and Delete would remove the picked shape instead of clearing the cell. Clear
    // it here, after the no-tables check so a failed selection preserves the existing pick
    // (#10127 full-review finding 4900813708).
    s.member = None;
    // The disjoint pieces are in `column.segments`, but the live `sel` must span them or the
    // canvas skips selection painting entirely (it gates on `!sel.is_collapsed()`). Anchoring
    // from the first piece to the last makes every table visibly shaded while formatting
    // still acts cell-by-cell through the segments, never on the body text in between.
    s.sel = Selection { anchor: first.clone(), focus: last.clone() };
    s.column = Some(ColumnBlock {
        sel: s.sel.clone(),
        anchor_x: 0.0,
        focus_x: 0.0,
        segments,
        cells: None,
        table_paragraphs: true,
    });
    s.column_mode = false;
    s.widened = None;
    s.goal_x = None;
    s.pending = None;
    let mut out = crate::cmd::sel_result(s)?;
    out["count"] = json!(tables.len());
    out["tables"] = json!(tables.iter().map(|(story, path)| json!({"story": story, "path": path.0.clone()})).collect::<Vec<_>>());
    s.status = format!("Selected all tables: {}", tables.len());
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use serde_json::json;
    use wordcraft_doc::{BuildingBlock, Document, InlineObject, PartKind, Paragraph, Style, StyleKind, Table};
    use wordcraft_doc::props::{CharProps, ParaProps, PropChange};
    use wordcraft_doc::styles::TableStyleParts;
    use wordcraft_doc::para::Run;

    fn session() -> Session {
        Session::new(Document::new())
    }

    fn style(id: &str, name: &str, kind: StyleKind) -> Style {
        Style { id: id.into(), name: name.into(), kind, ..Default::default() }
    }

    #[test]
    fn read_only_macro_specs_are_pure() {
        let specs = specs();
        for id in ["tools.previewUnusedStyles", "tools.selectAllTables"] {
            let spec = specs.iter().find(|s| s.id == id).unwrap();
            assert!(!spec.mutates, "{id} must not be treated as a document edit");
        }
        let clean = specs.iter().find(|s| s.id == "tools.cleanUnusedStyles").unwrap();
        assert!(clean.mutates, "cleanUnusedStyles still edits the document");
    }

    #[test]
    fn cleanup_keeps_styles_used_only_by_quick_parts() {
        let mut s = session();
        std::sync::Arc::make_mut(&mut s.doc.styles).styles.push(style("QuickPartFace", "Quick Part Face", StyleKind::Paragraph));
        let mut p = Paragraph::with_text("x".into(), CharProps::default());
        p.props.style = Some("QuickPartFace".into());
        let mut entry = BuildingBlock::default();
        entry.blocks = vec![std::sync::Arc::new(Block::Para(p))];
        s.doc.glossary.push(entry);

        s.run("tools.cleanUnusedStyles", &json!({"confirmed": true})).unwrap();
        assert!(s.doc.styles.get("QuickPartFace").is_some(), "cleanup must not delete a style used by a stored Quick Part");
    }

    #[test]
    fn cleanup_keeps_styles_used_only_by_a_session_quick_part() {
        let mut s = session();
        std::sync::Arc::make_mut(&mut s.doc.styles).styles.push(style("SessionQuickFace", "Session Quick Face", StyleKind::Paragraph));
        let mut p = Paragraph::with_text("x".into(), CharProps::default());
        p.props.style = Some("SessionQuickFace".into());
        let fragment = wordcraft_doc::edit::Fragment::new(
            vec![Block::Para(p)], Default::default(), Default::default()
        );
        s.building_blocks.insert("Q".into(), fragment);

        s.run("tools.cleanUnusedStyles", &json!({"confirmed": true})).unwrap();
        assert!(s.doc.styles.get("SessionQuickFace").is_some(), "session Quick Parts are restorable content too");
    }

    #[test]
    fn cleanup_keeps_styles_used_only_by_the_clipboard_and_history_separately() {
        // Two distinct styles in two distinct stores: removing either scan makes one
        // assertion fail, so the test actually guards both paste paths (#10127 review).
        let mut s = session();
        std::sync::Arc::make_mut(&mut s.doc.styles).styles.push(style("ClipFace", "Clip Face", StyleKind::Character));
        std::sync::Arc::make_mut(&mut s.doc.styles).styles.push(style("HistoryFace", "History Face", StyleKind::Character));
        let para = |id: &str| Paragraph::with_text(
            "x".into(), CharProps { style: Some(id.into()), ..Default::default() });
        let clip = wordcraft_doc::edit::Fragment::new(
            vec![Block::Para(para("ClipFace"))], Default::default(), Default::default());
        let hist = wordcraft_doc::edit::Fragment::new(
            vec![Block::Para(para("HistoryFace"))], Default::default(), Default::default());
        s.clipboard = Some(clip);
        s.clip_history.push(&hist, "x", Arc::new(wordcraft_doc::styles::StyleSheet::empty()), Arc::new(wordcraft_doc::Numbering::default()), Arc::new(Vec::new()));

        s.run("tools.cleanUnusedStyles", &json!({"confirmed": true})).unwrap();
        assert!(s.doc.styles.get("ClipFace").is_some(), "ordinary clipboard must protect its own style");
        assert!(s.doc.styles.get("HistoryFace").is_some(), "clipboard history must protect its own style");
    }

    #[test]
    fn cleanup_deletes_only_approved_style_ids() {
        let mut s = session();
        std::sync::Arc::make_mut(&mut s.doc.styles).styles.push(style("GhostA", "Ghost A", StyleKind::Paragraph));
        std::sync::Arc::make_mut(&mut s.doc.styles).styles.push(style("GhostB", "Ghost B", StyleKind::Paragraph));
        let r = s.run("tools.cleanUnusedStyles", &json!({"confirmed": true, "delete": ["GhostA"]})).unwrap();
        assert_eq!(r["deleted"], json!(1), "{r}");
        assert!(s.doc.styles.get("GhostA").is_none());
        assert!(s.doc.styles.get("GhostB").is_some(), "a style not in the approved list must stay");
    }

    #[test]
    fn a_rejected_cleanup_does_not_replace_the_repeat_target() {
        let mut s = session();
        s.run("text.insert", &json!({"text": "x"})).unwrap();
        assert_eq!(s.last_command.as_ref().map(|(id, _)| id.as_str()), Some("text.insert"));
        let err = s.run("tools.cleanUnusedStyles", &json!({"confirmed": true, "delete": "Ghost"})).unwrap_err().to_string();
        assert!(err.contains("delete"), "{err}");
        assert_eq!(s.last_command.as_ref().map(|(id, _)| id.as_str()), Some("text.insert"),
            "a validation-rejected cleanup must not become F4's target");

        // A successful cleanup still becomes the Repeat target.
        s.run("tools.cleanUnusedStyles", &json!({"confirmed": true, "delete": []})).unwrap();
        assert_eq!(s.last_command.as_ref().map(|(id, _)| id.as_str()), Some("tools.cleanUnusedStyles"));
    }

    #[test]
    fn a_direct_id_that_looks_like_a_field_target_is_still_an_id() {
        let mut s = session();
        let marker_id = "\u{0001}field:Spare";
        std::sync::Arc::make_mut(&mut s.doc.styles).styles.push(style(marker_id, "Odd", StyleKind::Character));
        std::sync::Arc::make_mut(&mut s.doc.styles).styles.push(style("SpareId", "Spare", StyleKind::Paragraph));
        let p = Paragraph::with_text("x".into(), CharProps { style: Some(marker_id.into()), ..Default::default() });
        s.doc.body = vec![std::sync::Arc::new(Block::Para(p))];

        s.run("tools.cleanUnusedStyles", &json!({"confirmed": true, "delete": ["SpareId"]})).unwrap();
        assert!(s.doc.styles.get(marker_id).is_some(), "the direct id must be treated as a used id, not a field name");
        assert!(s.doc.styles.get("SpareId").is_none(), "the similarly named unused style must still be deleted");
    }

    #[test]
    fn cleanup_keeps_a_style_with_an_unresolved_format_revision() {
        let mut s = session();
        std::sync::Arc::make_mut(&mut s.doc.styles).styles.push(wordcraft_doc::Style {
            id: "PendingStyle".into(), name: "Pending Style".into(), kind: StyleKind::Paragraph,
            para_change: wordcraft_doc::props::PropChange::boxed(
                1,
                wordcraft_doc::props::ParaProps::default(),
            ),
            ..Default::default()
        });
        let r = s.run("tools.cleanUnusedStyles", &json!({"confirmed": true, "delete": ["PendingStyle"]})).unwrap();
        assert_eq!(r["deleted"], json!(0), "{r}");
        assert!(s.doc.styles.get("PendingStyle").is_some(), "the revision must stay reviewable");

        // Once the revision is resolved, the now-unused style becomes eligible again.
        std::sync::Arc::make_mut(&mut s.doc.styles).get_mut("PendingStyle").unwrap().para_change = None;
        let r = s.run("tools.cleanUnusedStyles", &json!({"confirmed": true, "delete": ["PendingStyle"]})).unwrap();
        assert_eq!(r["deleted"], json!(1), "{r}");
        assert!(s.doc.styles.get("PendingStyle").is_none());
    }

    #[test]
    fn select_all_tables_formats_tables_in_every_story() {
        let mut s = session();
        s.doc.body = vec![std::sync::Arc::new(Block::Table(Table::new(1, 1, 100.0)))];
        let header = s.doc.add_part(PartKind::Header, vec![std::sync::Arc::new(Block::Table(Table::new(1, 1, 100.0)))]);
        s.doc.last_section.headers.default = Some(header);
        s.run("tools.selectAllTables", &json!({})).unwrap();
        // Character formatting walks each segment in its own story. Paragraph commands use
        // `selected_paths`, which cannot span stories, so they are not the cross-story check.
        s.run("format.bold", &json!({"value": true})).unwrap();

        let cell = Path(vec![0, 0, 0, 0]);
        assert_eq!(s.doc.para(StoryRef::Body, &cell).unwrap().mark.bold, Some(true));
        assert_eq!(
            s.doc.para(StoryRef::Part(header), &cell).unwrap().mark.bold,
            Some(true),
            "the header table's cell must be formatted in its own story"
        );
    }

    #[test]
    fn removes_unused_custom_styles_but_keeps_builtins_and_used_ones() {
        let mut s = session();
        std::sync::Arc::make_mut(&mut s.doc.styles).styles.push(style("UsedPara", "Used Para", StyleKind::Paragraph));
        std::sync::Arc::make_mut(&mut s.doc.styles).styles.push(style("GhostPara", "Ghost Para", StyleKind::Paragraph));
        std::sync::Arc::make_mut(&mut s.doc.styles).styles.push(style("GhostChar", "Ghost Char", StyleKind::Character));
        s.run("document.setText", &json!({"text": "正文"})).unwrap();
        s.run("select.range", &json!({"anchor": {"block": 0, "off": 0}, "focus": {"block": 0, "off": 0}})).unwrap();
        s.run("para.style", &json!({"style": "Used Para"})).unwrap();

        let r = s.run("tools.cleanUnusedStyles", &json!({})).unwrap();
        assert_eq!(r["deleted"], json!(1), "{r}");
        assert!(s.doc.styles.get("UsedPara").is_some());
        assert!(s.doc.styles.get("GhostPara").is_none());
        // Ghost Char is the linked twin of Ghost Para; VBA deliberately keeps one half.
        assert!(s.doc.styles.get("GhostChar").is_some());
        assert!(s.doc.styles.get("Normal").is_some(), "built-in style must stay");
        // Text still referencing the used style is untouched.
        assert_eq!(s.doc.para(StoryRef::Body, &Path::top(0)).unwrap().text, "正文");
    }

    #[test]
    fn protects_parent_style_of_a_kept_style() {
        let mut s = session();
        let base = style("MyBase", "My Base", StyleKind::Paragraph);
        let mut derived = style("MyDerived", "My Derived", StyleKind::Paragraph);
        derived.based_on = Some("MyBase".into());
        std::sync::Arc::make_mut(&mut s.doc.styles).styles.push(base);
        std::sync::Arc::make_mut(&mut s.doc.styles).styles.push(derived);
        s.run("document.setText", &json!({"text": "正文"})).unwrap();
        s.run("select.range", &json!({"anchor": {"block": 0, "off": 0}, "focus": {"block": 0, "off": 0}})).unwrap();
        s.run("para.style", &json!({"style": "My Derived"})).unwrap();

        let r = s.run("tools.cleanUnusedStyles", &json!({})).unwrap();
        assert_eq!(r["deleted"], json!(0), "{r}");
        assert!(s.doc.styles.get("MyBase").is_some(), "parent of a used style must be protected");
    }

    #[test]
    fn protects_the_whole_inheritance_chain_of_a_kept_style() {
        let mut s = session();
        let a = style("ChainA", "Chain A", StyleKind::Paragraph);
        let mut b = style("ChainB", "Chain B", StyleKind::Paragraph);
        b.based_on = Some("ChainA".into());
        let mut c = style("ChainC", "Chain C", StyleKind::Paragraph);
        c.based_on = Some("ChainB".into());
        let styles = std::sync::Arc::make_mut(&mut s.doc.styles);
        styles.styles.push(a);
        styles.styles.push(b);
        styles.styles.push(c);
        s.run("document.setText", &json!({"text": "正文"})).unwrap();
        s.run("select.range", &json!({"anchor": {"block": 0, "off": 0}, "focus": {"block": 0, "off": 0}})).unwrap();
        s.run("para.style", &json!({"style": "Chain C"})).unwrap();

        let r = s.run("tools.cleanUnusedStyles", &json!({})).unwrap();
        assert_eq!(r["deleted"], json!(0), "{r}");
        assert!(s.doc.styles.get("ChainA").is_some(), "grandparent of a used style must stay");
        assert!(s.doc.styles.get("ChainB").is_some(), "parent of a used style must stay");
        assert!(s.doc.styles.get("ChainC").is_some());
    }

    #[test]
    fn cleanup_keeps_the_old_style_of_a_tracked_formatting_change() {
        let mut s = session();
        std::sync::Arc::make_mut(&mut s.doc.styles).styles.push(style("OldStyle", "Old Style", StyleKind::Paragraph));
        s.run("document.setText", &json!({"text": "正文"})).unwrap();
        {
            let p = s.doc.para_mut(StoryRef::Body, &Path::top(0)).unwrap();
            p.props.fmt_change =
                PropChange::boxed(0, ParaProps { style: Some("OldStyle".into()), ..Default::default() });
        }

        let r = s.run("tools.cleanUnusedStyles", &json!({})).unwrap();
        assert_eq!(r["deleted"], json!(0), "{r}");
        assert!(s.doc.styles.get("OldStyle").is_some(), "Reject must be able to restore the old style");
    }

    #[test]
    fn cleanup_protects_next_and_linked_dependencies_of_a_parent() {
        let mut s = session();
        let mut parent = style("CleanBase", "Clean Base", StyleKind::Paragraph);
        parent.next = Some("CleanNext".into());
        parent.linked = Some("CleanLinked".into());
        let mut used = style("CleanUsed", "Clean Used", StyleKind::Paragraph);
        used.based_on = Some("CleanBase".into());
        let styles = std::sync::Arc::make_mut(&mut s.doc.styles);
        styles.styles.push(parent);
        styles.styles.push(style("CleanNext", "Clean Next", StyleKind::Paragraph));
        styles.styles.push(style("CleanLinked", "Clean Linked", StyleKind::Character));
        styles.styles.push(used);
        s.run("document.setText", &json!({"text": "正文"})).unwrap();
        s.run("select.range", &json!({"anchor": {"block": 0, "off": 0}, "focus": {"block": 0, "off": 0}})).unwrap();
        s.run("para.style", &json!({"style": "Clean Used"})).unwrap();

        let _r = s.run("tools.cleanUnusedStyles", &json!({})).unwrap();
        assert!(s.doc.styles.get("CleanBase").is_some());
        assert!(s.doc.styles.get("CleanNext").is_some(), "`next` of an inherited style must be protected");
        assert!(s.doc.styles.get("CleanLinked").is_some(), "`linked` of an inherited style must be protected");
    }

    #[test]
    fn cleanup_filters_approvals_before_protecting_dependencies() {
        let mut s = session();
        let mut parent = style("UnapprovedBase", "Unapproved Base", StyleKind::Paragraph);
        parent.based_on = Some("ApprovedParent".into());
        let styles = std::sync::Arc::make_mut(&mut s.doc.styles);
        styles.styles.push(style("ApprovedParent", "Approved Parent", StyleKind::Paragraph));
        styles.styles.push(parent);

        let r = s.run("tools.cleanUnusedStyles", &json!({"delete": ["ApprovedParent"]})).unwrap();
        assert_eq!(r["deleted"], json!(0), "{r}");
        assert!(s.doc.styles.get("UnapprovedBase").is_some(), "the unapproved style stays");
        assert!(s.doc.styles.get("ApprovedParent").is_some(), "the retained style's parent must stay");
    }

    #[test]
    fn linked_twin_in_use_is_kept() {
        let mut s = session();
        std::sync::Arc::make_mut(&mut s.doc.styles).styles.push(style("Remark", "Remark", StyleKind::Paragraph));
        std::sync::Arc::make_mut(&mut s.doc.styles).styles.push(style("RemarkChar", "Remark Char", StyleKind::Character));
        s.run("document.setText", &json!({"text": "正文"})).unwrap();
        {
            let p = s.doc.para_mut(StoryRef::Body, &Path::top(0)).unwrap();
            p.runs = vec![Run { len: p.text.len(), props: CharProps { style: Some("RemarkChar".into()), ..Default::default() } }];
        }

        let _r = s.run("tools.cleanUnusedStyles", &json!({})).unwrap();
        assert!(s.doc.styles.get("Remark").is_some(), "base of an in-use twin must be kept");
    }

    #[test]
    fn selects_every_table_as_disjoint_segments() {
        let mut s = session();
        s.run("document.setText", &json!({"text": "正文"})).unwrap();
        s.run("insert.table", &json!({"rows": 1, "cols": 1})).unwrap();
        s.run("edit.goto", &json!({"block": 2})).unwrap();
        s.run("insert.table", &json!({"rows": 1, "cols": 1})).unwrap();

        let r = s.run("tools.selectAllTables", &json!({})).unwrap();
        assert_eq!(r["count"], json!(2), "{r}");
        let block = s.column.as_ref().expect("a disjoint column block");
        assert!(block.segments.len() >= 2, "one segment per table cell paragraph");
        // A collapsed sel makes the canvas skip selection painting, so the tables looked unselected.
        assert!(!s.sel.is_collapsed(), "the live selection must span the tables to be visible");
        assert_eq!(block.sel, s.sel, "the column block must match the live selection to be painted");
        assert!(s.column_segments().is_some(), "painting reads the disjoint segments");
        // The body paragraph between the tables must not be part of the selection.
        let selected: Vec<Path> = block.segments.iter().map(|(a, _)| a.path.clone()).collect();
        let non_cells: Vec<Path> = selected.iter().filter(|p| p.cell().is_none()).cloned().collect();
        assert!(non_cells.is_empty(), "only table cell paragraphs are selected, got {non_cells:?}");
    }

    #[test]
    fn selecting_tables_in_a_document_without_tables_fails_without_changing_the_selection() {
        let mut s = session();
        s.run("document.setText", &json!({"text": "只有正文"})).unwrap();
        s.run("select.range", &json!({"anchor": {"block": 0, "off": 0}, "focus": {"block": 0, "off": 4}})).unwrap();
        let before = s.sel.clone();
        let err = s.run("tools.selectAllTables", &json!({})).unwrap_err();
        assert!(format!("{err}").contains("no tables"), "{err}");
        assert_eq!(s.sel, before, "a failed selection must not disturb the recorded selection");
        assert!(s.column.is_none());
    }

    #[test]
    fn select_all_tables_formats_empty_cell_marks_without_touching_body_text() {
        let mut s = session();
        let mut first = Table::new(1, 1, 100.0);
        first.rows[0].cells[0] = wordcraft_doc::Cell::with_text("");
        let mut second = Table::new(1, 1, 100.0);
        second.rows[0].cells[0] = wordcraft_doc::Cell::with_text("");
        s.doc.body = vec![
            std::sync::Arc::new(Block::Table(first)),
            std::sync::Arc::new(Block::Para(Paragraph::with_text("正文".into(), CharProps::default()))),
            std::sync::Arc::new(Block::Table(second)),
        ];
        s.run("tools.selectAllTables", &json!({})).unwrap();
        s.run("format.bold", &json!({"value": true})).unwrap();

        let body = s.doc.para(StoryRef::Body, &Path::top(1)).unwrap();
        assert!(body.runs.iter().all(|r| r.props.bold.is_none()), "body text between the tables must stay unformatted");
        for path in [Path(vec![0, 0, 0, 0]), Path(vec![2, 0, 0, 0])] {
            let cell = s.doc.para(StoryRef::Body, &path).unwrap();
            assert_eq!(cell.mark.bold, Some(true), "an empty cell's paragraph mark must take the character format");
        }
    }

    #[test]
    fn cleanup_keeps_a_localized_default_style_without_references() {
        let mut s = session();
        let mut st = style("LocalizedGrid", "Localized Grid", StyleKind::Table);
        st.default = true;
        st.builtin = false;
        std::sync::Arc::make_mut(&mut s.doc.styles).styles.push(st);
        s.run("tools.cleanUnusedStyles", &json!({"confirmed": true})).unwrap();
        assert!(s.doc.styles.get("LocalizedGrid").is_some(),
            "a document-designated default style must survive cleanup even when unreferenced");
    }

    #[test]
    fn select_all_tables_does_not_count_a_table_with_no_cell_paragraph() {
        let mut s = session();
        // A native JSON table can load with rows:[]; it contributes no segment and must
        // not inflate the receipt count (#10127 review, cleanup_tools.rs:627).
        let mut empty = Table::new(1, 1, 100.0);
        empty.rows.clear(); // native JSON can load a table with rows: []
        let real = Table::new(1, 1, 100.0);
        s.doc.body = vec![
            std::sync::Arc::new(Block::Table(empty)),
            std::sync::Arc::new(Block::Table(real)),
        ];
        let r = s.run("tools.selectAllTables", &json!({})).unwrap();
        assert_eq!(r["count"], json!(1), "only the table with a cell paragraph is reported");
    }

    #[test]
    fn select_all_tables_keeps_a_collapsed_segment_for_a_single_empty_cell() {
        let mut s = session();
        let mut table = Table::new(1, 1, 100.0);
        table.rows[0].cells[0] = wordcraft_doc::Cell::with_text("");
        s.doc.body = vec![Arc::new(Block::Table(table))];
        s.run("tools.selectAllTables", &json!({})).unwrap();

        assert!(s.sel.is_collapsed(), "an empty cell's start and end are the same position");
        let segments = s.column_segments().expect("the disjoint segment survives a collapsed sel");
        assert_eq!(segments.len(), 1, "{segments:?}");
        let (a, b) = &segments[0];
        assert_eq!(a, b, "the canvas paints the cell bounds from this identical-end segment");
        let (_, row, cell) = a.path.cell().expect("the segment points at a table cell");
        assert_eq!((row, cell), (0, 0));
    }

    #[test]
    fn cleanup_keeps_a_builtin_table_style_imported_as_custom() {
        let mut s = session();
        // Edit the existing definition: a fresh document already has TableGrid, and appending a
        // duplicate would let the assertion pass on the duplicate even if the guard deleted one.
        let styles = std::sync::Arc::make_mut(&mut s.doc.styles);
        if let Some(tg) = styles.styles.iter_mut().find(|st| st.id == "TableGrid" || st.name.eq_ignore_ascii_case("Table Grid")) {
            tg.builtin = false; // some .docx files import it with w:customStyle="1"
        } else {
            styles.styles.push(style("TableGrid", "Table Grid", StyleKind::Table));
        }

        s.run("tools.cleanUnusedStyles", &json!({"confirmed": true})).unwrap();
        assert!(s.doc.styles.get("TableGrid").is_some(), "new tables still need this style");
    }

    #[test]
    fn cleanup_keeps_a_style_referenced_only_by_a_content_control() {
        let mut s = session();
        std::sync::Arc::make_mut(&mut s.doc.styles).styles.push(style("ControlFace", "Control Face", StyleKind::Character));
        let mut c = wordcraft_doc::control::ContentControl::default();
        c.run_props = Some(CharProps { style: Some("ControlFace".into()), ..Default::default() });
        let mut p = Paragraph::with_text("x".into(), CharProps::default());
        p.objects.push(wordcraft_doc::InlineObject::ControlStart { control: Box::new(c) });
        s.doc.body = vec![std::sync::Arc::new(Block::Para(p))];

        s.run("tools.cleanUnusedStyles", &json!({"confirmed": true})).unwrap();
        assert!(s.doc.styles.get("ControlFace").is_some(), "the control still names this style");
    }

    #[test]
    fn cleanup_rejects_a_malformed_delete_allowlist() {
        let mut s = session();
        let styles = std::sync::Arc::make_mut(&mut s.doc.styles);
        styles.styles.push(style("GhostA", "Ghost A", StyleKind::Paragraph));
        styles.styles.push(style("GhostB", "Ghost B", StyleKind::Paragraph));
        let err = s.run("tools.cleanUnusedStyles", &json!({"delete": "GhostA"})).unwrap_err();
        assert!(format!("{err}").contains("array"), "{err}");
        assert!(s.doc.styles.get("GhostA").is_some() && s.doc.styles.get("GhostB").is_some(), "nothing may be deleted");
    }

    #[test]
    fn cleanup_keeps_a_pending_character_style() {
        let mut s = session();
        std::sync::Arc::make_mut(&mut s.doc.styles).styles.push(style("PendingFace", "Pending Face", StyleKind::Character));
        s.pending = Some(wordcraft_doc::props::CharProps {
            style: Some("PendingFace".into()),
            ..Default::default()
        });
        let r = s.run("tools.cleanUnusedStyles", &json!({})).unwrap();
        assert!(s.doc.styles.get("PendingFace").is_some(), "the next typed text still needs this style: {r}");
    }

    #[test]
    fn cleanup_rejects_a_malformed_keep_list() {
        let mut s = session();
        let styles = std::sync::Arc::make_mut(&mut s.doc.styles);
        styles.styles.push(style("GhostA", "Ghost A", StyleKind::Paragraph));
        styles.styles.push(style("GhostB", "Ghost B", StyleKind::Paragraph));
        let err = s.run("tools.cleanUnusedStyles", &json!({"keep": "GhostB"})).unwrap_err();
        assert!(format!("{err}").contains("keep"), "{err}");
        assert!(s.doc.styles.get("GhostA").is_some() && s.doc.styles.get("GhostB").is_some(), "nothing may be deleted");
    }

    #[test]
    fn select_all_tables_reports_the_story_of_each_table() {
        let mut s = session();
        s.doc.body = vec![std::sync::Arc::new(Block::Table(Table::new(1, 1, 100.0)))];
        let header = s.doc.add_part(PartKind::Header, vec![std::sync::Arc::new(Block::Table(Table::new(1, 1, 100.0)))]);
        s.doc.last_section.headers.default = Some(header);
        let r = s.run("tools.selectAllTables", &json!({})).unwrap();
        let tables = r["tables"].as_array().unwrap();
        assert_eq!(tables.len(), 2, "{r}");
        assert_eq!(tables[0]["story"], json!("body"), "{r}");
        assert_eq!(tables[1]["story"], json!({"part": header}), "{r}");
    }

    #[test]
    fn preview_lists_only_deletable_styles_without_changing_the_document() {
        let mut s = session();
        std::sync::Arc::make_mut(&mut s.doc.styles).styles.push(style("GhostA", "Ghost A", StyleKind::Paragraph));
        std::sync::Arc::make_mut(&mut s.doc.styles).styles.push(style("GhostB", "Ghost B", StyleKind::Paragraph));
        let before = s.doc.styles.styles.len();
        let r = s.run("tools.previewUnusedStyles", &json!({})).unwrap();
        let names: Vec<&str> = r["candidates"].as_array().unwrap().iter().filter_map(|c| c["name"].as_str()).collect();
        assert!(names.contains(&"Ghost A"), "{r}");
        assert!(names.contains(&"Ghost B"), "{r}");
        assert!(!names.contains(&"Normal"), "built-in styles are never candidates");
        assert_eq!(s.doc.styles.styles.len(), before, "preview must not delete anything");
    }

    #[test]
    fn unticked_styles_are_kept_during_cleanup() {
        let mut s = session();
        std::sync::Arc::make_mut(&mut s.doc.styles).styles.push(style("GhostA", "Ghost A", StyleKind::Paragraph));
        std::sync::Arc::make_mut(&mut s.doc.styles).styles.push(style("GhostB", "Ghost B", StyleKind::Paragraph));
        let r = s.run("tools.cleanUnusedStyles", &json!({"keep": ["GhostB"]})).unwrap();
        assert_eq!(r["deleted"], json!(1), "{r}");
        assert!(s.doc.styles.get("GhostA").is_none());
        assert!(s.doc.styles.get("GhostB").is_some(), "unticked style must stay");
    }

    #[test]
    fn cleanup_keeps_a_style_referenced_by_a_numbering_level() {
        let mut s = session();
        s.run("document.setText", &json!({"text": "x"})).unwrap();
        std::sync::Arc::make_mut(&mut s.doc.styles).styles.push(style("ListLabelFace", "List Label Face", StyleKind::Character));
        let numbering = std::sync::Arc::make_mut(&mut s.doc.numbering);
        let mut a = wordcraft_doc::numbering::AbstractNum::default();
        let mut lvl = wordcraft_doc::numbering::Level::default();
        lvl.chr.style = Some("ListLabelFace".into());
        a.levels.push(lvl);
        numbering.abstracts.push(a);

        s.run("tools.cleanUnusedStyles", &json!({"confirmed": true})).unwrap();
        assert!(s.doc.styles.get("ListLabelFace").is_some(), "cleanup must not delete a numbering-level label style");
    }

    #[test]
    fn cleanup_keeps_a_style_used_only_by_a_paragraph_mark() {
        let mut s = session();
        s.run("document.setText", &json!({"text": "x"})).unwrap();
        std::sync::Arc::make_mut(&mut s.doc.styles).styles.push(style("MarkFace", "Mark Face", StyleKind::Character));
        s.doc.para_mut(StoryRef::Body, &Path::top(0)).unwrap().mark.style = Some("MarkFace".into());

        let preview = s.run("tools.previewUnusedStyles", &json!({})).unwrap();
        let names: Vec<&str> = preview["candidates"].as_array().unwrap().iter().filter_map(|x| x["name"].as_str()).collect();
        assert!(!names.contains(&"Mark Face"), "paragraph-mark formatting still uses this style: {names:?}");

        s.run("tools.cleanUnusedStyles", &json!({"confirmed": true, "delete": ["MarkFace"]})).unwrap();
        assert!(s.doc.styles.get("MarkFace").is_some(), "cleanup must not delete a paragraph-mark style");
    }

    #[test]
    fn cleanup_rejects_a_non_object_parameter_instead_of_deleting_everything() {
        let mut s = session();
        s.run("document.setText", &json!({"text": "x"})).unwrap();
        std::sync::Arc::make_mut(&mut s.doc.styles).styles.push(style("GhostA", "Ghost A", StyleKind::Paragraph));
        std::sync::Arc::make_mut(&mut s.doc.styles).styles.push(style("GhostB", "Ghost B", StyleKind::Paragraph));
        // An array is not an options object: `v.get("delete")` would find nothing and plan an
        // unrestricted cleanup that removes both styles (#10127 review).
        let err = s.run("tools.cleanUnusedStyles", &json!([{"delete": ["GhostA"]}])).unwrap_err();
        assert!(format!("{err:?}").contains("object"), "{err:?}");
        assert!(s.doc.styles.get("GhostA").is_some(), "a malformed payload must not delete styles");
        assert!(s.doc.styles.get("GhostB").is_some());
    }

    #[test]
    fn cleanup_keeps_a_style_held_only_by_copy_formatting() {
        let mut s = session();
        s.run("document.setText", &json!({"text": "x"})).unwrap();
        std::sync::Arc::make_mut(&mut s.doc.styles).styles.push(style("MyBody", "My Body", StyleKind::Paragraph));
        // Buffer the copied style directly; no paragraph currently uses it (#10127 review).
        s.copied_format = Some((CharProps::default(), Some(ParaProps { style: Some("MyBody".into()), ..Default::default() })));
        s.run("tools.cleanUnusedStyles", &json!({"confirmed": true})).unwrap();
        assert!(s.doc.styles.get("MyBody").is_some(), "copy-formatting buffer still references this style");
    }

    #[test]
    fn cleanup_keeps_the_full_unquoted_styleref_name() {
        let mut s = session();
        s.run("document.setText", &json!({"text": "x"})).unwrap();
        // Use a different casing from the style name so an exact-case matcher would miss it:
        // removing case normalization must make this assertion fail (review 6316327828).
        s.doc.para_mut(StoryRef::Body, &Path::top(0)).unwrap().objects.push(InlineObject::Field {
            instr: "STYLEREF chapter title".into(),
            result: "1".into(),
            locked: false,
            dirty: false,
            code: false,
            form: String::new(),
        });
        std::sync::Arc::make_mut(&mut s.doc.styles).styles.push(style("ChapterTitle", "ChapterTitle", StyleKind::Paragraph));
        std::sync::Arc::make_mut(&mut s.doc.styles).styles.push(style("Chapter Title", "Chapter Title", StyleKind::Paragraph));

        s.run("tools.cleanUnusedStyles", &json!({"confirmed": true})).unwrap();
        assert!(s.doc.styles.get("Chapter Title").is_some(), "STYLEREF resolves case-insensitively, like layout");
        assert!(s.doc.styles.get("ChapterTitle").is_none(), "the truncated name must not be protected");
    }

    #[test]
    fn a_direct_style_id_is_not_another_styles_display_name() {
        let mut s = session();
        s.run("document.setText", &json!({"text": "x"})).unwrap();
        s.doc.para_mut(StoryRef::Body, &Path::top(0)).unwrap().props.style = Some("ProjectHeading".into());
        std::sync::Arc::make_mut(&mut s.doc.styles).styles.push(style("Spare", "ProjectHeading", StyleKind::Paragraph));

        s.run("tools.cleanUnusedStyles", &json!({"confirmed": true, "delete": ["Spare"]})).unwrap();
        assert!(s.doc.styles.get("Spare").is_none(), "a renamed style must stay deletable when only its display name matches an id");
    }

    #[test]
    fn numeric_styleref_keeps_the_resolved_heading_definition() {
        let mut s = session();
        s.run("document.setText", &json!({"text": "x"})).unwrap();
        s.doc.para_mut(StoryRef::Body, &Path::top(0)).unwrap().objects.push(wordcraft_doc::InlineObject::Field {
            instr: "STYLEREF 1".into(),
            result: "1".into(),
            locked: false,
            dirty: false,
            code: false,
            form: String::new(),
        });
        // Replace the default built-in, not add a second "Heading 1": layout resolves STYLEREF
        // 1 to the first definition with that name, so leaving Heading1 in place would make the
        // assertion pass without protecting CustomH1 (#10127 review).
        {
            let styles = std::sync::Arc::make_mut(&mut s.doc.styles);
            styles.styles.retain(|st| st.id != "Heading1");
            styles.styles.push(style("CustomH1", "Heading 1", StyleKind::Paragraph));
        }

        s.run("tools.cleanUnusedStyles", &json!({"confirmed": true})).unwrap();
        assert!(s.doc.styles.get("CustomH1").is_some(), "STYLEREF 1 must keep the actual field target");
    }

    #[test]
    fn normal_stays_even_when_native_json_marks_it_custom() {
        let mut s = session();
        {
            let styles = std::sync::Arc::make_mut(&mut s.doc.styles);
            let normal = styles.styles.iter_mut().find(|st| st.id == "Normal").unwrap();
            normal.builtin = false;
            normal.para = ParaProps { indent_left: Some(720.0), ..Default::default() };
        }
        s.run("tools.cleanUnusedStyles", &json!({"confirmed": true})).unwrap();
        assert!(s.doc.styles.get("Normal").is_some(), "Normal is the implicit root regardless of builtin");
    }

    #[test]
    fn duplicate_style_ids_are_never_queued_for_deletion() {
        // Use two ordinary custom definitions with the same unreferenced id, not Heading1: the
        // implicit-root check already retains Heading1 even with the duplicate-id guard removed,
        // so the old test passed without exercising the guard at all (#10127 review).
        let mut s = session();
        s.run("document.setText", &json!({"text": "x"})).unwrap();
        {
            let styles = std::sync::Arc::make_mut(&mut s.doc.styles);
            styles.styles.push(style("DupGhost", "Dup Ghost A", StyleKind::Paragraph));
            styles.styles.push(style("DupGhost", "Dup Ghost B", StyleKind::Paragraph));
            // A unique unreferenced control that cleanup must still remove.
            styles.styles.push(style("UniqueGhost", "Unique Ghost", StyleKind::Paragraph));
        }
        // The preview omits the ambiguous id from the deletable candidates.
        let preview = s.run("tools.previewUnusedStyles", &json!({})).unwrap();
        let ids: Vec<&str> = preview["candidates"].as_array().unwrap()
            .iter().map(|c| c["id"].as_str().unwrap()).collect();
        assert!(!ids.contains(&"DupGhost"), "ambiguous id must be omitted from the preview");
        assert!(ids.contains(&"UniqueGhost"), "a unique unused id stays a candidate");
        // Cleanup preserves both definitions sharing the ambiguous id and deletes the control.
        s.run("tools.cleanUnusedStyles", &json!({"confirmed": true})).unwrap();
        let dup_count = s.doc.styles.styles.iter().filter(|st| st.id == "DupGhost").count();
        assert_eq!(dup_count, 2, "both definitions with an ambiguous id must survive cleanup");
        assert!(s.doc.styles.get("UniqueGhost").is_none(), "the uniquely identified ghost must be deleted");
    }

    #[test]
    fn bulk_removal_deletes_every_unused_style_without_a_failed_count() {
        // Dependency protection keeps the whole inheritance chain of a surviving style, so a
        // real rebase is not reachable here. What must be covered is the one-pass removal itself:
        // every approved ghost goes and no deletion is silently counted as failed (#10127 review).
        let mut s = session();
        let expected_names: Vec<String> = (0..64).map(|i| format!("Ghost {i}")).collect();
        {
            let styles = std::sync::Arc::make_mut(&mut s.doc.styles);
            for (i, name) in expected_names.iter().enumerate() {
                styles.styles.push(style(&format!("Ghost{i}"), name, StyleKind::Paragraph));
            }
        }
        let r = s.run("tools.cleanUnusedStyles", &json!({"confirmed": true})).unwrap();
        assert_eq!(r["failed"], json!(0), "{r}");
        let reported: Vec<String> = r["deletedStyles"]
            .as_array()
            .unwrap()
            .iter()
            .map(|n| n.as_str().unwrap().to_string())
            .collect();
        assert_eq!(reported, expected_names, "the plan must carry display names into the result");
        for i in 0..64 {
            assert!(s.doc.styles.get(&format!("Ghost{i}")).is_none(), "ghost {i} survived bulk removal");
        }
    }

    #[test]
    fn formatting_only_protection_blocks_cleanup_but_keeps_the_preview() {
        let mut s = session();
        std::sync::Arc::make_mut(&mut s.doc.styles).styles.push(style("Ghost", "Ghost", StyleKind::Paragraph));
        s.run("review.restrict", &json!({"mode": "none", "formatting": true})).unwrap();

        let preview = s.run("tools.previewUnusedStyles", &json!({})).unwrap();
        assert!(
            preview["candidates"].as_array().unwrap().iter().any(|c| c["id"] == "Ghost"),
            "the read-only preview still lists the candidate: {preview}"
        );

        let spec = s.registry.get("tools.cleanUnusedStyles").unwrap();
        assert!((spec.enabled)(&s).is_some(), "discovery must report cleanup as disabled");

        s.run("tools.recordMacro", &json!({"name": "blocked"})).unwrap();
        let err = s.run("tools.cleanUnusedStyles", &json!({"confirmed": true})).unwrap_err().to_string();
        assert!(err.contains("formatting is restricted"), "{err}");
        let saved = s.run("tools.recordMacro", &json!({})).unwrap();
        assert_eq!(saved["steps"], json!(0), "a refused cleanup must not enter a saved macro");
        assert!(s.doc.styles.get("Ghost").is_some(), "the style was not deleted");
    }

    #[test]
    fn enforced_tracked_changes_blocks_cleanup_but_keeps_the_preview() {
        let mut s = session();
        std::sync::Arc::make_mut(&mut s.doc.styles).styles.push(style("Ghost", "Ghost", StyleKind::Paragraph));
        s.run("review.restrict", &json!({"mode": "trackedChanges"})).unwrap();

        let preview = s.run("tools.previewUnusedStyles", &json!({})).unwrap();
        assert!(
            preview["candidates"].as_array().unwrap().iter().any(|c| c["id"] == "Ghost"),
            "the read-only preview still lists the candidate: {preview}"
        );

        let err = s.run("tools.cleanUnusedStyles", &json!({"confirmed": true})).unwrap_err().to_string();
        assert!(err.contains("tracked changes are enforced"), "{err}");
        assert!(s.doc.styles.get("Ghost").is_some(), "the style was not deleted");
    }

    #[test]
    fn styleref_name_resolution_matches_layout_case_insensitively() {
        // Cleanup used to scan the stylesheet per field target and matched id case-sensitively;
        // the shared lower-cased index must resolve a mixed-case field name to the same id layout
        // would target (#10127 finding 4900813700).
        let mut s = session();
        s.run("document.setText", &json!({"text": "x"})).unwrap();
        s.doc.para_mut(StoryRef::Body, &Path::top(0)).unwrap().objects.push(wordcraft_doc::InlineObject::Field {
            instr: "STYLEREF Chapter Title".into(), result: "1".into(), locked: false,
            dirty: false, code: false, form: String::new(),
        });
        std::sync::Arc::make_mut(&mut s.doc.styles).styles.push(style("ChapterTitleDef", "Chapter Title", StyleKind::Paragraph));
        s.run("tools.cleanUnusedStyles", &json!({"confirmed": true})).unwrap();
        assert!(s.doc.styles.get("ChapterTitleDef").is_some(), "the indexed lower-cased name must protect the field target");
    }

    #[test]
    fn cleanup_keeps_the_hyperlink_definition_for_a_later_insert_link() {
        let mut s = session();
        // A native document imports `Hyperlink` as a custom style with no links yet. Edit the
        // built-in definition rather than adding a duplicate id (a duplicate is kept by the
        // id-collision guard regardless of this fix).
        {
            let styles = std::sync::Arc::make_mut(&mut s.doc.styles);
            let h = styles.styles.iter_mut().find(|st| st.id == "Hyperlink").expect("default has Hyperlink");
            h.builtin = false;
        }
        // A name with no ` Char` twin suffix so this control is a plain removable custom style.
        std::sync::Arc::make_mut(&mut s.doc.styles).styles.push(style("SpareFace", "SpareFace", StyleKind::Character));
        s.run("tools.cleanUnusedStyles", &json!({"confirmed": true})).unwrap();
        assert!(s.doc.styles.get("Hyperlink").is_some(), "insert.link assigns this exact id without restoring the definition");
        assert!(s.doc.styles.get("SpareFace").is_none(), "unrelated custom character styles stay eligible");
    }

    #[test]
    fn cleanup_keeps_an_id_referenced_only_by_an_unresolved_style_revision() {
        let mut s = session();
        {
            let styles = std::sync::Arc::make_mut(&mut s.doc.styles);
            styles.styles.push(wordcraft_doc::Style {
                id: "Owner".into(), name: "Owner".into(), kind: StyleKind::Paragraph,
                chr_change: PropChange::boxed(1, CharProps { style: Some("OldFace".into()), ..Default::default() }),
                ..Default::default()
            });
            styles.styles.push(style("OldFace", "Old Face", StyleKind::Character));
        }
        s.run("tools.cleanUnusedStyles", &json!({"confirmed": true})).unwrap();
        assert!(s.doc.styles.get("OldFace").is_some(), "rejecting the revision must not restore a missing id");
        // After the revision is accepted/resolved with no other reference, the id is eligible.
        std::sync::Arc::make_mut(&mut s.doc.styles).get_mut("Owner").unwrap().chr_change = None;
        s.run("tools.cleanUnusedStyles", &json!({"confirmed": true})).unwrap();
        assert!(s.doc.styles.get("OldFace").is_none(), "the unreferenced id becomes deletable once the revision is gone");
    }

    #[test]
    fn select_all_tables_clears_a_picked_canvas_member() {
        let mut s = session();
        let mut table = Table::new(1, 1, 100.0);
        table.rows[0].cells[0] = wordcraft_doc::Cell::with_text("x");
        s.doc.body = vec![Arc::new(Block::Table(table))];
        // Mirror the exact endpoints selectAllTables will set. If `member.sel` differed, the
        // selection change alone would drop the pick (session/run.rs finalization) and the test
        // would pass without the explicit clear (#10127 full-review finding 6316107999).
        let cell = Path(vec![0, 0, 0, 0]);
        let start = Pos { story: StoryRef::Body, path: cell.clone(), off: 0 };
        let end = Pos { story: StoryRef::Body, path: cell, off: 1 };
        let sel = Selection { anchor: start.clone(), focus: end.clone() };
        s.sel = sel.clone();
        s.member = Some(crate::cmd::canvas::CanvasMember { sel, index: 0 });
        let before = s.sel.clone();
        s.run("tools.selectAllTables", &json!({})).unwrap();
        assert_eq!(s.sel, before, "endpoints stay unchanged, so only the explicit clear can drop the pick");
        assert!(s.member.is_none(), "a stale picked shape would make Delete remove it instead of the cell");
    }

    #[test]
    fn select_all_tables_failure_keeps_the_picked_canvas_member() {
        let mut s = session();
        s.member = Some(crate::cmd::canvas::CanvasMember { sel: Selection::caret(Pos::default()), index: 0 });
        let err = s.run("tools.selectAllTables", &json!({})).unwrap_err().to_string();
        assert!(err.contains("no tables"), "{err}");
        assert!(s.member.is_some(), "a failed selection preserves the existing pick");
    }

    #[test]
    fn clear_formatting_visits_a_collapsed_empty_table_cell() {
        let mut s = session();
        let mut table = Table::new(1, 2, 100.0);
        table.rows[0].cells[0] = wordcraft_doc::Cell::with_text("");
        table.rows[0].cells[1] = wordcraft_doc::Cell::with_text("正文");
        // Give the empty cell's paragraph an indent and a bold stored mark to clear.
        {
            let cell = &mut table.rows[0].cells[0];
            let first = cell.blocks.first_mut().expect("cell has a paragraph");
            if let Block::Para(p) = std::sync::Arc::make_mut(first) {
                p.props.indent_left = Some(24.0);
                p.mark.bold = Some(true);
            }
        }
        s.doc.body = vec![Arc::new(Block::Table(table))];
        s.run("tools.selectAllTables", &json!({})).unwrap();
        s.run("format.clear", &json!({})).unwrap();
        let cell = s.doc.para(StoryRef::Body, &Path(vec![0, 0, 0, 0])).unwrap();
        assert!(cell.props.indent_left.is_none(), "Clear All Formatting must reset the empty cell's paragraph indent: {:?}", cell.props);
        assert!(cell.mark.bold.is_none(), "Clear All Formatting must clear the stored mark, not just pending/indent");
        // Ordinary caret formatting elsewhere still works after the row visit restored it.
        s.run("document.setText", &json!({"text": "abc"})).unwrap();
        s.run("format.bold", &json!({"value": true})).unwrap();
        assert!(s.pending.as_ref().is_some_and(|c| c.bold == Some(true)), "caret Clear/Bold still sets pending");
    }

    #[test]
    fn reset_char_clears_an_empty_cell_mark_but_keeps_the_character_style() {
        let mut s = session();
        let mut table = Table::new(1, 1, 100.0);
        table.rows[0].cells[0] = wordcraft_doc::Cell::with_text("");
        {
            let cell = &mut table.rows[0].cells[0];
            let first = cell.blocks.first_mut().expect("cell has a paragraph");
            if let Block::Para(p) = std::sync::Arc::make_mut(first) {
                p.mark.bold = Some(true);
                p.mark.style = Some("Emphasis".into());
            }
        }
        s.doc.body = vec![Arc::new(Block::Table(table))];
        s.run("tools.selectAllTables", &json!({})).unwrap();
        s.run("format.resetChar", &json!({})).unwrap();
        let cell = s.doc.para(StoryRef::Body, &Path(vec![0, 0, 0, 0])).unwrap();
        assert!(cell.mark.bold.is_none(), "Reset Character Formatting must clear the empty cell's stored mark");
        assert_eq!(cell.mark.style.as_deref(), Some("Emphasis"), "the character style must survive a reset");
    }

    #[test]
    fn para_align_reaches_tables_in_every_story_without_touching_body_text() {
        // `para.align` used to resolve selected paths with `sel.focus.story`, so a Select All
        // Tables selection spanning body + header tables either aligned neither or hit the
        // ordinary paragraph between them. Paragraph formatting must use each target's own story
        // (#10127 full-review review 6316998207, outside-diff Major).
        let mut s = session();
        s.doc.body = vec![
            Arc::new(Block::Para(Paragraph::with_text("  ordinary".into(), Default::default()))),
            Arc::new(Block::Table(Table::new(1, 1, 100.0))),
        ];
        let header = s.doc.add_part(PartKind::Header, vec![Arc::new(Block::Table(Table::new(1, 1, 100.0)))]);
        s.doc.last_section.headers.default = Some(header);
        s.run("tools.selectAllTables", &json!({})).unwrap();
        let r = s.run("para.alignCenter", &json!({})).unwrap();
        assert!(r["anchor"].is_object(), "{r}");
        let cell = Path(vec![0, 0, 0, 0]);
        assert!(s.doc.para(StoryRef::Body, &Path(vec![1, 0, 0, 0])).is_some(), "body table cell exists");
        assert_eq!(s.doc.para(StoryRef::Body, &Path(vec![1, 0, 0, 0])).unwrap().props.align, Some(wordcraft_doc::props::Align::Center), "body table cell is centered");
        assert_eq!(s.doc.para(StoryRef::Part(header), &cell).unwrap().props.align, Some(wordcraft_doc::props::Align::Center), "header table cell is centered in its own story");
        assert_eq!(s.doc.para(StoryRef::Body, &Path::top(0)).unwrap().props.align, None, "the ordinary paragraph between tables is untouched");
    }

    #[test]
    fn align_toggle_on_tables_samples_the_cell_not_the_intervening_paragraph() {
        // With an empty final cell, `cur` used to sample through para_paths_in, which drops the
        // endpoint paragraph and lands on the ordinary paragraph between the tables. An align
        // toggle then read that paragraph's Right state and wrote Left to both tables (#10127
        // outside-diff). Sample the actual segment targets, empty cells included.
        let mut s = session();
        let mut first = Table::new(1, 1, 100.0);
        first.rows[0].cells[0] = wordcraft_doc::Cell::with_text("A");
        let second = Table::new(1, 1, 100.0); // empty cell
        s.doc.body = vec![
            Arc::new(Block::Table(first)),
            Arc::new(Block::Para({
                let mut p = Paragraph::with_text("gap".into(), Default::default());
                p.props.align = Some(wordcraft_doc::props::Align::Right);
                p
            })),
            Arc::new(Block::Table(second)),
        ];
        s.run("tools.selectAllTables", &json!({})).unwrap();
        s.run("para.alignRight", &json!({})).unwrap();
        // Both selected table cells must end up right-aligned; the toggle must not have read the
        // intervening Right paragraph and flipped them to Left.
        assert_eq!(s.doc.para(StoryRef::Body, &Path(vec![0, 0, 0, 0])).unwrap().props.align,
            Some(wordcraft_doc::props::Align::Right), "first table cell is right-aligned");
        assert_eq!(s.doc.para(StoryRef::Body, &Path(vec![2, 0, 0, 0])).unwrap().props.align,
            Some(wordcraft_doc::props::Align::Right), "empty final cell's table is right-aligned");
    }

    #[test]
    fn align_resolves_each_target_direction_independently_across_stories() {
        // An LTR body cell and an RTL header cell are both selected. The header (focus) being RTL
        // must not make the body cell's unset bidi resolve to RTL and align Right (#10127
        // outside-diff). Each target uses its own effective direction.
        let mut s = session();
        let mut body_table = Table::new(1, 1, 100.0);
        body_table.rows[0].cells[0] = wordcraft_doc::Cell::with_text("body");
        let mut header_table = Table::new(1, 1, 100.0);
        header_table.rows[0].cells[0] = wordcraft_doc::Cell::with_text("header");
        s.doc.body = vec![Arc::new(Block::Table(body_table))];
        let header = s.doc.add_part(PartKind::Header, vec![Arc::new(Block::Table(header_table))]);
        s.doc.last_section.headers.default = Some(header);
        // The header cell is explicitly RTL so it becomes the RTL focus.
        s.doc.para_mut(StoryRef::Part(header), &Path(vec![0, 0, 0, 0])).unwrap().props.bidi = Some(true);
        s.run("tools.selectAllTables", &json!({})).unwrap();
        s.run("para.align", &json!({"value": "left"})).unwrap();
        let body_align = s.doc.para(StoryRef::Body, &Path(vec![0, 0, 0, 0])).unwrap().props.align;
        assert_eq!(body_align, Some(wordcraft_doc::props::Align::Left),
            "LTR body cell aligns Left even when an RTL header cell has focus: {body_align:?}");
    }

    #[test]
    fn trim_leading_spaces_refuses_a_select_all_tables_selection() {
        // The default scope treats disjoint table targets as one live stream and would delete the
        // spaces of an ordinary paragraph between the tables. Refuse the unsupported selection;
        // explicit scope=all still works (#10127 full-review review 6316998207, outside-diff).
        let mut s = session();
        s.doc.body = vec![
            Arc::new(Block::Table(Table::new(1, 1, 100.0))),
            Arc::new(Block::Para(Paragraph::with_text("  body".into(), Default::default()))),
            Arc::new(Block::Table(Table::new(1, 1, 100.0))),
        ];
        s.run("tools.selectAllTables", &json!({})).unwrap();
        let err = s.run("para.trimLeadingSpaces", &json!({})).unwrap_err().to_string();
        assert!(err.contains("Select All Tables") || err.contains("scope all"), "{err}");
        assert_eq!(s.doc.para(StoryRef::Body, &Path::top(1)).unwrap().text, "  body", "the intervening paragraph keeps its spaces");
        // scope=all runs `select.all`, which clears the block and processes every paragraph as before.
        s.run("para.trimLeadingSpaces", &json!({"scope": "all"})).unwrap();
        assert_eq!(s.doc.para(StoryRef::Body, &Path::top(1)).unwrap().text, "body", "scope all still trims normally");
    }

    #[test]
    fn change_case_keeps_the_whole_column_in_scope_for_paragraph_commands() {
        // A length-preserving Change Case on an ORDINARY column selection (cells: None, so
        // `selected_para_targets` reads the live `s.sel`, not the retained segments) must not
        // replace the block's corners with the last processed row's selection; otherwise a
        // following `para.indent` narrows to one paragraph (#10127 finding 4902428239).
        let mut s = session();
        s.run("document.setText", &json!({"text": "ABC\nABC"})).unwrap();
        let a = serde_json::to_value(Pos::body(0, 0)).unwrap();
        let f = serde_json::to_value(Pos::body(1, 3)).unwrap();
        s.run("select.column", &json!({"anchor": a, "focus": f})).unwrap();
        assert!(s.cell_range().is_none(), "ordinary column, not whole cells");
        assert!(s.column.as_ref().is_some_and(|c| !c.table_paragraphs));
        s.run("format.changeCase", &json!({"mode": "lower"})).unwrap();
        assert_eq!(s.doc.para(StoryRef::Body, &Path::top(0)).unwrap().text, "abc");
        assert_eq!(s.doc.para(StoryRef::Body, &Path::top(1)).unwrap().text, "abc");
        let sel = s.sel.clone();
        s.run("para.indent", &json!({})).unwrap();
        assert!(s.doc.para(StoryRef::Body, &Path::top(0)).unwrap().props.indent_left.is_some(), "first row stays in scope: sel={:?}", sel);
        assert!(s.doc.para(StoryRef::Body, &Path::top(1)).unwrap().props.indent_left.is_some(), "second row stays in scope: sel={:?}", sel);
    }

    #[test]
    fn clear_formatting_on_a_text_box_only_cell_targets_the_cell_paragraph() {
        // A cell whose only content is a text-box object yields a non-collapsed segment over the
        // object marker. Taking the block for per-row formatting used to drop the table-paragraph
        // guard, so `selected_text_box` redirected Clear/Reset to the text box's story instead of
        // the selected cell paragraph (#10127 full-review finding 4901852860).
        let mut s = session();
        let mut table = Table::new(1, 1, 100.0);
        table.rows[0].cells[0] = wordcraft_doc::Cell::empty();
        s.doc.body = vec![Arc::new(Block::Table(table))];
        let cell = Pos { story: StoryRef::Body, path: Path(vec![0, 0, 0, 0]), off: 0 };
        s.run("caret.set", &json!({"pos": cell.clone()})).unwrap();
        s.run("insert.textBox", &json!({"text": "inside"})).unwrap();
        // Give the cell paragraph's stored mark a bold flag that Clear must remove.
        if let Ok(p) = s.doc.para_mut(StoryRef::Body, &Path(vec![0, 0, 0, 0])) {
            p.mark.bold = Some(true);
            p.touch();
        }
        s.run("tools.selectAllTables", &json!({})).unwrap();
        assert!(s.column.as_ref().is_some_and(|c| c.table_paragraphs));
        s.run("format.clear", &json!({})).unwrap();
        let cell_para = s.doc.para(StoryRef::Body, &Path(vec![0, 0, 0, 0])).unwrap();
        assert!(cell_para.mark.bold.is_none(), "Clear resets the cell paragraph, not the text-box text");
    }

    #[test]
    fn change_case_on_a_text_box_only_cell_does_not_redirect_into_the_text_box() {
        // With the table-paragraph route Change Case sets track_mapped; the guard must still be in
        // place or selected_text_box redirects the command into the cell's text-box story and
        // upper-cases its text (#10127 review). The cell paragraph itself stays the target.
        let mut s = session();
        let mut table = Table::new(1, 1, 100.0);
        table.rows[0].cells[0] = wordcraft_doc::Cell::empty();
        s.doc.body = vec![Arc::new(Block::Table(table))];
        let cell = Pos { story: StoryRef::Body, path: Path(vec![0, 0, 0, 0]), off: 0 };
        s.run("caret.set", &json!({"pos": cell.clone()})).unwrap();
        s.run("insert.textBox", &json!({"text": "abc"})).unwrap();
        s.run("tools.selectAllTables", &json!({})).unwrap();
        assert!(s.column.as_ref().is_some_and(|c| c.table_paragraphs));
        s.run("format.changeCase", &json!({"mode": "upper"})).unwrap();
        // No part story (the text box) may now contain an upper-cased "ABC".
        let redirected = stories(&s).into_iter()
            .filter(|story| *story != StoryRef::Body)
            .any(|story| {
                s.doc.para_paths(story).iter().any(|p| {
                    s.doc.para(story, p).is_some_and(|para| para.text.contains("ABC"))
                })
            });
        assert!(!redirected, "Change Case must not be redirected into the text-box story");
    }

    #[test]
    fn change_case_keeps_the_mapped_selection_in_a_whole_table() {
        // Lower-casing `İx` (3 bytes) yields `i̇x` (4 bytes). Change Case maps each row's endpoint
        // through the replacement spans; restoring the stale block selection would leave the last
        // character outside the selection so a following Bold misses it (#10127 full-review
        // finding 4901852864).
        let mut s = session();
        let mut table = Table::new(1, 1, 100.0);
        table.rows[0].cells[0] = wordcraft_doc::Cell::with_text("İx");
        s.doc.body = vec![Arc::new(Block::Table(table))];
        s.run("tools.selectAllTables", &json!({})).unwrap();
        s.run("format.changeCase", &json!({"mode": "lower"})).unwrap();
        let cell = Path(vec![0, 0, 0, 0]);
        let new_len = s.doc.para(StoryRef::Body, &cell).unwrap().text.len();
        let (a, b) = s.sel.ordered();
        assert_eq!(a.path, cell, "selection stays in the converted cell");
        assert_eq!(b.off, new_len, "the selection end follows the converted byte length: {new_len} vs {}", b.off);
        s.run("format.bold", &json!({"value": true})).unwrap();
        let p = s.doc.para(StoryRef::Body, &cell).unwrap();
        assert!(p.runs.iter().all(|r| r.props.bold == Some(true)), "Bold covers every converted character: {:?}", p.runs);
    }

    #[test]
    fn nested_character_revision_style_is_kept() {
        // A native document can nest saved revisions; native save writes every old style id, so
        // the whole chain must be collected (#10127 current-head review).
        let mut s = session();
        {
            let styles = Arc::make_mut(&mut s.doc.styles);
            styles.styles.push(style("DeepFace", "Deep Face", StyleKind::Character));
            let mut inner = CharProps::default();
            inner.style = Some("DeepFace".into());
            let mut outer = CharProps::default();
            outer.fmt_change = PropChange::boxed(1, inner);
            styles.default_chr.fmt_change = PropChange::boxed(2, outer);
        }
        let used = collect_used_styles(&s);
        assert!(used.contains("DeepFace"), "nested saved style must survive cleanup: {used:?}");
    }

    #[test]
    fn control_end_property_style_is_collected() {
        let mut used = std::collections::BTreeSet::new();
        collect_end_pr_styles(
            "<w:sdtEndPr><w:rPr><w:rStyle w:val=\"EndFace\"/></w:rPr></w:sdtEndPr>",
            &mut used,
        );
        assert!(used.contains("EndFace"), "stored end-property style must be kept: {used:?}");
    }

    #[test]
    fn end_pr_style_ids_are_xml_decoded() {
        // Native XML writes an ampersand as `&amp;` and may quote attributes with single quotes.
        // The raw text `A&amp;B` does not match the definition id `A&B` and the style would be
        // deleted while the saved control still names it (#10127 current-head review).
        let mut used = std::collections::BTreeSet::new();
        collect_end_pr_styles(
            "<w:sdtEndPr><w:rPr><w:rStyle w:val='A&amp;B'/></w:rPr></w:sdtEndPr>",
            &mut used,
        );
        assert!(used.contains("A&B"), "the decoded attribute must match the definition: {used:?}");
        assert!(!used.contains("A&amp;B"), "raw XML text is not a style id: {used:?}");
    }

    #[test]
    fn control_rpr_xml_styles_are_collected_without_typed_props() {
        // Native loading keeps `w:sdtPr/w:rPr` verbatim in `rpr_xml` but may leave `run_props`
        // unset; both scanners must see the saved style id (#10127 current-head review).
        use wordcraft_doc::control::{ContentControl, ControlKind};
        let mut used = std::collections::BTreeSet::new();
        let control = ContentControl {
            rpr_xml: "<w:rPr><w:rStyle w:val=\"RawFace\"/></w:rPr>".into(),
            kind: ControlKind::Text { multi_line: false },
            ..Default::default()
        };
        collect_control_style(&control, &mut used);
        assert!(used.contains("RawFace"), "saved control run properties must stay: {used:?}");
    }

    #[test]
    fn case_insensitive_line_number_name_is_kept_like_layout() {
        // Layout's `styles.find("line number")` matches display names case-insensitively; exact
        // `"Line Number"` comparison misses a localized id whose name uses other case
        // (#10127 current-head review).
        let mut s = session();
        Arc::make_mut(&mut s.doc.styles).styles
            .push(style("LocalLine", "line number", StyleKind::Character));
        let used = collect_used_styles(&s);
        assert!(used.contains("LocalLine"), "layout would resolve this definition: {used:?}");
    }

    #[test]
    fn list_entry_definition_is_kept_for_the_first_bibliography() {
        // The bibliography generator reuses an existing `ListEntry` style; a custom, unused copy
        // must not be deleted or the first generated list falls back to stock formatting
        // (#10127 current-head review).
        let mut s = session();
        Arc::make_mut(&mut s.doc.styles).styles.push(style("ListEntry", "List Entry", StyleKind::Paragraph));
        s.run("tools.cleanUnusedStyles", &json!({"confirmed": true})).unwrap();
        assert!(s.doc.styles.get("ListEntry").is_some(), "the generator reuses this definition");
    }

    #[test]
    fn placeholder_style_named_by_display_name_is_kept() {
        // A plain-text control resolves its placeholder style by case-insensitive display name,
        // which may be a custom id rather than the literal `PlaceholderText` (#10127 review).
        let mut s = session();
        Arc::make_mut(&mut s.doc.styles).styles
            .push(style("MyPlaceholder", "PLACEHOLDER TEXT", StyleKind::Character));
        let used = collect_used_styles(&s);
        assert!(used.contains("MyPlaceholder"), "the control's resolved definition must stay: {used:?}");
    }

    #[test]
    fn nested_saved_paragraph_style_chain_is_kept() {
        // A live paragraph can reference a style only in the second `fmtChange.old` record. Native
        // save writes that id verbatim, so stopping at the first old record deletes the definition
        // while the saved document still points at it (#10127 current-head review).
        let mut s = session();
        let inner = wordcraft_doc::props::ParaProps {
            style: Some("DeepParaFace".into()), ..Default::default()
        };
        let outer = wordcraft_doc::props::ParaProps {
            fmt_change: wordcraft_doc::props::PropChange::boxed(1, inner),
            ..Default::default()
        };
        s.doc.para_mut(StoryRef::Body, &Path::top(0)).unwrap().props.fmt_change =
            wordcraft_doc::props::PropChange::boxed(2, outer);
        let used = collect_used_styles(&s);
        assert!(used.contains("DeepParaFace"), "a two-level saved style must survive: {used:?}");
    }

    #[test]
    fn raw_table_region_style_is_kept() {
        // A retained table style can store a character style only in the raw `regions` map;
        // `part(FirstRow)` reads the dedicated fields instead and misses it (#10127 review).
        let mut s = session();
        {
            let styles = Arc::make_mut(&mut s.doc.styles);
            let mut tbl = style("RawRegionTbl", "Raw Region Tbl", StyleKind::Table);
            tbl.builtin = true; // built-in table styles are retained by cleanup
            let mut table = wordcraft_doc::styles::TableStyleParts::default();
            let mut region = wordcraft_doc::styles::PartFormat::default();
            region.chr.style = Some("RawRegionFace".into());
            table.regions.insert(wordcraft_doc::styles::TablePart::FirstRow, region);
            tbl.table = Some(table);
            styles.styles.push(tbl);
            styles.styles.push(style("RawRegionFace", "Raw Region Face", StyleKind::Character));
        }
        s.run("tools.cleanUnusedStyles", &json!({"confirmed": true})).unwrap();
        assert!(s.doc.styles.get("RawRegionFace").is_some(), "the saved region entry depends on it");
    }

    #[test]
    fn localized_line_number_style_is_kept() {
        // Layout resolves the line-number style by id or display name. A localized definition with
        // no run naming it must still survive cleanup (#10127 current-head review).
        let mut s = session();
        Arc::make_mut(&mut s.doc.styles).styles
            .push(style("Zeilennummer", "Line Number", StyleKind::Character));
        let used = collect_used_styles(&s);
        assert!(used.contains("Zeilennummer"), "the resolved line-number definition must stay: {used:?}");
    }

    #[test]
    fn formatting_a_cell_beyond_the_walk_depth_is_refused() {
        // `selectAllTables` admits a collapsed segment for a cell nested past `PARA_WALK_DEPTH`,
        // but `format_range` cannot reach it and `touch()` would still report success. The
        // command must return an error instead of silently skipping the format (#10127 review).
        let mut s = session();
        let mut current = Table::new(1, 1, 100.0);
        current.rows[0].cells[0].blocks.push(Arc::new(Block::Para(Paragraph::with_text("x".into(), Default::default()))));
        for _ in 0..17 {
            let mut outer = Table::new(1, 1, 100.0);
            outer.rows[0].cells[0].blocks.push(Arc::new(Block::Table(current)));
            current = outer;
        }
        s.doc.body = vec![Arc::new(Block::Table(current))];
        s.run("tools.selectAllTables", &json!({})).unwrap();
        let err = s.run("format.bold", &json!({"value": true})).unwrap_err().to_string();
        assert!(err.contains("nested"), "a too-deep cell must be refused: {err}");
    }

    #[test]
    fn change_case_noop_keeps_both_table_corners() {
        let mut s = session();
        let mut table = Table::new(1, 2, 100.0);
        table.rows[0].cells[0] = wordcraft_doc::Cell::with_text("a");
        table.rows[0].cells[1] = wordcraft_doc::Cell::with_text("b");
        s.doc.body = vec![Arc::new(Block::Table(table))];
        s.run("tools.selectAllTables", &json!({})).unwrap();
        let before = s.sel.clone();
        s.run("format.changeCase", &json!({"mode": "lower"})).unwrap();
        let (a, b) = s.sel.ordered();
        let (ba, bb) = before.ordered();
        assert_ne!(ba.path, bb.path, "the fixture must span two cells: {before:?}");
        assert_eq!(a.path, ba.path, "anchor must stay in the first cell");
        assert_eq!(b.path, bb.path, "focus must stay in the last cell: {b:?}");
    }

    #[test]
    fn cleanup_keeps_the_header_and_footer_definitions_for_a_later_insert() {
        let mut s = session();
        std::sync::Arc::make_mut(&mut s.doc.styles).styles.push(style("CustomHF", "Custom HF", StyleKind::Paragraph));
        s.run("tools.cleanUnusedStyles", &json!({"confirmed": true})).unwrap();
        // Edit the built-in definitions to be custom so the guard is what keeps them.
        for id in ["Header", "Footer"] {
            let styles = std::sync::Arc::make_mut(&mut s.doc.styles);
            if let Some(st) = styles.styles.iter_mut().find(|st| st.id == id) {
                st.builtin = false;
            }
        }
        s.run("tools.cleanUnusedStyles", &json!({"confirmed": true})).unwrap();
        assert!(s.doc.styles.get("Header").is_some(), "insert.header assigns this exact id without restoring the definition");
        assert!(s.doc.styles.get("Footer").is_some(), "insert.footer assigns this exact id without restoring the definition");
        assert!(s.doc.styles.get("CustomHF").is_none(), "unrelated custom styles stay eligible");
    }

    #[test]
    fn cleanup_keeps_cover_and_signature_style_definitions_for_later_inserts() {
        // insert.coverPage / insert.signatureLine assign these exact ids without restoring their
        // definitions. A native document can carry custom, unused copies; cleanup would delete
        // them and the first later insert would fall back to Normal formatting (#10127 review).
        let mut s = session();
        std::sync::Arc::make_mut(&mut s.doc.styles).styles.push(style("CustomCover", "Custom Cover", StyleKind::Paragraph));
        s.run("tools.cleanUnusedStyles", &json!({"confirmed": true})).unwrap();
        for id in ["Title", "Subtitle", "NoSpacing"] {
            let styles = std::sync::Arc::make_mut(&mut s.doc.styles);
            if let Some(st) = styles.styles.iter_mut().find(|st| st.id == id) {
                st.builtin = false;
            }
        }
        s.run("tools.cleanUnusedStyles", &json!({"confirmed": true})).unwrap();
        for id in ["Title", "Subtitle", "NoSpacing"] {
            assert!(s.doc.styles.get(id).is_some(), "insert assigns `{id}` without restoring the definition");
        }
        assert!(s.doc.styles.get("CustomCover").is_none(), "unrelated custom styles stay eligible");
    }

    #[test]
    fn read_only_with_editable_exception_still_blocks_cleanup_but_keeps_preview() {
        let mut s = session();
        s.run("document.setText", &json!({"text": "editable region"})).unwrap();
        s.run("select.range", &json!({"anchor": {"block": 0, "off": 0}, "focus": {"block": 0, "off": 8}})).unwrap();
        s.run("review.restrict", &json!({"exception": "add"})).unwrap();
        s.run("review.restrict", &json!({"mode": "readOnly"})).unwrap();
        std::sync::Arc::make_mut(&mut s.doc.styles).styles.push(style("Ghost", "Ghost", StyleKind::Paragraph));
        let preview = s.run("tools.previewUnusedStyles", &json!({})).unwrap();
        assert!(preview["candidates"].as_array().unwrap().iter().any(|c| c["id"] == "Ghost"));
        let err = s.run("tools.cleanUnusedStyles", &json!({"confirmed": true})).unwrap_err().to_string();
        assert!(err.contains("editing is restricted"), "{err}");
        assert!(s.doc.styles.get("Ghost").is_some(), "the style must not be deleted");
    }

    #[test]
    fn refused_cleanup_keeps_the_navigated_revision_target() {
        // A formatting-only-protected cleanup is refused by its `enabled` guard before the
        // handler, so restoring the review target only in the error path leaves the selected
        // style revision unresolved: the next Reject navigates instead of resolving it
        // (#10127 current-head review).
        let mut s = session();
        {
            let styles = Arc::make_mut(&mut s.doc.styles);
            styles.styles.push(wordcraft_doc::Style {
                id: "NavStyle".into(), name: "Nav Style".into(), kind: StyleKind::Paragraph,
                chr_change: PropChange::boxed(1, CharProps { bold: Some(true), ..Default::default() }),
                ..Default::default()
            });
        }
        s.run("review.restrict", &json!({"mode": "none", "formatting": true})).unwrap();
        s.sel = Selection::caret(Pos::body(0, 0));
        s.run("review.nextChange", &json!({})).unwrap();
        assert!(s.review_target.is_some(), "Next Change must select the style revision");
        assert!(s.run("tools.cleanUnusedStyles", &json!({"confirmed": true})).is_err(), "cleanup must be refused");
        assert!(s.review_target.is_some(), "a pre-dispatch refusal must not drop the selected revision");
    }

    #[test]
    fn select_all_tables_clears_a_navigated_revision_target() {
        let mut s = session();
        let mut table = Table::new(1, 1, 100.0);
        table.rows[0].cells[0] = wordcraft_doc::Cell::with_text("");
        s.doc.body = vec![Arc::new(Block::Table(table))];
        // An unresolved style revision in the first (empty-cell) paragraph: Next Change navigates
        // to it and sets review_target with unchanged endpoints, so only an explicit clear drops it.
        {
            let styles = std::sync::Arc::make_mut(&mut s.doc.styles);
            styles.styles.push(wordcraft_doc::Style {
                id: "NavStyle".into(), name: "Nav Style".into(), kind: StyleKind::Paragraph,
                chr_change: PropChange::boxed(1, CharProps { bold: Some(true), ..Default::default() }),
                ..Default::default()
            });
        }
        let cell = Path(vec![0, 0, 0, 0]);
        s.sel = Selection::caret(Pos { story: StoryRef::Body, path: cell, off: 0 });
        s.run("review.nextChange", &json!({})).unwrap();
        assert!(s.review_target.is_some(), "the style revision must be the navigated change");
        let before = s.sel.clone();
        s.run("tools.selectAllTables", &json!({})).unwrap();
        assert_eq!(s.sel, before, "a one-cell table keeps the endpoints unchanged");
        assert!(s.review_target.is_none(), "a new table selection must end the navigated change");
    }

    #[test]
    fn select_all_tables_clears_extra_object_picks() {
        let mut s = session();
        let mut table = Table::new(1, 1, 100.0);
        table.rows[0].cells[0] = wordcraft_doc::Cell::with_text("");
        s.doc.body = vec![Arc::new(Block::Table(table))];
        // Mirror the exact endpoints selectAllTables will set. Otherwise the command moves the
        // selection and run.rs's finalizer clears `also_selected` on its own, masking removal of
        // the explicit clear (#10127 review 6316625873).
        let cell = Path(vec![0, 0, 0, 0]);
        s.sel = Selection::caret(Pos { story: StoryRef::Body, path: cell.clone(), off: 0 });
        let before = s.sel.clone();
        s.also_selected = vec![Pos { story: StoryRef::Body, path: Path(vec![9]), off: 0 }];
        s.run("tools.selectAllTables", &json!({})).unwrap();
        assert_eq!(s.sel, before, "endpoints stay unchanged, so only the explicit clear can drop the pick");
        assert!(s.also_selected.is_empty(), "a stale extra pick would keep drawing its outline");
    }

    #[test]
    fn select_all_tables_ignores_a_removed_headers_table() {
        // `insert.removeHeader` clears the section link but leaves the part in `doc.parts`; the
        // old all-parts walk still selected its table and moved focus into the removed header.
        // Table selection must follow the stories a reader sees, while style cleanup keeps its
        // broader stored-content walk (#10127 review, finding 4901600238).
        let mut s = session();
        s.doc.body = vec![Arc::new(Block::Table(Table::new(1, 1, 100.0)))];
        // Link the exact header part under test to the section. `add_part` alone only stores it;
        // `insert.editHeader` would create a *different* header on a page with none, so the table
        // below was never actually selected and the removal assertion proved nothing
        // (#10127 full-review finding 4901852858).
        let header = s.doc.add_part(PartKind::Header, vec![Arc::new(Block::Table(Table::new(1, 1, 100.0)))]);
        s.doc.last_section.headers.default = Some(header);
        let r = s.run("tools.selectAllTables", &json!({})).unwrap();
        let tables = r["tables"].as_array().unwrap();
        assert_eq!(tables.len(), 2, "both body and header tables are selected: {r}");
        assert!(tables.iter().any(|t| t["story"] == json!({"part": header})), "the receipt names the header by story: {r}");
        // Removing the header clears its section link but leaves the part stored.
        s.run("insert.removeHeader", &json!({})).unwrap();
        assert!(s.doc.parts.contains_key(&header), "removeHeader keeps the stored part");
        let r = s.run("tools.selectAllTables", &json!({})).unwrap();
        let tables = r["tables"].as_array().unwrap();
        assert_eq!(r["count"], json!(1), "the unlinked header's table is no longer selected: {r}");
        assert!(tables.iter().all(|t| t["story"] != json!({"part": header})), "the receipt no longer names the removed header: {r}");
        assert_eq!(s.sel.anchor.story, StoryRef::Body, "focus stays in the visible body");
    }

    #[test]
    fn cleanup_keeps_list_paragraph_for_the_first_list_after_cleanup() {
        // A native document can carry a custom ListParagraph style with no list yet; the Bullets
        // and Numbering commands assign that id to a Normal paragraph without restoring the
        // definition. Protecting the exact id keeps the first list's formatting (#10127 review,
        // finding 4901600246).
        let mut s = session();
        // Make the definition custom so the explicit guard, not builtin status, keeps it.
        if let Some(st) = std::sync::Arc::make_mut(&mut s.doc.styles).get_mut("ListParagraph") {
            st.builtin = false;
            st.default = false;
        } else {
            std::sync::Arc::make_mut(&mut s.doc.styles).styles.push(style("ListParagraph", "List Paragraph", StyleKind::Paragraph));
        }
        s.run("tools.cleanUnusedStyles", &json!({"confirmed": true})).unwrap();
        assert!(s.doc.styles.get("ListParagraph").is_some(), "the first list needs this definition");
    }

    #[test]
    fn cleanup_keeps_note_styles_for_the_first_inserted_note() {
        // Insert Footnote/Endnote assign these ids without restoring definitions; a native
        // document with no notes can carry custom definitions that cleanup would otherwise drop
        // (#10127 review, finding 4901600252).
        let mut s = session();
        // Turn the built-in definitions into custom ones so the implicit-reference guard, not
        // the builtin default, is what keeps them.
        for id in ["FootnoteText", "FootnoteReference", "EndnoteText", "EndnoteReference"] {
            if let Some(st) = std::sync::Arc::make_mut(&mut s.doc.styles).get_mut(id) {
                st.builtin = false;
                st.default = false;
            } else {
                std::sync::Arc::make_mut(&mut s.doc.styles).styles.push(style(id, id, StyleKind::Paragraph));
            }
        }
        s.run("tools.cleanUnusedStyles", &json!({"confirmed": true})).unwrap();
        for id in ["FootnoteText", "FootnoteReference", "EndnoteText", "EndnoteReference"] {
            assert!(s.doc.styles.get(id).is_some(), "{id} must survive for the first inserted note");
        }
    }

    #[test]
    fn cleanup_keeps_styles_referenced_by_a_retained_definitions_live_properties() {
        // A retained style can point at another through its live chr.style/para.style even when
        // no content uses that style; native save writes the dangling id otherwise (#10127
        // review, finding 4901600257). A style that is itself removed must NOT keep its own
        // dependency alive.
        let mut s = session();
        s.run("document.setText", &json!({"text": "alpha\nbeta"})).unwrap();
        for (i, id) in [(0usize, "Retained"), (1usize, "RetainedPara")] {
            s.doc.para_mut(StoryRef::Body, &Path::top(i)).unwrap().props.style = Some(id.into());
        }
        {
            let styles = std::sync::Arc::make_mut(&mut s.doc.styles);
            styles.styles.push(Style {
                id: "Retained".into(), name: "Retained".into(), kind: StyleKind::Paragraph,
                chr: CharProps { style: Some("LiveCharFace".into()), ..Default::default() },
                ..Default::default()
            });
            styles.styles.push(Style {
                id: "RetainedPara".into(), name: "Retained Para".into(), kind: StyleKind::Paragraph,
                para: ParaProps { style: Some("LiveParaFace".into()), ..Default::default() },
                ..Default::default()
            });
            styles.styles.push(Style {
                id: "RemovedOwner".into(), name: "Removed Owner".into(), kind: StyleKind::Paragraph,
                chr: CharProps { style: Some("DeadFace".into()), ..Default::default() },
                ..Default::default()
            });
            for id in ["LiveCharFace", "LiveParaFace", "DeadFace"] {
                styles.styles.push(style(id, id, StyleKind::Character));
            }
        }
        s.run("tools.cleanUnusedStyles", &json!({"confirmed": true})).unwrap();
        assert!(s.doc.styles.get("LiveCharFace").is_some(), "a retained style's live chr.style is a dependency");
        assert!(s.doc.styles.get("LiveParaFace").is_some(), "a retained style's live para.style is a dependency");
        assert!(s.doc.styles.get("DeadFace").is_none(), "a removed style must not keep its dependency alive");
    }

    #[test]
    fn cleanup_keeps_styles_named_by_the_stylesheet_defaults() {
        // Set the document defaults to custom (non-builtin, non-default) definitions so the only
        // thing keeping them is the default-property reference (#10127 full-review finding
        // 4901852844). Turn the built-in ones into custom stand-ins to avoid the built-in/built-in
        // false positive seen with Hyperlink/ListParagraph.
        let mut s = session();
        {
            let styles = std::sync::Arc::make_mut(&mut s.doc.styles);
            styles.default_chr.style = Some("DefaultFaceX".into());
            styles.default_para.style = Some("DefaultBodyX".into());
            styles.styles.push(Style { id: "DefaultFaceX".into(), name: "Default Face X".into(), kind: StyleKind::Character, ..Default::default() });
            styles.styles.push(Style { id: "DefaultBodyX".into(), name: "Default Body X".into(), kind: StyleKind::Paragraph, ..Default::default() });
        }
        s.run("tools.cleanUnusedStyles", &json!({"confirmed": true})).unwrap();
        assert!(s.doc.styles.get("DefaultFaceX").is_some(), "defaultChr.style names this definition");
        assert!(s.doc.styles.get("DefaultBodyX").is_some(), "defaultPara.style names this definition");
    }

    #[test]
    fn cleanup_keeps_the_old_style_in_paragraph_defaults() {
        // `defaultPara.fmtChange.old.style` is written verbatim on native save; deleting its
        // definition leaves a dangling id just like the run-level `fmtChange.old.style`
        // (#10127 full-review finding 4902428231).
        let mut s = session();
        {
            let styles = std::sync::Arc::make_mut(&mut s.doc.styles);
            styles.default_para.fmt_change =
                PropChange::boxed(0, ParaProps { style: Some("OldDefaultFace".into()), ..Default::default() });
            styles.styles.push(style("OldDefaultFace", "Old Default Face", StyleKind::Paragraph));
        }
        s.run("tools.cleanUnusedStyles", &json!({"confirmed": true})).unwrap();
        assert!(s.doc.styles.get("OldDefaultFace").is_some(), "defaultPara.fmtChange.old.style names this definition");
    }

    #[test]
    fn out_of_range_numeric_styleref_does_not_keep_a_style_named_with_the_number() {
        // A numeric target above 9 is unresolved in layout; it must not fall through to the name
        // lookup and retain an unrelated custom style named `10` (#10127 full-review finding
        // 4901852846).
        let mut s = session();
        s.run("document.setText", &json!({"text": "x"})).unwrap();
        s.doc.para_mut(StoryRef::Body, &Path::top(0)).unwrap().objects.push(InlineObject::Field {
            instr: "STYLEREF 10".into(), result: "10".into(), locked: false, dirty: false, code: false, form: String::new(),
        });
        std::sync::Arc::make_mut(&mut s.doc.styles).styles.push(style("NamedTen", "10", StyleKind::Paragraph));
        s.run("tools.cleanUnusedStyles", &json!({"confirmed": true})).unwrap();
        assert!(s.doc.styles.get("NamedTen").is_none(), "an out-of-range numeric target is not a name lookup");
    }

    #[test]
    fn cleanup_keeps_custom_caption_and_toc_heading_definitions() {
        // Insert Caption / TOC reuse an existing definition. Make the built-in stand-ins custom so
        // the implicit-id guard is the only thing keeping them (#10127 full-review finding
        // 4901852850).
        let mut s = session();
        {
            let styles = std::sync::Arc::make_mut(&mut s.doc.styles);
            for id in ["Caption", "TOCHeading"] {
                if let Some(st) = styles.get_mut(id) {
                    st.builtin = false;
                    st.default = false;
                } else {
                    styles.styles.push(style(id, id, StyleKind::Paragraph));
                }
            }
        }
        s.run("tools.cleanUnusedStyles", &json!({"confirmed": true})).unwrap();
        assert!(s.doc.styles.get("Caption").is_some(), "the first inserted Caption reuses this definition");
        assert!(s.doc.styles.get("TOCHeading").is_some(), "the first inserted TOC reuses this definition");
    }

    #[test]
    fn cleanup_keeps_a_style_referenced_by_a_retained_table_style_region() {
        // A retained table style's conditional header-row character formatting names a style that
        // no body content uses. Native save writes the table style verbatim, so the dependency
        // must survive cleanup (#10127 full-review finding 4901852854).
        let mut s = session();
        {
            let styles = std::sync::Arc::make_mut(&mut s.doc.styles);
            let mut tbl = style("RetainedTbl", "Retained Tbl", StyleKind::Table);
            tbl.builtin = true; // built-in table styles are always retained by cleanup
            tbl.table = Some(TableStyleParts {
                header_chr: CharProps { style: Some("HeaderFaceX".into()), ..Default::default() },
                ..Default::default()
            });
            styles.styles.push(tbl);
            styles.styles.push(style("HeaderFaceX", "Header Face X", StyleKind::Character));
        }
        s.run("tools.cleanUnusedStyles", &json!({"confirmed": true})).unwrap();
        assert!(s.doc.styles.get("HeaderFaceX").is_some(), "the retained table style's header region depends on it");
    }

    #[test]
    fn cleanup_keeps_old_style_ids_in_numbering_levels() {
        // A native numbering level (or per-num override) can carry a style only in fmtChange.old
        // with the live chr.style unset. Native save writes the old id verbatim, so cleanup must
        // retain it in both loops (#10127 current-head review).
        let mut s = session();
        s.run("document.setText", &json!({"text": "x"})).unwrap();
        std::sync::Arc::make_mut(&mut s.doc.styles).styles.push(style("OldAbstractFace", "Old Abstract Face", StyleKind::Character));
        std::sync::Arc::make_mut(&mut s.doc.styles).styles.push(style("OldOverrideFace", "Old Override Face", StyleKind::Character));
        {
            let numbering = std::sync::Arc::make_mut(&mut s.doc.numbering);
            let mut a = wordcraft_doc::numbering::AbstractNum::default();
            let mut lvl = wordcraft_doc::numbering::Level::default();
            lvl.chr.fmt_change = Some(Box::new(PropChange {
                rev: 0,
                old: CharProps { style: Some("OldAbstractFace".into()), ..Default::default() },
            }));
            a.levels.push(lvl);
            numbering.abstracts.push(a);
            let mut n = wordcraft_doc::numbering::Num::default();
            let mut ov = wordcraft_doc::numbering::Level::default();
            ov.chr.fmt_change = Some(Box::new(PropChange {
                rev: 0,
                old: CharProps { style: Some("OldOverrideFace".into()), ..Default::default() },
            }));
            n.level_overrides.push((0, ov));
            numbering.nums.push(n);
        }
        s.run("tools.cleanUnusedStyles", &json!({"confirmed": true})).unwrap();
        assert!(s.doc.styles.get("OldAbstractFace").is_some(), "old id in an abstract level must survive");
        assert!(s.doc.styles.get("OldOverrideFace").is_some(), "old id in a per-num override must survive");
    }

    #[test]
    fn cleanup_keeps_custom_toc_entry_styles() {
        // TOC generation installs TOC{level} but reuses a document's own definition. Cleanup must
        // retain the exact entry-style ids so a generated TOC does not fall back to built-ins
        // (#10127 current-head review).
        let mut s = session();
        s.run("document.setText", &json!({"text": "x"})).unwrap();
        {
            let styles = std::sync::Arc::make_mut(&mut s.doc.styles);
            for id in ["TOC1", "TOC2"] {
                if let Some(st) = styles.get_mut(id) {
                    st.builtin = false;
                    st.default = false;
                } else {
                    styles.styles.push(style(id, id, StyleKind::Paragraph));
                }
            }
        }
        s.run("tools.cleanUnusedStyles", &json!({"confirmed": true})).unwrap();
        assert!(s.doc.styles.get("TOC1").is_some(), "custom TOC1 must survive for TOC generation");
        assert!(s.doc.styles.get("TOC2").is_some(), "custom TOC2 must survive for TOC generation");
    }

    #[test]
    fn cleanup_keeps_heading_shortcut_definitions() {
        // para.heading1/2/3 look the exact id up without installing a built-in. A custom, unused
        // Heading2 with no built-in copy left would make the shortcut fail (#10127 current-head).
        let mut s = session();
        s.run("document.setText", &json!({"text": "x"})).unwrap();
        {
            let styles = std::sync::Arc::make_mut(&mut s.doc.styles);
            for id in ["Heading1", "Heading2", "Heading3"] {
                if let Some(st) = styles.get_mut(id) {
                    st.builtin = false;
                    st.default = false;
                } else {
                    styles.styles.push(style(id, id, StyleKind::Paragraph));
                }
            }
        }
        s.run("tools.cleanUnusedStyles", &json!({"confirmed": true})).unwrap();
        for id in ["Heading1", "Heading2", "Heading3"] {
            assert!(s.doc.styles.get(id).is_some(), "{id} shortcut must keep its definition");
        }
        s.run("para.heading2", &json!({})).unwrap();
        assert_eq!(s.doc.para(StoryRef::Body, &Path::top(0)).unwrap().props.style.as_deref(), Some("Heading2"));
    }

    #[test]
    fn cleanup_keeps_old_style_ids_in_a_retained_table_style_region() {
        // A retained table style's header region can name a style only in fmtChange.old with the
        // live chr.style unset. Native save writes that id verbatim, so style_char_deps must keep
        // it (#10127 review).
        let mut s = session();
        {
            let styles = std::sync::Arc::make_mut(&mut s.doc.styles);
            let mut tbl = style("RetainedTbl2", "Retained Tbl 2", StyleKind::Table);
            tbl.builtin = true;
            tbl.table = Some(TableStyleParts {
                header_chr: CharProps {
                    fmt_change: Some(Box::new(PropChange {
                        rev: 0,
                        old: CharProps { style: Some("OldHeaderFace".into()), ..Default::default() },
                    })),
                    ..Default::default()
                },
                ..Default::default()
            });
            styles.styles.push(tbl);
            styles.styles.push(style("OldHeaderFace", "Old Header Face", StyleKind::Character));
        }
        s.run("tools.cleanUnusedStyles", &json!({"confirmed": true})).unwrap();
        assert!(s.doc.styles.get("OldHeaderFace").is_some(), "the retained table region's old style id must survive");
    }

    #[test]
    fn cleanup_keeps_nested_old_style_ids_in_a_retained_definition() {
        // A retained (built-in) definition can name a style only in its own char/para fmtChange.old
        // with the live style unset. Native save writes that id verbatim, so a retained definition
        // must seed it like the region scan does; a definition being deleted must not (#10127
        // review finding, cleanup_tools.rs:369).
        let mut s = session();
        {
            let styles = Arc::make_mut(&mut s.doc.styles);
            let mut keep = style("KeptFace", "Kept Face", StyleKind::Character);
            keep.builtin = true;
            keep.chr = CharProps {
                fmt_change: Some(Box::new(PropChange {
                    rev: 0,
                    old: CharProps { style: Some("NestedOldChar".into()), ..Default::default() },
                })),
                ..Default::default()
            };
            keep.para = ParaProps {
                fmt_change: Some(Box::new(PropChange {
                    rev: 0,
                    old: ParaProps { style: Some("NestedOldPara".into()), ..Default::default() },
                })),
                ..Default::default()
            };
            styles.styles.push(keep);
            styles.styles.push(style("NestedOldChar", "Nested Old Char", StyleKind::Character));
            styles.styles.push(style("NestedOldPara", "Nested Old Para", StyleKind::Paragraph));
            // A definition that WILL be deleted points at another old id: that dependency must be
            // excluded, proving the new collection still skips deleted definitions.
            let mut doomed = style("Doomed", "Doomed", StyleKind::Character);
            doomed.chr = CharProps {
                fmt_change: Some(Box::new(PropChange {
                    rev: 0,
                    old: CharProps { style: Some("OnlyDoomedOld".into()), ..Default::default() },
                })),
                ..Default::default()
            };
            styles.styles.push(doomed);
            styles.styles.push(style("OnlyDoomedOld", "Only Doomed Old", StyleKind::Character));
        }
        s.run("tools.cleanUnusedStyles", &json!({"confirmed": true})).unwrap();
        assert!(s.doc.styles.get("NestedOldChar").is_some(), "retained chr.fmtChange.old.style must survive");
        assert!(s.doc.styles.get("NestedOldPara").is_some(), "retained para.fmtChange.old.style must survive");
        assert!(s.doc.styles.get("OnlyDoomedOld").is_none(), "a deleted definition's dependency must not be kept");
    }

    // ---- outside-diff findings: story-aware paragraph-command targets under Select All Tables ----

    fn cross_story_tables_with_bold_ordinary() -> (Session, u32) {
        // Body: bold ordinary paragraph, then a bold table; header: a bold table. Selecting all
        // tables must not let a paragraph command's direct-formatting reset touch the ordinary
        // paragraph (#10127 review, outside-diff).
        let mut s = session();
        let bold = || CharProps { bold: Some(true), ..Default::default() };
        let mut ordinary = Paragraph::with_text("ordinary".into(), bold());
        ordinary.mark = bold();
        s.doc.body = vec![
            Arc::new(Block::Para(ordinary)),
            Arc::new(Block::Table(Table::new(1, 1, 100.0))),
        ];
        for cp in [StoryRef::Body] {
            if let Ok(p) = s.doc.para_mut(cp, &Path(vec![1, 0, 0, 0])) {
                for r in p.runs.iter_mut() { r.props.bold = Some(true); }
                p.mark = bold();
            }
        }
        let header = s.doc.add_part(PartKind::Header, vec![Arc::new(Block::Table(Table::new(1, 1, 100.0)))]);
        s.doc.last_section.headers.default = Some(header);
        if let Ok(p) = s.doc.para_mut(StoryRef::Part(header), &Path(vec![0, 0, 0, 0])) {
            for r in p.runs.iter_mut() { r.props.bold = Some(true); }
            p.mark = bold();
        }
        s.run("tools.selectAllTables", &json!({})).unwrap();
        (s, header)
    }

    #[test]
    fn para_style_reset_leaves_ordinary_paragraph_between_tables() {
        let (mut s, header) = cross_story_tables_with_bold_ordinary();
        s.run("para.style", &json!({"style": "Normal"})).unwrap();
        // Empty table cells store bold on the paragraph mark, which the reset clears; the
        // unselected ordinary paragraph between tables keeps its stored mark.
        assert_eq!(s.doc.para(StoryRef::Body, &Path(vec![1, 0, 0, 0])).unwrap().mark.bold, None,
            "body table cell's bold was reset");
        assert_eq!(s.doc.para(StoryRef::Part(header), &Path(vec![0, 0, 0, 0])).unwrap().mark.bold, None,
            "header table cell's bold was reset");
        let ordinary = s.doc.para(StoryRef::Body, &Path::top(0)).unwrap();
        assert_eq!(ordinary.mark.bold, Some(true), "ordinary paragraph between tables keeps bold");
    }

    #[test]
    fn list_toggle_removes_bullets_from_all_selected_tables() {
        // Both selected table cells carry a bullet list; toggling bullets must clear both, not
        // leave the header cell numbered because the focus story is the body. An explicit
        // `off:true` would make the toggle decision independent of the target stories, so this
        // test deliberately uses the plain button path. Set up numbering and define the list
        // BEFORE selecting tables (list.define clears the column block).
        let mut s = session();
        let bold = || CharProps { bold: Some(true), ..Default::default() };
        s.doc.body = vec![
            Arc::new(Block::Para(Paragraph::with_text("ordinary".into(), bold()))),
            Arc::new(Block::Table(Table::new(1, 1, 100.0))),
        ];
        let header = s.doc.add_part(PartKind::Header, vec![Arc::new(Block::Table(Table::new(1, 1, 100.0)))]);
        s.doc.last_section.headers.default = Some(header);
        let num = s.run("list.define", &json!({"levels": [{"format": "bullet", "text": "•"}], "apply": false})).unwrap()["num"].as_u64().unwrap() as u32;
        for (story, path) in [(StoryRef::Body, Path(vec![1, 0, 0, 0])), (StoryRef::Part(header), Path(vec![0, 0, 0, 0]))] {
            s.doc.para_mut(story, &path).unwrap().props.numbering = Some(wordcraft_doc::props::NumRef { num, level: 0 });
        }
        s.run("tools.selectAllTables", &json!({})).unwrap();
        let r = s.run("para.bullets", &json!({})).unwrap();
        assert_eq!(s.doc.para(StoryRef::Body, &Path(vec![1, 0, 0, 0])).unwrap().props.numbering.map(|n| n.num), Some(0),
            "body table bullet toggled off: {r}");
        assert_eq!(s.doc.para(StoryRef::Part(header), &Path(vec![0, 0, 0, 0])).unwrap().props.numbering.map(|n| n.num), Some(0),
            "header table bullet toggled off: {r}");
    }

    #[test]
    fn define_bullet_levels_follow_selected_table_paragraphs() {
        let mut s = session();
        let bold = || CharProps { bold: Some(true), ..Default::default() };
        s.doc.body = vec![
            Arc::new(Block::Para(Paragraph::with_text("ordinary".into(), bold()))),
            Arc::new(Block::Table(Table::new(1, 1, 100.0))),
        ];
        let header = s.doc.add_part(PartKind::Header, vec![Arc::new(Block::Table(Table::new(1, 1, 100.0)))]);
        s.doc.last_section.headers.default = Some(header);
        // Define the list and set the cell levels BEFORE selectAllTables (list.define clears the
        // column block). The body cell is on level 0 while the header cell, in a different story,
        // is on level 2; resolving every path in the focus story would miss level 2 entirely.
        let num = s.run("list.define", &json!({"levels": [
            {"format": "bullet", "text": "•"}, {"format": "bullet", "text": "◦"}, {"format": "bullet", "text": "▪"}
        ], "apply": false})).unwrap()["num"].as_u64().unwrap() as u32;
        for (story, path, level) in [
            (StoryRef::Body, Path(vec![1, 0, 0, 0]), 0),
            (StoryRef::Part(header), Path(vec![0, 0, 0, 0]), 2),
        ] {
            s.doc.para_mut(story, &path).unwrap().props.numbering = Some(wordcraft_doc::props::NumRef { num, level });
        }
        s.run("tools.selectAllTables", &json!({})).unwrap();
        s.run("para.defineBullet", &json!({"size": 24, "bold": true})).unwrap();
        let body_cell = s.doc.para(StoryRef::Body, &Path(vec![1, 0, 0, 0])).unwrap().props.numbering.unwrap();
        let header_cell = s.doc.para(StoryRef::Part(header), &Path(vec![0, 0, 0, 0])).unwrap().props.numbering.unwrap();
        assert_eq!(body_cell.num, header_cell.num, "both cells join the newly defined list");
        assert_eq!(header_cell.level, 2, "the header cell keeps its original level");
        let defined = s.doc.numbering.level(body_cell.num, 2).unwrap();
        assert_eq!(defined.chr.size, Some(24.0), "level 2 appearance was configured for the cross-story selection");
        assert_eq!(defined.chr.bold, Some(true), "level 2 bold was configured from the header cell");
    }

    #[test]
    fn outline_promote_follows_selected_table_stories() {
        let (mut s, header) = cross_story_tables_with_bold_ordinary();
        s.run("para.promote", &json!({})).unwrap();
        let body_cell = Path(vec![1, 0, 0, 0]);
        let header_cell = Path(vec![0, 0, 0, 0]);
        assert_eq!(s.doc.styles.resolve_para(&s.doc.para(StoryRef::Body, &body_cell).unwrap().props).style, "Heading1",
            "body table cell was promoted");
        assert_eq!(s.doc.styles.resolve_para(&s.doc.para(StoryRef::Part(header), &header_cell).unwrap().props).style, "Heading1",
            "header table cell was promoted in its own story");
        assert_eq!(s.doc.styles.resolve_para(&s.doc.para(StoryRef::Body, &Path::top(0)).unwrap().props).style, "Normal",
            "the ordinary paragraph between the tables is outside the table selection");
    }

    #[test]
    fn table_paragraph_outline_does_not_carry_hidden_headings() {
        // In Outline view a collapsed heading carries its hidden subheadings along on promote.
        // A table-paragraph selection (Select All Tables) must skip that carry: the selection is
        // exact cross-story targets, so the collapsed ordinary heading outside the tables must not
        // be changed (#10127 review finding, para/outline.rs:151).
        let mut s = session();
        s.run("document.setText", &json!({"text": "p1\nOuter\nInner\np4"})).unwrap();
        // Two tables around a folded heading: Select All Tables spans body blocks 0..3, so a
        // collapsed heading between them WOULD be picked up by hidden_subheadings if the carry
        // were not skipped for table-paragraph selections.
        for (i, style_id) in [(1, "Heading1"), (2, "Heading2")] {
            s.sel = crate::Selection::caret(Pos::body(i, 0));
            s.run("para.style", &json!({"style": style_id})).unwrap();
        }
        let tbl = |text: &str| {
            let mut t = Table::new(1, 1, 100.0);
            t.rows[0].cells[0] = wordcraft_doc::Cell::with_text(text);
            Arc::new(Block::Table(t))
        };
        s.doc.body[0] = tbl("left");
        s.doc.body[3] = tbl("right");
        s.run("view.outline", &json!({})).unwrap();
        s.sel = crate::Selection::caret(Pos::body(1, 0));
        s.run("outline.toggle", &json!({"block": 1})).unwrap();
        assert!(!s.view.outline.collapsed.is_empty(), "the outer heading is collapsed");
        let inner_before = s.doc.styles.resolve_para(&s.doc.para(StoryRef::Body, &Path::top(2)).unwrap().props).style;
        s.run("tools.selectAllTables", &json!({})).unwrap();
        s.run("para.promote", &json!({})).unwrap();
        let inner_after = s.doc.styles.resolve_para(&s.doc.para(StoryRef::Body, &Path::top(2)).unwrap().props).style;
        assert_eq!(inner_after, inner_before, "the hidden subheading outside the tables must not be carried");
    }

    #[test]
    fn ribbon_outline_promote_keeps_the_table_paragraph_selection() {
        // The ribbon `outline.promote` delegates to `para.promote` with `run_joined`. The column
        // dispatch must pass that delegate through with the full table-paragraph selection; the
        // generic mutating fallback would collapse to the first segment and change only one cell
        // (#10127 review, outside-diff column.rs:201).
        let (mut s, header) = cross_story_tables_with_bold_ordinary();
        s.run("outline.promote", &json!({})).unwrap();
        let body_cell = Path(vec![1, 0, 0, 0]);
        let header_cell = Path(vec![0, 0, 0, 0]);
        assert_eq!(s.doc.styles.resolve_para(&s.doc.para(StoryRef::Body, &body_cell).unwrap().props).style, "Heading1",
            "outline.promote delegate must promote the body table cell");
        assert_eq!(s.doc.styles.resolve_para(&s.doc.para(StoryRef::Part(header), &header_cell).unwrap().props).style, "Heading1",
            "outline.promote delegate must promote the header table cell in its own story");
        assert_eq!(s.doc.styles.resolve_para(&s.doc.para(StoryRef::Body, &Path::top(0)).unwrap().props).style, "Normal",
            "the ordinary paragraph between the tables stays outside the selection");
    }

    #[test]
    fn cleanup_retains_every_outline_heading_level_definition() {
        // Outline demotion reuses the exact Heading{n} id for all levels 1..=9; cleanup must not
        // delete an unused custom Heading4..Heading9 or demotion would install a built-in instead
        // of the document's own formatting (#10127 review).
        let mut s = session();
        s.run("document.setText", &json!({"text": "x"})).unwrap();
        {
            let styles = Arc::make_mut(&mut s.doc.styles);
            for level in 1..=9u8 {
                let id = format!("Heading{level}");
                if let Some(st) = styles.get_mut(&id) {
                    st.builtin = false;
                    st.default = false;
                } else {
                    styles.styles.push(style(&id, &id, StyleKind::Paragraph));
                }
            }
        }
        s.run("tools.cleanUnusedStyles", &json!({"confirmed": true})).unwrap();
        for level in 1..=9u8 {
            let id = format!("Heading{level}");
            assert!(s.doc.styles.get(&id).is_some(), "{id} definition must survive cleanup for outline demotion");
        }
    }

    #[test]
    fn unknown_cleanup_option_is_rejected_before_deletion() {
        // A typo like `delet` must fail rather than bypass the approval allowlist and delete every
        // candidate (#10127 review).
        let mut s = session();
        s.run("document.setText", &json!({"text": "x"})).unwrap();
        Arc::make_mut(&mut s.doc.styles).styles.push(style("GhostA", "GhostA", StyleKind::Paragraph));
        let before = s.doc.styles.styles.len();
        let err = s.run("tools.cleanUnusedStyles", &json!({"confirmed": true, "delet": ["GhostA"]}))
            .unwrap_err().to_string();
        assert!(err.contains("unknown cleanup option"), "unexpected error: {err}");
        assert_eq!(s.doc.styles.styles.len(), before, "no style may be deleted on an unknown option");
        // Supported keys still work.
        s.run("tools.cleanUnusedStyles", &json!({"confirmed": true})).unwrap();
        assert!(s.doc.styles.get("GhostA").is_none(), "a valid call still cleans unused styles");
    }

    #[test]
    fn cleanup_keeps_nested_style_reference_in_a_style_revision() {
        // A retained style's chrChange can hold a style id only at chrChange.old.fmtChange.old.style.
        // Native save writes it verbatim, so cleanup must retain that definition (#10127 review).
        let mut s = session();
        s.run("document.setText", &json!({"text": "x"})).unwrap();
        {
            let styles = Arc::make_mut(&mut s.doc.styles);
            styles.styles.push(style("OwnerStyle", "Owner Style", StyleKind::Paragraph));
            styles.styles.push(style("DeepOldFace", "Deep Old Face", StyleKind::Character));
            let owner = styles.styles.iter_mut().find(|st| st.id == "OwnerStyle").unwrap();
            // A retained definition: mark it used by a paragraph so it survives.
            owner.builtin = false;
            let deep_chr = CharProps {
                fmt_change: PropChange::boxed(1, CharProps { style: Some("DeepOldFace".into()), ..Default::default() }),
                ..Default::default()
            };
            owner.chr_change = PropChange::boxed(1, deep_chr);
        }
        s.doc.para_mut(StoryRef::Body, &Path::top(0)).unwrap().props.style = Some("OwnerStyle".into());
        s.run("tools.cleanUnusedStyles", &json!({"confirmed": true})).unwrap();
        assert!(s.doc.styles.get("DeepOldFace").is_some(),
            "a style referenced only by chrChange.old.fmtChange.old.style must be retained");
    }

    #[test]
    fn invalid_entities_stop_before_a_later_valid_one() {
        // An entity must end at the next `&`; scanning to the first `;` anywhere later made an
        // attribute with many ampersands quadratic. Decoding still processes every valid entity
        // after an invalid one (#10127 round-9 review).
        let mut used = std::collections::BTreeSet::new();
        collect_end_pr_styles(
            "<w:sdtEndPr><w:rPr><w:rStyle w:val='A&bogus&amp;B'/></w:rPr></w:sdtEndPr>",
            &mut used,
        );
        assert!(used.contains("A&bogus&B"), "both ampersands decode once: {used:?}");
    }

    #[test]
    fn nested_run_revision_style_is_kept() {
        // A run can name a style only in the second saved `fmtChange.old`; a scan that stops at
        // the first old record offers the definition for deletion although native save writes it
        // (#10127 round-9 review).
        let mut s = session();
        Arc::make_mut(&mut s.doc.styles).styles
            .push(style("DeepRunFace", "Deep Run Face", StyleKind::Character));
        let deepest = CharProps { style: Some("DeepRunFace".into()), ..Default::default() };
        let inner = CharProps { fmt_change: PropChange::boxed(1, deepest), ..Default::default() };
        let outer = CharProps { fmt_change: PropChange::boxed(1, inner), ..Default::default() };
        {
            let p = s.doc.para_mut(StoryRef::Body, &Path::top(0)).unwrap();
            p.text = "x".into();
            p.runs = vec![Run { len: 1, props: outer }];
        }
        let used = collect_used_styles(&s);
        assert!(used.contains("DeepRunFace"), "a run's two-level saved style must survive: {used:?}");
    }

    #[test]
    fn nested_paragraph_default_revision_style_is_kept() {
        // `defaultPara` must use the same whole-chain walker as a live paragraph: a style named
        // only at `old.fmtChange.old.style` is still written back by native save (#10127 review).
        let mut s = session();
        {
            let styles = Arc::make_mut(&mut s.doc.styles);
            styles.styles.push(style("DeepDefaultFace", "Deep Default Face", StyleKind::Paragraph));
            let inner = ParaProps { style: Some("DeepDefaultFace".into()), ..Default::default() };
            let outer = ParaProps { fmt_change: PropChange::boxed(1, inner), ..Default::default() };
            styles.default_para.fmt_change = PropChange::boxed(2, outer);
        }
        let used = collect_used_styles(&s);
        assert!(used.contains("DeepDefaultFace"), "a nested default style must survive: {used:?}");
    }

    #[test]
    fn placeholder_base_survives_before_the_first_control() {
        // No placeholder style exists yet: inserting the first plain-text control creates
        // `PlaceholderText` based on `DefaultParagraphFont` without recreating the base. A custom
        // (non-builtin) base would otherwise be deleted and the placeholder lose its inheritance
        // (#10127 round-9 review).
        let mut s = session();
        {
            let styles = Arc::make_mut(&mut s.doc.styles);
            let base = styles.styles.iter_mut().find(|st| st.id == "DefaultParagraphFont").unwrap();
            base.builtin = false;
        }
        assert!(s.doc.styles.get("PlaceholderText").is_none(), "fixture has no placeholder yet");
        let used = collect_used_styles(&s);
        assert!(used.contains("DefaultParagraphFont"), "the future placeholder base must stay: {used:?}");
    }

    #[test]
    fn placeholder_base_survives_when_id_matches_but_name_differs() {
        // A removable style whose id is `PlaceholderText` but whose name is not "Placeholder Text"
        // is not retained by the display-name scan and will be deleted. Inserting the first plain
        // text control then creates a new `PlaceholderText` based on `DefaultParagraphFont`; if
        // that base was dropped too, the placeholder loses inheritance (#10127 round-9 review).
        let mut s = session();
        {
            let styles = Arc::make_mut(&mut s.doc.styles);
            let base = styles.styles.iter_mut().find(|st| st.id == "DefaultParagraphFont").unwrap();
            base.builtin = false;
            styles.styles.push(Style {
                id: "PlaceholderText".into(), name: "Renamed Placeholder".into(),
                kind: StyleKind::Character, ..Default::default()
            });
        }
        let used = collect_used_styles(&s);
        assert!(!used.contains("PlaceholderText"), "the renamed id-only style is a deletion candidate");
        assert!(used.contains("DefaultParagraphFont"),
            "the future placeholder base must survive: {used:?}");
    }

    #[test]
    fn clearing_a_cell_beyond_the_walk_depth_is_refused() {
        // `format.clear` bypasses `apply_to`, so a depth-17 collapsed cell used to have only its
        // mark cleared while the direct indent stayed: a half-applied Clear reported success
        // (#10127 round-9 review).
        let mut s = session();
        let mut current = Table::new(1, 1, 100.0);
        current.rows[0].cells[0].blocks.push(Arc::new(Block::Para(Paragraph::new())));
        if let Some(block) = current.rows[0].cells[0].blocks.first_mut()
            && let Block::Para(p) = Arc::make_mut(block)
        {
            p.props.indent_left = Some(24.0);
            p.mark.bold = Some(true);
        }
        for _ in 0..17 {
            let mut outer = Table::new(1, 1, 100.0);
            outer.rows[0].cells[0].blocks.push(Arc::new(Block::Table(current)));
            current = outer;
        }
        s.doc.body = vec![Arc::new(Block::Table(current))];
        s.run("tools.selectAllTables", &json!({})).unwrap();
        let err = s.run("format.clear", &json!({})).unwrap_err().to_string();
        assert!(err.contains("nested"), "Clear must refuse a too-deep cell: {err}");
    }

    #[test]
    fn change_case_in_a_cell_beyond_the_walk_depth_is_refused() {
        // Change Case uses `paths_between`, not `apply_to`, so the depth guard must also run for
        // `EmptyCellFormat::Skip`. Otherwise the command reports success while leaving the text
        // unchanged (#10127 round-9 follow-up review).
        let mut s = session();
        let mut current = Table::new(1, 1, 100.0);
        current.rows[0].cells[0] = wordcraft_doc::Cell::with_text("abc");
        for _ in 0..17 {
            let mut outer = Table::new(1, 1, 100.0);
            outer.rows[0].cells[0].blocks.push(Arc::new(Block::Table(current)));
            current = outer;
        }
        s.doc.body = vec![Arc::new(Block::Table(current))];
        s.run("tools.selectAllTables", &json!({})).unwrap();
        let err = s.run("format.changeCase", &json!({"mode":"upper"})).unwrap_err().to_string();
        assert!(err.contains("nested"), "Change Case must refuse a too-deep cell: {err}");
    }

    #[test]
    fn change_case_at_the_walk_depth_still_works() {
        // Depth-16 must keep working: the guard rejects only paragraphs nested deeper than
        // `PARA_WALK_DEPTH`.
        let mut s = session();
        let mut current = Table::new(1, 1, 100.0);
        current.rows[0].cells[0] = wordcraft_doc::Cell::with_text("abc");
        // 顶层表 + 15 层嵌套 = 16 层 = depth 16，必须仍能转换。
        for _ in 0..15 {
            let mut outer = Table::new(1, 1, 100.0);
            outer.rows[0].cells[0].blocks.push(Arc::new(Block::Table(current)));
            current = outer;
        }
        s.doc.body = vec![Arc::new(Block::Table(current))];
        s.run("tools.selectAllTables", &json!({})).unwrap();
        s.run("format.changeCase", &json!({"mode":"upper"})).unwrap();
        let text = s.doc.para_paths(StoryRef::Body).into_iter()
            .filter_map(|p| s.doc.para(StoryRef::Body, &p).map(|para| para.text.clone()))
            .find(|t| !t.is_empty()).unwrap_or_default();
        assert_eq!(text, "ABC", "depth-16 Change Case must stay unchanged: {text:?}");
    }

    #[test]
    fn change_case_still_skips_a_collapsed_cell() {
        // Empty cells have no text to convert; the collapsed segment is skipped rather than
        // validated, so an empty cell at any depth must not turn Change Case into an error.
        let mut s = session();
        let mut table = Table::new(1, 2, 100.0);
        table.rows[0].cells[0] = wordcraft_doc::Cell::empty();
        table.rows[0].cells[1] = wordcraft_doc::Cell::with_text("abc");
        s.doc.body = vec![Arc::new(Block::Table(table))];
        s.run("tools.selectAllTables", &json!({})).unwrap();
        s.run("format.changeCase", &json!({"mode":"upper"})).unwrap();
        let text = s.doc.para(StoryRef::Body, &Path(vec![0, 0, 1, 0])).unwrap().text.clone();
        assert_eq!(text, "ABC", "the nonempty cell still converts: {text:?}");
    }

    #[test]
    fn a_failed_macro_does_not_restore_a_target_it_kept_invalid() {
        // A macro's `styles.modify` step stays applied when the next step is unknown. The outer
        // pure macro frame rolls nothing back, so restoring the review target there makes the next
        // Reject resolve a stale style revision (#10127 round-9 review).
        let mut s = session();
        {
            let styles = Arc::make_mut(&mut s.doc.styles);
            styles.styles.push(wordcraft_doc::Style {
                id: "NavStyle".into(), name: "Nav Style".into(), kind: StyleKind::Paragraph,
                chr_change: PropChange::boxed(1, CharProps { bold: Some(true), ..Default::default() }),
                ..Default::default()
            });
            styles.styles.push(style("OtherStyle", "Other Style", StyleKind::Paragraph));
        }
        s.sel = Selection::caret(Pos::body(0, 0));
        s.run("review.nextChange", &json!({})).unwrap();
        assert!(s.review_target.is_some(), "Next Change must select the style revision");
        s.run("tools.macros", &json!({"define": {"name": "Bad", "steps": [
            {"command": "styles.rename", "params": {"style": "OtherStyle", "name": "Renamed"}},
            {"command": "no.such.command", "params": {}}
        ]}})).unwrap();
        assert!(s.run("tools.macros", &json!({"run": "Bad"})).is_err(), "the unknown step must fail");
        assert!(s.doc.styles.styles.iter().any(|st| st.id == "OtherStyle" && st.name == "Renamed"),
            "the earlier style rename stays applied");
        assert!(s.review_target.is_none(), "an applied edit keeps the target invalid");
    }

    #[test]
    fn refused_caret_set_keeps_the_navigated_revision_target() {
        // `caret.set` is pure, but it can reject a bad position before moving. The cancellation
        // above must still restore the target for such direct refusals, not only for mutating
        // frames that roll back (#10127 round-9 local-review follow-up).
        let mut s = session();
        {
            let styles = Arc::make_mut(&mut s.doc.styles);
            styles.styles.push(wordcraft_doc::Style {
                id: "NavStyle".into(), name: "Nav Style".into(), kind: StyleKind::Paragraph,
                chr_change: PropChange::boxed(1, CharProps { bold: Some(true), ..Default::default() }),
                ..Default::default()
            });
        }
        s.sel = Selection::caret(Pos::body(0, 0));
        s.run("review.nextChange", &json!({})).unwrap();
        assert!(s.review_target.is_some(), "Next Change must select the style revision");
        assert!(s.run("caret.set", &json!({"pos": null})).is_err(), "a null position must be refused");
        assert!(s.review_target.is_some(), "a pure caret refusal must not drop the selected revision");
    }

    #[test]
    fn clearing_two_nonempty_cells_still_reaches_both_rows() {
        // Binding the temporary guard to the live row must not turn its empty segment vector
        // into an empty target set. Both cells keep their own bold mark and paragraph indent
        // until their row is visited (#10127 round-9 local-review follow-up).
        let mut s = session();
        let mut table = Table::new(1, 2, 100.0);
        for col in 0..2 {
            let cell = &mut table.rows[0].cells[col];
            *cell = wordcraft_doc::Cell::with_text("ab");
            let first = cell.blocks.first_mut().unwrap();
            if let Block::Para(p) = Arc::make_mut(first) {
                p.mark.bold = Some(true);
                p.props.indent_left = Some(24.0);
            }
        }
        s.doc.body = vec![Arc::new(Block::Table(table))];
        s.run("tools.selectAllTables", &json!({})).unwrap();
        s.run("format.clear", &json!({})).unwrap();
        for path in [Path(vec![0, 0, 0, 0]), Path(vec![0, 0, 1, 0])] {
            let p = s.doc.para(StoryRef::Body, &path).unwrap();
            assert!(p.mark.bold.is_none(), "row {path:?} must be cleared: {:?}", p.mark);
            assert!(p.props.indent_left.is_none(), "row {path:?} indent must be cleared: {:?}", p.props);
        }
    }

}
