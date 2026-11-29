//! Recovery for Word-tolerated schema-invalid markup where WordprocessingML elements
//! (such as `<w:p>`) are nested inside `<w:t>` or `<w:delText>`.
//!
//! `craft-docx` reads `<w:t>` / `<w:delText>` with direct-text extraction only, which drops
//! any nested element children. Microsoft Word tolerates this wrapped shape and surfaces the
//! nested content. Before delegating to `craft-docx`, we pre-scan XML parts for elements
//! nested inside text tags and, only when found, normalize the XML tree into schema-valid
//! WordprocessingML structure.

use std::borrow::Cow;
use std::collections::HashMap;

use craft_xml::{Doctype, El, Limits, Names, Node, Options, UnknownEntity, Writer};
use craft_zip::{Archive, Compression, Limits as ZipLimits, Writer as ZipWriter};

const W_NS: &str = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";
const W_NS_STRICT: &str = "http://purl.oclc.org/ooxml/wordprocessingml/main";
const MC_NS: &str = "http://schemas.openxmlformats.org/markup-compatibility/2006";

/// Package limits matching `craft-docx`.
const MAX_ENTRIES: u64 = 20_000;
const MAX_PART: u64 = 256 * 1024 * 1024;
const MAX_TOTAL: u64 = 512 * 1024 * 1024;
const MAX_DEPTH: usize = 256;

/// Normalize a `.docx` ZIP package if any XML story part has WordprocessingML elements nested
/// inside `<w:t>` or `<w:delText>`. Returns `None` when nothing needed normalization (or if
/// the archive cannot be safely rewritten), letting `craft-docx` read the original bytes.
pub(crate) fn normalize_package(bytes: &[u8]) -> Option<Vec<u8>> {
    let limits = ZipLimits { max_entries: MAX_ENTRIES, max_total_bytes: MAX_TOTAL };
    let mut scan = Archive::open(bytes, limits).ok()?;
    if scan.has_duplicate_names() {
        return None;
    }

    let mut replacements: HashMap<usize, Vec<u8>> = HashMap::new();
    for i in 0..scan.len() {
        if scan.entry_is_dir(i).ok()? == Some(true) {
            continue;
        }
        let Some(name) = scan.virtual_entry_name(i).ok()? else {
            continue;
        };
        if !is_candidate_xml_part(&name) {
            continue;
        }
        let Ok(Some(data)) = scan.read_virtual_index(i, MAX_PART) else {
            continue;
        };
        if let Some(fixed) = normalize_xml(&data) {
            replacements.insert(i, fixed);
        }
    }

    if replacements.is_empty() {
        return None;
    }

    let mut src = Archive::open(bytes, limits).ok()?;
    let mut dst = ZipWriter::new();
    for i in 0..src.len() {
        if src.entry_is_dir(i).ok()? == Some(true) {
            continue;
        }
        let name = src.virtual_entry_name(i).ok()??;
        if let Some(fixed) = replacements.remove(&i) {
            dst.add(&name, &fixed, Compression::Deflated).ok()?;
        } else {
            let data = src.read_virtual_index(i, MAX_PART).ok()??;
            let comp = if src.is_stored(&name) == Some(true) { Compression::Stored } else { Compression::Deflated };
            dst.add(&name, &data, comp).ok()?;
        }
    }
    dst.finish().ok()
}

/// Normalize a single WordprocessingML XML document (either a package part or Flat OPC XML)
/// if any WordprocessingML `<w:t>` or `<w:delText>` contains element children.
/// Returns `None` when nothing changed or when the XML is malformed (so `craft-docx` still
/// reports its exact parse error).
pub(crate) fn normalize_xml(bytes: &[u8]) -> Option<Vec<u8>> {
    if bytes.len() as u64 > MAX_PART || !might_have_element_inside_text_tag(bytes) {
        return None;
    }
    let opts = Options {
        limits: Limits {
            max_input: MAX_PART as usize,
            max_depth: MAX_DEPTH,
            max_nodes: 2_000_000,
            max_elements: 8_000_000,
            max_attrs: 1024,
            max_attrs_total: 4_000_000,
        },
        names: Names::AsWritten,
        ns_decls: true,
        strict: true,
        strict_end_tags: true,
        unknown_entity: UnknownEntity::Drop,
        doctype: Doctype::RejectInternalSubset,
        cdata: true,
        pis: true,
        comments: true,
        drop_blank_text: false,
        split_depth: 2,
    };
    let mut root = opts.parse(bytes).ok()?;
    let mut ns = NsScope::default();
    let mut changed = false;
    normalize_el(&mut root, &mut ns, false, 0, &mut changed);
    if !changed {
        return None;
    }
    let mut w = Writer::document();
    w.tree(&root);
    Some(w.finish().into_bytes())
}

