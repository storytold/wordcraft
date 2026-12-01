//! Preserves relationship-free legacy VML (`w:pict`) shapes across DOCX read and write (main
//! body, headers, footers, and nested textboxes) so text-only edits — including in-place tracked
//! revisions from Compare — do not convert VML shapes to DrawingML or introduce attributes absent
//! from the input.
//!
//! Scope limits:
//! - Shapes whose outer VML shell carries relationship attributes (e.g. `<v:fill r:id="…"/>`
//!   image fills) are deliberately excluded from template splicing and fall back to the ordinary
//!   `craft-docx` writer, matching upstream behaviour with no dangling relationships.
//! - Textbox content (`<w:txbxContent>`) is freshly serialized by `craft-docx` on every save so
//!   edits, tracked changes, hyperlinks and nested shapes remain valid; consequently paragraph/run
//!   `w:rsid*` provenance and `xml:space` attributes inside textboxes follow `craft-docx`.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

use craft_docx::{DocxError, Flavor};
use craft_xml::{Canonical, El, Limits, Node, Options};
use wordcraft_doc::connector::VmlShape;
use wordcraft_doc::{Block, Document, InlineObject, PartKind, TextBody};

/// Maximum serialized byte size of one preserved VML shape shell (`before_txbx + after_txbx`).
const MAX_VML_SHELL_BYTES: usize = 64 * 1024;

/// Maximum XML element recursion depth when walking story elements during attach.
const MAX_WALK_DEPTH: usize = 128;

/// Maximum XML element depth during write-time VML splicing and ID deduplication.
/// Up to `MAX_STORY_DEPTH` (32) nested VML textboxes expand temporarily to ~11 XML elements per
/// level when serialized by `craft-docx` as DrawingML before splicing back to VML, so the rewrite
/// pass needs a deeper budget than `MAX_WALK_DEPTH`.
const MAX_REWRITE_DEPTH: usize = 512;

/// Maximum ZIP entry size copied when rewriting a DOCX archive (bounded by `zip_limits`).
const MAX_ZIP_ENTRY: u64 = 512 * 1024 * 1024;

/// Placeholder tag used to split a cloned `<w:pict>` around `<w:txbxContent>`.
const TXBX_SLOT_TAG: &str = "__wc_vml_txbx_slot__";
const TXBX_SLOT_XML: &str = "<__wc_vml_txbx_slot__/>";

/// Known OOXML namespaces mapped to the canonical prefixes `craft-docx` declares on written parts.
const CANONICAL_NS: &[(&str, &str)] = &[
    ("w", "http://schemas.openxmlformats.org/wordprocessingml/2006/main"),
    ("w", "http://purl.oclc.org/ooxml/wordprocessingml/main"),
    ("r", "http://schemas.openxmlformats.org/officeDocument/2006/relationships"),
    ("r", "http://purl.oclc.org/ooxml/officeDocument/relationships"),
    ("wp", "http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing"),
    ("wp", "http://purl.oclc.org/ooxml/drawingml/wordprocessingDrawing"),
    ("a", "http://schemas.openxmlformats.org/drawingml/2006/main"),
    ("a", "http://purl.oclc.org/ooxml/drawingml/main"),
    ("c", "http://schemas.openxmlformats.org/drawingml/2006/chart"),
    ("c", "http://purl.oclc.org/ooxml/drawingml/chart"),
    ("pic", "http://schemas.openxmlformats.org/drawingml/2006/picture"),
    ("pic", "http://purl.oclc.org/ooxml/drawingml/picture"),
    ("mc", "http://schemas.openxmlformats.org/markup-compatibility/2006"),
    ("w14", "http://schemas.microsoft.com/office/word/2010/wordml"),
    ("wpi", "http://schemas.microsoft.com/office/word/2010/wordprocessingInk"),
    ("w15", "http://schemas.microsoft.com/office/word/2012/wordml"),
    ("wp14", "http://schemas.microsoft.com/office/word/2010/wordprocessingDrawing"),
    ("wps", "http://schemas.microsoft.com/office/word/2010/wordprocessingShape"),
    ("wpg", "http://schemas.microsoft.com/office/word/2010/wordprocessingGroup"),
    ("wpc", "http://schemas.microsoft.com/office/word/2010/wordprocessingCanvas"),
    ("dgm", "http://schemas.openxmlformats.org/drawingml/2006/diagram"),
    ("dsp", "http://schemas.microsoft.com/office/drawing/2008/diagram"),
    ("m", "http://schemas.openxmlformats.org/officeDocument/2006/math"),
    ("m", "http://purl.oclc.org/ooxml/officeDocument/math"),
    ("v", "urn:schemas-microsoft-com:vml"),
    ("o", "urn:schemas-microsoft-com:office:office"),
    ("w10", "urn:schemas-microsoft-com:office:word"),
];

/// `mc:Choice/@Requires` prefixes `craft-docx` understands (mirroring `craft_docx::read::story::children_of_choice`).
const KNOWN_MC_REQUIRES: &[&str] =
    &["wps", "wpg", "wpc", "wpi", "w14", "w15", "wp14", "a14", "w16se", "w16cid", "w16", "w16cex", "w16sdtdh", "v", "m"];

/// XML limits matching `craft-docx`.
fn xml_limits() -> Limits {
    Limits { max_input: craft_docx::MAX_XML_FILE, max_depth: 256, max_elements: 8_000_000, max_attrs: 1024, ..Limits::default() }
}

/// XML limits for the write-time VML rewrite pass, covering deep nested textboxes whose temporary
/// DrawingML wrapper adds ~11 elements per nesting level.
fn rewrite_xml_limits() -> Limits {
    Limits { max_depth: MAX_REWRITE_DEPTH, ..xml_limits() }
}

/// ZIP archive limits for reading/rewriting DOCX packages.
fn zip_limits() -> craft_zip::Limits {
    craft_zip::Limits { max_entries: 100_000, max_total_bytes: 512 * 1024 * 1024 }
}

/// Deterministic snapshot of a shape's non-text model properties (and optional textbox `TextBody`),
/// used to detect whether non-text properties were mutated in memory since reading.
pub(crate) fn shape_baseline(shape: &InlineObject, body: Option<TextBody>) -> Option<String> {
    let mut clean = shape.clone();
    if let InlineObject::Shape { story, extra, .. } = &mut clean {
        *story = None;
        extra.vml = None;
    } else {
        return None;
    }
    serde_json::to_string(&(clean, body)).ok()
}

/// Whether `shape` carries a preserved VML template whose baseline still matches its current
/// non-text properties and textbox body settings.
fn intact_vml(shape: &InlineObject, parts: &std::collections::BTreeMap<u32, wordcraft_doc::Part>) -> Option<Arc<VmlShape>> {
    let InlineObject::Shape { story, extra, .. } = shape else { return None };
    let vml = extra.vml.as_ref()?;
    if vml.has_textbox() != story.is_some() {
        return None;
    }
    let body = story.and_then(|id| parts.get(&id)).map(|p| p.body);
    let current = shape_baseline(shape, body)?;
    (current == vml.baseline).then(|| Arc::clone(vml))
}

/// Fast check: does `doc` contain any `InlineObject::Shape` anywhere in its body or parts?
fn doc_has_shapes(doc: &Document) -> bool {
    blocks_have_shape(&doc.body) || doc.parts.values().any(|p| blocks_have_shape(&p.blocks))
}

