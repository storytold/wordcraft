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
use zeroize::{Zeroize, Zeroizing};

const W_NS: &str = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";
const W_NS_STRICT: &str = "http://purl.oclc.org/ooxml/wordprocessingml/main";
const MC_NS: &str = "http://schemas.openxmlformats.org/markup-compatibility/2006";

/// Package limits matching `craft-docx`.
const MAX_ENTRIES: u64 = 20_000;
const MAX_PART: u64 = 256 * 1024 * 1024;
const MAX_TOTAL: u64 = 512 * 1024 * 1024;
const MAX_DEPTH: usize = 256;

/// Output budget for newly materialized nodes and string bytes during XML normalization.
/// Guards against quadratic amplification when a large `w:rPr` / `w:pPr` subtree or namespace
/// declaration list is cloned across many emitted runs or paragraphs.
const MAX_ADDED_NODES: usize = 250_000;
const MAX_ADDED_BYTES: usize = 16 * 1024 * 1024;
const NODE_BYTES_OVERHEAD: usize = 64;
const ATTR_BYTES_OVERHEAD: usize = 48;

#[derive(Clone, Copy, Default)]
struct Cost {
    nodes: usize,
    bytes: usize,
}

impl Cost {
    fn add(self, other: Cost) -> Cost {
        Cost { nodes: self.nodes.saturating_add(other.nodes), bytes: self.bytes.saturating_add(other.bytes) }
    }
}

struct Budget {
    max_nodes: usize,
    max_bytes: usize,
    used_nodes: usize,
    used_bytes: usize,
    exhausted: bool,
}

impl Budget {
    fn new(max_nodes: usize, max_bytes: usize) -> Self {
        Self { max_nodes, max_bytes, used_nodes: 0, used_bytes: 0, exhausted: false }
    }

    fn charge(&mut self, cost: Cost) -> bool {
        if self.exhausted {
            return false;
        }
        let next_nodes = self.used_nodes.saturating_add(cost.nodes);
        let next_bytes = self.used_bytes.saturating_add(cost.bytes);
        if next_nodes > self.max_nodes || next_bytes > self.max_bytes {
            self.exhausted = true;
            return false;
        }
        self.used_nodes = next_nodes;
        self.used_bytes = next_bytes;
        true
    }

    fn fail(&mut self) {
        self.exhausted = true;
    }
}

struct NormCtx {
    ns: NsScope,
    budget: Budget,
    changed: bool,
}

impl NormCtx {
    fn new(max_nodes: usize, max_bytes: usize) -> Self {
        Self { ns: NsScope::default(), budget: Budget::new(max_nodes, max_bytes), changed: false }
    }
}

fn attrs_cost(attrs: &[(String, String)]) -> Cost {
    let mut bytes = 0usize;
    for (k, v) in attrs {
        bytes = bytes.saturating_add(k.len()).saturating_add(v.len()).saturating_add(ATTR_BYTES_OVERHEAD);
    }
    Cost { nodes: 0, bytes }
}

fn el_shell_cost(name: &str, attrs: &[(String, String)]) -> Cost {
    Cost { nodes: 1, bytes: NODE_BYTES_OVERHEAD.saturating_add(name.len()) }.add(attrs_cost(attrs))
}

fn subtree_cost(el: &El) -> Option<Cost> {
    fn walk(el: &El, depth: usize, acc: &mut Cost) -> bool {
        if depth > MAX_DEPTH {
            return false;
        }
        *acc = acc.add(el_shell_cost(&el.name, &el.attrs));
        for n in &el.children {
            match n {
                Node::El(c) => {
                    if !walk(c, depth + 1, acc) {
                        return false;
                    }
                }
                Node::Text(s) | Node::CData(s) | Node::Comment(s) => {
                    acc.nodes = acc.nodes.saturating_add(1);
                    acc.bytes = acc.bytes.saturating_add(NODE_BYTES_OVERHEAD).saturating_add(s.len());
                }
                Node::Pi { target, data } => {
                    acc.nodes = acc.nodes.saturating_add(1);
                    acc.bytes = acc.bytes.saturating_add(NODE_BYTES_OVERHEAD).saturating_add(target.len()).saturating_add(data.len());
                }
            }
        }
        true
    }
    let mut acc = Cost::default();
    walk(el, 0, &mut acc).then_some(acc)
}

fn deep_text_len(el: &El) -> Option<usize> {
    fn walk(el: &El, depth: usize, acc: &mut usize) -> bool {
        if depth > MAX_DEPTH {
            return false;
        }
        for n in &el.children {
            match n {
                Node::El(c) => {
                    if !walk(c, depth + 1, acc) {
                        return false;
                    }
                }
                Node::Text(s) | Node::CData(s) => *acc = acc.saturating_add(s.len()),
                Node::Pi { .. } | Node::Comment(_) => {}
            }
        }
        true
    }
    let mut acc = 0usize;
    walk(el, 0, &mut acc).then_some(acc)
}

/// Owned byte buffer that zeroizes itself on drop when holding decrypted plaintext.
struct MaybeWipe {
    bytes: Vec<u8>,
    wipe: bool,
}

impl MaybeWipe {
    fn new(bytes: Vec<u8>, wipe: bool) -> Self {
        Self { bytes, wipe }
    }
}

impl Drop for MaybeWipe {
    fn drop(&mut self) {
        if self.wipe {
            self.bytes.zeroize();
        }
    }
}

/// Normalize a `.docx` ZIP package if any XML story part has WordprocessingML elements nested
/// inside `<w:t>` or `<w:delText>`. Returns `None` when nothing needed normalization (or if
/// the archive cannot be safely rewritten), letting `craft-docx` read the original bytes.
pub(crate) fn normalize_package(bytes: &[u8]) -> Option<Vec<u8>> {
    normalize_package_inner(bytes, false)
}

/// Same as [`normalize_package`], wrapping the resulting plaintext package in [`Zeroizing`] and
/// wiping intermediate decrypted part buffers on drop (including error paths).
pub(crate) fn normalize_package_encrypted(bytes: &[u8]) -> Option<Zeroizing<Vec<u8>>> {
    normalize_package_inner(bytes, true).map(Zeroizing::new)
}