/// XML parts that can hold WordprocessingML stories (excluding package metadata and rels).
fn is_candidate_xml_part(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.ends_with(".xml")
        && lower != "[content_types].xml"
        && !lower.starts_with("_rels/")
        && !lower.contains("/_rels/")
        && !lower.starts_with("docprops/")
        && !lower.starts_with("customxml/")
}

/// Fast byte pre-scan: returns `true` only when some `<t>` / `<*:t>` / `<delText>` / `<*:delText>`
/// open tag is followed by a nested `<...>` markup construct other than its closing tag, a comment,
/// CDATA, or a processing instruction.
fn might_have_element_inside_text_tag(raw: &[u8]) -> bool {
    let utf8: Cow<'_, [u8]> =
        if raw.starts_with(&[0xFF, 0xFE]) || raw.starts_with(&[0xFE, 0xFF]) { craft_xml::to_utf8(raw) } else { Cow::Borrowed(raw) };
    let b = utf8.as_ref();
    let mut i = 0;
    while let Some(rel) = find_byte(b, i, b'<') {
        let start = rel + 1;
        let Some(after_name) = match_text_tag_name(b, start) else {
            i = start;
            continue;
        };
        let Some((gt, self_closing)) = scan_start_tag_end(b, after_name) else {
            return false;
        };
        i = gt + 1;
        if self_closing {
            continue;
        }
        if scan_for_nested_element(b, &mut i) {
            return true;
        }
    }
    false
}

/// If `b[start..]` starts with `t`, `delText`, `<prefix>:t`, or `<prefix>:delText` followed by
/// tag-name terminator (whitespace, `>`, or `/`), return the index right after the tag name.
fn match_text_tag_name(b: &[u8], start: usize) -> Option<usize> {
    let first = *b.get(start)?;
    if matches!(first, b'/' | b'!' | b'?' | b'<' | b'>' | b' ' | b'\t' | b'\r' | b'\n') {
        return None;
    }
    let mut end = start;
    while let Some(&c) = b.get(end) {
        if matches!(c, b' ' | b'\t' | b'\r' | b'\n' | b'>' | b'/') {
            break;
        }
        if c == b'<' {
            return None;
        }
        end += 1;
    }
    let name = b.get(start..end)?;
    let local = match name.iter().rposition(|&c| c == b':') {
        Some(colon) => name.get(colon + 1..)?,
        None => name,
    };
    (local == b"t" || local == b"delText").then_some(end)
}

/// Advance from just after a start-tag name to its closing `>`, respecting quoted attribute values.
/// Returns `(gt_index, is_self_closing)`.
fn scan_start_tag_end(b: &[u8], mut i: usize) -> Option<(usize, bool)> {
    let mut quote: Option<u8> = None;
    while let Some(&c) = b.get(i) {
        if let Some(q) = quote {
            if c == q {
                quote = None;
            }
        } else if c == b'"' || c == b'\'' {
            quote = Some(c);
        } else if c == b'>' {
            let self_closing = i > 0 && b.get(i - 1) == Some(&b'/');
            return Some((i, self_closing));
        }
        i += 1;
    }
    None
}

/// Scan inside an open `<w:t>` / `<w:delText>` element until its closing tag.
/// Returns `true` if a child element (or non-comment/CDATA/PI `<`) appears before `</`.
fn scan_for_nested_element(b: &[u8], i: &mut usize) -> bool {
    while let Some(lt) = find_byte(b, *i, b'<') {
        let next = match b.get(lt + 1) {
            Some(&c) => c,
            None => return false,
        };
        if next == b'/' {
            *i = find_byte(b, lt + 2, b'>').map_or(b.len(), |gt| gt + 1);
            return false;
        }
        if next == b'!' {
            if b.get(lt..).is_some_and(|s| s.starts_with(b"<!--")) {
                *i = find_slice(b, lt + 4, b"-->").map_or(b.len(), |end| end + 3);
                continue;
            }
            if b.get(lt..).is_some_and(|s| s.starts_with(b"<![CDATA[")) {
                *i = find_slice(b, lt + 9, b"]]>").map_or(b.len(), |end| end + 3);
                continue;
            }
            return true;
        }
        if next == b'?' {
            *i = find_slice(b, lt + 2, b"?>").map_or(b.len(), |end| end + 2);
            continue;
        }
        return true;
    }
    false
}