fn blocks_have_shape(blocks: &[Arc<Block>]) -> bool {
    let mut stack: Vec<&Block> = blocks.iter().map(AsRef::as_ref).collect();
    while let Some(b) = stack.pop() {
        match b {
            Block::Para(p) => {
                if p.objects.iter().any(|o| matches!(o, InlineObject::Shape { .. })) {
                    return true;
                }
            }
            Block::Table(t) => {
                for row in &t.rows {
                    for cell in &row.cells {
                        stack.extend(cell.blocks.iter().map(AsRef::as_ref));
                    }
                }
            }
        }
    }
    false
}

/// Fast check: does `doc` contain any intact preserved VML shape?
fn doc_has_intact_vml(doc: &Document) -> bool {
    blocks_have_intact_vml(&doc.body, &doc.parts) || doc.parts.values().any(|p| blocks_have_intact_vml(&p.blocks, &doc.parts))
}

fn blocks_have_intact_vml(blocks: &[Arc<Block>], parts: &std::collections::BTreeMap<u32, wordcraft_doc::Part>) -> bool {
    let mut stack: Vec<&Block> = blocks.iter().map(AsRef::as_ref).collect();
    while let Some(b) = stack.pop() {
        match b {
            Block::Para(p) => {
                if p.objects.iter().any(|o| intact_vml(o, parts).is_some()) {
                    return true;
                }
            }
            Block::Table(t) => {
                for row in &t.rows {
                    for cell in &row.cells {
                        stack.extend(cell.blocks.iter().map(AsRef::as_ref));
                    }
                }
            }
        }
    }
    false
}

fn bytes_contain(haystack: &[u8], needle: &[u8]) -> bool {
    !needle.is_empty() && haystack.windows(needle.len()).any(|w| w == needle)
}

/// Whether `haystack` contains a sentinel token of the form `{prefix}<digits>__`.
fn bytes_contain_sentinel(haystack: &[u8], prefix: &[u8]) -> bool {
    if prefix.is_empty() || haystack.len() < prefix.len() + 3 {
        return false;
    }
    let mut i = 0usize;
    while i + prefix.len() + 3 <= haystack.len() {
        if &haystack[i..i + prefix.len()] == prefix {
            let mut j = i + prefix.len();
            let digits_start = j;
            while j < haystack.len() && haystack[j].is_ascii_digit() {
                j += 1;
            }
            if j > digits_start && haystack.get(j..j + 2) == Some(b"__") {
                return true;
            }
        }
        i += 1;
    }
    false
}

// ---------------------------------------------------------------------------
// READ: attach preserved VML templates from the original DOCX package
// ---------------------------------------------------------------------------

/// Inspect the source DOCX package and attach preserved `<w:pict>` templates to relationship-free
/// legacy VML shapes in `doc` (main body, headers, footers, and nested textboxes) so saving writes
/// them back as VML rather than DrawingML.
pub(crate) fn attach_vml_shapes(bytes: &[u8], password: Option<&str>, doc: &mut Document) {
    if !doc_has_shapes(doc) {
        return;
    }
    let decrypted;
    let zip_bytes = if crate::is_encrypted(bytes) {
        match crate::decrypt(bytes, password) {
            Ok(b) => {
                decrypted = b;
                decrypted.as_slice()
            }
            Err(_) => return,
        }
    } else {
        bytes
    };
    let Ok(mut archive) = craft_zip::Archive::open(zip_bytes, zip_limits()) else {
        return;
    };
    let main_part = main_document_part(&mut archive).unwrap_or_else(|| "word/document.xml".to_string());
    let Ok(Some(xml_bytes)) = archive.read(&main_part, craft_docx::MAX_XML_FILE as u64) else {
        return;
    };
    let has_hf_shapes = doc.parts.values().any(|p| matches!(p.kind, PartKind::Header | PartKind::Footer) && blocks_have_shape(&p.blocks));
    let body_has_pict = bytes_contain(&xml_bytes, b"pict");
    if !body_has_pict && !has_hf_shapes {
        return;
    }
    let canonical = Canonical::new(CANONICAL_NS);
    let opts = Options::canonical(&canonical).with_limits(xml_limits());
    let Ok(root) = opts.parse(&xml_bytes) else {
        return;
    };
    let Some(body_el) = root.child("w:body") else {
        return;
    };
    let mut nested_stories: Vec<(El, u32)> = Vec::new();
    if body_has_pict {
        let mut body = std::mem::take(&mut doc.body);
        attach_blocks(body_el, &mut body, &doc.parts, &mut nested_stories, 0);
        doc.body = body;
    }
    if has_hf_shapes {
        attach_header_footer_shapes(&mut archive, &main_part, body_el, &opts, doc, &mut nested_stories);
    }

    let mut depth = 0usize;
    while !nested_stories.is_empty() && depth < wordcraft_doc::MAX_STORY_DEPTH {
        let batch = std::mem::take(&mut nested_stories);
        for (txbx_el, story_id) in batch {
            let Some(mut part) = doc.parts.remove(&story_id) else { continue };
            attach_blocks(&txbx_el, &mut part.blocks, &doc.parts, &mut nested_stories, 0);
            doc.parts.insert(story_id, part);
        }
        depth += 1;
    }
}

/// Attach preserved VML templates to header and footer parts referenced by `<w:sectPr>` elements.
fn attach_header_footer_shapes(
    archive: &mut craft_zip::Archive<'_>,
    main_part: &str,
    body_el: &El,
    opts: &Options<'_>,
    doc: &mut Document,
    nested_stories: &mut Vec<(El, u32)>,
) {
    let rels = read_part_rels(archive, main_part);
    if rels.is_empty() {
        return;
    }
    let mut targets: Vec<(String, u32)> = Vec::new();
    let mut seen_parts: HashSet<u32> = HashSet::new();

    // Collect non-last section breaks paired with their model paragraphs.
    let mut xml_blocks = Vec::new();
    collect_block_els(body_el, &mut xml_blocks, 0);
    if xml_blocks.len() == doc.body.len() {
        for (xml_b, model_b) in xml_blocks.into_iter().zip(&doc.body) {
            if xml_b.name == "w:p"
                && let Block::Para(p) = &**model_b
                && let Some(sec) = &p.section
                && let Some(sect_pr) = xml_b.child("w:pPr").and_then(|pr| pr.child("w:sectPr"))
            {
                collect_sect_hf_targets(sect_pr, sec, &rels, &mut seen_parts, &mut targets);
            }
        }
    }
    if let Some(sect_pr) = body_el.child("w:sectPr") {
        collect_sect_hf_targets(sect_pr, &doc.last_section, &rels, &mut seen_parts, &mut targets);
    }

    for (part_path, part_id) in targets {
        let Ok(Some(hf_bytes)) = archive.read(&part_path, craft_docx::MAX_XML_FILE as u64) else {
            continue;
        };
        if !bytes_contain(&hf_bytes, b"pict") {
            continue;
        }
        let Ok(hf_root) = opts.parse(&hf_bytes) else {
            continue;
        };
        let Some(mut part) = doc.parts.remove(&part_id) else {
            continue;
        };
        attach_blocks(&hf_root, &mut part.blocks, &doc.parts, nested_stories, 0);
        doc.parts.insert(part_id, part);
    }
}