fn normalize_package_inner(bytes: &[u8], wipe: bool) -> Option<Vec<u8>> {
    let limits = ZipLimits { max_entries: MAX_ENTRIES, max_total_bytes: MAX_TOTAL };
    let mut scan = Archive::open(bytes, limits).ok()?;
    if scan.has_duplicate_names() {
        return None;
    }

    let mut replacements: HashMap<usize, MaybeWipe> = HashMap::new();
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
        let Ok(Some(raw)) = scan.read_virtual_index(i, MAX_PART) else {
            continue;
        };
        let data = MaybeWipe::new(raw, wipe);
        if let Some(fixed) = normalize_xml(&data.bytes) {
            replacements.insert(i, MaybeWipe::new(fixed, wipe));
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
            dst.add(&name, &fixed.bytes, Compression::Deflated).ok()?;
        } else {
            let data = MaybeWipe::new(src.read_virtual_index(i, MAX_PART).ok()??, wipe);
            let comp = if src.is_stored(&name) == Some(true) { Compression::Stored } else { Compression::Deflated };
            dst.add(&name, &data.bytes, comp).ok()?;
        }
    }
    dst.finish().ok()
}

/// Normalize a single WordprocessingML XML document (either a package part or Flat OPC XML)
/// if any WordprocessingML `<w:t>` or `<w:delText>` contains element children.
/// Returns `None` when nothing changed, when the XML is malformed, or if namespace validity
/// cannot be guaranteed (so `craft-docx` still reads or reports errors on the original bytes).
pub(crate) fn normalize_xml(bytes: &[u8]) -> Option<Vec<u8>> {
    normalize_xml_with_budget(bytes, MAX_ADDED_NODES, MAX_ADDED_BYTES)
}

fn normalize_xml_with_budget(bytes: &[u8], max_nodes: usize, max_bytes: usize) -> Option<Vec<u8>> {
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
    let mut ctx = NormCtx::new(max_nodes, max_bytes);
    normalize_el(&mut root, &mut ctx, false, 0);
    if ctx.budget.exhausted || !ctx.changed || !is_tree_ns_well_formed(&root) {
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
/// CDATA, or a processing instruction. Comments, CDATA sections, and processing instructions are
/// skipped as lexical units so literal `<` or quotes inside them never disrupt the scan.
fn might_have_element_inside_text_tag(raw: &[u8]) -> bool {
    let utf8: Cow<'_, [u8]> =
        if raw.starts_with(&[0xFF, 0xFE]) || raw.starts_with(&[0xFE, 0xFF]) { craft_xml::to_utf8(raw) } else { Cow::Borrowed(raw) };
    let b = utf8.as_ref();
    let mut i = 0;
    while let Some(rel) = find_byte(b, i, b'<') {
        let Some(&next) = b.get(rel + 1) else {
            return false;
        };
        if next == b'!' {
            if b.get(rel..).is_some_and(|s| s.starts_with(b"<!--")) {
                let Some(end) = find_slice(b, rel + 4, b"-->") else {
                    return false;
                };
                i = end + 3;
                continue;
            }
            if b.get(rel..).is_some_and(|s| s.starts_with(b"<![CDATA[")) {
                let Some(end) = find_slice(b, rel + 9, b"]]>") else {
                    return false;
                };
                i = end + 3;
                continue;
            }
            i = rel + 2;
            continue;
        }
        if next == b'?' {
            let Some(end) = find_slice(b, rel + 2, b"?>") else {
                return false;
            };
            i = end + 2;
            continue;
        }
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

/// Active XML namespace declarations and `xml:space` state as we walk the element tree.
#[derive(Default)]
struct NsScope {
    frames: Vec<Vec<(String, String)>>,
    preserve_space: Vec<bool>,
}

impl NsScope {
    fn push(&mut self, el: &El) {
        let mut bindings = Vec::new();
        let mut space = self.preserve_space.last().copied().unwrap_or(false);
        for (k, v) in &el.attrs {
            if k == "xmlns" {
                bindings.push((String::new(), v.clone()));
            } else if let Some(prefix) = k.strip_prefix("xmlns:") {
                bindings.push((prefix.to_string(), v.clone()));
            } else if k == "xml:space" {
                if v == "preserve" {
                    space = true;
                } else if v == "default" {
                    space = false;
                }
            }
        }
        self.frames.push(bindings);
        self.preserve_space.push(space);
    }

    fn pop(&mut self) {
        let _ = self.frames.pop();
        let _ = self.preserve_space.pop();
    }

    fn depth(&self) -> usize {
        self.frames.len()
    }

    fn preserve_space(&self) -> bool {
        self.preserve_space.last().copied().unwrap_or(false)
    }

    fn uri_of(&self, prefix: &str) -> Option<&str> {
        self.uri_of_at_depth(prefix, self.frames.len())
    }

    fn uri_of_at_depth(&self, prefix: &str, depth: usize) -> Option<&str> {
        for frame in self.frames.get(..depth).unwrap_or(&self.frames).iter().rev() {
            for (p, u) in frame.iter().rev() {
                if p == prefix {
                    return (!u.is_empty()).then_some(u.as_str());
                }
            }
        }
        None
    }

    fn uri_of_with<'a>(&'a self, el: &'a El, prefix: &str) -> Option<&'a str> {
        for (k, v) in el.attrs.iter().rev() {
            let p = if k == "xmlns" {
                ""
            } else if let Some(p) = k.strip_prefix("xmlns:") {
                p
            } else {
                continue;
            };
            if p == prefix {
                return (!v.is_empty()).then_some(v.as_str());
            }
        }
        self.uri_of(prefix)
    }

    /// Local name if `name` is in the WordprocessingML namespace (Transitional or Strict)
    /// within the currently pushed scope.
    fn w_local<'a>(&self, name: &'a str) -> Option<&'a str> {
        let (prefix, local) = name.split_once(':').unwrap_or(("", name));
        let uri = self.uri_of(prefix)?;
        (uri == W_NS || uri == W_NS_STRICT).then_some(local)
    }

    /// Local name if `el` is in the WordprocessingML namespace, taking any `xmlns` declarations
    /// on `el` itself into account.
    fn w_local_el<'a>(&self, el: &'a El) -> Option<&'a str> {
        let (prefix, local) = el.name.split_once(':').unwrap_or(("", el.name.as_str()));
        let uri = self.uri_of_with(el, prefix)?;
        (uri == W_NS || uri == W_NS_STRICT).then_some(local)
    }

    /// Whether `name` is an `mc:AlternateContent`, `mc:Choice`, or `mc:Fallback` element.
    fn is_mc_transparent(&self, name: &str) -> bool {
        let Some((prefix, local)) = name.split_once(':') else {
            return false;
        };
        matches!(local, "AlternateContent" | "Choice" | "Fallback") && self.uri_of(prefix) == Some(MC_NS)
    }

    /// Build a qualified WordprocessingML element name matching the active prefix at `depth`.
    fn w_qname_at_depth(&self, local: &str, depth: usize) -> String {
        for frame in self.frames.get(..depth).unwrap_or(&self.frames).iter().rev() {
            for (p, u) in frame.iter().rev() {
                if u == W_NS || u == W_NS_STRICT {
                    return if p.is_empty() { local.to_string() } else { format!("{p}:{local}") };
                }
            }
        }
        format!("w:{local}")
    }
}