fn find_byte(b: &[u8], from: usize, needle: u8) -> Option<usize> {
    b.get(from..)?.iter().position(|&c| c == needle).map(|o| from + o)
}

fn find_slice(b: &[u8], from: usize, needle: &[u8]) -> Option<usize> {
    let hay = b.get(from..)?;
    hay.windows(needle.len()).position(|w| w == needle).map(|o| from + o)
}

/// Active XML namespace declarations as we walk the element tree.
#[derive(Default)]
struct NsScope {
    frames: Vec<Vec<(String, String)>>,
}

impl NsScope {
    fn push(&mut self, el: &El) {
        let mut bindings = Vec::new();
        for (k, v) in &el.attrs {
            if k == "xmlns" {
                bindings.push((String::new(), v.clone()));
            } else if let Some(prefix) = k.strip_prefix("xmlns:") {
                bindings.push((prefix.to_string(), v.clone()));
            }
        }
        self.frames.push(bindings);
    }

    fn pop(&mut self) {
        let _ = self.frames.pop();
    }

    fn uri_of(&self, prefix: &str) -> Option<&str> {
        for frame in self.frames.iter().rev() {
            for (p, u) in frame.iter().rev() {
                if p == prefix {
                    return (!u.is_empty()).then_some(u.as_str());
                }
            }
        }
        None
    }

    /// Local name if `name` is in the WordprocessingML namespace (Transitional or Strict).
    fn w_local<'a>(&self, name: &'a str) -> Option<&'a str> {
        let (prefix, local) = name.split_once(':').unwrap_or(("", name));
        let uri = self.uri_of(prefix)?;
        (uri == W_NS || uri == W_NS_STRICT).then_some(local)
    }

    /// Whether `name` is an `mc:AlternateContent`, `mc:Choice`, or `mc:Fallback` element.
    fn is_mc_transparent(&self, name: &str) -> bool {
        let Some((prefix, local)) = name.split_once(':') else {
            return false;
        };
        matches!(local, "AlternateContent" | "Choice" | "Fallback") && self.uri_of(prefix) == Some(MC_NS)
    }

    /// Build a qualified WordprocessingML element name matching the active prefix.
    fn w_qname(&self, local: &str) -> String {
        for frame in self.frames.iter().rev() {
            for (p, u) in frame.iter().rev() {
                if u == W_NS || u == W_NS_STRICT {
                    return if p.is_empty() { local.to_string() } else { format!("{p}:{local}") };
                }
            }
        }
        format!("w:{local}")
    }
}

fn is_block_root(local: &str) -> bool {
    matches!(local, "body" | "tc" | "hdr" | "ftr" | "footnote" | "endnote" | "comment" | "txbxContent" | "docPartBody")
}

fn is_transparent_container(local: &str) -> bool {
    matches!(local, "sdt" | "sdtContent" | "customXml" | "smartTag" | "ins" | "del" | "moveTo" | "moveFrom")
}

fn is_text_tag(ns: &NsScope, el: &El) -> bool {
    matches!(ns.w_local(&el.name), Some("t" | "delText"))
}

fn has_element_child(el: &El) -> bool {
    el.children.iter().any(|n| matches!(n, Node::El(_)))
}

fn is_block_element(ns: &NsScope, el: &El) -> bool {
    match ns.w_local(&el.name) {
        Some("p" | "tbl") => true,
        Some("sdt") => el
            .children
            .iter()
            .filter_map(|n| match n {
                Node::El(c) if ns.w_local(&c.name) == Some("sdtContent") => Some(c),
                _ => None,
            })
            .any(|content| {
                content.children.iter().any(|n| match n {
                    Node::El(c) => matches!(ns.w_local(&c.name), Some("p" | "tbl" | "sdt")),
                    _ => false,
                })
            }),
        _ => false,
    }
}

fn is_marker_element(ns: &NsScope, el: &El) -> bool {
    matches!(
        ns.w_local(&el.name),
        Some(
            "bookmarkStart"
                | "bookmarkEnd"
                | "commentRangeStart"
                | "commentRangeEnd"
                | "permStart"
                | "permEnd"
                | "moveFromRangeStart"
                | "moveFromRangeEnd"
                | "moveToRangeStart"
                | "moveToRangeEnd"
        )
    )
}