fn collect_sect_hf_targets(
    sect_pr: &El,
    sec: &wordcraft_doc::section::SectionProps,
    rels: &HashMap<String, String>,
    seen_parts: &mut HashSet<u32>,
    targets: &mut Vec<(String, u32)>,
) {
    for child in sect_pr.elements() {
        let set = match child.name.as_str() {
            "w:headerReference" => &sec.headers,
            "w:footerReference" => &sec.footers,
            _ => continue,
        };
        let part_id = match child.attr("w:type").unwrap_or("default") {
            "first" => set.first,
            "even" => set.even,
            _ => set.default,
        };
        let Some(part_id) = part_id else { continue };
        let Some(rid) = child.attr("r:id") else { continue };
        let Some(path) = rels.get(rid) else { continue };
        if seen_parts.insert(part_id) {
            targets.push((path.clone(), part_id));
        }
    }
}

/// Read internal relationships for `part_path` (e.g. `word/document.xml` ->
/// `word/_rels/document.xml.rels`), resolving targets to normalized archive paths.
fn read_part_rels(archive: &mut craft_zip::Archive<'_>, part_path: &str) -> HashMap<String, String> {
    let mut out = HashMap::new();
    let (dir, file) = match part_path.rsplit_once('/') {
        Some((d, f)) => (d, f),
        None => ("", part_path),
    };
    let rels_path = if dir.is_empty() { format!("_rels/{file}.rels") } else { format!("{dir}/_rels/{file}.rels") };
    let Ok(Some(rels_bytes)) = archive.read(&rels_path, craft_docx::MAX_XML_FILE as u64) else {
        return out;
    };
    let Ok(root) = Options::local().with_limits(xml_limits()).parse(&rels_bytes) else {
        return out;
    };
    for rel in root.children("Relationship") {
        if rel.attr("TargetMode").is_some_and(|m| m.eq_ignore_ascii_case("external")) {
            continue;
        }
        let (Some(id), Some(target)) = (rel.attr("Id"), rel.attr("Target")) else {
            continue;
        };
        if let Some(resolved) = resolve_rel_target(dir, target) {
            out.insert(id.to_string(), resolved);
        }
    }
    out
}

/// Resolve an OOXML relationship `target` relative to `base_dir`, rejecting paths that escape the
/// archive root.
fn resolve_rel_target(base_dir: &str, target: &str) -> Option<String> {
    let clean = target.replace('\\', "/");
    let raw = if let Some(abs) = clean.strip_prefix('/') {
        abs.to_string()
    } else if base_dir.is_empty() {
        clean
    } else {
        format!("{base_dir}/{clean}")
    };
    let mut parts: Vec<&str> = Vec::new();
    for seg in raw.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            s => parts.push(s),
        }
    }
    (!parts.is_empty()).then(|| parts.join("/"))
}

/// Resolve the main document part path from `_rels/.rels`.
fn main_document_part(archive: &mut craft_zip::Archive<'_>) -> Option<String> {
    let rels_bytes = archive.read("_rels/.rels", craft_docx::MAX_XML_FILE as u64).ok()??;
    let root = Options::local().with_limits(xml_limits()).parse(&rels_bytes).ok()?;
    for rel in root.children("Relationship") {
        let ty = rel.attr("Type").unwrap_or("");
        if ty.ends_with("/officeDocument")
            && let Some(target) = rel.attr("Target")
        {
            let clean = target.trim_start_matches('/').replace('\\', "/");
            if !clean.is_empty() {
                return Some(clean);
            }
        }
    }
    None
}

fn children_of_choice(ac: &El) -> Option<&El> {
    let ok = |c: &El| c.attr("Requires").unwrap_or("").split_whitespace().all(|r| KNOWN_MC_REQUIRES.contains(&r));
    ac.children("mc:Choice").find(|c| ok(c)).or_else(|| ac.child("mc:Fallback")).or_else(|| ac.child("mc:Choice"))
}

/// Collect flat block elements (`w:p`, `w:tbl`) from a block container in the exact order
/// `craft-docx` reads them.
fn collect_block_els<'a>(container: &'a El, out: &mut Vec<&'a El>, depth: usize) {
    if depth > MAX_WALK_DEPTH {
        return;
    }
    for el in container.elements() {
        match el.name.as_str() {
            "w:p" | "w:tbl" => out.push(el),
            "w:sdt" => {
                if let Some(content) = el.child("w:sdtContent") {
                    collect_block_els(content, out, depth + 1);
                }
            }
            "w:customXml" | "w:smartTag" | "w:ins" | "w:moveTo" => {
                collect_block_els(el, out, depth + 1);
            }
            "mc:AlternateContent" => {
                if let Some(branch) = children_of_choice(el) {
                    collect_block_els(branch, out, depth + 1);
                }
            }
            _ => {}
        }
    }
}

/// Collect table child elements (`w:tr` or `w:tc`) looking through `w:sdt`/`w:customXml`/`mc:AlternateContent`.
fn collect_named_children<'a>(container: &'a El, name: &str, out: &mut Vec<&'a El>, depth: usize) {
    if depth > 16 {
        return;
    }
    for el in container.elements() {
        if el.name == name {
            out.push(el);
        } else if el.name == "w:sdt" {
            if let Some(content) = el.child("w:sdtContent") {
                collect_named_children(content, name, out, depth + 1);
            }
        } else if matches!(el.name.as_str(), "w:customXml" | "w:smartTag" | "w:ins" | "w:moveTo") {
            collect_named_children(el, name, out, depth + 1);
        } else if el.name == "mc:AlternateContent"
            && let Some(branch) = children_of_choice(el)
        {
            collect_named_children(branch, name, out, depth + 1);
        }
    }
}

fn attach_blocks(
    container: &El,
    blocks: &mut [Arc<Block>],
    parts: &std::collections::BTreeMap<u32, wordcraft_doc::Part>,
    nested_stories: &mut Vec<(El, u32)>,
    depth: usize,
) {
    if depth > MAX_WALK_DEPTH {
        return;
    }
    let mut xml_blocks = Vec::new();
    collect_block_els(container, &mut xml_blocks, 0);
    if xml_blocks.len() != blocks.len() {
        return;
    }
    for (xml_b, model_b) in xml_blocks.into_iter().zip(blocks.iter_mut()) {
        match (xml_b.name.as_str(), Arc::make_mut(model_b)) {
            ("w:p", Block::Para(p)) => {
                if p.objects.iter().any(|o| matches!(o, InlineObject::Shape { .. })) {
                    attach_para(xml_b, p, parts, nested_stories);
                }
            }
            ("w:tbl", Block::Table(t)) => {
                let mut xml_rows = Vec::new();
                collect_named_children(xml_b, "w:tr", &mut xml_rows, 0);
                if xml_rows.len() != t.rows.len() {
                    continue;
                }
                for (xml_r, model_r) in xml_rows.into_iter().zip(&mut t.rows) {
                    let mut xml_cells = Vec::new();
                    collect_named_children(xml_r, "w:tc", &mut xml_cells, 0);
                    if xml_cells.len() != model_r.cells.len() {
                        continue;
                    }
                    for (xml_c, model_c) in xml_cells.into_iter().zip(&mut model_r.cells) {
                        attach_blocks(xml_c, &mut model_c.blocks, parts, nested_stories, depth + 1);
                    }
                }
            }
            _ => {}
        }
    }
}