fn is_ns_decl_attr(k: &str) -> bool {
    k == "xmlns" || k.starts_with("xmlns:")
}

fn collect_ns_decls(attrs: &[(String, String)]) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    for (k, v) in attrs {
        if is_ns_decl_attr(k) {
            if let Some(existing) = out.iter_mut().find(|(ek, _)| ek == k) {
                existing.1.clone_from(v);
            } else {
                out.push((k.clone(), v.clone()));
            }
        }
    }
    out
}

fn merge_ns_decls(outer: &[(String, String)], inner: &[(String, String)]) -> Vec<(String, String)> {
    let mut out = outer.to_vec();
    for (k, v) in inner {
        if let Some(existing) = out.iter_mut().find(|(ek, _)| ek == k) {
            existing.1.clone_from(v);
        } else {
            out.push((k.clone(), v.clone()));
        }
    }
    out
}

fn apply_ns_decls(el: &mut El, decls: &[(String, String)], budget: &mut Budget) -> bool {
    for (k, v) in decls {
        if !el.attrs.iter().any(|(ek, _)| ek == k) {
            let cost = Cost { nodes: 0, bytes: k.len().saturating_add(v.len()).saturating_add(ATTR_BYTES_OVERHEAD) };
            if !budget.charge(cost) {
                return false;
            }
            el.attrs.push((k.clone(), v.clone()));
        }
    }
    true
}

/// Restore any namespace binding active in `ns` at `orig_depth` that `shadowing_attrs` overrides
/// with a different URI, so a cloned property element (`pPr`/`rPr`) keeps its original bindings.
fn restore_shadowed_ns(target: &mut El, ns: &NsScope, orig_depth: usize, shadowing_attrs: &[(String, String)], budget: &mut Budget) -> bool {
    for (k, new_uri) in shadowing_attrs {
        let prefix = if k == "xmlns" {
            ""
        } else if let Some(p) = k.strip_prefix("xmlns:") {
            p
        } else {
            continue;
        };
        let orig_uri = ns.uri_of_at_depth(prefix, orig_depth).unwrap_or("");
        if orig_uri != new_uri.as_str() && !target.attrs.iter().any(|(ek, _)| ek == k) && (k == "xmlns" || !orig_uri.is_empty()) {
            let cost = Cost { nodes: 0, bytes: k.len().saturating_add(orig_uri.len()).saturating_add(ATTR_BYTES_OVERHEAD) };
            if !budget.charge(cost) {
                return false;
            }
            target.attrs.push((k.clone(), orig_uri.to_string()));
        }
    }
    true
}

/// Verify that every prefixed element and attribute name in `root` resolves to an in-scope
/// namespace declaration and that no element carries duplicate attribute names.
fn is_tree_ns_well_formed(root: &El) -> bool {
    fn check(el: &El, ns: &mut NsScope, depth: usize) -> bool {
        if depth > MAX_DEPTH {
            return false;
        }
        for (i, (k, _)) in el.attrs.iter().enumerate() {
            if el.attrs.get(i + 1..).is_some_and(|rest| rest.iter().any(|(ok, _)| ok == k)) {
                return false;
            }
        }
        ns.push(el);
        let name_ok = match el.name.split_once(':') {
            Some((prefix, local)) => !prefix.is_empty() && !local.is_empty() && (prefix == "xml" || ns.uri_of(prefix).is_some()),
            None => !el.name.is_empty(),
        };
        let attrs_ok = name_ok
            && el.attrs.iter().all(|(k, _)| match k.split_once(':') {
                Some(("xmlns" | "xml", local)) => !local.is_empty(),
                Some((prefix, local)) => !prefix.is_empty() && !local.is_empty() && ns.uri_of(prefix).is_some(),
                None => !k.is_empty(),
            });
        let children_ok = attrs_ok
            && el.children.iter().all(|n| match n {
                Node::El(c) => check(c, ns, depth + 1),
                _ => true,
            });
        ns.pop();
        children_ok
    }
    let mut ns = NsScope::default();
    check(root, &mut ns, 0)
}

fn is_block_root(local: &str) -> bool {
    matches!(local, "body" | "tc" | "hdr" | "ftr" | "footnote" | "endnote" | "comment" | "txbxContent" | "docPartBody")
}

fn is_transparent_container(local: &str) -> bool {
    matches!(local, "sdt" | "sdtContent" | "customXml" | "smartTag" | "ins" | "del" | "moveTo" | "moveFrom")
}

fn is_text_tag(ns: &NsScope, el: &El) -> bool {
    matches!(ns.w_local_el(el), Some("t" | "delText"))
}

fn has_element_child(el: &El) -> bool {
    el.children.iter().any(|n| matches!(n, Node::El(_)))
}

fn is_block_element(ns: &mut NsScope, el: &El) -> bool {
    ns.push(el);
    let res = match ns.w_local(&el.name) {
        Some("p" | "tbl") => true,
        Some("sdt") => el.children.iter().any(|n| match n {
            Node::El(c) if ns.w_local_el(c) == Some("sdtContent") => {
                ns.push(c);
                let has_blk = c.children.iter().any(|cn| matches!(cn, Node::El(b) if matches!(ns.w_local_el(b), Some("p" | "tbl" | "sdt"))));
                ns.pop();
                has_blk
            }
            _ => false,
        }),
        _ => false,
    };
    ns.pop();
    res
}