fn is_run_child_element(ns: &NsScope, el: &El) -> bool {
    matches!(
        ns.w_local(&el.name),
        Some(
            "t" | "delText"
                | "instrText"
                | "delInstrText"
                | "tab"
                | "ptab"
                | "br"
                | "cr"
                | "noBreakHyphen"
                | "softHyphen"
                | "sym"
                | "fldChar"
                | "drawing"
                | "pict"
                | "object"
                | "contentPart"
                | "footnoteReference"
                | "endnoteReference"
                | "footnoteRef"
                | "endnoteRef"
                | "commentReference"
                | "pgNum"
                | "separator"
                | "continuationSeparator"
                | "ruby"
                | "lastRenderedPageBreak"
        )
    )
}

fn is_inline_element(ns: &NsScope, el: &El) -> bool {
    matches!(
        ns.w_local(&el.name),
        Some(
            "r" | "hyperlink"
                | "ins"
                | "del"
                | "moveTo"
                | "moveFrom"
                | "fldSimple"
                | "sdt"
                | "smartTag"
                | "customXml"
                | "dir"
                | "bdo"
                | "bookmarkStart"
                | "bookmarkEnd"
                | "commentRangeStart"
                | "commentRangeEnd"
                | "permStart"
                | "permEnd"
                | "moveFromRangeStart"
                | "moveFromRangeEnd"
                | "moveToRangeStart"
                | "moveToRangeEnd"
        )
    )
}

fn run_has_block_in_text(ns: &NsScope, run: &El) -> bool {
    if ns.w_local(&run.name) != Some("r") {
        return false;
    }
    run.children.iter().any(|n| match n {
        Node::El(t) if is_text_tag(ns, t) => t.children.iter().any(|cn| matches!(cn, Node::El(b) if is_block_element(ns, b))),
        _ => false,
    })
}

fn para_has_block_in_text(ns: &NsScope, para: &El) -> bool {
    if ns.w_local(&para.name) != Some("p") {
        return false;
    }
    para.children.iter().any(|n| matches!(n, Node::El(r) if run_has_block_in_text(ns, r)))
}

fn run_has_element_in_text(ns: &NsScope, run: &El) -> bool {
    if ns.w_local(&run.name) != Some("r") {
        return false;
    }
    run.children.iter().any(|n| matches!(n, Node::El(t) if is_text_tag(ns, t) && has_element_child(t)))
}

fn normalize_el(el: &mut El, ns: &mut NsScope, in_block_container: bool, depth: usize, changed: &mut bool) {
    if depth > MAX_DEPTH {
        return;
    }
    ns.push(el);
    let child_block_ctx = match ns.w_local(&el.name) {
        Some(local) if is_block_root(local) => true,
        Some(local) if is_transparent_container(local) => in_block_container,
        Some(_) => false,
        None if ns.is_mc_transparent(&el.name) => in_block_container,
        None => false,
    };

    if child_block_ctx {
        let mut passes = 0;
        while passes < MAX_DEPTH && el.children.iter().any(|n| matches!(n, Node::El(p) if para_has_block_in_text(ns, p))) {
            let old = std::mem::take(&mut el.children);
            for node in old {
                match node {
                    Node::El(p) if para_has_block_in_text(ns, &p) => {
                        el.children.extend(lift_blocks_from_para(p, ns));
                        *changed = true;
                    }
                    other => el.children.push(other),
                }
            }
            passes += 1;
        }
    } else {
        let mut passes = 0;
        while passes < MAX_DEPTH && el.children.iter().any(|n| matches!(n, Node::El(r) if run_has_element_in_text(ns, r))) {
            let old = std::mem::take(&mut el.children);
            for node in old {
                match node {
                    Node::El(r) if run_has_element_in_text(ns, &r) => {
                        el.children.extend(flatten_inline_run(r, ns));
                        *changed = true;
                    }
                    other => el.children.push(other),
                }
            }
            passes += 1;
        }
    }

    for child in &mut el.children {
        if let Node::El(c) = child {
            normalize_el(c, ns, child_block_ctx, depth + 1, changed);
        }
    }
    ns.pop();
}

struct ParaTemplate {
    name: String,
    attrs: Vec<(String, String)>,
    ppr: Option<El>,
}

struct RunTemplate {
    name: String,
    attrs: Vec<(String, String)>,
    rpr: Option<El>,
}

struct TextTag<'a> {
    name: &'a str,
    attrs: &'a [(String, String)],
}