struct VmlCandidate {
    before_txbx: String,
    after_txbx: Option<String>,
    canonical_shell: String,
    txbx_el: Option<El>,
}

fn attach_para(
    xml_p: &El,
    para: &mut wordcraft_doc::Paragraph,
    parts: &std::collections::BTreeMap<u32, wordcraft_doc::Part>,
    nested_stories: &mut Vec<(El, u32)>,
) {
    let mut candidates: Vec<Option<VmlCandidate>> = Vec::new();
    collect_para_shapes(xml_p, &mut candidates, 0);
    let shape_indices: Vec<usize> =
        para.objects.iter().enumerate().filter_map(|(idx, o)| matches!(o, InlineObject::Shape { .. }).then_some(idx)).collect();
    if candidates.len() != shape_indices.len() {
        return;
    }
    // Verify textbox presence aligns for every candidate before mutating any shape.
    for (cand, &obj_idx) in candidates.iter().zip(&shape_indices) {
        let Some(cand) = cand else { continue };
        let Some(InlineObject::Shape { story, .. }) = para.objects.get(obj_idx) else { return };
        if cand.after_txbx.is_some() != story.is_some() {
            return;
        }
    }
    for (cand, obj_idx) in candidates.into_iter().zip(shape_indices) {
        let Some(cand) = cand else { continue };
        let Some(obj) = para.objects.get_mut(obj_idx) else { continue };
        let story_id = obj.text_box();
        let body = story_id.and_then(|id| parts.get(&id)).map(|p| p.body);
        let Some(baseline) = shape_baseline(obj, body) else { continue };
        if let InlineObject::Shape { extra, .. } = obj {
            extra.vml = Some(Arc::new(VmlShape {
                before_txbx: cand.before_txbx,
                after_txbx: cand.after_txbx,
                baseline,
                canonical_shell: cand.canonical_shell,
            }));
        }
        if let (Some(txbx_el), Some(id)) = (cand.txbx_el, story_id) {
            nested_stories.push((txbx_el, id));
        }
    }
}

/// Walk inline elements inside `<w:p>` and record one slot per top-level `InlineObject::Shape`
/// that `craft-docx` emits: `Some(VmlCandidate)` for a bare VML shape, `None` for DrawingML /
/// WordArt / horizontal-rule shapes.
fn collect_para_shapes(parent: &El, out: &mut Vec<Option<VmlCandidate>>, depth: usize) {
    if depth > MAX_WALK_DEPTH {
        return;
    }
    for el in parent.elements() {
        match el.name.as_str() {
            "w:r" => collect_run_shapes(el, out, depth + 1),
            "w:hyperlink" | "w:ins" | "w:del" | "w:moveTo" | "w:moveFrom" | "w:customXml" | "w:smartTag" | "w:fldSimple" => {
                collect_para_shapes(el, out, depth + 1);
            }
            "w:sdt" => {
                if let Some(content) = el.child("w:sdtContent") {
                    collect_para_shapes(content, out, depth + 1);
                }
            }
            "mc:AlternateContent" => {
                if let Some(branch) = children_of_choice(el) {
                    collect_para_shapes(branch, out, depth + 1);
                }
            }
            _ => {}
        }
    }
}

fn collect_run_shapes(run: &El, out: &mut Vec<Option<VmlCandidate>>, depth: usize) {
    if depth > MAX_WALK_DEPTH {
        return;
    }
    for el in run.elements() {
        match el.name.as_str() {
            "w:drawing" => {
                if is_top_level_drawingml_shape(el) {
                    out.push(None);
                }
            }
            "mc:AlternateContent" => {
                // Native ink (`wpi`) and Office 2016 charts (`cx:chart`) produce `Graphic`, not `Shape`.
                if is_alternate_graphic(el) {
                    continue;
                }
                if let Some(branch) = children_of_choice(el) {
                    collect_run_shapes(branch, out, depth + 1);
                }
            }
            "w:pict" => collect_pict_shapes(el, out),
            _ => {}
        }
    }
}

fn is_alternate_graphic(ac: &El) -> bool {
    ac.children("mc:Choice").any(|c| {
        let req = c.attr("Requires").unwrap_or("");
        req.split_whitespace().any(|r| r == "wpi" || r == "cx" || r.starts_with("cx"))
            && (contains_el(c, "w:contentPart", 0) || contains_el(c, "cx:chart", 0) || contains_el(c, "wpi:wgp", 0))
    })
}

fn is_top_level_drawingml_shape(drawing: &El) -> bool {
    let Some(frame) = drawing.child("wp:inline").or_else(|| drawing.child("wp:anchor")) else {
        return false;
    };
    let Some(graphic) = frame.child("a:graphic") else {
        return false;
    };
    let Some(data) = graphic.child("a:graphicData") else {
        return false;
    };
    data.child("wps:wsp").is_some()
}

fn collect_pict_shapes(pict: &El, out: &mut Vec<Option<VmlCandidate>>) {
    if contains_el(pict, "o:signatureline", 0) {
        return;
    }
    let shape_children: Vec<&El> = pict.elements().filter(|e| e.name.starts_with("v:") && e.local() != "shapetype").collect();
    let multi = shape_children.len() > 1;
    for shape in shape_children {
        if shape.local() == "group" {
            continue;
        }
        if contains_el(shape, "v:imagedata", 0) {
            continue;
        }
        if is_vml_wordart(shape) {
            out.push(None);
            continue;
        }
        if let Some(txbx_el) = find_vml_txbx_content(shape, 0) {
            let cand = build_vml_candidate(pict, shape, multi, Some(txbx_el.clone()));
            out.push(cand);
            continue;
        }
        if shape.local() == "shape" && shape.child("v:textpath").is_none() && shape.attr("path").is_some() {
            // Freeform path: craft-docx drops it only if both stroke and fill are absent.
            let cand = build_vml_candidate(pict, shape, multi, None);
            out.push(cand);
            continue;
        }
        if vml_has_known_kind(pict, shape) {
            if is_vml_hr(pict, shape) {
                out.push(None);
            } else {
                let cand = build_vml_candidate(pict, shape, multi, None);
                out.push(cand);
            }
        }
    }
}

fn is_vml_wordart(shape: &El) -> bool {
    shape.local() == "shape"
        && shape.child("v:textpath").is_some_and(|tp| {
            !tp.attr("on").is_some_and(|v| matches!(v, "f" | "false" | "0")) && tp.attr("string").is_some_and(|s| !s.trim().is_empty())
        })
}

fn vml_has_known_kind(pict: &El, shape: &El) -> bool {
    match shape.local() {
        "line" | "rect" | "roundrect" | "oval" => true,
        "shape" if shape.attr("path").is_none() && shape.child("v:path").and_then(|p| p.attr("v")).is_none() => {
            let type_id = shape.attr("type").map(|t| t.trim().trim_start_matches('#'));
            let shapetype = type_id.and_then(|id| pict.elements().find(|e| e.name == "v:shapetype" && e.attr("id") == Some(id)));
            let spt = shape
                .attr("o:spt")
                .or_else(|| shapetype.and_then(|t| t.attr("o:spt")))
                .and_then(|v| v.trim().parse::<u32>().ok())
                .or_else(|| type_id.and_then(|id| id.strip_prefix("_x0000_t")).and_then(|n| n.parse::<u32>().ok()));
            spt.is_some_and(|n| matches!(n, 1..=23 | 32..=74 | 76..=135 | 176..=200 | 202))
        }
        _ => false,
    }
}