fn is_marker_element(ns: &NsScope, el: &El) -> bool {
    matches!(
        ns.w_local_el(el),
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
        ns.w_local_el(el),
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
        ns.w_local_el(el),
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

fn run_has_block_in_text(ns: &mut NsScope, run: &El) -> bool {
    if ns.w_local_el(run) != Some("r") {
        return false;
    }
    ns.push(run);
    let found = run.children.iter().any(|n| match n {
        Node::El(t) if is_text_tag(ns, t) => {
            ns.push(t);
            let has_blk = t.children.iter().any(|cn| matches!(cn, Node::El(b) if is_block_element(ns, b)));
            ns.pop();
            has_blk
        }
        _ => false,
    });
    ns.pop();
    found
}

fn para_has_block_in_text(ns: &mut NsScope, para: &El) -> bool {
    if ns.w_local_el(para) != Some("p") {
        return false;
    }
    ns.push(para);
    let found = para.children.iter().any(|n| matches!(n, Node::El(r) if run_has_block_in_text(ns, r)));
    ns.pop();
    found
}

fn run_has_element_in_text(ns: &mut NsScope, run: &El) -> bool {
    if ns.w_local_el(run) != Some("r") {
        return false;
    }
    ns.push(run);
    let found = run.children.iter().any(|n| matches!(n, Node::El(t) if is_text_tag(ns, t) && has_element_child(t)));
    ns.pop();
    found
}

fn normalize_el(el: &mut El, ctx: &mut NormCtx, in_block_container: bool, depth: usize) {
    if ctx.budget.exhausted || depth > MAX_DEPTH {
        return;
    }
    ctx.ns.push(el);
    let child_block_ctx = match ctx.ns.w_local(&el.name) {
        Some(local) if is_block_root(local) => true,
        Some(local) if is_transparent_container(local) => in_block_container,
        Some(_) => false,
        None if ctx.ns.is_mc_transparent(&el.name) => in_block_container,
        None => false,
    };

    if child_block_ctx {
        normalize_block_children(el, ctx);
    } else {
        normalize_inline_children(el, ctx);
    }

    for child in &mut el.children {
        if ctx.budget.exhausted {
            break;
        }
        if let Node::El(c) = child {
            normalize_el(c, ctx, child_block_ctx, depth + 1);
        }
    }
    ctx.ns.pop();
}

fn normalize_block_children(el: &mut El, ctx: &mut NormCtx) {
    let mut passes = 0;
    while !ctx.budget.exhausted
        && passes < MAX_DEPTH
        && el.children.iter().any(|n| matches!(n, Node::El(p) if para_has_block_in_text(&mut ctx.ns, p)))
    {
        let old = std::mem::take(&mut el.children);
        for node in old {
            if ctx.budget.exhausted {
                return;
            }
            match node {
                Node::El(p) if para_has_block_in_text(&mut ctx.ns, &p) => {
                    el.children.extend(lift_blocks_from_para(p, ctx));
                    ctx.changed = true;
                }
                other => el.children.push(other),
            }
        }
        passes += 1;
    }
}

fn normalize_inline_children(el: &mut El, ctx: &mut NormCtx) {
    let mut passes = 0;
    while !ctx.budget.exhausted
        && passes < MAX_DEPTH
        && el.children.iter().any(|n| matches!(n, Node::El(r) if run_has_element_in_text(&mut ctx.ns, r)))
    {
        let old = std::mem::take(&mut el.children);
        for node in old {
            if ctx.budget.exhausted {
                return;
            }
            match node {
                Node::El(r) if run_has_element_in_text(&mut ctx.ns, &r) => {
                    el.children.extend(flatten_inline_run(r, ctx));
                    ctx.changed = true;
                }
                other => el.children.push(other),
            }
        }
        passes += 1;
    }
}

struct ParaTemplate {
    name: String,
    attrs: Vec<(String, String)>,
    ns_decls: Vec<(String, String)>,
    ns_depth: usize,
    ppr: Option<El>,
    shell_cost: Cost,
    ppr_cost: Cost,
}

struct RunTemplate {
    name: String,
    attrs: Vec<(String, String)>,
    ns_decls: Vec<(String, String)>,
    ns_depth: usize,
    rpr: Option<El>,
    shell_cost: Cost,
    rpr_cost: Cost,
}

struct TextTag<'a> {
    name: &'a str,
    attrs: &'a [(String, String)],
    ns_decls: Vec<(String, String)>,
    shell_cost: Cost,
}

fn extract_first_prop(children: Vec<Node>, ns: &NsScope, prop_local: &str) -> (Option<El>, Vec<Node>) {
    let mut prop: Option<El> = None;
    let mut rest = Vec::with_capacity(children.len());
    for node in children {
        match node {
            Node::El(c) if ns.w_local_el(&c) == Some(prop_local) => {
                if prop.is_none() {
                    prop = Some(c);
                }
            }
            other => rest.push(other),
        }
    }
    (prop, rest)
}

/// Split a `<w:p>` whose direct `<w:r>/<w:t>` contains block elements (`w:p`, `w:tbl`, `w:sdt`)
/// into sibling block elements, keeping leading/trailing inline content in its own `<w:p>` only
/// when non-empty.
fn lift_blocks_from_para(para: El, ctx: &mut NormCtx) -> Vec<Node> {
    ctx.ns.push(&para);
    let para_ns_depth = ctx.ns.depth();
    let para_ns_decls = collect_ns_decls(&para.attrs);
    let shell_cost = el_shell_cost(&para.name, &para.attrs);
    let (ppr, children) = extract_first_prop(para.children, &ctx.ns, "pPr");
    let ppr_cost = match ppr.as_ref() {
        Some(pr) => match subtree_cost(pr) {
            Some(c) => c,
            None => {
                ctx.budget.fail();
                ctx.ns.pop();
                return Vec::new();
            }
        },
        None => Cost::default(),
    };
    let ptpl = ParaTemplate { name: para.name, attrs: para.attrs, ns_decls: para_ns_decls, ns_depth: para_ns_depth, ppr, shell_cost, ppr_cost };

    let mut out: Vec<Node> = Vec::new();
    let mut cur_inline: Vec<Node> = Vec::new();

    for node in children {
        if ctx.budget.exhausted {
            break;
        }
        match node {
            Node::El(r) if run_has_block_in_text(&mut ctx.ns, &r) => {
                lift_blocks_from_run(r, &ptpl, ctx, &mut cur_inline, &mut out);
            }
            other => cur_inline.push(other),
        }
    }
    if !ctx.budget.exhausted {
        flush_inline_to_blocks(&mut cur_inline, &ptpl, ctx, &mut out);
    }
    ctx.ns.pop();
    out
}

fn build_run_template(run: El, ctx: &mut NormCtx) -> Option<(RunTemplate, Vec<Node>)> {
    let run_ns_depth = ctx.ns.depth();
    let run_ns_decls = collect_ns_decls(&run.attrs);
    let shell_cost = el_shell_cost(&run.name, &run.attrs);
    let (rpr, children) = extract_first_prop(run.children, &ctx.ns, "rPr");
    let rpr_cost = match rpr.as_ref() {
        Some(pr) => match subtree_cost(pr) {
            Some(c) => c,
            None => {
                ctx.budget.fail();
                return None;
            }
        },
        None => Cost::default(),
    };
    Some((RunTemplate { name: run.name, attrs: run.attrs, ns_decls: run_ns_decls, ns_depth: run_ns_depth, rpr, shell_cost, rpr_cost }, children))
}

fn lift_blocks_from_run(run: El, ptpl: &ParaTemplate, ctx: &mut NormCtx, cur_inline: &mut Vec<Node>, out: &mut Vec<Node>) {
    ctx.ns.push(&run);
    let Some((rtpl, children)) = build_run_template(run, ctx) else {
        ctx.ns.pop();
        return;
    };
    let para_run_ns = merge_ns_decls(&ptpl.ns_decls, &rtpl.ns_decls);

    for child in children {
        if ctx.budget.exhausted {
            break;
        }
        match child {
            Node::El(t) if is_text_tag(&ctx.ns, &t) => {
                lift_blocks_from_text_tag(t, ptpl, &rtpl, &para_run_ns, ctx, cur_inline, out);
            }
            Node::El(other) => {
                if let Some(wrapped) = wrap_in_run(&rtpl, other, &mut ctx.budget) {
                    cur_inline.push(Node::El(wrapped));
                }
            }
            _ => {}
        }
    }
    ctx.ns.pop();
}

fn lift_blocks_from_text_tag(
    t: El,
    ptpl: &ParaTemplate,
    rtpl: &RunTemplate,
    para_run_ns: &[(String, String)],
    ctx: &mut NormCtx,
    cur_inline: &mut Vec<Node>,
    out: &mut Vec<Node>,
) {
    ctx.ns.push(&t);
    let has_blk = t.children.iter().any(|cn| matches!(cn, Node::El(b) if is_block_element(&mut ctx.ns, b)));
    if !has_blk {
        ctx.ns.pop();
        if let Some(wrapped) = wrap_in_run(rtpl, t, &mut ctx.budget) {
            cur_inline.push(Node::El(wrapped));
        }
        return;
    }
    let t_ns_decls = collect_ns_decls(&t.attrs);
    let run_t_ns = merge_ns_decls(&rtpl.ns_decls, &t_ns_decls);
    let para_run_t_ns = merge_ns_decls(para_run_ns, &t_ns_decls);
    let shell_cost = el_shell_cost(&t.name, &t.attrs);
    let tag = TextTag { name: &t.name, attrs: &t.attrs, ns_decls: t_ns_decls, shell_cost };
    let preserve_space = ctx.ns.preserve_space();
    for item in t.children {
        if ctx.budget.exhausted {
            break;
        }
        match item {
            Node::El(mut blk) if is_block_element(&mut ctx.ns, &blk) => {
                flush_inline_to_blocks(cur_inline, ptpl, ctx, out);
                if !apply_ns_decls(&mut blk, &para_run_t_ns, &mut ctx.budget) {
                    break;
                }
                inherit_para_and_run_props(&mut blk, ptpl, rtpl, ctx);
                if !ctx.budget.exhausted {
                    out.push(Node::El(blk));
                }
            }
            Node::Text(s) | Node::CData(s) => {
                if !s.is_empty()
                    && (preserve_space || !s.trim().is_empty())
                    && let Some(run_el) = make_text_run(rtpl, &tag, s, &mut ctx.budget)
                {
                    cur_inline.push(Node::El(run_el));
                }
            }
            Node::El(inner) => push_nested_inline_node(inner, rtpl, &tag, &run_t_ns, ctx, cur_inline),
            Node::Pi { .. } | Node::Comment(_) => {}
        }
    }
    ctx.ns.pop();
}

fn flush_inline_to_blocks(cur_inline: &mut Vec<Node>, ptpl: &ParaTemplate, ctx: &mut NormCtx, out: &mut Vec<Node>) {
    if cur_inline.is_empty() || ctx.budget.exhausted {
        return;
    }
    let has_content = cur_inline.iter().any(|n| match n {
        Node::El(e) => !is_marker_element(&ctx.ns, e),
        Node::Text(s) | Node::CData(s) => !s.trim().is_empty(),
        _ => false,
    });
    if !has_content {
        for n in cur_inline.drain(..) {
            if let Node::El(mut e) = n
                && is_marker_element(&ctx.ns, &e)
            {
                if !apply_ns_decls(&mut e, &ptpl.ns_decls, &mut ctx.budget) {
                    return;
                }
                out.push(Node::El(e));
            }
        }
        return;
    }
    if !ctx.budget.charge(ptpl.shell_cost.add(ptpl.ppr_cost)) {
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
fn flatten_inline_run(run: El, ctx: &mut NormCtx) -> Vec<Node> {
    ctx.ns.push(&run);
    let Some((rtpl, children)) = build_run_template(run, ctx) else {
        ctx.ns.pop();
        return Vec::new();
    };

    let mut out: Vec<Node> = Vec::new();
    for child in children {
        if ctx.budget.exhausted {
            break;
        }
        match child {
            Node::El(t) if is_text_tag(&ctx.ns, &t) && has_element_child(&t) => {
                ctx.ns.push(&t);
                let t_ns_decls = collect_ns_decls(&t.attrs);
                let run_t_ns = merge_ns_decls(&rtpl.ns_decls, &t_ns_decls);
                let shell_cost = el_shell_cost(&t.name, &t.attrs);
                let tag = TextTag { name: &t.name, attrs: &t.attrs, ns_decls: t_ns_decls, shell_cost };
                flatten_text_children(t.children, &rtpl, &tag, &run_t_ns, ctx, &mut out);
                ctx.ns.pop();
            }
            Node::El(other) => {
                if let Some(wrapped) = wrap_in_run(&rtpl, other, &mut ctx.budget) {
                    out.push(Node::El(wrapped));
                }
            }
            _ => {}
        }
    }
    ctx.ns.pop();
    out
}

fn flatten_text_children(
    children: Vec<Node>,
    rtpl: &RunTemplate,
    tag: &TextTag<'_>,
    run_t_ns: &[(String, String)],
    ctx: &mut NormCtx,
    out: &mut Vec<Node>,
) {
    let mut seen_para = false;
    for item in children {
        if ctx.budget.exhausted {
            break;
        }
        match item {
            Node::Text(s) | Node::CData(s) => {
                if !s.is_empty()
                    && let Some(run_el) = make_text_run(rtpl, tag, s, &mut ctx.budget)
                {
                    out.push(Node::El(run_el));
                }
            }
            Node::El(p) if ctx.ns.w_local_el(&p) == Some("p") => {
                if seen_para {
                    let br_name = ctx.ns.w_qname_at_depth("br", rtpl.ns_depth);
                    let br_cost = Cost { nodes: 1, bytes: NODE_BYTES_OVERHEAD.saturating_add(br_name.len()) };
                    if !ctx.budget.charge(br_cost) {
                        break;
                    }
                    let Some(wrapped) = wrap_in_run(rtpl, El::new(br_name), &mut ctx.budget) else {
                        break;
                    };
                    out.push(Node::El(wrapped));
                }
                seen_para = true;
                flatten_nested_para(p, rtpl, tag, run_t_ns, ctx, out);
            }
            Node::El(inner) => push_nested_inline_node(inner, rtpl, tag, run_t_ns, ctx, out),
            Node::Pi { .. } | Node::Comment(_) => {}
        }
    }
}

fn flatten_nested_para(p: El, rtpl: &RunTemplate, tag: &TextTag<'_>, run_t_ns: &[(String, String)], ctx: &mut NormCtx, out: &mut Vec<Node>) {
    ctx.ns.push(&p);
    let p_ns_decls = collect_ns_decls(&p.attrs);
    let run_t_p_ns = merge_ns_decls(run_t_ns, &p_ns_decls);
    let preserve_space = ctx.ns.preserve_space();
    for pc in p.children {
        if ctx.budget.exhausted {
            break;
        }
        match pc {
            Node::El(c) if ctx.ns.w_local_el(&c) == Some("pPr") => {}
            Node::El(mut c) => {
                if !apply_ns_decls(&mut c, &run_t_p_ns, &mut ctx.budget) {
                    break;
                }
                inherit_run_props(&mut c, rtpl, ctx, &[]);
                if !ctx.budget.exhausted {
                    out.push(Node::El(c));
                }
            }
            Node::Text(s) | Node::CData(s) if !s.is_empty() && (preserve_space || !s.trim().is_empty()) => {
                if let Some(run_el) = make_text_run(rtpl, tag, s, &mut ctx.budget) {
                    out.push(Node::El(run_el));
                }
            }
            _ => {}
        }
    }
    ctx.ns.pop();
}

fn push_nested_inline_node(
    mut inner: El,
    rtpl: &RunTemplate,
    tag: &TextTag<'_>,
    run_t_ns: &[(String, String)],
    ctx: &mut NormCtx,
    out: &mut Vec<Node>,
) {
    if ctx.budget.exhausted {
        return;
    }
    if is_run_child_element(&ctx.ns, &inner) {
        if apply_ns_decls(&mut inner, &tag.ns_decls, &mut ctx.budget)
            && let Some(wrapped) = wrap_in_run(rtpl, inner, &mut ctx.budget)
        {
            out.push(Node::El(wrapped));
        }
    } else if is_inline_element(&ctx.ns, &inner) {
        if apply_ns_decls(&mut inner, run_t_ns, &mut ctx.budget) {
            inherit_run_props(&mut inner, rtpl, ctx, &[]);
            if !ctx.budget.exhausted {
                out.push(Node::El(inner));
            }
        }
    } else {
        let Some(len) = deep_text_len(&inner) else {
            ctx.budget.fail();
            return;
        };
        if len == 0 {
            return;
        }
        if ctx.budget.used_bytes.saturating_add(len) > ctx.budget.max_bytes {
            ctx.budget.fail();
            return;
        }
        let fallback = inner.deep_text();
        if !fallback.is_empty()
            && let Some(run_el) = make_text_run(rtpl, tag, fallback, &mut ctx.budget)
        {
            out.push(Node::El(run_el));
        }
    }
}

fn inherit_para_and_run_props(blk: &mut El, ptpl: &ParaTemplate, rtpl: &RunTemplate, ctx: &mut NormCtx) {
    if ctx.budget.exhausted || ctx.ns.w_local_el(blk) != Some("p") {
        return;
    }
    ctx.ns.push(blk);
    let blk_ns_decls = collect_ns_decls(&blk.attrs);
    if let Some(pr) = &ptpl.ppr
        && !blk.children.iter().any(|n| matches!(n, Node::El(c) if ctx.ns.w_local_el(c) == Some("pPr")))
    {
        if !ctx.budget.charge(ptpl.ppr_cost) {
            ctx.ns.pop();
            return;
        }
        let mut pr = pr.clone();
        if !restore_shadowed_ns(&mut pr, &ctx.ns, ptpl.ns_depth, &blk_ns_decls, &mut ctx.budget) {
            ctx.ns.pop();
            return;
        }
        blk.children.insert(0, Node::El(pr));
    }
    if rtpl.rpr.is_some() {
        for child in &mut blk.children {
            if ctx.budget.exhausted {
                break;
            }
            if let Node::El(r) = child {
                inherit_run_props(r, rtpl, ctx, &blk_ns_decls);
            }
        }
    }
    ctx.ns.pop();
}

fn inherit_run_props(el: &mut El, rtpl: &RunTemplate, ctx: &mut NormCtx, parent_ns_decls: &[(String, String)]) {
    let Some(pr) = &rtpl.rpr else {
        return;
    };
    if ctx.budget.exhausted || ctx.ns.w_local_el(el) != Some("r") {
        return;
    }
    ctx.ns.push(el);
    let has_rpr = el.children.iter().any(|n| matches!(n, Node::El(c) if ctx.ns.w_local_el(c) == Some("rPr")));
    ctx.ns.pop();
    if has_rpr {
        return;
    }
    if !ctx.budget.charge(rtpl.rpr_cost) {
        return;
    }
    let mut pr = pr.clone();
    let combined = merge_ns_decls(parent_ns_decls, &collect_ns_decls(&el.attrs));
    if !restore_shadowed_ns(&mut pr, &ctx.ns, rtpl.ns_depth, &combined, &mut ctx.budget) {
        return;
    }
    el.children.insert(0, Node::El(pr));
}

fn wrap_in_run(rtpl: &RunTemplate, child: El, budget: &mut Budget) -> Option<El> {
    if !budget.charge(rtpl.shell_cost.add(rtpl.rpr_cost)) {
        return None;
    }
    let mut children = Vec::with_capacity(1 + usize::from(rtpl.rpr.is_some()));
    if let Some(pr) = &rtpl.rpr {
        children.push(Node::El(pr.clone()));
    }
    children.push(Node::El(child));
    Some(El { name: rtpl.name.clone(), attrs: rtpl.attrs.clone(), children })
}

fn make_text_run(rtpl: &RunTemplate, tag: &TextTag<'_>, text: String, budget: &mut Budget) -> Option<El> {
    let add_space_attr =
        (text.starts_with(char::is_whitespace) || text.ends_with(char::is_whitespace)) && !tag.attrs.iter().any(|(k, _)| k == "xml:space");
    let extra_attr_bytes = if add_space_attr { "xml:space".len() + "preserve".len() + ATTR_BYTES_OVERHEAD } else { 0 };
    let text_cost = Cost { nodes: 1, bytes: NODE_BYTES_OVERHEAD.saturating_add(text.len()).saturating_add(extra_attr_bytes) };
    if !budget.charge(tag.shell_cost.add(text_cost)) {
        return None;
    }
    let mut attrs = tag.attrs.to_vec();
    if add_space_attr {
        attrs.push(("xml:space".into(), "preserve".into()));
    }
    let t = El { name: tag.name.to_string(), attrs, children: vec![Node::Text(text)] };
    wrap_in_run(rtpl, t, budget)
}

#[cfg(test)]
mod tests {
    use super::*;

    const DOC_OPEN: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body>"#;
    const DOC_CLOSE: &str = r#"</w:body></w:document>"#;

    fn parse_strict_ns(bytes: &[u8]) -> El {
        let opts = Options {
            names: Names::AsWritten,
            ns_decls: true,
            strict: true,
            strict_end_tags: true,
            cdata: true,
            pis: true,
            comments: true,
            drop_blank_text: false,
            ..Options::default()
        };
        let root = opts.parse(bytes).unwrap_or_else(|e| panic!("XML parse failed: {e}"));
        assert!(is_tree_ns_well_formed(&root), "normalized XML has unbound prefix or duplicate attr: {}", String::from_utf8_lossy(bytes));
        root
    }

    #[test]
    fn lift_carries_xmlns_declared_on_enclosing_text_run_and_para() {
        let input = format!(
            r#"{DOC_OPEN}<w:p><w:r><w:t xmlns:q="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:p><q:r><q:t>X</q:t></q:r></w:p></w:t></w:r></w:p>{DOC_CLOSE}"#
        );
        let out = normalize_xml(input.as_bytes()).expect("should normalize");
        let root = parse_strict_ns(&out);
        let body = root.children.iter().find_map(|n| match n {
            Node::El(e) if e.name == "w:body" => Some(e),
            _ => None,
        });
        let p = body.and_then(|b| {
            b.children.iter().find_map(|n| match n {
                Node::El(e) if e.name == "w:p" => Some(e),
                _ => None,
            })
        });
        let p = p.unwrap_or_else(|| panic!("expected lifted w:p: {}", String::from_utf8_lossy(&out)));
        assert!(p.attrs.iter().any(|(k, v)| k == "xmlns:q" && v == W_NS), "lifted w:p must carry xmlns:q: {}", String::from_utf8_lossy(&out));

        // Inline flattening with namespace declared on outer w:t, including synthesized <w:br/>.
        let inline_input = format!(
            r#"{DOC_OPEN}<w:p><w:hyperlink><w:r><w:t xmlns:q="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><q:p><q:r><q:t>A</q:t></q:r></q:p><q:p><q:r><q:t>B</q:t></q:r></q:p></w:t></w:r></w:hyperlink></w:p>{DOC_CLOSE}"#
        );
        let inline_out = normalize_xml(inline_input.as_bytes()).expect("should normalize inline");
        let _ = parse_strict_ns(&inline_out);
    }

    #[test]
    fn scanner_skips_comments_cdata_and_pis_before_wrapped_text() {
        let wrapped = r#"<w:p><w:r><w:t xml:space="preserve"><w:p><w:r><w:t>OK</w:t></w:r></w:p></w:t></w:r></w:p>"#;
        for prefix in [r#"<!-- <w:t a=' -->"#, r#"<?pi <w:t a=' ?>"#, r#"<w:p><w:r><w:t><![CDATA[<w:t a=']]></w:t></w:r></w:p>"#] {
            let input = format!("{DOC_OPEN}{prefix}{wrapped}{DOC_CLOSE}");
            let out = normalize_xml(input.as_bytes()).unwrap_or_else(|| panic!("prefix `{prefix}` disabled normalization"));
            let _ = parse_strict_ns(&out);
            let out_str = String::from_utf8(out).unwrap_or_default();
            assert!(out_str.contains(">OK</w:t>"), "{prefix}: {out_str}");
        }

        // Fake wrapped sequence inside a comment alone does not trigger normalization.
        let comment_only = format!(r#"{DOC_OPEN}<!-- <w:t><w:p/></w:t> --><w:p><w:r><w:t>Plain</w:t></w:r></w:p>{DOC_CLOSE}"#);
        assert!(!might_have_element_inside_text_tag(comment_only.as_bytes()));
        assert!(normalize_xml(comment_only.as_bytes()).is_none());
    }

    #[test]
    fn lift_preserves_explicit_whitespace_only_fragments_when_xml_space_preserve() {
        let input = format!(r#"{DOC_OPEN}<w:p><w:r><w:t xml:space="preserve"> <w:p><w:r><w:t>X</w:t></w:r></w:p> </w:t></w:r></w:p>{DOC_CLOSE}"#);
        let out = normalize_xml(input.as_bytes()).expect("should normalize");
        let root = parse_strict_ns(&out);
        let body = root.children.iter().find_map(|n| match n {
            Node::El(e) if e.name == "w:body" => Some(e),
            _ => None,
        });
        let paras: Vec<String> = body
            .map(|b| {
                b.children
                    .iter()
                    .filter_map(|n| match n {
                        Node::El(e) if e.name == "w:p" => Some(e.deep_text()),
                        _ => None,
                    })
                    .collect()
            })
            .unwrap_or_default();
        assert_eq!(paras, vec![" ", "X", " "]);

        // Without xml:space="preserve", indentation whitespace around the nested block does not create extra paragraphs.
        let pretty = format!("{DOC_OPEN}<w:p><w:r><w:t>\n  <w:p><w:r><w:t>X</w:t></w:r></w:p>\n</w:t></w:r></w:p>{DOC_CLOSE}");
        let pretty_out = normalize_xml(pretty.as_bytes()).expect("should normalize pretty");
        let pretty_root = parse_strict_ns(&pretty_out);
        let pretty_body = pretty_root.children.iter().find_map(|n| match n {
            Node::El(e) if e.name == "w:body" => Some(e),
            _ => None,
        });
        let pretty_paras: Vec<String> = pretty_body
            .map(|b| {
                b.children
                    .iter()
                    .filter_map(|n| match n {
                        Node::El(e) if e.name == "w:p" => Some(e.deep_text()),
                        _ => None,
                    })
                    .collect()
            })
            .unwrap_or_default();
        assert_eq!(pretty_paras, vec!["X"]);
    }

    #[test]
    fn lift_does_not_duplicate_rpr_when_inner_run_uses_local_namespace_alias() {
        let count_rpr = |run: &El, ns: &mut NsScope| -> usize {
            ns.push(run);
            let n = run.children.iter().filter(|n| matches!(n, Node::El(c) if ns.w_local_el(c) == Some("rPr"))).count();
            ns.pop();
            n
        };

        // Block lift: outer run is bold, inner run declares xmlns:z locally and has <z:rPr><z:i/></z:rPr>.
        let block_input = format!(
            r#"{DOC_OPEN}<w:p><w:r><w:rPr><w:b/></w:rPr><w:t xmlns:q="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:p><q:r xmlns:z="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><z:rPr><z:i/></z:rPr><z:t>X</z:t></q:r></w:p></w:t></w:r></w:p>{DOC_CLOSE}"#
        );
        let out = normalize_xml(block_input.as_bytes()).expect("should normalize");
        let root = parse_strict_ns(&out);
        let mut ns = NsScope::default();
        ns.push(&root);
        let body = root.children.iter().find_map(|n| match n {
            Node::El(e) if ns.w_local_el(e) == Some("body") => Some(e),
            _ => None,
        });
        let body = body.expect("body");
        ns.push(body);
        let para = body.children.iter().find_map(|n| match n {
            Node::El(e) if ns.w_local_el(e) == Some("p") => Some(e),
            _ => None,
        });
        let para = para.expect("lifted para");
        ns.push(para);
        let run = para.children.iter().find_map(|n| match n {
            Node::El(e) if ns.w_local_el(e) == Some("r") => Some(e),
            _ => None,
        });
        let run = run.expect("lifted run");
        assert_eq!(count_rpr(run, &mut ns), 1, "must not emit duplicate rPr: {}", String::from_utf8_lossy(&out));
        let out_str = String::from_utf8_lossy(&out);
        assert!(out_str.contains("<z:rPr><z:i/></z:rPr>"), "explicit italic rPr must remain: {out_str}");
        assert!(!out_str.contains("<w:b/>"), "outer bold must not override explicit inner rPr: {out_str}");

        // Default-namespace alias on inner run, shadowed w prefix, rPr-local alias, and inline-flattened runs all keep a single rPr.
        for case in [
            format!(
                r#"{DOC_OPEN}<w:p><w:r><w:rPr><w:b/></w:rPr><w:t><w:p><w:r xmlns="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><rPr><i/></rPr><t>X</t></w:r></w:p></w:t></w:r></w:p>{DOC_CLOSE}"#
            ),
            format!(
                r#"{DOC_OPEN}<w:p><w:r><w:rPr><w:b/></w:rPr><w:t xmlns:q="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:p><q:r xmlns:w="urn:shadow" xmlns:z="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><z:rPr><z:i/></z:rPr><z:t>X</z:t></q:r></w:p></w:t></w:r></w:p>{DOC_CLOSE}"#
            ),
            format!(
                r#"{DOC_OPEN}<w:p><w:r><w:rPr><w:b/></w:rPr><w:t><w:p><w:r><z:rPr xmlns:z="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><z:i/></z:rPr><w:t>X</w:t></w:r></w:p></w:t></w:r></w:p>{DOC_CLOSE}"#
            ),
            format!(
                r#"{DOC_OPEN}<w:p><w:hyperlink><w:r><w:rPr><w:b/></w:rPr><w:t><w:p><w:r xmlns:z="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><z:rPr><z:i/></z:rPr><z:t>X</z:t></w:r></w:p></w:t></w:r></w:hyperlink></w:p>{DOC_CLOSE}"#
            ),
            format!(
                r#"{DOC_OPEN}<w:p><w:r><w:rPr><w:b/></w:rPr><w:t><w:r xmlns:z="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><z:rPr><z:i/></z:rPr><z:t>X</z:t></w:r></w:t></w:r></w:p>{DOC_CLOSE}"#
            ),
        ] {
            let out = normalize_xml(case.as_bytes()).expect("should normalize case");
            let _ = parse_strict_ns(&out);
            let out_str = String::from_utf8_lossy(&out);
            assert!(!out_str.contains("<w:b/>"), "outer bold must not duplicate explicit inner rPr: {out_str}");
        }

        // Inner run without rPr still inherits outer bold even with a run-local alias.
        let inherit_input = format!(
            r#"{DOC_OPEN}<w:p><w:r><w:rPr><w:b/></w:rPr><w:t><w:p><w:r xmlns:z="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><z:t>X</z:t></w:r></w:p></w:t></w:r></w:p>{DOC_CLOSE}"#
        );
        let inherit_out = normalize_xml(inherit_input.as_bytes()).expect("should normalize inherit case");
        let _ = parse_strict_ns(&inherit_out);
        assert!(String::from_utf8_lossy(&inherit_out).contains("<w:b/>"));
    }

    #[test]
    fn output_budget_aborts_on_large_rpr_or_ppr_amplification() {
        // Node budget exhaustion: 500-element rPr x 600 inline pieces > MAX_ADDED_NODES (250,000).
        let big_rpr = format!("<w:rPr>{}</w:rPr>", "<w:b/>".repeat(500));
        let many_pieces = "x<w:tab/>".repeat(600);
        let node_bomb = format!("{DOC_OPEN}<w:p><w:r>{big_rpr}<w:t>{many_pieces}</w:t></w:r></w:p>{DOC_CLOSE}");
        assert!(normalize_xml(node_bomb.as_bytes()).is_none(), "node budget must abort rPr amplification");

        // Byte budget exhaustion: 40 KiB rPr attribute x 500 pieces > MAX_ADDED_BYTES (16 MiB).
        let long_val = "A".repeat(40 * 1024);
        let wide_rpr = format!(r#"<w:rPr><w:rStyle w:val="{long_val}"/></w:rPr>"#);
        let byte_bomb = format!("{DOC_OPEN}<w:p><w:r>{wide_rpr}<w:t>{}</w:t></w:r></w:p>{DOC_CLOSE}", "x<w:tab/>".repeat(500));
        assert!(normalize_xml(byte_bomb.as_bytes()).is_none(), "byte budget must abort rPr amplification");

        // Inherited pPr amplification across many lifted paragraphs also aborts cleanly.
        let big_ppr = format!("<w:pPr>{}</w:pPr>", "<w:keepNext/>".repeat(500));
        let many_paras = "<w:p><w:r><w:t>P</w:t></w:r></w:p>".repeat(600);
        let ppr_bomb = format!("{DOC_OPEN}<w:p>{big_ppr}<w:r><w:t>{many_paras}</w:t></w:r></w:p>{DOC_CLOSE}");
        assert!(normalize_xml(ppr_bomb.as_bytes()).is_none(), "node budget must abort pPr amplification");
    }
}