/// Split a `<w:p>` whose direct `<w:r>/<w:t>` contains block elements (`w:p`, `w:tbl`, `w:sdt`)
/// into sibling block elements, keeping leading/trailing inline content in its own `<w:p>` only
/// when non-empty.
fn lift_blocks_from_para(para: El, ns: &NsScope) -> Vec<Node> {
    let ppr = para.children.iter().find_map(|n| match n {
        Node::El(c) if ns.w_local(&c.name) == Some("pPr") => Some(c.clone()),
        _ => None,
    });
    let ptpl = ParaTemplate { name: para.name, attrs: para.attrs, ppr };

    let mut out: Vec<Node> = Vec::new();
    let mut cur_inline: Vec<Node> = Vec::new();

    for node in para.children {
        match node {
            Node::El(c) if ns.w_local(&c.name) == Some("pPr") => {}
            Node::El(r) if run_has_block_in_text(ns, &r) => {
                lift_blocks_from_run(r, &ptpl, ns, &mut cur_inline, &mut out);
            }
            other => cur_inline.push(other),
        }
    }
    flush_inline_to_blocks(&mut cur_inline, &ptpl, ns, &mut out);
    out
}

fn lift_blocks_from_run(run: El, ptpl: &ParaTemplate, ns: &NsScope, cur_inline: &mut Vec<Node>, out: &mut Vec<Node>) {
    let rpr = run.children.iter().find_map(|n| match n {
        Node::El(c) if ns.w_local(&c.name) == Some("rPr") => Some(c.clone()),
        _ => None,
    });
    let rtpl = RunTemplate { name: run.name, attrs: run.attrs, rpr };

    for child in run.children {
        match child {
            Node::El(c) if ns.w_local(&c.name) == Some("rPr") => {}
            Node::El(t) if is_text_tag(ns, &t) && t.children.iter().any(|cn| matches!(cn, Node::El(b) if is_block_element(ns, b))) => {
                let tag = TextTag { name: &t.name, attrs: &t.attrs };
                for item in t.children {
                    match item {
                        Node::El(mut blk) if is_block_element(ns, &blk) => {
                            flush_inline_to_blocks(cur_inline, ptpl, ns, out);
                            inherit_para_and_run_props(&mut blk, &ptpl.ppr, &rtpl.rpr, ns);
                            out.push(Node::El(blk));
                        }
                        Node::Text(s) | Node::CData(s) => {
                            if !s.trim().is_empty() {
                                cur_inline.push(Node::El(make_text_run(&rtpl, &tag, s)));
                            }
                        }
                        Node::El(inner) => push_nested_inline_node(inner, &rtpl, &tag, ns, cur_inline),
                        Node::Pi { .. } | Node::Comment(_) => {}
                    }
                }
            }
            Node::El(other) => cur_inline.push(Node::El(wrap_in_run(&rtpl, other))),
            _ => {}
        }
    }
}

fn flush_inline_to_blocks(cur_inline: &mut Vec<Node>, ptpl: &ParaTemplate, ns: &NsScope, out: &mut Vec<Node>) {
    if cur_inline.is_empty() {
        return;
    }
    let has_content = cur_inline.iter().any(|n| match n {
        Node::El(e) => !is_marker_element(ns, e),
        Node::Text(s) | Node::CData(s) => !s.trim().is_empty(),
        _ => false,
    });
    if !has_content {
        for n in cur_inline.drain(..) {
            if matches!(&n, Node::El(e) if is_marker_element(ns, e)) {
                out.push(n);
            }
        }
        return;
    }
    let mut children = Vec::with_capacity(cur_inline.len() + usize::from(ptpl.ppr.is_some()));
    if let Some(pr) = &ptpl.ppr {
        children.push(Node::El(pr.clone()));
    }
    children.append(cur_inline);
    out.push(Node::El(El { name: ptpl.name.clone(), attrs: ptpl.attrs.clone(), children }));
}

/// Flatten a `<w:r>` whose `<w:t>` or `<w:delText>` contains element children in an inline
/// context (where lifting block elements is not possible or only inline elements were nested).
fn flatten_inline_run(run: El, ns: &NsScope) -> Vec<Node> {
    let rpr = run.children.iter().find_map(|n| match n {
        Node::El(c) if ns.w_local(&c.name) == Some("rPr") => Some(c.clone()),
        _ => None,
    });
    let rtpl = RunTemplate { name: run.name, attrs: run.attrs, rpr };

    let mut out: Vec<Node> = Vec::new();
    for child in run.children {
        match child {
            Node::El(c) if ns.w_local(&c.name) == Some("rPr") => {}
            Node::El(t) if is_text_tag(ns, &t) && has_element_child(&t) => {
                let tag = TextTag { name: &t.name, attrs: &t.attrs };
                flatten_text_children(t.children, &rtpl, &tag, ns, &mut out);
            }
            Node::El(other) => out.push(Node::El(wrap_in_run(&rtpl, other))),
            _ => {}
        }
    }
    out
}