fn is_vml_hr(pict: &El, shape: &El) -> bool {
    let type_id = shape.attr("type").map(|t| t.trim().trim_start_matches('#'));
    let shapetype = type_id.and_then(|id| pict.elements().find(|e| e.name == "v:shapetype" && e.attr("id") == Some(id)));
    let hr = shape.attr("o:hr").or_else(|| shapetype.and_then(|t| t.attr("o:hr")));
    hr.is_some_and(|v| matches!(v.trim(), "t" | "true" | "1"))
}

fn find_vml_txbx_content(el: &El, depth: usize) -> Option<&El> {
    if depth > MAX_WALK_DEPTH {
        return None;
    }
    el.elements().find_map(|c| match c.child("w:txbxContent") {
        Some(t) if c.name == "v:textbox" => Some(t),
        _ => find_vml_txbx_content(c, depth + 1),
    })
}

fn replace_first_vml_txbx_content(el: &mut El, depth: usize) -> bool {
    if depth > MAX_WALK_DEPTH {
        return false;
    }
    for child in el.elements_mut() {
        if child.name == "v:textbox" {
            for tb_child in child.elements_mut() {
                if tb_child.name == "w:txbxContent" {
                    *tb_child = El::new(TXBX_SLOT_TAG);
                    return true;
                }
            }
        }
        if replace_first_vml_txbx_content(child, depth + 1) {
            return true;
        }
    }
    false
}

fn has_unknown_prefix(el: &El, depth: usize) -> bool {
    if depth > MAX_WALK_DEPTH {
        return true;
    }
    if el.name.starts_with("?:") || el.attrs.iter().any(|(k, _)| k.starts_with("?:")) {
        return true;
    }
    el.elements().any(|c| has_unknown_prefix(c, depth + 1))
}

fn has_rel_attr(el: &El, depth: usize) -> bool {
    if depth > MAX_WALK_DEPTH {
        return true;
    }
    if el.attrs.iter().any(|(k, _)| matches!(k.as_str(), "r:id" | "r:embed" | "r:link" | "r:blip" | "o:relid")) {
        return true;
    }
    el.elements().any(|c| has_rel_attr(c, depth + 1))
}

fn contains_el(el: &El, name: &str, depth: usize) -> bool {
    if depth > MAX_WALK_DEPTH {
        return false;
    }
    el.elements().any(|c| c.name == name || contains_el(c, name, depth + 1))
}

fn build_vml_candidate(pict: &El, shape: &El, multi: bool, txbx_el: Option<El>) -> Option<VmlCandidate> {
    let mut cloned_pict = if multi {
        let mut p = El::new("w:pict");
        p.attrs = pict.attrs.clone();
        if let Some(type_id) = shape.attr("type").map(|t| t.trim().trim_start_matches('#'))
            && let Some(st) = pict.elements().find(|e| e.name == "v:shapetype" && e.attr("id") == Some(type_id))
        {
            p.children.push(Node::El(st.clone()));
        }
        p.children.push(Node::El(shape.clone()));
        p
    } else {
        pict.clone()
    };

    if txbx_el.is_some() && !replace_first_vml_txbx_content(&mut cloned_pict, 0) {
        return None;
    }
    if has_unknown_prefix(&cloned_pict, 0) || has_rel_attr(&cloned_pict, 0) {
        return None;
    }
    let xml = cloned_pict.to_xml();
    if xml.len() > MAX_VML_SHELL_BYTES {
        return None;
    }
    let canonical_shell = canonicalize_vml_el(&cloned_pict, 0).to_xml();
    if let Some(txbx_el) = txbx_el {
        let (before, after) = xml.split_once(TXBX_SLOT_XML)?;
        Some(VmlCandidate { before_txbx: before.to_string(), after_txbx: Some(after.to_string()), canonical_shell, txbx_el: Some(txbx_el) })
    } else {
        Some(VmlCandidate { before_txbx: xml, after_txbx: None, canonical_shell, txbx_el: None })
    }
}

/// Produce a canonicalized clone of a namespace-canonicalized VML `<w:pict>` shell so semantically
/// equivalent markup (reordered attributes, reordered/spaced CSS `style` declarations, equivalent
/// numeric literals like `80pt` vs `80.0pt`, or equivalent VML booleans like `f` vs `false`) yields
/// the exact same string while preserving every real attribute/property distinction.
fn canonicalize_vml_el(el: &El, depth: usize) -> El {
    let mut out = El::new(&el.name);
    if depth > MAX_WALK_DEPTH {
        return out;
    }
    let mut attrs: Vec<(String, String)> =
        el.attrs.iter().filter(|(k, _)| k != "xmlns" && !k.starts_with("xmlns:")).map(|(k, v)| (k.clone(), canonicalize_vml_attr(k, v))).collect();
    attrs.sort();
    out.attrs = attrs;
    let preserve_ws = matches!(el.name.as_str(), "w:t" | "w:delText");
    for child in &el.children {
        match child {
            Node::El(c) => out.children.push(Node::El(canonicalize_vml_el(c, depth + 1))),
            Node::Text(t) => {
                if preserve_ws || !t.trim().is_empty() {
                    out.children.push(Node::Text(t.clone()));
                }
            }
            Node::CData(t) => out.children.push(Node::CData(t.clone())),
            Node::Pi { .. } => out.children.push(child.clone()),
            Node::Comment(_) => {}
        }
    }
    out
}

fn canonicalize_vml_attr(key: &str, val: &str) -> String {
    match key {
        "style" => canonicalize_vml_style(val),
        "filled" | "stroked" | "insetpen" | "on" | "shadowed" | "o:allowincell" | "o:allowoverlap" | "o:hr" | "o:preferrelative" => {
            canonicalize_vml_bool(val)
        }
        "strokeweight" | "arcsize" | "opacity" | "o:opacity2" | "miterlimit" | "inset" | "coordsize" | "coordorigin" => canonicalize_css_value(val),
        "fillcolor" | "strokecolor" | "color" | "color2" => canonicalize_color_token(val.trim()),
        _ => val.to_string(),
    }
}

fn canonicalize_vml_bool(val: &str) -> String {
    let trimmed = val.trim();
    if trimmed.eq_ignore_ascii_case("t") || trimmed.eq_ignore_ascii_case("true") || trimmed == "1" {
        "t".to_string()
    } else if trimmed.eq_ignore_ascii_case("f") || trimmed.eq_ignore_ascii_case("false") || trimmed == "0" {
        "f".to_string()
    } else {
        trimmed.to_string()
    }
}

fn canonicalize_vml_style(style: &str) -> String {
    let mut decls: BTreeMap<String, String> = BTreeMap::new();
    for raw in style.split(';') {
        let Some((prop, val)) = raw.split_once(':') else {
            continue;
        };
        let prop = prop.trim().to_ascii_lowercase();
        let val = canonicalize_css_value(val);
        if !prop.is_empty() && !val.is_empty() {
            decls.insert(prop, val);
        }
    }
    let mut out = String::new();
    for (idx, (k, v)) in decls.into_iter().enumerate() {
        if idx > 0 {
            out.push(';');
        }
        out.push_str(&k);
        out.push(':');
        out.push_str(&v);
    }
    out
}

fn canonicalize_css_value(val: &str) -> String {
    let mut parts = Vec::new();
    for seg in val.split(',') {
        let tokens: Vec<String> = seg.split_ascii_whitespace().map(canonicalize_css_token).collect();
        parts.push(tokens.join(" "));
    }
    parts.join(",")
}

fn canonicalize_css_token(tok: &str) -> String {
    if tok.starts_with('#') {
        return canonicalize_color_token(tok);
    }
    if let Some(norm) = canonicalize_number_unit(tok) {
        return norm;
    }
    tok.to_string()
}

fn canonicalize_color_token(tok: &str) -> String {
    if let Some(hex) = tok.strip_prefix('#')
        && (hex.len() == 3 || hex.len() == 6)
        && hex.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return format!("#{}", hex.to_ascii_lowercase());
    }
    tok.to_string()
}

fn canonicalize_number_unit(tok: &str) -> Option<String> {
    let bytes = tok.as_bytes();
    let mut pos = 0usize;
    if matches!(bytes.get(pos), Some(b'+' | b'-')) {
        pos += 1;
    }
    let int_start = pos;
    while matches!(bytes.get(pos), Some(b'0'..=b'9')) {
        pos += 1;
    }
    let int_digits = pos - int_start;
    let mut frac_digits = 0usize;
    if bytes.get(pos) == Some(&b'.') {
        pos += 1;
        let frac_start = pos;
        while matches!(bytes.get(pos), Some(b'0'..=b'9')) {
            pos += 1;
        }
        frac_digits = pos - frac_start;
    }
    if int_digits == 0 && frac_digits == 0 {
        return None;
    }
    let num_str = tok.get(..pos)?;
    let unit = tok.get(pos..)?;
    if !unit.bytes().all(|b| b.is_ascii_alphabetic() || b == b'%') {
        return None;
    }
    let n: f64 = num_str.parse().ok()?;
    if !n.is_finite() {
        return None;
    }
    let n = if n == 0.0 { 0.0 } else { n };
    if unit.is_empty() { Some(format!("{n}")) } else { Some(format!("{n}{}", unit.to_ascii_lowercase())) }
}

// ---------------------------------------------------------------------------
// WRITE: emit preserved `<w:pict>` instead of DrawingML for intact VML shapes
// ---------------------------------------------------------------------------

/// Write `doc` as a `.docx` package with `flavor`, emitting preserved VML (`w:pict`) markup for
/// every intact VML shape instead of converting it to DrawingML (`wps:wsp`).
pub(crate) fn write_docx_preserving_vml(doc: &Document, flavor: Flavor) -> Result<Vec<u8>, DocxError> {
    let mut shared = crate::to_shared_model(doc)?;
    if !doc_has_intact_vml(doc) {
        return craft_docx::write_as(&shared, flavor);
    }

    let prefix = pick_sentinel_prefix(doc);
    let mut table: Vec<VmlShape> = Vec::new();
    tag_blocks(&doc.body, &mut shared.body, &doc.parts, &prefix, &mut table);
    for (&id, part) in &doc.parts {
        if let Some(shared_part) = shared.parts.get_mut(&id) {
            tag_blocks(&part.blocks, &mut shared_part.blocks, &doc.parts, &prefix, &mut table);
        }
    }

    let out_bytes = craft_docx::write_as(&shared, flavor)?;
    if table.is_empty() {
        return Ok(out_bytes);
    }
    if let Some(rewritten) = rewrite_zip_vml(&out_bytes, &prefix, &table)? {
        return Ok(rewritten);
    }
    // At least one sentinel could not be rewritten (e.g. nesting beyond `MAX_REWRITE_DEPTH` or an
    // unparseable preserved shell). Fall back cleanly to ordinary untagged writer output so no
    // internal sentinel ever leaks into a saved package and original alt text/title are preserved.
    let untagged = crate::to_shared_model(doc)?;
    craft_docx::write_as(&untagged, flavor)
}

fn pick_sentinel_prefix(doc: &Document) -> String {
    let mut n = 0u32;
    loop {
        let candidate = if n == 0 { "__wc_vml_slot_".to_string() } else { format!("__wc_vml_slot_{n}_") };
        if !doc_contains_str(doc, &candidate) {
            return candidate;
        }
        n = n.saturating_add(1);
    }
}

fn doc_contains_str(doc: &Document, needle: &str) -> bool {
    blocks_contain_str(&doc.body, needle) || doc.parts.values().any(|p| blocks_contain_str(&p.blocks, needle))
}

fn blocks_contain_str(blocks: &[Arc<Block>], needle: &str) -> bool {
    let mut stack: Vec<&Block> = blocks.iter().map(AsRef::as_ref).collect();
    while let Some(b) = stack.pop() {
        match b {
            Block::Para(p) => {
                if p.text.contains(needle)
                    || p.objects.iter().any(|o| {
                        o.alt_text().contains(needle)
                            || o.frame().is_some_and(|(_, _, f)| f.alt.title.contains(needle))
                            || matches!(
                                o,
                                InlineObject::Shape { extra, .. }
                                    if extra.vml.as_ref().is_some_and(|v| {
                                        v.before_txbx.contains(needle)
                                            || v.after_txbx.as_deref().is_some_and(|a| a.contains(needle))
                                    })
                            )
                    })
                {
                    return true;
                }
            }
            Block::Table(t) => {
                for row in &t.rows {
                    for cell in &row.cells {
                        stack.extend(cell.blocks.iter().map(AsRef::as_ref));
                    }
                }
            }
        }
    }
    false
}

fn tag_blocks(
    src_blocks: &[Arc<Block>],
    dst_blocks: &mut [Arc<craft_wordmodel::Block>],
    parts: &std::collections::BTreeMap<u32, wordcraft_doc::Part>,
    prefix: &str,
    table: &mut Vec<VmlShape>,
) {
    for (src_b, dst_b) in src_blocks.iter().zip(dst_blocks.iter_mut()) {
        match (src_b.as_ref(), Arc::make_mut(dst_b)) {
            (Block::Para(src_p), craft_wordmodel::Block::Para(dst_p)) => {
                for (src_o, dst_o) in src_p.objects.iter().zip(&mut dst_p.objects) {
                    if let Some(vml) = intact_vml(src_o, parts)
                        && let craft_wordmodel::para::InlineObject::Shape { float, .. } = dst_o
                    {
                        let idx = table.len();
                        table.push((*vml).clone());
                        float.alt.text = format!("{prefix}{idx}__");
                        float.alt.title.clear();
                    }
                }
            }
            (Block::Table(src_t), craft_wordmodel::Block::Table(dst_t)) => {
                for (src_r, dst_r) in src_t.rows.iter().zip(&mut dst_t.rows) {
                    for (src_c, dst_c) in src_r.cells.iter().zip(&mut dst_r.cells) {
                        tag_blocks(&src_c.blocks, &mut dst_c.blocks, parts, prefix, table);
                    }
                }
            }
            _ => {}
        }
    }
}