fn flatten_text_children(children: Vec<Node>, rtpl: &RunTemplate, tag: &TextTag<'_>, ns: &NsScope, out: &mut Vec<Node>) {
    let mut seen_para = false;
    for item in children {
        match item {
            Node::Text(s) | Node::CData(s) => {
                if !s.is_empty() {
                    out.push(Node::El(make_text_run(rtpl, tag, s)));
                }
            }
            Node::El(p) if ns.w_local(&p.name) == Some("p") => {
                if seen_para {
                    let br = El::new(ns.w_qname("br"));
                    out.push(Node::El(wrap_in_run(rtpl, br)));
                }
                seen_para = true;
                for pc in p.children {
                    match pc {
                        Node::El(c) if ns.w_local(&c.name) == Some("pPr") => {}
                        Node::El(mut c) => {
                            inherit_run_props(&mut c, &rtpl.rpr, ns);
                            out.push(Node::El(c));
                        }
                        Node::Text(s) | Node::CData(s) if !s.trim().is_empty() => {
                            out.push(Node::El(make_text_run(rtpl, tag, s)));
                        }
                        _ => {}
                    }
                }
            }
            Node::El(inner) => push_nested_inline_node(inner, rtpl, tag, ns, out),
            Node::Pi { .. } | Node::Comment(_) => {}
        }
    }
}

fn push_nested_inline_node(mut inner: El, rtpl: &RunTemplate, tag: &TextTag<'_>, ns: &NsScope, out: &mut Vec<Node>) {
    if is_run_child_element(ns, &inner) {
        out.push(Node::El(wrap_in_run(rtpl, inner)));
    } else if is_inline_element(ns, &inner) {
        inherit_run_props(&mut inner, &rtpl.rpr, ns);
        out.push(Node::El(inner));
    } else {
        let fallback = inner.deep_text();
        if !fallback.is_empty() {
            out.push(Node::El(make_text_run(rtpl, tag, fallback)));
        }
    }
}

fn inherit_para_and_run_props(blk: &mut El, ppr: &Option<El>, rpr: &Option<El>, ns: &NsScope) {
    if ns.w_local(&blk.name) != Some("p") {
        return;
    }
    if let Some(pr) = ppr
        && !blk.children.iter().any(|n| matches!(n, Node::El(c) if ns.w_local(&c.name) == Some("pPr")))
    {
        blk.children.insert(0, Node::El(pr.clone()));
    }
    if rpr.is_some() {
        for child in &mut blk.children {
            if let Node::El(r) = child {
                inherit_run_props(r, rpr, ns);
            }
        }
    }
}

fn inherit_run_props(el: &mut El, rpr: &Option<El>, ns: &NsScope) {
    if let Some(pr) = rpr
        && ns.w_local(&el.name) == Some("r")
        && !el.children.iter().any(|n| matches!(n, Node::El(c) if ns.w_local(&c.name) == Some("rPr")))
    {
        el.children.insert(0, Node::El(pr.clone()));
    }
}

fn wrap_in_run(rtpl: &RunTemplate, child: El) -> El {
    let mut children = Vec::with_capacity(1 + usize::from(rtpl.rpr.is_some()));
    if let Some(pr) = &rtpl.rpr {
        children.push(Node::El(pr.clone()));
    }
    children.push(Node::El(child));
    El { name: rtpl.name.clone(), attrs: rtpl.attrs.clone(), children }
}

fn make_text_run(rtpl: &RunTemplate, tag: &TextTag<'_>, text: String) -> El {
    let mut attrs = tag.attrs.to_vec();
    if (text.starts_with(char::is_whitespace) || text.ends_with(char::is_whitespace)) && !attrs.iter().any(|(k, _)| k == "xml:space") {
        attrs.push(("xml:space".into(), "preserve".into()));
    }
    let t = El { name: tag.name.to_string(), attrs, children: vec![Node::Text(text)] };
    wrap_in_run(rtpl, t)
}