fn rewrite_zip_vml(docx_bytes: &[u8], prefix: &str, table: &[VmlShape]) -> Result<Option<Vec<u8>>, DocxError> {
    let mut archive = craft_zip::Archive::open(docx_bytes, zip_limits()).map_err(|e| DocxError::Xml(format!("vml zip open: {e}")))?;
    let mut writer = craft_zip::Writer::new();
    let count = archive.len();
    for i in 0..count {
        let Some(name) = archive.entry_name(i).map_err(|e| DocxError::Xml(format!("vml zip entry: {e}")))? else {
            continue;
        };
        if archive.entry_is_dir(i).map_err(|e| DocxError::Xml(format!("vml zip dir: {e}")))?.unwrap_or(false) {
            writer.add_directory(&name).map_err(|e| DocxError::Xml(format!("vml zip add dir: {e}")))?;
            continue;
        }
        let compression = if archive.is_stored(&name).unwrap_or(false) { craft_zip::Compression::Stored } else { craft_zip::Compression::Deflated };
        let Some(mut data) = archive.read_index(i, MAX_ZIP_ENTRY).map_err(|e| DocxError::Xml(format!("vml zip read: {e}")))? else {
            continue;
        };
        if name.ends_with(".xml") && bytes_contain(&data, prefix.as_bytes()) {
            let opts = Options::default().with_limits(rewrite_xml_limits());
            if let Ok(mut root) = opts.parse(&data)
                && rewrite_el(&mut root, prefix, table, 0)
            {
                deduplicate_vml_ids(&mut root);
                ensure_vml_namespaces(&mut root);
                let mut out = String::with_capacity(data.len());
                out.push_str(craft_xml::DECL_STANDALONE);
                out.push_str(&root.to_xml());
                data = out.into_bytes();
            }
            if bytes_contain_sentinel(&data, prefix.as_bytes()) {
                return Ok(None);
            }
        }
        writer.add(&name, &data, compression).map_err(|e| DocxError::Xml(format!("vml zip write: {e}")))?;
    }
    writer.finish().map(Some).map_err(|e| DocxError::Xml(format!("vml zip finish: {e}")))
}

fn ensure_vml_namespaces(root: &mut El) {
    for (attr, uri) in [
        ("xmlns:v", "urn:schemas-microsoft-com:vml"),
        ("xmlns:o", "urn:schemas-microsoft-com:office:office"),
        ("xmlns:w10", "urn:schemas-microsoft-com:office:word"),
    ] {
        if root.attr(attr).is_none() {
            root.attrs.push((attr.to_string(), uri.to_string()));
        }
    }
}

/// Bottom-up rewrite: rewrite nested VML shapes inside `<w:txbxContent>` before splicing outer
/// shapes' `<w:txbxContent>` into their preserved `<w:pict>` templates.
fn rewrite_el(el: &mut El, prefix: &str, table: &[VmlShape], depth: usize) -> bool {
    if depth > MAX_REWRITE_DEPTH {
        return false;
    }
    let mut changed = false;
    for child in el.elements_mut() {
        changed |= rewrite_el(child, prefix, table, depth + 1);
    }
    if el.name == "w:r" {
        for child in el.elements_mut() {
            if child.name != "mc:AlternateContent" && child.name != "w:drawing" {
                continue;
            }
            let scope = if child.name == "mc:AlternateContent" {
                match child.child("mc:Choice") {
                    Some(c) => c,
                    None => continue,
                }
            } else {
                &*child
            };
            let Some(idx) = find_sentinel_idx(scope, prefix, 0) else {
                continue;
            };
            let Some(vml) = table.get(idx) else {
                continue;
            };
            let pict_xml = if let Some(after) = &vml.after_txbx {
                let Some(txbx) = find_outer_txbx_content(scope, 0) else {
                    continue;
                };
                format!("{}{}{}", vml.before_txbx, txbx.to_xml(), after)
            } else {
                vml.before_txbx.clone()
            };
            let opts = Options::default().with_limits(rewrite_xml_limits());
            if let Ok(pict_el) = opts.parse(pict_xml.as_bytes())
                && pict_el.name == "w:pict"
            {
                *child = pict_el;
                changed = true;
            }
        }
    }
    changed
}

/// Find `<wp:docPr descr="{prefix}{idx}__">` inside `el`, stopping at `<w:txbxContent>` so nested
/// shapes inside a textbox are never confused with the enclosing shape.
fn find_sentinel_idx(el: &El, prefix: &str, depth: usize) -> Option<usize> {
    if depth > MAX_WALK_DEPTH || el.name == "w:txbxContent" {
        return None;
    }
    if el.name == "wp:docPr"
        && let Some(descr) = el.attr("descr")
        && let Some(rest) = descr.strip_prefix(prefix)
        && let Some(num) = rest.strip_suffix("__")
        && let Ok(idx) = num.parse::<usize>()
    {
        return Some(idx);
    }
    el.elements().find_map(|c| find_sentinel_idx(c, prefix, depth + 1))
}

/// Find the `<w:txbxContent>` belonging to the enclosing shape (not descending into a nested
/// `<w:txbxContent>`).
fn find_outer_txbx_content(el: &El, depth: usize) -> Option<&El> {
    if depth > MAX_WALK_DEPTH {
        return None;
    }
    if el.name == "w:txbxContent" {
        return Some(el);
    }
    el.elements().find_map(|c| find_outer_txbx_content(c, depth + 1))
}

#[derive(Default)]
struct VmlIdUsage {
    id_counts: HashMap<String, usize>,
    spid_counts: HashMap<String, usize>,
    used_ids: HashSet<String>,
    used_spids: HashSet<String>,
    live_ids: HashSet<String>,
    live_spids: HashSet<String>,
}

struct VmlIdDedup {
    used_ids: HashSet<String>,
    used_spids: HashSet<String>,
    live_ids: HashSet<String>,
    live_spids: HashSet<String>,
    claimed_ids: HashSet<String>,
    claimed_spids: HashSet<String>,
}

/// Ensure every VML element (`v:*`) in one XML part has a unique `id` and `o:spid` so wholesale
/// compare replacements (or pasted copies) never emit duplicate shape IDs in the same part. When a
/// deleted copy (`<w:del>`) collides with a live or inserted copy, the live/inserted copy keeps the
/// original identifier and the deleted copy receives a unique suffix.
fn deduplicate_vml_ids(root: &mut El) {
    let mut usage = VmlIdUsage::default();
    collect_vml_id_usage(root, false, &mut usage, 0);
    if !usage.id_counts.values().any(|&c| c > 1) && !usage.spid_counts.values().any(|&c| c > 1) {
        return;
    }
    let mut state = VmlIdDedup {
        used_ids: usage.used_ids,
        used_spids: usage.used_spids,
        live_ids: usage.live_ids,
        live_spids: usage.live_spids,
        claimed_ids: HashSet::new(),
        claimed_spids: HashSet::new(),
    };
    dedup_vml_el(root, false, &mut state, 0);
}

fn collect_vml_id_usage(el: &El, in_del: bool, usage: &mut VmlIdUsage, depth: usize) {
    if depth > MAX_REWRITE_DEPTH {
        return;
    }
    let in_del = in_del || matches!(el.name.as_str(), "w:del" | "w:moveFrom");
    if el.name.starts_with("v:") {
        if let Some(id) = el.attr("id").filter(|s| !s.is_empty()) {
            *usage.id_counts.entry(id.to_string()).or_insert(0) += 1;
            usage.used_ids.insert(id.to_string());
            if !in_del {
                usage.live_ids.insert(id.to_string());
            }
        }
        if let Some(spid) = el.attr("o:spid").filter(|s| !s.is_empty()) {
            *usage.spid_counts.entry(spid.to_string()).or_insert(0) += 1;
            usage.used_spids.insert(spid.to_string());
            if !in_del {
                usage.live_spids.insert(spid.to_string());
            }
        }
    }
    for child in el.elements() {
        collect_vml_id_usage(child, in_del, usage, depth + 1);
    }
}

fn dedup_vml_el(el: &mut El, in_del: bool, state: &mut VmlIdDedup, depth: usize) {
    if depth > MAX_REWRITE_DEPTH {
        return;
    }
    let in_del = in_del || matches!(el.name.as_str(), "w:del" | "w:moveFrom");
    if el.name == "w:pict" {
        let mut type_renames: HashMap<String, String> = HashMap::new();
        for child in el.elements_mut() {
            if child.name == "v:shapetype"
                && let Some(old_id) = child.attr("id").filter(|s| !s.is_empty()).map(str::to_string)
            {
                let collides = (in_del && state.live_ids.contains(&old_id)) || !state.claimed_ids.insert(old_id.clone());
                if collides {
                    let new_id = mint_unique_id(&old_id, in_del, &mut state.used_ids);
                    set_attr(child, "id", new_id.clone());
                    type_renames.insert(old_id, new_id);
                }
            }
        }
        if !type_renames.is_empty() {
            rewrite_local_shapetype_refs(el, &type_renames, 0);
        }
    } else if el.name.starts_with("v:") && el.name != "v:shapetype" {
        if let Some(old_id) = el.attr("id").filter(|s| !s.is_empty()).map(str::to_string) {
            let collides = (in_del && state.live_ids.contains(&old_id)) || !state.claimed_ids.insert(old_id.clone());
            if collides {
                let new_id = mint_unique_id(&old_id, in_del, &mut state.used_ids);
                set_attr(el, "id", new_id);
            }
        }
        if let Some(old_spid) = el.attr("o:spid").filter(|s| !s.is_empty()).map(str::to_string) {
            let collides = (in_del && state.live_spids.contains(&old_spid)) || !state.claimed_spids.insert(old_spid.clone());
            if collides {
                let new_spid = mint_unique_spid(&old_spid, in_del, &mut state.used_spids);
                set_attr(el, "o:spid", new_spid);
            }
        }
    }
    for child in el.elements_mut() {
        dedup_vml_el(child, in_del, state, depth + 1);
    }
}

fn rewrite_local_shapetype_refs(el: &mut El, renames: &HashMap<String, String>, depth: usize) {
    if depth > MAX_WALK_DEPTH || el.name == "w:txbxContent" {
        return;
    }
    if el.name.starts_with("v:")
        && el.name != "v:shapetype"
        && let Some(ty) = el.attr("type").map(str::to_string)
    {
        let trimmed = ty.trim();
        let (has_hash, key) = match trimmed.strip_prefix('#') {
            Some(rest) => (true, rest),
            None => (false, trimmed),
        };
        if let Some(new_id) = renames.get(key) {
            let updated = if has_hash { format!("#{new_id}") } else { new_id.clone() };
            set_attr(el, "type", updated);
        }
    }
    for child in el.elements_mut() {
        rewrite_local_shapetype_refs(child, renames, depth + 1);
    }
}

fn set_attr(el: &mut El, key: &str, val: String) {
    if let Some((_, existing)) = el.attrs.iter_mut().find(|(k, _)| k == key) {
        *existing = val;
    } else {
        el.attrs.push((key.to_string(), val));
    }
}

fn mint_unique_id(base: &str, in_del: bool, used: &mut HashSet<String>) -> String {
    let mut n = if in_del { 1u64 } else { 2u64 };
    loop {
        let candidate = if in_del { format!("{base}_del{n}") } else { format!("{base}_{n}") };
        if used.insert(candidate.clone()) {
            return candidate;
        }
        n = n.saturating_add(1);
    }
}

fn mint_unique_spid(base: &str, in_del: bool, used: &mut HashSet<String>) -> String {
    if let Some(rest) = base.strip_prefix("_x0000_s")
        && let Ok(mut num) = rest.parse::<u64>()
    {
        while let Some(next) = num.checked_add(1) {
            num = next;
            let candidate = format!("_x0000_s{num}");
            if used.insert(candidate.clone()) {
                return candidate;
            }
        }
    }
    mint_unique_id(base, in_del, used)
}

#[cfg(test)]
mod tests {
    use super::*;
    use wordcraft_doc::{Paragraph, para::ShapeKind};

    #[test]
    fn mint_unique_spid_handles_u64_max_without_looping() {
        let max = format!("_x0000_s{}", u64::MAX);
        let mut used = HashSet::from([max.clone()]);
        let next = mint_unique_spid(&max, false, &mut used);
        assert_ne!(next, max);
        assert_eq!(next, format!("{max}_2"));
        let del = mint_unique_spid(&max, true, &mut used);
        assert_eq!(del, format!("{max}_del1"));
    }

    #[test]
    fn sentinel_fallback_preserves_original_alt_and_title() {
        let mut d = Document::new();
        let story = d.add_part(PartKind::TextBox, vec![Arc::new(Block::Para(Paragraph::with_text("Inner", Default::default())))]);
        let mut shape = InlineObject::Shape {
            kind: ShapeKind::Rectangle,
            w: 80.0,
            h: 30.0,
            fill: None,
            stroke: None,
            stroke_width: 0.75,
            freeform: None,
            effects: Default::default(),
            story: Some(story),
            float: Default::default(),
            extra: Default::default(),
        };
        if let InlineObject::Shape { float, .. } = &mut shape {
            float.alt.text = "Original alt".into();
            float.alt.title = "Original title".into();
        }
        let body = d.parts.get(&story).map(|p| p.body);
        let baseline = shape_baseline(&shape, body).unwrap();
        if let InlineObject::Shape { extra, .. } = &mut shape {
            extra.vml = Some(Arc::new(VmlShape {
                before_txbx: "<<<invalid xml".into(),
                after_txbx: Some("</v:textbox></v:rect></w:pict>".into()),
                baseline,
                canonical_shell: String::new(),
            }));
        }
        let mut p = Paragraph::new();
        p.insert_object(0, shape, &Default::default()).unwrap();
        d.body = vec![Arc::new(Block::Para(p))];

        let saved = write_docx_preserving_vml(&d, Flavor::Document).unwrap();
        let mut z = craft_zip::Archive::open(&saved, zip_limits()).unwrap();
        let xml = String::from_utf8(z.read("word/document.xml", 16 << 20).unwrap().unwrap()).unwrap();
        assert!(!xml.contains("__wc_vml_slot_"), "sentinel must not leak: {xml}");
        assert!(xml.contains(r#"descr="Original alt""#), "original alt text must survive fallback: {xml}");
        assert!(xml.contains(r#"title="Original title""#), "original alt title must survive fallback: {xml}");
    }
}
