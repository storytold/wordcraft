//! Recovery for Word-tolerated schema-invalid markup where WordprocessingML elements
//! (such as `<w:p>`) are nested inside `<w:t>` or `<w:delText>`.
//!
//! `craft-docx` reads `<w:t>` / `<w:delText>` with direct-text extraction only, which drops
//! any nested element children. Microsoft Word tolerates this wrapped shape and surfaces the
//! nested content. Before delegating to `craft-docx`, we pre-scan XML parts for elements
//! nested inside text tags and, only when found, normalize the XML tree into schema-valid
//! WordprocessingML structure.

use std::collections::{HashMap, HashSet, VecDeque};
use std::rc::Rc;

use base64::Engine as _;
use craft_xml::{DECL_STANDALONE, Doctype, El, Limits, Names, Node, Options, UnknownEntity, Writer, is_name, is_xml_char};
use craft_zip::{Archive, Compression, Limits as ZipLimits, Writer as ZipWriter};
use zeroize::{Zeroize, Zeroizing};

const W_NS: &str = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";
const W_NS_STRICT: &str = "http://purl.oclc.org/ooxml/wordprocessingml/main";
const MC_NS: &str = "http://schemas.openxmlformats.org/markup-compatibility/2006";
const PKG_NS: &str = "http://schemas.microsoft.com/office/2006/xmlPackage";

/// Package limits matching `craft-docx`.
const MAX_ENTRIES: u64 = 20_000;
pub(crate) const MAX_PART: u64 = 256 * 1024 * 1024;
const MAX_TOTAL: u64 = 512 * 1024 * 1024;
const MAX_DEPTH: usize = 256;
const MAX_ATTRS: usize = 1024;
/// Maximum elements in a single parsed XML story part (`craft_docx::xml::MAX_ELEMENTS`).
const MAX_ELEMENTS: usize = 8_000_000;
/// Maximum elements in a single Flat OPC `<pkg:part>` child (`craft_docx::flat::MAX_PART_ELEMENTS`).
const MAX_FLAT_PART_ELEMENTS: usize = 2 + MAX_ELEMENTS;
/// Maximum total attributes across a single parsed XML story part.
///
/// In `craft-xml`, `Builder::event` counts every attribute retained on `Event::Start`: all
/// attributes (including `xmlns` declarations) when `ns_decls` is `true` (`Limits::DEFAULT`
/// and `parse_options_for_limit`, cap `4_000_000`), and non-`xmlns` attributes only when
/// `ns_decls` is `false` (`craft-docx`'s `Options::canonical`, cap `2 * MAX_ELEMENTS = 16_000_000`).
/// Bounding all attributes (plus hoisted Flat OPC `xmlns` declarations) by `4_000_000` guarantees
/// repaired output stays within both limits.
const MAX_ATTRS_TOTAL: usize = 4_000_000;

/// Namespace URIs whose `mc:Choice/@Requires` prefixes `craft-docx` understands.
/// Mirrors `KNOWN` in `craft_docx::read::story::children_of_choice` plus `xml::requirement_prefix`.
const KNOWN_MC_REQUIRES_URIS: &[&str] = &[
    "http://schemas.microsoft.com/office/word/2010/wordprocessingShape",
    "http://schemas.microsoft.com/office/word/2010/wordprocessingGroup",
    "http://schemas.microsoft.com/office/word/2010/wordprocessingCanvas",
    "http://schemas.microsoft.com/office/word/2010/wordprocessingInk",
    "http://schemas.microsoft.com/office/word/2010/wordml",
    "http://schemas.microsoft.com/office/word/2012/wordml",
    "http://schemas.microsoft.com/office/word/2010/wordprocessingDrawing",
    "http://schemas.microsoft.com/office/drawing/2010/main",
    "http://schemas.microsoft.com/office/word/2015/wordml/symex",
    "http://schemas.microsoft.com/office/word/2016/wordml/cid",
    "http://schemas.microsoft.com/office/word/2018/wordml",
    "http://schemas.microsoft.com/office/word/2018/wordml/cex",
    "http://schemas.microsoft.com/office/word/2020/wordml/sdtdatahash",
    "urn:schemas-microsoft-com:vml",
    "http://schemas.openxmlformats.org/officeDocument/2006/math",
    "http://purl.oclc.org/ooxml/officeDocument/math",
];

/// Combined package and normalization limits for ZIP repair.
#[derive(Clone, Copy)]
struct PackageLimits {
    max_entries: u64,
    max_part: u64,
    max_total: u64,
    max_added_nodes: usize,
    max_added_bytes: usize,
    max_attrs_total: usize,
    max_part_elements: usize,
}

impl PackageLimits {
    const DEFAULT: Self = Self {
        max_entries: MAX_ENTRIES,
        max_part: MAX_PART,
        max_total: MAX_TOTAL,
        max_added_nodes: MAX_ADDED_NODES,
        max_added_bytes: MAX_ADDED_BYTES,
        max_attrs_total: MAX_ATTRS_TOTAL,
        max_part_elements: MAX_FLAT_PART_ELEMENTS,
    };
}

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
    fn with_budget(budget: Budget) -> Self {
        Self { ns: NsScope::default(), budget, changed: false }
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

fn is_w_text_leaf(ns: &NsScope, el: &El) -> bool {
    matches!(ns.w_local(&el.name), Some("t" | "delText")) && !has_element_child(el)
}

fn fallback_text_len(ns: &mut NsScope, el: &El) -> Option<usize> {
    fn walk(ns: &mut NsScope, el: &El, depth: usize, acc: &mut usize) -> bool {
        if depth > MAX_DEPTH {
            return false;
        }
        if ns.mc_local_el(el) == Some("AlternateContent") {
            let Some(branch) = select_mc_branch(ns, el) else {
                return true;
            };
            ns.push(el);
            let ok = walk(ns, branch, depth + 1, acc);
            ns.pop();
            return ok;
        }
        ns.push(el);
        let keep_blank = ns.preserve_space() || is_w_text_leaf(ns, el);
        let mut i = 0usize;
        while let Some(n) = el.children.get(i) {
            match n {
                Node::El(c) => {
                    if !walk(ns, c, depth + 1, acc) {
                        ns.pop();
                        return false;
                    }
                    i += 1;
                }
                Node::Pi { .. } | Node::Comment(_) => {
                    i += 1;
                }
                Node::Text(_) | Node::CData(_) => {
                    let mut run_len = 0usize;
                    let mut has_non_blank = false;
                    while let Some(item) = el.children.get(i) {
                        match item {
                            Node::Text(s) | Node::CData(s) => {
                                run_len = run_len.saturating_add(s.len());
                                if !has_non_blank && !is_xml_blank(s) {
                                    has_non_blank = true;
                                }
                                i += 1;
                            }
                            Node::Pi { .. } | Node::Comment(_) => i += 1,
                            Node::El(_) => break,
                        }
                    }
                    if run_len > 0 && (keep_blank || has_non_blank) {
                        *acc = acc.saturating_add(run_len);
                    }
                }
            }
        }
        ns.pop();
        true
    }
    let mut acc = 0usize;
    walk(ns, el, 0, &mut acc).then_some(acc)
}

fn collect_fallback_text(ns: &mut NsScope, el: &El) -> String {
    fn walk(ns: &mut NsScope, el: &El, depth: usize, out: &mut String) {
        if depth > MAX_DEPTH {
            return;
        }
        if ns.mc_local_el(el) == Some("AlternateContent") {
            let Some(branch) = select_mc_branch(ns, el) else {
                return;
            };
            ns.push(el);
            walk(ns, branch, depth + 1, out);
            ns.pop();
            return;
        }
        ns.push(el);
        let keep_blank = ns.preserve_space() || is_w_text_leaf(ns, el);
        let mut i = 0usize;
        while let Some(n) = el.children.get(i) {
            match n {
                Node::El(c) => {
                    walk(ns, c, depth + 1, out);
                    i += 1;
                }
                Node::Pi { .. } | Node::Comment(_) => {
                    i += 1;
                }
                Node::Text(_) | Node::CData(_) => {
                    let start = i;
                    let mut has_non_blank = false;
                    while let Some(item) = el.children.get(i) {
                        match item {
                            Node::Text(s) | Node::CData(s) => {
                                if !has_non_blank && !is_xml_blank(s) {
                                    has_non_blank = true;
                                }
                                i += 1;
                            }
                            Node::Pi { .. } | Node::Comment(_) => i += 1,
                            Node::El(_) => break,
                        }
                    }
                    if keep_blank || has_non_blank {
                        for item in el.children.get(start..i).unwrap_or_default() {
                            if let Node::Text(s) | Node::CData(s) = item {
                                out.push_str(s);
                            }
                        }
                    }
                }
            }
        }
        ns.pop();
    }
    let mut out = String::new();
    walk(ns, el, 0, &mut out);
    out
}

/// Owned byte buffer that zeroizes itself on drop when holding decrypted plaintext.
struct MaybeWipe {
    bytes: Vec<u8>,
    wipe: bool,
    #[cfg(test)]
    observer: Option<WipeObserver>,
}

impl MaybeWipe {
    fn new(bytes: Vec<u8>, wipe: bool) -> Self {
        Self {
            bytes,
            wipe,
            #[cfg(test)]
            observer: None,
        }
    }

    #[cfg(test)]
    fn with_observer(bytes: Vec<u8>, wipe: bool, observer: Option<WipeObserver>) -> Self {
        Self { bytes, wipe, observer }
    }

    fn into_unwiped(mut self) -> Vec<u8> {
        debug_assert!(!self.wipe);
        std::mem::take(&mut self.bytes)
    }

    fn grow_for(&mut self, required: usize) -> bool {
        if required <= self.bytes.capacity() {
            return true;
        }
        if !self.wipe {
            let extra = required.saturating_sub(self.bytes.len());
            return self.bytes.try_reserve(extra).is_ok();
        }
        let new_cap = self.bytes.capacity().saturating_mul(2).max(required).max(64);
        let mut next = Vec::new();
        if next.try_reserve_exact(new_cap).is_err() && next.try_reserve_exact(required).is_err() {
            return false;
        }
        next.extend_from_slice(&self.bytes);
        let mut old = std::mem::replace(&mut self.bytes, next);
        if old.capacity() > 0 {
            #[cfg(test)]
            if let Some(obs) = &self.observer {
                obs(WipePhase::BeforeGrow, &old);
            }
            wipe_vec_bytes(&mut old);
            #[cfg(test)]
            if let Some(obs) = &self.observer {
                obs(WipePhase::AfterGrow, &old);
            }
            old.clear();
        }
        true
    }

    fn push_bytes(&mut self, slice: &[u8]) -> bool {
        let Some(required) = self.bytes.len().checked_add(slice.len()) else {
            return false;
        };
        if !self.grow_for(required) {
            return false;
        }
        self.bytes.extend_from_slice(slice);
        true
    }

    fn push_str(&mut self, s: &str) -> bool {
        self.push_bytes(s.as_bytes())
    }

    fn push_byte(&mut self, b: u8) -> bool {
        let Some(required) = self.bytes.len().checked_add(1) else {
            return false;
        };
        if !self.grow_for(required) {
            return false;
        }
        self.bytes.push(b);
        true
    }

    fn push_char(&mut self, c: char) -> bool {
        let mut buf = [0u8; 4];
        self.push_bytes(c.encode_utf8(&mut buf).as_bytes())
    }

    fn pop_byte(&mut self) {
        let _ = self.bytes.pop();
    }
}

fn write_xml_esc(out: &mut MaybeWipe, s: &str) -> bool {
    if s.bytes().all(|b| matches!(b, b'\t' | b'\n' | 0x20..=0x7E) && !matches!(b, b'&' | b'<' | b'>')) {
        return out.push_str(s);
    }
    for c in s.chars() {
        let ok = match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '\r' => out.push_str("&#13;"),
            c if is_xml_char(c) => out.push_char(c),
            _ => true,
        };
        if !ok {
            return false;
        }
    }
    true
}

fn write_xml_esc_attr(out: &mut MaybeWipe, s: &str) -> bool {
    if s.bytes().all(|b| matches!(b, 0x20..=0x7E) && !matches!(b, b'&' | b'<' | b'>' | b'"')) {
        return out.push_str(s);
    }
    for c in s.chars() {
        let ok = match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\t' => out.push_str("&#9;"),
            '\n' => out.push_str("&#10;"),
            '\r' => out.push_str("&#13;"),
            c if is_xml_char(c) => out.push_char(c),
            _ => true,
        };
        if !ok {
            return false;
        }
    }
    true
}

fn write_xml_cdata(out: &mut MaybeWipe, text: &str) -> bool {
    if !out.push_str("<![CDATA[") {
        return false;
    }
    for (i, part) in text.split("]]>").enumerate() {
        if i > 0 && !out.push_str("]]]]><![CDATA[>") {
            return false;
        }
        for c in part.chars().filter(|&c| is_xml_char(c)) {
            if !out.push_char(c) {
                return false;
            }
        }
    }
    out.push_str("]]>")
}

fn write_xml_pi(out: &mut MaybeWipe, target: &str, data: &str) -> bool {
    if !is_name(target) || target.eq_ignore_ascii_case("xml") || data.contains("?>") {
        return true;
    }
    if !out.push_str("<?") || !out.push_str(target) {
        return false;
    }
    if !data.is_empty() {
        if !out.push_byte(b' ') {
            return false;
        }
        for c in data.chars().filter(|&c| is_xml_char(c)) {
            if !out.push_char(c) {
                return false;
            }
        }
    }
    out.push_str("?>")
}

fn write_xml_comment(out: &mut MaybeWipe, c: &str) -> bool {
    if c.contains("--") || c.ends_with('-') {
        return true;
    }
    if !out.push_str("<!--") {
        return false;
    }
    for ch in c.chars().filter(|&ch| is_xml_char(ch)) {
        if !out.push_char(ch) {
            return false;
        }
    }
    out.push_str("-->")
}

fn enter_xml_el<'a>(e: &'a El, out: &mut MaybeWipe, stack: &mut Vec<(&'a El, usize, usize)>) -> bool {
    if !is_name(&e.name) {
        return true;
    }
    if !out.push_byte(b'<') || !out.push_str(&e.name) {
        return false;
    }
    for (k, v) in e.attrs.iter().filter(|(k, _)| is_name(k)) {
        if !out.push_byte(b' ') || !out.push_str(k) || !out.push_str("=\"") || !write_xml_esc_attr(out, v) || !out.push_byte(b'"') {
            return false;
        }
    }
    if e.children.is_empty() {
        return out.push_str("/>");
    }
    if !out.push_byte(b'>') {
        return false;
    }
    stack.push((e, 0, out.bytes.len()));
    true
}

/// Serialize `root` with `DECL_STANDALONE` directly into a [`MaybeWipe`] buffer, matching
/// `craft_xml::Writer::document` + `Writer::tree` byte-for-byte while wiping every superseded
/// heap allocation on buffer growth when `wipe` is `true`.
fn serialize_document_maybe_wipe(root: &El, wipe: bool, #[cfg(test)] observer: Option<WipeObserver>) -> Option<MaybeWipe> {
    #[cfg(test)]
    let mut out = MaybeWipe::with_observer(Vec::new(), wipe, observer);
    #[cfg(not(test))]
    let mut out = MaybeWipe::new(Vec::new(), wipe);

    if !out.push_str(DECL_STANDALONE) {
        return None;
    }
    let mut stack: Vec<(&El, usize, usize)> = Vec::new();
    if !enter_xml_el(root, &mut out, &mut stack) {
        return None;
    }
    while let Some((e, next_idx, _)) = stack.last_mut() {
        if let Some(child) = e.children.get(*next_idx) {
            *next_idx += 1;
            let ok = match child {
                Node::El(c) => enter_xml_el(c, &mut out, &mut stack),
                Node::Text(t) => write_xml_esc(&mut out, t),
                Node::CData(t) => write_xml_cdata(&mut out, t),
                Node::Pi { target, data } => write_xml_pi(&mut out, target, data),
                Node::Comment(c) => write_xml_comment(&mut out, c),
            };
            if !ok {
                return None;
            }
        } else {
            let (e, _, content_start) = stack.pop()?;
            if content_start == out.bytes.len() {
                out.pop_byte();
                if !out.push_str("/>") {
                    return None;
                }
            } else if !out.push_str("</") || !out.push_str(&e.name) || !out.push_byte(b'>') {
                return None;
            }
        }
    }
    Some(out)
}

impl Drop for MaybeWipe {
    fn drop(&mut self) {
        if self.wipe {
            #[cfg(test)]
            if let Some(obs) = &self.observer {
                obs(WipePhase::BeforeDrop, &self.bytes);
            }
            wipe_vec_bytes(&mut self.bytes);
            #[cfg(test)]
            if let Some(obs) = &self.observer {
                obs(WipePhase::AfterDrop, &self.bytes);
            }
            self.bytes.clear();
        }
    }
}

#[cfg(test)]
#[derive(Clone, Copy, PartialEq, Eq)]
enum WipePhase {
    BeforeGrow,
    AfterGrow,
    BeforeDrop,
    AfterDrop,
}

#[cfg(test)]
type WipeObserver = Rc<dyn Fn(WipePhase, &[u8])>;

#[cfg(test)]
type ParseInputObserver = Rc<dyn Fn(&[u8])>;

#[cfg(test)]
#[derive(Default, Clone)]
struct NormalizeObservers {
    input_wipe: Option<WipeObserver>,
    parse_input: Option<ParseInputObserver>,
    output_wipe: Option<WipeObserver>,
}

fn wipe_vec_bytes(buf: &mut Vec<u8>) {
    buf.spare_capacity_mut().zeroize();
    buf.as_mut_slice().zeroize();
}

fn raw_max_input(max_part: u64) -> usize {
    usize::try_from(max_part).unwrap_or(usize::MAX).min(MAX_PART as usize)
}

/// Upper bound on UTF-8 bytes produced by `craft_xml::to_utf8` from a raw input of at most
/// `max_raw` bytes: each 2-byte UTF-16 code unit expands to at most 3 UTF-8 bytes (1.5x).
fn max_decoded_utf8_len(max_raw: usize) -> usize {
    max_raw.saturating_add(max_raw / 2)
}

/// True when `craft_xml::to_utf8(bytes)` would strip a UTF-8 BOM or transcode as UTF-16
/// instead of returning `Cow::Borrowed(bytes)` unchanged.
///
/// For `Utf8Xml::Owned` (valid UTF-8 already decoded from UTF-16), such a leading sequence only
/// occurs on invalid XML (a second BOM U+FEFF or a NUL byte in the first four bytes). Rejecting
/// it before calling `Options::parse` preserves single-pass encoding detection and guarantees
/// `craft_xml::to_utf8` inside the parser returns `Cow::Borrowed` without allocating.
fn has_reencoded_to_utf8_prefix(bytes: &[u8]) -> bool {
    matches!(bytes, [0xEF, 0xBB, 0xBF, ..] | [0xFF, 0xFE, ..] | [0xFE, 0xFF, ..])
        || matches!(bytes, [a, 0, b, 0, ..] | [0, a, 0, b, ..] if *a != 0 && *b != 0)
}

/// UTF-8 view of raw XML bytes that keeps any UTF-16 transcoding allocation inside [`MaybeWipe`]
/// across both scanning and parsing while preserving the zero-copy borrowed UTF-8 fast path.
enum Utf8Xml<'a> {
    /// `craft_xml::to_utf8(raw)` returned `Cow::Borrowed(scan)`: `raw` is passed directly to
    /// `Options::parse` (preserving raw length, encoding/BOM detection, and zero-copy borrowing),
    /// while `scan` is the BOM-stripped slice for the byte pre-scan.
    Borrowed { raw: &'a [u8], scan: &'a [u8] },
    /// `craft_xml::to_utf8(raw)` transcoded UTF-16 into an owned UTF-8 buffer kept in
    /// [`MaybeWipe`] so it is zeroized on drop on success, parse error, validation failure, and
    /// budget/size fallback paths.
    Owned { raw_len: usize, buf: MaybeWipe },
}

impl<'a> Utf8Xml<'a> {
    fn from_raw(raw: &'a [u8], wipe: bool, #[cfg(test)] observer: Option<WipeObserver>) -> Self {
        match craft_xml::to_utf8(raw) {
            std::borrow::Cow::Borrowed(scan) => Self::Borrowed { raw, scan },
            std::borrow::Cow::Owned(v) => {
                #[cfg(test)]
                let buf = MaybeWipe::with_observer(v, wipe, observer);
                #[cfg(not(test))]
                let buf = MaybeWipe::new(v, wipe);
                Self::Owned { raw_len: raw.len(), buf }
            }
        }
    }

    fn from_raw_bounded(raw: &'a [u8], max_part: u64, wipe: bool, #[cfg(test)] observer: Option<WipeObserver>) -> Option<Self> {
        let max_raw = raw_max_input(max_part);
        if raw.len() as u64 > max_part || raw.len() > max_raw {
            return None;
        }
        Some(Self::from_raw(
            raw,
            wipe,
            #[cfg(test)]
            observer,
        ))
    }

    fn raw_len(&self) -> usize {
        match self {
            Self::Borrowed { raw, .. } => raw.len(),
            Self::Owned { raw_len, .. } => *raw_len,
        }
    }

    fn scan_bytes(&self) -> &[u8] {
        match self {
            Self::Borrowed { scan, .. } => scan,
            Self::Owned { buf, .. } => &buf.bytes,
        }
    }

    fn parse_bytes(&self) -> Option<&[u8]> {
        match self {
            Self::Borrowed { raw, .. } => Some(raw),
            Self::Owned { buf, .. } => (!has_reencoded_to_utf8_prefix(&buf.bytes)).then_some(&buf.bytes),
        }
    }

    fn is_owned(&self) -> bool {
        matches!(self, Self::Owned { .. })
    }
}

fn parse_utf8_xml(
    utf8: &Utf8Xml<'_>,
    mut opts: Options<'static>,
    #[cfg(test)] parse_observer: Option<&ParseInputObserver>,
) -> Result<El, craft_xml::Error> {
    if utf8.raw_len() > opts.limits.max_input {
        return Err(craft_xml::Error::TooLarge(opts.limits.max_input));
    }
    let Some(bytes) = utf8.parse_bytes() else {
        return Err(craft_xml::Error::Syntax { at: 0, msg: "invalid leading bytes after UTF-16 transcoding".into() });
    };
    if utf8.is_owned() {
        opts.limits.max_input = max_decoded_utf8_len(opts.limits.max_input);
    }
    debug_assert!(matches!(craft_xml::to_utf8(bytes), std::borrow::Cow::Borrowed(_)));
    #[cfg(test)]
    if let Some(obs) = parse_observer {
        obs(bytes);
    }
    opts.parse(bytes)
}

/// Seekable in-memory byte sink that zeroizes its buffer on drop and wipes superseded
/// allocations before releasing them on buffer growth (including partial ZIP output when
/// encrypted package repair aborts or falls back to the original decrypted bytes).
struct ZeroizingCursor {
    inner: std::io::Cursor<Vec<u8>>,
    #[cfg(test)]
    observer: Option<WipeObserver>,
}

impl ZeroizingCursor {
    fn new() -> Self {
        Self {
            inner: std::io::Cursor::new(Vec::new()),
            #[cfg(test)]
            observer: None,
        }
    }

    #[cfg(test)]
    fn with_observer(observer: WipeObserver) -> Self {
        Self { inner: std::io::Cursor::new(Vec::new()), observer: Some(observer) }
    }

    #[cfg(test)]
    fn notify(&self, phase: WipePhase, bytes: &[u8]) {
        if let Some(obs) = &self.observer {
            obs(phase, bytes);
        }
    }

    fn grow_for(&mut self, required: usize) -> std::io::Result<()> {
        let vec = self.inner.get_mut();
        if required <= vec.capacity() {
            return Ok(());
        }
        let new_cap = vec.capacity().saturating_mul(2).max(required).max(64);
        let mut next = Vec::new();
        if next.try_reserve_exact(new_cap).is_err() {
            next.try_reserve_exact(required)
                .map_err(|_| std::io::Error::new(std::io::ErrorKind::OutOfMemory, "encrypted ZIP buffer allocation failed"))?;
        }
        next.extend_from_slice(vec);
        let mut old = std::mem::replace(vec, next);
        if old.capacity() > 0 {
            #[cfg(test)]
            self.notify(WipePhase::BeforeGrow, &old);
            wipe_vec_bytes(&mut old);
            #[cfg(test)]
            self.notify(WipePhase::AfterGrow, &old);
            old.clear();
        }
        Ok(())
    }

    fn wipe(&mut self) {
        let buf = self.inner.get_mut();
        if buf.capacity() > 0 {
            #[cfg(test)]
            if let Some(obs) = &self.observer {
                obs(WipePhase::BeforeDrop, buf);
            }
            wipe_vec_bytes(buf);
            #[cfg(test)]
            if let Some(obs) = &self.observer {
                obs(WipePhase::AfterDrop, buf);
            }
            buf.clear();
        }
    }

    fn into_zeroizing(mut self) -> Zeroizing<Vec<u8>> {
        Zeroizing::new(std::mem::take(self.inner.get_mut()))
    }
}

impl std::io::Write for ZeroizingCursor {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let pos =
            usize::try_from(self.inner.position()).map_err(|_| std::io::Error::new(std::io::ErrorKind::InvalidInput, "cursor position overflow"))?;
        let end = pos.checked_add(buf.len()).ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidInput, "cursor write overflow"))?;
        self.grow_for(end)?;
        self.inner.write(buf)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.inner.flush()
    }
}

impl std::io::Seek for ZeroizingCursor {
    fn seek(&mut self, pos: std::io::SeekFrom) -> std::io::Result<u64> {
        self.inner.seek(pos)
    }
}

impl Drop for ZeroizingCursor {
    fn drop(&mut self) {
        self.wipe();
    }
}

/// Normalize a `.docx` ZIP package if any XML story part has WordprocessingML elements nested
/// inside `<w:t>` or `<w:delText>`. Returns `None` when nothing needed normalization (or if
/// the archive cannot be safely rewritten), letting `craft-docx` read the original bytes.
pub(crate) fn normalize_package(bytes: &[u8]) -> Option<Vec<u8>> {
    normalize_package_with_limits(bytes, PackageLimits::DEFAULT)
}

/// Same as [`normalize_package`], wrapping the resulting plaintext package in [`Zeroizing`] and
/// wiping intermediate decrypted part buffers and in-progress ZIP output on drop (including error
/// and budget-exhaustion paths).
pub(crate) fn normalize_package_encrypted(bytes: &[u8]) -> Option<Zeroizing<Vec<u8>>> {
    normalize_package_encrypted_with_limits(bytes, PackageLimits::DEFAULT)
}

fn normalize_package_with_limits(bytes: &[u8], pkg_limits: PackageLimits) -> Option<Vec<u8>> {
    normalize_package_into(bytes, false, pkg_limits, ZipWriter::new).map(std::io::Cursor::into_inner)
}

fn normalize_package_encrypted_with_limits(bytes: &[u8], pkg_limits: PackageLimits) -> Option<Zeroizing<Vec<u8>>> {
    normalize_package_into(bytes, true, pkg_limits, || ZipWriter::to_writer(ZeroizingCursor::new())).map(ZeroizingCursor::into_zeroizing)
}

fn normalize_package_into<W: std::io::Write + std::io::Seek>(
    bytes: &[u8],
    wipe: bool,
    pkg_limits: PackageLimits,
    make_writer: impl FnOnce() -> ZipWriter<W>,
) -> Option<W> {
    normalize_package_into_inner(
        bytes,
        wipe,
        pkg_limits,
        make_writer,
        #[cfg(test)]
        &NormalizeObservers::default(),
    )
}

fn normalize_package_into_inner<W: std::io::Write + std::io::Seek>(
    bytes: &[u8],
    wipe: bool,
    pkg_limits: PackageLimits,
    make_writer: impl FnOnce() -> ZipWriter<W>,
    #[cfg(test)] observers: &NormalizeObservers,
) -> Option<W> {
    let zip_limits = ZipLimits { max_entries: pkg_limits.max_entries, max_total_bytes: pkg_limits.max_total };
    let mut scan = Archive::open(bytes, zip_limits).ok()?;
    if scan.has_duplicate_names() {
        return None;
    }

    let mut by_lower: HashMap<String, usize> = HashMap::new();
    for i in 0..scan.len() {
        if scan.entry_is_dir(i).ok()? == Some(true) {
            continue;
        }
        let Some(name) = scan.virtual_entry_name(i).ok()? else {
            continue;
        };
        let norm = normalize_opc_path(&name).to_ascii_lowercase();
        if !norm.is_empty() {
            by_lower.entry(norm).or_insert(i);
        }
    }

    let story_parts = select_zip_story_parts_inner(
        &mut scan,
        &by_lower,
        wipe,
        pkg_limits.max_part,
        #[cfg(test)]
        observers,
    );
    // Pass 1: find candidate story parts without retaining any replacement buffers in memory.
    let mut candidates: HashSet<usize> = HashSet::new();
    for key in &story_parts {
        let Some(&i) = by_lower.get(key) else {
            continue;
        };
        let Ok(Some(raw)) = scan.read_virtual_index(i, pkg_limits.max_part) else {
            continue;
        };
        let data = MaybeWipe::new(raw, wipe);
        if might_have_element_inside_text_tag_wipe_inner(
            &data.bytes,
            wipe,
            #[cfg(test)]
            observers.input_wipe.clone(),
        ) {
            candidates.insert(i);
        }
    }

    if candidates.is_empty() {
        return None;
    }

    // Pass 2: stream entries one at a time with a single package-wide repair budget and exact
    // uncompressed byte accounting against the reader's per-part and total limits.
    let mut src = Archive::open(bytes, zip_limits).ok()?;
    let mut dst = make_writer();
    let mut budget = Budget::new(pkg_limits.max_added_nodes, pkg_limits.max_added_bytes);
    let mut written_total: u64 = 0;
    let mut any_changed = false;

    for i in 0..src.len() {
        if src.entry_is_dir(i).ok()? == Some(true) {
            continue;
        }
        let name = src.virtual_entry_name(i).ok()??;
        let remaining = pkg_limits.max_total.checked_sub(written_total)?;
        if candidates.contains(&i) {
            let data = MaybeWipe::new(src.read_virtual_index(i, pkg_limits.max_part).ok()??, wipe);
            if let Some(fixed) = normalize_xml_into_budget_inner(
                &data.bytes,
                &mut budget,
                pkg_limits.max_part,
                pkg_limits.max_attrs_total,
                wipe,
                #[cfg(test)]
                observers,
            ) {
                let len = fixed.bytes.len() as u64;
                if len > pkg_limits.max_part || len > remaining {
                    return None;
                }
                written_total = written_total.checked_add(len)?;
                dst.add(&name, &fixed.bytes, Compression::Deflated).ok()?;
                any_changed = true;
            } else {
                if budget.exhausted {
                    return None;
                }
                let len = data.bytes.len() as u64;
                if len > pkg_limits.max_part || len > remaining {
                    return None;
                }
                written_total = written_total.checked_add(len)?;
                let comp = if src.is_stored(&name) == Some(true) { Compression::Stored } else { Compression::Deflated };
                dst.add(&name, &data.bytes, comp).ok()?;
            }
        } else {
            let room = pkg_limits.max_part.min(remaining);
            let data = MaybeWipe::new(src.read_virtual_index(i, room).ok()??, wipe);
            let len = data.bytes.len() as u64;
            if len > pkg_limits.max_part || len > remaining {
                return None;
            }
            written_total = written_total.checked_add(len)?;
            let comp = if src.is_stored(&name) == Some(true) { Compression::Stored } else { Compression::Deflated };
            dst.add(&name, &data.bytes, comp).ok()?;
        }
    }
    if !any_changed || budget.exhausted {
        return None;
    }
    dst.finish_into().ok()
}

fn parse_options_for_limit(max_part: u64, max_attrs_total: usize) -> Options<'static> {
    Options {
        limits: Limits {
            max_input: raw_max_input(max_part),
            max_depth: MAX_DEPTH,
            max_nodes: 2_000_000,
            max_elements: 8_000_000,
            max_attrs: MAX_ATTRS,
            max_attrs_total,
        },
        names: Names::AsWritten,
        ns_decls: true,
        strict: true,
        strict_end_tags: true,
        unknown_entity: UnknownEntity::Error,
        doctype: Doctype::RejectInternalSubset,
        cdata: true,
        pis: true,
        comments: true,
        drop_blank_text: false,
        split_depth: 2,
    }
}

/// Normalize a single WordprocessingML XML story part if any WordprocessingML `<w:t>` or
/// `<w:delText>` contains element children.
/// Returns `None` when nothing changed, when the XML is malformed, when the output budget is
/// exceeded, or if namespace validity cannot be guaranteed (so `craft-docx` still reads or
/// reports errors on the original bytes).
#[cfg(test)]
pub(crate) fn normalize_xml(bytes: &[u8]) -> Option<Vec<u8>> {
    let mut budget = Budget::new(MAX_ADDED_NODES, MAX_ADDED_BYTES);
    normalize_xml_into_budget(bytes, &mut budget, MAX_PART, MAX_ATTRS_TOTAL)
}

fn normalize_xml_into_budget(bytes: &[u8], budget: &mut Budget, max_part: u64, max_attrs_total: usize) -> Option<Vec<u8>> {
    normalize_xml_into_budget_inner(
        bytes,
        budget,
        max_part,
        max_attrs_total,
        false,
        #[cfg(test)]
        &NormalizeObservers::default(),
    )
    .map(MaybeWipe::into_unwiped)
}

fn normalize_xml_into_budget_inner(
    bytes: &[u8],
    budget: &mut Budget,
    max_part: u64,
    max_attrs_total: usize,
    wipe: bool,
    #[cfg(test)] observers: &NormalizeObservers,
) -> Option<MaybeWipe> {
    if budget.exhausted {
        return None;
    }
    let mut root = {
        let utf8 = Utf8Xml::from_raw_bounded(
            bytes,
            max_part,
            wipe,
            #[cfg(test)]
            observers.input_wipe.clone(),
        )?;
        if !might_have_element_inside_text_tag_utf8(utf8.scan_bytes()) {
            return None;
        }
        parse_utf8_xml(
            &utf8,
            parse_options_for_limit(max_part, max_attrs_total),
            #[cfg(test)]
            observers.parse_input.as_ref(),
        )
        .ok()?
    };
    let shared = std::mem::replace(budget, Budget::new(0, 0));
    let mut ctx = NormCtx::with_budget(shared);
    normalize_el(&mut root, &mut ctx, false, 0);
    *budget = ctx.budget;
    if budget.exhausted || !ctx.changed || !is_tree_ns_well_formed_with_limit(&root, max_attrs_total) {
        return None;
    }
    let Some(out) = serialize_document_maybe_wipe(
        &root,
        wipe,
        #[cfg(test)]
        observers.output_wipe.clone(),
    ) else {
        budget.fail();
        return None;
    };
    if out.bytes.len() as u64 > max_part {
        budget.fail();
        return None;
    }
    Some(out)
}

fn flat_opc_scan_options() -> Options<'static> {
    Options {
        limits: Limits {
            max_input: MAX_PART as usize,
            // Match `craft_docx::flat::MAX_NESTING` (package/part/xmlData + MAX_DEPTH + 1).
            max_depth: MAX_DEPTH + 4,
            max_nodes: 2_000_000,
            max_elements: 8_000_000,
            max_attrs: MAX_ATTRS,
            max_attrs_total: MAX_ATTRS_TOTAL,
        },
        names: Names::AsWritten,
        ns_decls: true,
        strict: false,
        strict_end_tags: true,
        unknown_entity: UnknownEntity::Drop,
        doctype: Doctype::RejectInternalSubset,
        cdata: false,
        pis: false,
        comments: false,
        drop_blank_text: false,
        split_depth: 2,
    }
}

struct FlatHoistFrameInner {
    decls: Box<[(String, usize)]>,
    total_bytes: usize,
}

/// Cached eligible inherited `xmlns` declarations from one Flat OPC outer start tag
/// (`<pkg:package>`, `<pkg:part>`, or `<pkg:xmlData>`), matching `craft_docx::flat::{ns_decls, with_scope}`.
///
/// Each entry stores `(attr_key, hoisted_bytes)` where `attr_key` is `"xmlns"` or `"xmlns:<prefix>"`
/// and `hoisted_bytes` is the exact serialized byte length of ` {k}="{raw_v}"` measured once from
/// the raw start tag without retaining the URI bytes.
#[derive(Clone, Default)]
struct FlatHoistFrame(Option<Rc<FlatHoistFrameInner>>);

/// Walk each eligible inherited `xmlns` declaration on a Flat OPC outer start tag
/// (`<pkg:package>`, `<pkg:part>`, or `<pkg:xmlData>`), matching `craft_docx::flat::{ns_decls, with_scope}`:
/// filter `xmlns` / `xmlns:*` and `!raw_val.contains(&b'"')` BEFORE applying `.take(256)`, and
/// exclude `xmlns:pkg` after it consumes one of the 256 slots.
fn for_each_hoisted_raw_ns_decl<'a>(raw_tag: &'a [u8], mut f: impl FnMut(&'a [u8], &'a [u8])) {
    let Some(lt) = raw_tag.iter().position(|&b| b == b'<') else {
        return;
    };
    let mut i = lt + 1;
    while let Some(&b) = raw_tag.get(i) {
        if b.is_ascii_whitespace() || b == b'>' || b == b'/' {
            break;
        }
        i += 1;
    }
    let mut taken = 0usize;
    while let Some(&b) = raw_tag.get(i) {
        if b.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        if b == b'>' || b == b'/' {
            break;
        }
        let name_start = i;
        while let Some(&c) = raw_tag.get(i) {
            if c.is_ascii_whitespace() || matches!(c, b'=' | b'>' | b'/') {
                break;
            }
            i += 1;
        }
        let attr_name = raw_tag.get(name_start..i).unwrap_or_default();
        while raw_tag.get(i).is_some_and(u8::is_ascii_whitespace) {
            i += 1;
        }
        if raw_tag.get(i) != Some(&b'=') {
            continue;
        }
        i += 1;
        while raw_tag.get(i).is_some_and(u8::is_ascii_whitespace) {
            i += 1;
        }
        let Some(&q) = raw_tag.get(i).filter(|&&c| c == b'"' || c == b'\'') else {
            while let Some(&c) = raw_tag.get(i) {
                if c.is_ascii_whitespace() || c == b'>' || c == b'/' {
                    break;
                }
                i += 1;
            }
            continue;
        };
        i += 1;
        let val_start = i;
        let Some(val_end) = find_byte(raw_tag, val_start, q) else {
            break;
        };
        let raw_val = raw_tag.get(val_start..val_end).unwrap_or_default();
        i = val_end + 1;
        if !(attr_name == b"xmlns" || attr_name.starts_with(b"xmlns:")) {
            continue;
        }
        if raw_val.contains(&b'"') {
            continue;
        }
        if taken >= 256 {
            break;
        }
        taken += 1;
        if attr_name == b"xmlns:pkg" {
            continue;
        }
        f(attr_name, raw_val);
    }
}

/// Build the exact `NsFrame` that `craft_docx::flat::{ns_decls, with_scope}` hoists from one
/// Flat OPC outer start tag onto an unpacked story part's root element.
fn hoisted_ns_frame_from_raw_tag(raw_tag: &[u8]) -> NsFrame {
    let mut raw_decls: Vec<(&[u8], &[u8])> = Vec::new();
    for_each_hoisted_raw_ns_decl(raw_tag, |k, v| raw_decls.push((k, v)));
    if raw_decls.is_empty() {
        return NsFrame::default();
    }
    // Innermost (last) duplicate key on the same tag wins, matching `with_scope`'s `.rev()`.
    let mut seen: HashSet<&[u8]> = HashSet::with_capacity(raw_decls.len());
    let mut dedup: Vec<(&[u8], &[u8])> = Vec::with_capacity(raw_decls.len());
    for (k, v) in raw_decls.into_iter().rev() {
        if seen.insert(k) {
            dedup.push((k, v));
        }
    }
    let mut synthetic = Vec::with_capacity(raw_tag.len().min(4096) + 4);
    synthetic.extend_from_slice(b"<r");
    for (k, v) in dedup.into_iter().rev() {
        synthetic.push(b' ');
        synthetic.extend_from_slice(k);
        synthetic.extend_from_slice(b"=\"");
        synthetic.extend_from_slice(v);
        synthetic.push(b'"');
    }
    synthetic.extend_from_slice(b"/>");
    let opts = Options {
        limits: Limits {
            max_input: MAX_PART as usize,
            max_depth: 4,
            max_nodes: 4,
            max_elements: 4,
            max_attrs: MAX_ATTRS,
            max_attrs_total: MAX_ATTRS,
        },
        names: Names::AsWritten,
        ns_decls: true,
        strict: false,
        strict_end_tags: true,
        unknown_entity: UnknownEntity::Drop,
        doctype: Doctype::RejectInternalSubset,
        cdata: false,
        pis: false,
        comments: false,
        drop_blank_text: false,
        split_depth: 2,
    };
    let Ok(el) = opts.parse(&synthetic) else {
        return NsFrame::default();
    };
    let mut bindings = Vec::with_capacity(el.attrs.len());
    for (k, v) in el.attrs {
        if k == "xmlns" {
            bindings.push((String::new(), v));
        } else if let Some(prefix) = k.strip_prefix("xmlns:") {
            bindings.push((prefix.to_string(), v));
        }
    }
    NsFrame::from_vec(bindings)
}

impl FlatHoistFrame {
    fn from_raw_start_tag(raw_tag: &[u8]) -> Self {
        let mut raw_decls: Vec<(String, usize)> = Vec::new();
        for_each_hoisted_raw_ns_decl(raw_tag, |attr_name, raw_val| {
            let key = String::from_utf8_lossy(attr_name);
            let val_len = String::from_utf8_lossy(raw_val).len();
            // ` {k}="{v}"`
            let hoisted_bytes = key.len().saturating_add(val_len).saturating_add(4);
            raw_decls.push((key.into_owned(), hoisted_bytes));
        });
        if raw_decls.is_empty() {
            return Self(None);
        }
        // Innermost (last) duplicate key on the same tag wins, matching `with_scope`'s `.rev()`.
        let mut seen: HashSet<String> = HashSet::with_capacity(raw_decls.len());
        let mut dedup: Vec<(String, usize)> = Vec::with_capacity(raw_decls.len());
        let mut total_bytes = 0usize;
        for (key, bytes) in raw_decls.into_iter().rev() {
            if seen.insert(key.clone()) {
                total_bytes = total_bytes.saturating_add(bytes);
                dedup.push((key, bytes));
            }
        }
        Self(Some(Rc::new(FlatHoistFrameInner { decls: dedup.into_boxed_slice(), total_bytes })))
    }

    fn decls(&self) -> &[(String, usize)] {
        self.0.as_deref().map_or(&[], |inner| &inner.decls)
    }
}

enum PendingFlatSpan {
    Xml { range: std::ops::Range<usize>, xml_data_ns: NsFrame, xml_data_hoist: FlatHoistFrame, preserve_space: bool },
    Binary { range: std::ops::Range<usize> },
}

struct FlatPartState {
    norm: String,
    key: String,
    is_story_ct: bool,
    keep: bool,
    part_tag_range: std::ops::Range<usize>,
    xml_data_tag_range: std::ops::Range<usize>,
    xml_data_start: Option<usize>,
    binary_data_start: Option<usize>,
    binary_repair_range: Option<std::ops::Range<usize>>,
    binary_active: bool,
    binary_b64_len: u64,
    binary_trailing_eq: u64,
    got_data: bool,
    first_payload_active: bool,
    first_xml_elements: usize,
    pending_span: Option<PendingFlatSpan>,
}

impl FlatPartState {
    fn push_binary_text(&mut self, text: &str) {
        let mut saw_non_ws = false;
        for b in text.bytes() {
            if b.is_ascii_whitespace() {
                continue;
            }
            saw_non_ws = true;
            self.binary_b64_len = self.binary_b64_len.saturating_add(1);
            if b == b'=' {
                self.binary_trailing_eq = self.binary_trailing_eq.saturating_add(1);
            } else {
                self.binary_trailing_eq = 0;
            }
        }
        // If text arrives at depth 3 after `</pkg:binaryData>` closed (inside a later sibling
        // element), `craft_docx::flat` still appends it to the binary payload; decline to splice
        // only the first `<pkg:binaryData>` span while still accounting for the full payload.
        if saw_non_ws && self.binary_data_start.is_none() {
            self.binary_repair_range = None;
            if matches!(self.pending_span, Some(PendingFlatSpan::Binary { .. })) {
                self.pending_span = None;
            }
        }
    }

    fn binary_decoded_len(&self) -> u64 {
        let effective = self.binary_b64_len.saturating_sub(self.binary_trailing_eq);
        (effective / 4).saturating_mul(3).saturating_add((effective % 4).saturating_sub(1))
    }
}

/// Descriptor for a candidate Flat OPC XML part.
/// Retains only part-specific bindings (`<pkg:part>` and `<pkg:xmlData>`); inherited
/// `<pkg:package>` bindings are stored once and combined only after story selection.
struct FlatOpcPartSpan {
    key: String,
    range: std::ops::Range<usize>,
    part_ns: NsFrame,
    xml_data_ns: NsFrame,
    part_hoist: FlatHoistFrame,
    xml_data_hoist: FlatHoistFrame,
    preserve_space: bool,
    part_elements: usize,
    orig_xml_elements: usize,
}

impl FlatOpcPartSpan {
    fn materialize_scope(&self, pkg_ns: &NsFrame) -> [NsFrame; 3] {
        [pkg_ns.clone(), self.part_ns.clone(), self.xml_data_ns.clone()]
    }

    fn materialize_hoist(&self, pkg_hoist: &FlatHoistFrame) -> [FlatHoistFrame; 3] {
        [pkg_hoist.clone(), self.part_hoist.clone(), self.xml_data_hoist.clone()]
    }
}

enum FlatOpcCandidate {
    Xml(FlatOpcPartSpan),
    Binary { key: String, range: std::ops::Range<usize> },
}

/// Longest base64 text (whitespace excluded) that decodes to at most `bytes`, matching
/// `craft_docx::flat::max_base64`.
fn max_base64_len(bytes: u64) -> u64 {
    (bytes / 3).saturating_add(1).saturating_mul(4)
}

/// Decode `<pkg:binaryData>` content within `max_decoded` bytes, mirroring `craft_docx::flat`
/// (stripping ASCII whitespace, handling CDATA and numeric character references, ignoring
/// nested elements and their descendants so only depth-3 text contributes, and rejecting
/// depth-3 named entities and oversized payloads).
fn decode_flat_binary_data(raw: &[u8], max_decoded: u64) -> Option<Vec<u8>> {
    let max_b64 = max_base64_len(max_decoded);
    let mut b64: Vec<u8> = Vec::new();
    let push_slice = |b64: &mut Vec<u8>, slice: &[u8]| -> bool {
        let more = slice.iter().filter(|b| !b.is_ascii_whitespace()).count();
        if (b64.len().saturating_add(more)) as u64 > max_b64 {
            return false;
        }
        b64.extend(slice.iter().copied().filter(|b| !b.is_ascii_whitespace()));
        true
    };
    let mut i = 0usize;
    let mut nest_depth = 0usize;
    while let Some(&b) = raw.get(i) {
        if b == b'<' {
            let rest = raw.get(i..)?;
            if rest.starts_with(b"<!--") {
                let end = find_slice(raw, i + 4, b"-->")?;
                i = end + 3;
            } else if rest.starts_with(b"<?") {
                let end = find_slice(raw, i + 2, b"?>")?;
                i = end + 2;
            } else if rest.starts_with(b"<![CDATA[") {
                let end = find_slice(raw, i + 9, b"]]>")?;
                if nest_depth == 0 && !push_slice(&mut b64, raw.get(i + 9..end)?) {
                    return None;
                }
                i = end + 3;
            } else if rest.starts_with(b"</") {
                if nest_depth == 0 {
                    return None;
                }
                nest_depth -= 1;
                let gt = find_byte(raw, i + 2, b'>')?;
                i = gt + 1;
            } else if rest.starts_with(b"<!") {
                return None;
            } else {
                let (gt, self_closing) = scan_start_tag_end(raw, i + 1)?;
                if !self_closing {
                    nest_depth += 1;
                    if nest_depth > MAX_DEPTH + 1 {
                        return None;
                    }
                }
                i = gt + 1;
            }
        } else if nest_depth > 0 {
            i += 1;
        } else if b == b'&' {
            let semi = find_byte(raw, i + 1, b';')?;
            let ent = std::str::from_utf8(raw.get(i + 1..semi)?).ok()?;
            let code = if let Some(hex) = ent.strip_prefix("#x") {
                u32::from_str_radix(hex, 16).ok()?
            } else {
                let dec = ent.strip_prefix('#')?;
                dec.parse::<u32>().ok()?
            };
            let ch = char::from_u32(code)?;
            let mut buf = [0u8; 4];
            if !push_slice(&mut b64, ch.encode_utf8(&mut buf).as_bytes()) {
                return None;
            }
            i = semi + 1;
        } else {
            if !b.is_ascii_whitespace() {
                if (b64.len() as u64) >= max_b64 {
                    return None;
                }
                b64.push(b);
            }
            i += 1;
        }
    }
    if nest_depth != 0 {
        return None;
    }
    let mut end = b64.len();
    while end > 0 && b64.get(end - 1) == Some(&b'=') {
        end -= 1;
    }
    let decoded = base64::engine::general_purpose::STANDARD_NO_PAD.decode(b64.get(..end)?).ok()?;
    (decoded.len() as u64 <= max_decoded).then_some(decoded)
}

/// Normalize only the WordprocessingML story parts inside a Flat OPC (`pkg:package`) XML file,
/// splicing only repaired story `<pkg:xmlData>` and `<pkg:binaryData>` ranges so unmodified parts
/// (such as `/customXml/*` or binary media) remain byte-for-byte identical to the source.
pub(crate) fn normalize_flat_opc(bytes: &[u8]) -> Option<Vec<u8>> {
    normalize_flat_opc_with_limits(bytes, PackageLimits::DEFAULT)
}

enum FlatPartAccounting {
    Xml { range: Option<std::ops::Range<usize>>, raw_len: u64, unpacked_len: u64 },
    Binary { range: Option<std::ops::Range<usize>>, b64_len: u64, decoded_len: u64 },
}

enum FlatOpcReplacementKind {
    Xml { raw_len: u64, unpacked_len: u64 },
    Binary { b64_len: u64, decoded_len: u64 },
}

struct FlatOpcReplacement {
    range: std::ops::Range<usize>,
    bytes: Vec<u8>,
    kind: FlatOpcReplacementKind,
}

struct FlatOpcScan {
    pkg_ns: NsFrame,
    pkg_hoist: FlatHoistFrame,
    seen: HashSet<String>,
    ct_stories: Vec<String>,
    rels_map: HashMap<String, Vec<RelEntry>>,
    part_spans: Vec<FlatOpcCandidate>,
    part_accounting: Vec<FlatPartAccounting>,
}

/// Offset of the `<` of the first element in `frag` (after ASCII whitespace, comments, and
/// processing instructions), matching `craft_docx::flat::root_tag_start`.
fn flat_root_tag_start(frag: &[u8]) -> Option<usize> {
    let mut i = 0usize;
    loop {
        while frag.get(i).is_some_and(u8::is_ascii_whitespace) {
            i += 1;
        }
        let rest = frag.get(i..)?;
        if rest.starts_with(b"<!--") {
            let end = find_slice(frag, i + 4, b"-->")?;
            i = end + 3;
        } else if rest.starts_with(b"<?") {
            let end = find_slice(frag, i + 2, b"?>")?;
            i = end + 2;
        } else if rest.first() == Some(&b'<') {
            return Some(i);
        } else {
            return None;
        }
    }
}

/// Collect `xmlns` / `xmlns:*` attribute keys declared on the root start tag at `rest`,
/// matching `craft_docx::flat::with_scope` (which slices to the first raw `>` byte before
/// parsing attributes, so a quoted `>` inside an earlier attribute hides later declarations).
fn root_tag_declared_ns_keys(rest: &[u8]) -> HashSet<&str> {
    let mut declared = HashSet::new();
    if rest.first() != Some(&b'<') {
        return declared;
    }
    let tag_end = rest.iter().position(|&b| b == b'>').unwrap_or(rest.len());
    let tag = rest.get(..tag_end).unwrap_or_default();
    let mut i = 1usize;
    while let Some(&b) = tag.get(i) {
        if b.is_ascii_whitespace() || b == b'/' {
            break;
        }
        i += 1;
    }
    while let Some(&b) = tag.get(i) {
        if b.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        if b == b'/' {
            break;
        }
        let name_start = i;
        while let Some(&c) = tag.get(i) {
            if c.is_ascii_whitespace() || matches!(c, b'=' | b'/') {
                break;
            }
            i += 1;
        }
        let attr_name = tag.get(name_start..i).unwrap_or_default();
        while tag.get(i).is_some_and(u8::is_ascii_whitespace) {
            i += 1;
        }
        if tag.get(i) != Some(&b'=') {
            continue;
        }
        i += 1;
        while tag.get(i).is_some_and(u8::is_ascii_whitespace) {
            i += 1;
        }
        let Some(&q) = tag.get(i).filter(|&&c| c == b'"' || c == b'\'') else {
            while let Some(&c) = tag.get(i) {
                if c.is_ascii_whitespace() || c == b'/' {
                    break;
                }
                i += 1;
            }
            continue;
        };
        i += 1;
        let Some(val_end) = find_byte(tag, i, q) else {
            break;
        };
        i = val_end + 1;
        if (attr_name == b"xmlns" || attr_name.starts_with(b"xmlns:"))
            && let Ok(key) = std::str::from_utf8(attr_name)
        {
            declared.insert(key);
        }
    }
    declared
}

/// Unpacked byte length of an inline `<pkg:xmlData>` fragment after `craft_docx::flat::with_scope`
/// strips leading prolog/whitespace and hoists inherited `xmlns` declarations onto the root tag.
fn flat_xml_unpacked_len(frag: &[u8], outer_hoist_frames: &[FlatHoistFrame]) -> u64 {
    let Some(open) = flat_root_tag_start(frag) else {
        return frag.len() as u64;
    };
    let rest = frag.get(open..).unwrap_or_default();
    let declared = root_tag_declared_ns_keys(rest);
    let hoisted = flat_hoisted_ns_bytes(&declared, outer_hoist_frames);
    (rest.len() as u64).saturating_add(hoisted as u64)
}

fn record_flat_xml_accounting(
    p: &FlatPartState,
    src: &[u8],
    end_pos: usize,
    outer_hoist_frames: &[FlatHoistFrame],
    part_accounting: &mut Vec<FlatPartAccounting>,
) {
    if let Some(start) = p.xml_data_start
        && start <= end_pos
        && let Some(frag) = src.get(start..end_pos)
    {
        part_accounting.push(FlatPartAccounting::Xml {
            range: p.first_payload_active.then_some(start..end_pos),
            raw_len: frag.len() as u64,
            unpacked_len: flat_xml_unpacked_len(frag, outer_hoist_frames),
        });
    }
}

fn finish_flat_data_end(
    p: &mut FlatPartState,
    src: &[u8],
    end_pos: usize,
    popped_hoist: FlatHoistFrame,
    preserve_space: bool,
    pkg_limits: PackageLimits,
    rels_map: &mut HashMap<String, Vec<RelEntry>>,
) {
    let first_payload = p.first_payload_active;
    p.first_payload_active = false;
    if let Some(start) = p.xml_data_start.take() {
        if end_pos < start {
            // Self-closing `<pkg:xmlData/>`: `craft_docx::flat` transitions the part to an empty
            // `Data::Binary` that stays active until `</pkg:part>`.
            p.binary_active = true;
            return;
        }
        if first_payload
            && p.keep
            && let Some(frag) = src.get(start..end_pos)
        {
            if p.key.ends_with(".rels") {
                if let Ok(root) = metadata_parse_options(pkg_limits.max_part).parse(frag) {
                    rels_map.insert(p.key.clone(), parse_rels_from_el(&root));
                }
            } else if frag.len() as u64 <= pkg_limits.max_part && might_have_element_inside_text_tag_utf8(frag) {
                let xml_data_ns = hoisted_ns_frame_from_raw_tag(src.get(p.xml_data_tag_range.clone()).unwrap_or_default());
                p.pending_span = Some(PendingFlatSpan::Xml { range: start..end_pos, xml_data_ns, xml_data_hoist: popped_hoist, preserve_space });
            }
        }
    } else if let Some(start) = p.binary_data_start.take()
        && first_payload
        && start <= end_pos
        && let Some(frag) = src.get(start..end_pos)
    {
        p.binary_repair_range = Some(start..end_pos);
        if p.keep {
            if p.key.ends_with(".rels") {
                if let Some(decoded) = decode_flat_binary_data(frag, pkg_limits.max_part)
                    && let Ok(root) = metadata_parse_options(pkg_limits.max_part).parse(&decoded)
                {
                    rels_map.insert(p.key.clone(), parse_rels_from_el(&root));
                }
            } else {
                p.pending_span = Some(PendingFlatSpan::Binary { range: start..end_pos });
            }
        }
    }
}

/// Mirror `craft_docx::flat::unpack_within`: a part name is reserved in `store` only when a
/// payload (`pkg:xmlData` or `pkg:binaryData`) is present, so a data-less `<pkg:part/>` does not
/// shadow a later part with the same name. Once a non-empty `pkg:xmlData` ends, `p.data` is
/// cleared so subsequent sibling payloads in the same `pkg:part` are still charged before `store`
/// drops the duplicate name; repair selection stays restricted to the first payload.
fn start_flat_part_data(
    p: &mut FlatPartState,
    ns: &NsScope,
    name: &str,
    span: std::ops::Range<usize>,
    seen: &mut HashSet<String>,
    ct_stories: &mut Vec<String>,
) {
    if p.binary_active || p.xml_data_start.is_some() {
        return;
    }
    let is_xml = is_pkg_name(ns, name, "xmlData");
    let is_bin = !is_xml && is_pkg_name(ns, name, "binaryData");
    if !(is_xml || is_bin) {
        return;
    }
    if !p.got_data {
        p.got_data = true;
        p.first_payload_active = true;
        if !p.key.is_empty() && seen.insert(p.key.clone()) {
            p.keep = true;
            if p.is_story_ct {
                ct_stories.push(std::mem::take(&mut p.norm));
            }
        }
    } else {
        p.first_payload_active = false;
    }
    if is_xml {
        p.xml_data_start = Some(span.end);
        if p.first_payload_active {
            p.xml_data_tag_range = span;
        }
    } else {
        p.binary_data_start = Some(span.end);
        p.binary_active = true;
    }
}

fn scan_flat_opc(src: &[u8], pkg_limits: PackageLimits) -> Option<FlatOpcScan> {
    let mut events = flat_opc_scan_options().events(src);
    let mut depth = 0usize;
    let mut part_entries = 0u64;
    let mut cur_child_elements = 0usize;
    let mut ns = NsScope::default();
    let mut hoist_frames: Vec<FlatHoistFrame> = Vec::with_capacity(3);
    let mut pkg_tag_range: std::ops::Range<usize> = 0..0;
    let mut pkg_ns = NsFrame::default();
    let mut pkg_hoist = FlatHoistFrame::default();
    let mut seen: HashSet<String> = HashSet::new();
    let mut ct_stories: Vec<String> = Vec::new();
    let mut rels_map: HashMap<String, Vec<RelEntry>> = HashMap::new();
    let mut part_spans: Vec<FlatOpcCandidate> = Vec::new();
    let mut part_accounting: Vec<FlatPartAccounting> = Vec::new();
    let mut cur_part: Option<FlatPartState> = None;

    while let Some(ev) = events.next().ok()? {
        match ev {
            craft_xml::Event::Start { name, attrs } => {
                depth += 1;
                let span = events.span();
                if depth == 2 {
                    cur_child_elements = 1;
                } else if depth > 2 {
                    cur_child_elements = cur_child_elements.saturating_add(1);
                }
                if depth >= 2 && cur_child_elements > pkg_limits.max_part_elements {
                    return None;
                }
                if depth <= 3 {
                    ns.push_attrs(&attrs);
                    let raw_tag = src.get(span.start..span.end).unwrap_or_default();
                    hoist_frames.push(FlatHoistFrame::from_raw_start_tag(raw_tag));
                } else if let Some(p) = cur_part.as_mut()
                    && p.first_payload_active
                    && p.xml_data_start.is_some()
                {
                    p.first_xml_elements = p.first_xml_elements.saturating_add(1);
                }
                match depth {
                    1 => {
                        if !is_pkg_name(&ns, &name, "package") {
                            return None;
                        }
                        pkg_tag_range = span;
                    }
                    2 => {
                        part_entries += 1;
                        if part_entries > pkg_limits.max_entries {
                            return None;
                        }
                        if is_pkg_name(&ns, &name, "part") {
                            let (norm, key) = match attrs_local(&attrs, "name").map(normalize_opc_path).filter(|n| !n.is_empty()) {
                                Some(norm) => {
                                    let key = norm.to_ascii_lowercase();
                                    (norm, key)
                                }
                                None => (String::new(), String::new()),
                            };
                            let is_story_ct = attrs_local(&attrs, "contentType").is_some_and(is_story_content_type);
                            cur_part = Some(FlatPartState {
                                norm,
                                key,
                                is_story_ct,
                                keep: false,
                                part_tag_range: span,
                                xml_data_tag_range: 0..0,
                                xml_data_start: None,
                                binary_data_start: None,
                                binary_repair_range: None,
                                binary_active: false,
                                binary_b64_len: 0,
                                binary_trailing_eq: 0,
                                got_data: false,
                                first_payload_active: false,
                                first_xml_elements: 0,
                                pending_span: None,
                            });
                        }
                    }
                    3 => {
                        if let Some(p) = cur_part.as_mut() {
                            start_flat_part_data(p, &ns, &name, span, &mut seen, &mut ct_stories);
                        }
                    }
                    _ => {}
                }
            }
            craft_xml::Event::Text(text) | craft_xml::Event::CData(text) if depth == 3 => {
                if let Some(p) = cur_part.as_mut()
                    && p.binary_active
                {
                    p.push_binary_text(&text);
                }
            }
            craft_xml::Event::End { .. } => {
                let span = events.span();
                let preserve_space = ns.preserve_space();
                if depth == 3
                    && let Some(p) = cur_part.as_ref()
                {
                    record_flat_xml_accounting(p, src, span.start, &hoist_frames, &mut part_accounting);
                }
                let popped_hoist = if depth <= 3 {
                    let _ = ns.pop_frame();
                    hoist_frames.pop().unwrap_or_default()
                } else {
                    FlatHoistFrame::default()
                };
                if depth == 3
                    && let Some(p) = cur_part.as_mut()
                {
                    finish_flat_data_end(p, src, span.start, popped_hoist, preserve_space, pkg_limits, &mut rels_map);
                } else if depth == 2 {
                    if let Some(p) = cur_part.take() {
                        if p.binary_active {
                            let decoded_len = p.binary_decoded_len();
                            part_accounting.push(FlatPartAccounting::Binary { range: p.binary_repair_range, b64_len: p.binary_b64_len, decoded_len });
                        }
                        if let Some(pending) = p.pending_span {
                            match pending {
                                PendingFlatSpan::Xml { range, xml_data_ns, xml_data_hoist, preserve_space } => {
                                    let part_ns = hoisted_ns_frame_from_raw_tag(src.get(p.part_tag_range).unwrap_or_default());
                                    part_spans.push(FlatOpcCandidate::Xml(FlatOpcPartSpan {
                                        key: p.key,
                                        range,
                                        part_ns,
                                        xml_data_ns,
                                        part_hoist: popped_hoist,
                                        xml_data_hoist,
                                        preserve_space,
                                        part_elements: cur_child_elements,
                                        orig_xml_elements: p.first_xml_elements,
                                    }));
                                }
                                PendingFlatSpan::Binary { range } => {
                                    part_spans.push(FlatOpcCandidate::Binary { key: p.key, range });
                                }
                            }
                        }
                    }
                } else if depth == 1 {
                    pkg_ns = hoisted_ns_frame_from_raw_tag(src.get(pkg_tag_range.clone()).unwrap_or_default());
                    pkg_hoist = popped_hoist;
                }
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    break;
                }
            }
            _ => {}
        }
    }

    Some(FlatOpcScan { pkg_ns, pkg_hoist, seen, ct_stories, rels_map, part_spans, part_accounting })
}

fn normalize_flat_opc_with_limits(bytes: &[u8], pkg_limits: PackageLimits) -> Option<Vec<u8>> {
    if bytes.len() as u64 > MAX_PART {
        return None;
    }
    let utf8 = craft_xml::to_utf8(bytes);
    let src = utf8.as_ref();
    if !might_have_element_inside_text_tag_utf8(src) && find_slice(src, 0, b"binaryData").is_none() {
        return None;
    }

    let mut scan = scan_flat_opc(src, pkg_limits)?;
    let story_parts = discover_story_parts(
        |part| scan.rels_map.remove(&rels_path_for(part).to_ascii_lowercase()).unwrap_or_default(),
        |part| scan.seen.contains(&opc_lookup_key(part)),
        &scan.ct_stories,
    );

    let mut budget = Budget::new(pkg_limits.max_added_nodes, pkg_limits.max_added_bytes);
    let mut replacements: Vec<FlatOpcReplacement> = Vec::new();
    for candidate in scan.part_spans {
        if budget.exhausted {
            return None;
        }
        match candidate {
            FlatOpcCandidate::Xml(part_span) => {
                if !story_parts.contains(&part_span.key) {
                    continue;
                }
                let Some(frag) = src.get(part_span.range.clone()) else {
                    continue;
                };
                let Ok(mut story_root) = parse_options_for_limit(pkg_limits.max_part, pkg_limits.max_attrs_total).parse(frag) else {
                    continue;
                };
                let outer_frames = part_span.materialize_scope(&scan.pkg_ns);
                let shared = std::mem::replace(&mut budget, Budget::new(0, 0));
                let mut ctx = NormCtx::with_budget(shared);
                ctx.ns.frames = outer_frames.to_vec();
                ctx.ns.preserve_space = vec![part_span.preserve_space; ctx.ns.frames.len()];
                normalize_el(&mut story_root, &mut ctx, false, 0);
                budget = ctx.budget;
                if budget.exhausted {
                    return None;
                }
                if !ctx.changed {
                    continue;
                }
                let Some(new_xml_elements) = validate_tree_ns_in_scope(&story_root, &outer_frames, pkg_limits.max_attrs_total) else {
                    continue;
                };
                let other_elements = part_span.part_elements.saturating_sub(part_span.orig_xml_elements);
                if other_elements.saturating_add(new_xml_elements) > pkg_limits.max_part_elements {
                    continue;
                }
                let mut w = Writer::new();
                w.tree(&story_root);
                let fixed = w.finish().into_bytes();
                let outer_hoist = part_span.materialize_hoist(&scan.pkg_hoist);
                let unpacked_len = flat_xml_unpacked_len(&fixed, &outer_hoist);
                if unpacked_len > pkg_limits.max_part {
                    continue;
                }
                let raw_len = fixed.len() as u64;
                replacements.push(FlatOpcReplacement {
                    range: part_span.range,
                    bytes: fixed,
                    kind: FlatOpcReplacementKind::Xml { raw_len, unpacked_len },
                });
            }
            FlatOpcCandidate::Binary { key, range } => {
                if !story_parts.contains(&key) {
                    continue;
                }
                let Some(frag) = src.get(range.clone()) else {
                    continue;
                };
                let Some(decoded) = decode_flat_binary_data(frag, pkg_limits.max_part) else {
                    continue;
                };
                let Some(fixed) = normalize_xml_into_budget(&decoded, &mut budget, pkg_limits.max_part, pkg_limits.max_attrs_total) else {
                    if budget.exhausted {
                        return None;
                    }
                    continue;
                };
                let decoded_len = fixed.len() as u64;
                let encoded = base64::engine::general_purpose::STANDARD.encode(&fixed).into_bytes();
                let b64_len = encoded.len() as u64;
                replacements.push(FlatOpcReplacement { range, bytes: encoded, kind: FlatOpcReplacementKind::Binary { b64_len, decoded_len } });
            }
        }
    }

    if replacements.is_empty() || budget.exhausted {
        return None;
    }

    // Mirror `craft_docx::flat::unpack` sequential unpacked accounting across every part
    // (including unchanged, duplicate-name, hoisted XML, and decoded binary parts).
    let mut unpacked_total: u64 = 0;
    let mut rep_idx = 0usize;
    for part in &scan.part_accounting {
        let room = pkg_limits.max_part.min(pkg_limits.max_total.saturating_sub(unpacked_total));
        let added = match part {
            FlatPartAccounting::Xml { range, raw_len, unpacked_len } => {
                let (raw_len, unpacked_len) = if let Some(pr) = range
                    && let Some(rep) = replacements.get(rep_idx)
                    && rep.range == *pr
                {
                    rep_idx += 1;
                    match rep.kind {
                        FlatOpcReplacementKind::Xml { raw_len, unpacked_len } => (raw_len, unpacked_len),
                        FlatOpcReplacementKind::Binary { .. } => return None,
                    }
                } else {
                    (*raw_len, *unpacked_len)
                };
                if raw_len > room || unpacked_len > room {
                    return None;
                }
                unpacked_len
            }
            FlatPartAccounting::Binary { range, b64_len, decoded_len } => {
                let (b64_len, decoded_len) = if let Some(pr) = range
                    && let Some(rep) = replacements.get(rep_idx)
                    && rep.range == *pr
                {
                    rep_idx += 1;
                    match rep.kind {
                        FlatOpcReplacementKind::Binary { b64_len, decoded_len } => (b64_len, decoded_len),
                        FlatOpcReplacementKind::Xml { .. } => return None,
                    }
                } else {
                    (*b64_len, *decoded_len)
                };
                if b64_len > max_base64_len(room) || decoded_len > room {
                    return None;
                }
                decoded_len
            }
        };
        unpacked_total = unpacked_total.checked_add(added)?;
        if unpacked_total > pkg_limits.max_total {
            return None;
        }
    }
    if rep_idx != replacements.len() {
        return None;
    }

    let mut total_len = src.len();
    for rep in &replacements {
        total_len = total_len.checked_sub(rep.range.end - rep.range.start)?.checked_add(rep.bytes.len())?;
    }
    if total_len > crate::MAX_XML_FILE {
        return None;
    }

    let mut out = Vec::with_capacity(total_len);
    let mut cursor = 0usize;
    for rep in replacements {
        out.extend_from_slice(src.get(cursor..rep.range.start)?);
        out.extend_from_slice(&rep.bytes);
        cursor = rep.range.end;
    }
    out.extend_from_slice(src.get(cursor..)?);
    Some(out)
}

struct RelEntry {
    kind_tail: String,
    target: String,
}

fn normalize_opc_path(path: &str) -> String {
    let normalized = path.replace('\\', "/");
    let mut parts: Vec<&str> = Vec::new();
    for seg in normalized.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                let _ = parts.pop();
            }
            s => parts.push(s),
        }
    }
    parts.join("/")
}

fn opc_lookup_key(path: &str) -> String {
    path.replace('\\', "/").trim_start_matches('/').to_ascii_lowercase()
}

/// Decode `%hh` escapes (two ASCII hex digits); any other `%` stays literal.
fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while let Some(&c) = b.get(i) {
        if c == b'%'
            && let Some(h) = b
                .get(i + 1..i + 3)
                .filter(|h| h.iter().all(u8::is_ascii_hexdigit))
                .and_then(|h| std::str::from_utf8(h).ok())
                .and_then(|h| u8::from_str_radix(h, 16).ok())
        {
            out.push(h);
            i += 3;
            continue;
        }
        out.push(c);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn resolve_rel_target(source_part: &str, target: &str) -> String {
    let target = target.trim().split('#').next().unwrap_or("");
    if target.starts_with('/') || target.starts_with('\\') {
        return normalize_opc_path(target);
    }
    let base_dir = match source_part.rfind('/') {
        Some(slash) => &source_part[..slash],
        None => "",
    };
    if base_dir.is_empty() { normalize_opc_path(target) } else { normalize_opc_path(&format!("{base_dir}/{target}")) }
}

/// Match `craft-opc`: try the literal resolved target first, then percent-decode if absent.
fn resolve_stored_target(source_part: &str, target: &str, has_part: &impl Fn(&str) -> bool) -> String {
    let literal = resolve_rel_target(source_part, target);
    if literal.is_empty() || has_part(&literal) {
        return literal;
    }
    percent_decode(&literal)
}

fn rels_path_for(part: &str) -> String {
    if part.is_empty() {
        return "_rels/.rels".to_string();
    }
    match part.rfind('/') {
        Some(slash) => format!("{}/_rels/{}.rels", &part[..slash], &part[slash + 1..]),
        None => format!("_rels/{part}.rels"),
    }
}

fn rel_tail(kind: &str) -> &str {
    kind.rsplit('/').next().unwrap_or(kind)
}

fn is_story_rel_tail(tail: &str) -> bool {
    matches!(tail, "header" | "footer" | "footnotes" | "endnotes" | "comments" | "glossaryDocument")
}

fn is_story_content_type(ct: &str) -> bool {
    let lower = ct.trim().to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"
            | "application/vnd.ms-word.document.macroenabled.main+xml"
            | "application/vnd.openxmlformats-officedocument.wordprocessingml.template.main+xml"
            | "application/vnd.ms-word.template.macroenabledtemplate.main+xml"
            | "application/vnd.openxmlformats-officedocument.wordprocessingml.header+xml"
            | "application/vnd.openxmlformats-officedocument.wordprocessingml.footer+xml"
            | "application/vnd.openxmlformats-officedocument.wordprocessingml.footnotes+xml"
            | "application/vnd.openxmlformats-officedocument.wordprocessingml.endnotes+xml"
            | "application/vnd.openxmlformats-officedocument.wordprocessingml.comments+xml"
            | "application/vnd.openxmlformats-officedocument.wordprocessingml.document.glossary+xml"
    )
}

fn local_name(name: &str) -> &str {
    name.rsplit(':').next().unwrap_or(name)
}

fn attrs_local<'a>(attrs: &'a [(String, String)], local: &str) -> Option<&'a str> {
    attrs.iter().find(|(k, _)| local_name(k) == local).map(|(_, v)| v.as_str())
}

fn attr_local<'a>(el: &'a El, local: &str) -> Option<&'a str> {
    attrs_local(&el.attrs, local)
}

fn parse_rels_from_el(root: &El) -> Vec<RelEntry> {
    let mut out = Vec::new();
    for child in &root.children {
        let Node::El(c) = child else {
            continue;
        };
        if local_name(&c.name) != "Relationship" {
            continue;
        }
        if attr_local(c, "TargetMode").is_some_and(|m| m.eq_ignore_ascii_case("external")) {
            continue;
        }
        let (Some(ty), Some(target)) = (attr_local(c, "Type"), attr_local(c, "Target")) else {
            continue;
        };
        if !ty.is_empty() && !target.is_empty() {
            out.push(RelEntry { kind_tail: rel_tail(ty).to_string(), target: target.to_string() });
        }
    }
    out
}

fn metadata_parse_options(max_part: u64) -> Options<'static> {
    Options::local().with_limits(Limits {
        max_input: raw_max_input(max_part),
        max_depth: 16,
        max_nodes: 200_000,
        max_elements: 200_000,
        max_attrs: MAX_ATTRS,
        max_attrs_total: 400_000,
    })
}

fn parse_metadata_xml(raw: &[u8], max_part: u64, wipe: bool, #[cfg(test)] observers: &NormalizeObservers) -> Option<El> {
    let utf8 = Utf8Xml::from_raw_bounded(
        raw,
        max_part,
        wipe,
        #[cfg(test)]
        observers.input_wipe.clone(),
    )?;
    parse_utf8_xml(
        &utf8,
        metadata_parse_options(max_part),
        #[cfg(test)]
        observers.parse_input.as_ref(),
    )
    .ok()
}

fn select_zip_story_parts_inner(
    scan: &mut Archive<'_>,
    by_lower: &HashMap<String, usize>,
    wipe: bool,
    max_part: u64,
    #[cfg(test)] observers: &NormalizeObservers,
) -> HashSet<String> {
    let mut ct_stories: Vec<String> = Vec::new();
    if let Some(&ct_idx) = by_lower.get("[content_types].xml")
        && let Ok(Some(raw)) = scan.read_virtual_index(ct_idx, max_part)
    {
        let buf = MaybeWipe::new(raw, wipe);
        if let Some(root) = parse_metadata_xml(
            &buf.bytes,
            max_part,
            wipe,
            #[cfg(test)]
            observers,
        ) {
            for child in &root.children {
                if let Node::El(c) = child
                    && c.name == "Override"
                    && let (Some(part), Some(ct)) = (attr_local(c, "PartName"), attr_local(c, "ContentType"))
                    && is_story_content_type(ct)
                {
                    let norm = normalize_opc_path(part);
                    if !norm.is_empty() {
                        ct_stories.push(norm);
                    }
                }
            }
        }
    }

    discover_story_parts(
        |part| {
            let rels_key = rels_path_for(part).to_ascii_lowercase();
            let Some(&idx) = by_lower.get(&rels_key) else {
                return Vec::new();
            };
            let Ok(Some(raw)) = scan.read_virtual_index(idx, max_part) else {
                return Vec::new();
            };
            let buf = MaybeWipe::new(raw, wipe);
            parse_metadata_xml(
                &buf.bytes,
                max_part,
                wipe,
                #[cfg(test)]
                observers,
            )
            .map(|root| parse_rels_from_el(&root))
            .unwrap_or_default()
        },
        |part| by_lower.contains_key(&opc_lookup_key(part)),
        &ct_stories,
    )
}

fn is_pkg_name(ns: &NsScope, name: &str, local: &str) -> bool {
    let (prefix, el_local) = name.split_once(':').unwrap_or(("", name));
    el_local == local && ns.uri_of(prefix) == Some(PKG_NS)
}

fn discover_story_parts(
    mut get_rels: impl FnMut(&str) -> Vec<RelEntry>,
    has_part: impl Fn(&str) -> bool,
    content_type_stories: &[String],
) -> HashSet<String> {
    let mut stories: HashSet<String> = HashSet::new();
    let mut queue: VecDeque<String> = VecDeque::new();
    let enqueue = |path: String, stories: &mut HashSet<String>, queue: &mut VecDeque<String>| {
        if stories.len() >= MAX_ENTRIES as usize || path.is_empty() {
            return;
        }
        let key = opc_lookup_key(&path);
        if !key.is_empty() && stories.insert(key) {
            queue.push_back(path);
        }
    };

    let root_rels = get_rels("");
    let main = root_rels
        .iter()
        .find(|r| r.kind_tail == "officeDocument")
        .map(|r| resolve_stored_target("", &r.target, &has_part))
        .filter(|p| !p.is_empty())
        .unwrap_or_else(|| "word/document.xml".to_string());
    let main_is_default = main.eq_ignore_ascii_case("word/document.xml");
    enqueue(main, &mut stories, &mut queue);
    if main_is_default {
        enqueue("word/footnotes.xml".to_string(), &mut stories, &mut queue);
        enqueue("word/endnotes.xml".to_string(), &mut stories, &mut queue);
    }
    for p in content_type_stories {
        enqueue(p.clone(), &mut stories, &mut queue);
    }

    while let Some(part) = queue.pop_front() {
        for rel in get_rels(&part) {
            if is_story_rel_tail(&rel.kind_tail) {
                enqueue(resolve_stored_target(&part, &rel.target, &has_part), &mut stories, &mut queue);
            }
        }
    }
    stories
}

/// Fast byte pre-scan: returns `true` only when some `<t>` / `<*:t>` / `<delText>` / `<*:delText>`
/// open tag is followed by a nested `<...>` markup construct other than its closing tag, a comment,
/// CDATA, or a processing instruction. Comments, CDATA sections, and processing instructions are
/// skipped as lexical units so literal `<` or quotes inside them never disrupt the scan.
#[cfg(test)]
fn might_have_element_inside_text_tag(raw: &[u8]) -> bool {
    might_have_element_inside_text_tag_wipe_inner(raw, false, None)
}

fn might_have_element_inside_text_tag_wipe_inner(raw: &[u8], wipe: bool, #[cfg(test)] observer: Option<WipeObserver>) -> bool {
    let utf8 = Utf8Xml::from_raw(
        raw,
        wipe,
        #[cfg(test)]
        observer,
    );
    might_have_element_inside_text_tag_utf8(utf8.scan_bytes())
}

fn might_have_element_inside_text_tag_utf8(b: &[u8]) -> bool {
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

/// Shared, immutable namespace declaration frame for one XML element level.
/// Empty frames stay `None` (no heap allocation), while non-empty frames share one `Rc` buffer.
#[derive(Clone, Default)]
struct NsFrame(Option<Rc<[(String, String)]>>);

impl NsFrame {
    fn from_vec(bindings: Vec<(String, String)>) -> Self {
        if bindings.is_empty() { Self(None) } else { Self(Some(Rc::from(bindings))) }
    }

    fn as_slice(&self) -> &[(String, String)] {
        self.0.as_deref().unwrap_or(&[])
    }
}

/// Active XML namespace declarations and `xml:space` state as we walk the element tree.
#[derive(Default)]
struct NsScope {
    frames: Vec<NsFrame>,
    preserve_space: Vec<bool>,
}

impl NsScope {
    fn push(&mut self, el: &El) {
        self.push_attrs(&el.attrs);
    }

    fn push_attrs(&mut self, attrs: &[(String, String)]) {
        let mut bindings = Vec::new();
        let mut space = self.preserve_space.last().copied().unwrap_or(false);
        for (k, v) in attrs {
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
        self.frames.push(NsFrame::from_vec(bindings));
        self.preserve_space.push(space);
    }

    fn pop(&mut self) {
        let _ = self.pop_frame();
    }

    fn pop_frame(&mut self) -> Option<NsFrame> {
        let _ = self.preserve_space.pop();
        self.frames.pop()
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
            for (p, u) in frame.as_slice().iter().rev() {
                if p == prefix {
                    return (!u.is_empty()).then_some(u.as_str());
                }
            }
        }
        None
    }

    fn uri_of_with_at_depth<'a>(&'a self, el: &'a El, prefix: &str, depth: usize) -> Option<&'a str> {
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
        self.uri_of_at_depth(prefix, depth)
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
        self.w_local_el_at_depth(el, self.frames.len())
    }

    /// Local name if `el` is in the WordprocessingML namespace at namespace scope `depth`,
    /// taking any `xmlns` declarations on `el` itself into account.
    fn w_local_el_at_depth<'a>(&self, el: &'a El, depth: usize) -> Option<&'a str> {
        let (prefix, local) = el.name.split_once(':').unwrap_or(("", el.name.as_str()));
        let uri = self.uri_of_with_at_depth(el, prefix, depth)?;
        (uri == W_NS || uri == W_NS_STRICT).then_some(local)
    }

    /// Whether `name` is an `mc:AlternateContent`, `mc:Choice`, or `mc:Fallback` element
    /// (prefixed or in the default namespace).
    fn is_mc_transparent(&self, name: &str) -> bool {
        let (prefix, local) = name.split_once(':').unwrap_or(("", name));
        matches!(local, "AlternateContent" | "Choice" | "Fallback") && self.uri_of(prefix) == Some(MC_NS)
    }

    /// Local name if `el` is in the Markup Compatibility namespace, taking any `xmlns`
    /// declarations on `el` itself into account.
    fn mc_local_el<'a>(&self, el: &'a El) -> Option<&'a str> {
        let (prefix, local) = el.name.split_once(':').unwrap_or(("", el.name.as_str()));
        (self.uri_of_with_at_depth(el, prefix, self.frames.len()) == Some(MC_NS)).then_some(local)
    }
}

fn choice_requires_known(ns: &NsScope, choice: &El) -> bool {
    let req_val = choice.attrs.iter().find(|(k, _)| k == "Requires").map(|(_, v)| v.as_str()).unwrap_or("");
    let reqs: Vec<&str> = req_val.split_whitespace().take(65).collect();
    if reqs.len() > 64 || reqs.iter().any(|p| p.len() > 128) {
        return false;
    }
    reqs.into_iter().all(|p| ns.uri_of_with_at_depth(choice, p, ns.frames.len()).is_some_and(|uri| KNOWN_MC_REQUIRES_URIS.contains(&uri)))
}

/// Return the child index of the single selected branch of an `mc:AlternateContent` element
/// using the same precedence as `craft_docx::read::story::children_of_choice`: first supported
/// `mc:Choice`, else `mc:Fallback`, else first `mc:Choice`.
fn select_mc_branch_index(ns: &mut NsScope, ac: &El) -> Option<usize> {
    ns.push(ac);
    let mut first_choice: Option<usize> = None;
    let mut fallback: Option<usize> = None;
    let mut matched_choice: Option<usize> = None;
    for (idx, node) in ac.children.iter().enumerate() {
        let Node::El(child) = node else {
            continue;
        };
        match ns.mc_local_el(child) {
            Some("Choice") => {
                if first_choice.is_none() {
                    first_choice = Some(idx);
                }
                if matched_choice.is_none() && choice_requires_known(ns, child) {
                    matched_choice = Some(idx);
                }
            }
            Some("Fallback") if fallback.is_none() => {
                fallback = Some(idx);
            }
            _ => {}
        }
    }
    ns.pop();
    matched_choice.or(fallback).or(first_choice)
}

fn select_mc_branch<'a>(ns: &mut NsScope, ac: &'a El) -> Option<&'a El> {
    let idx = select_mc_branch_index(ns, ac)?;
    match ac.children.get(idx) {
        Some(Node::El(branch)) => Some(branch),
        _ => None,
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum McBranchKind {
    Block,
    Inline,
    RunChild,
    FallbackText,
}

fn classify_mc_alternate_content(ns: &mut NsScope, ac: &El, depth: usize) -> McBranchKind {
    if depth > MAX_DEPTH {
        return McBranchKind::FallbackText;
    }
    let Some(branch) = select_mc_branch(ns, ac) else {
        return McBranchKind::FallbackText;
    };
    ns.push(ac);
    ns.push(branch);
    let mut has_el = false;
    let mut has_text = false;
    let mut all_block = true;
    let mut all_run_child = true;
    let mut all_inline = true;
    for node in &branch.children {
        match node {
            Node::El(c) => {
                has_el = true;
                let (c_block, c_run_child, c_inline) = if ns.mc_local_el(c) == Some("AlternateContent") {
                    let sub = classify_mc_alternate_content(ns, c, depth + 1);
                    (sub == McBranchKind::Block, sub == McBranchKind::RunChild, sub == McBranchKind::Inline)
                } else {
                    (is_block_element_at_depth(ns, c, depth + 1), is_run_child_element(ns, c), is_inline_element(ns, c))
                };
                all_block &= c_block;
                all_run_child &= c_run_child;
                all_inline &= c_inline;
            }
            Node::Text(s) | Node::CData(s) if !is_xml_blank(s) => {
                has_text = true;
            }
            _ => {}
        }
    }
    ns.pop();
    ns.pop();
    if !has_el || has_text {
        McBranchKind::FallbackText
    } else if all_block {
        McBranchKind::Block
    } else if all_run_child {
        McBranchKind::RunChild
    } else if all_inline {
        McBranchKind::Inline
    } else {
        McBranchKind::FallbackText
    }
}

/// XML 1.0 §2.3 whitespace (`S`): space, tab, carriage return, line feed only.
/// Non-breaking spaces (U+00A0) and other Unicode spaces are content, not XML indentation.
fn is_xml_blank(s: &str) -> bool {
    s.bytes().all(|b| matches!(b, b' ' | b'\t' | b'\r' | b'\n'))
}

fn is_ns_decl_attr(k: &str) -> bool {
    k == "xmlns" || k.starts_with("xmlns:")
}

/// Materialize namespace declarations from `frames` (outer-to-inner) onto `el` when not already
/// declared on `el`, letting innermost bindings win and charging `budget` before allocating each
/// copied attribute.
fn apply_ns_frames(el: &mut El, frames: &[NsFrame], budget: &mut Budget) -> bool {
    if frames.iter().all(|f| f.as_slice().is_empty()) {
        return true;
    }
    let mut seen: HashSet<&str> = HashSet::new();
    for frame in frames.iter().rev() {
        for (prefix, uri) in frame.as_slice().iter().rev() {
            if !seen.insert(prefix.as_str()) {
                continue;
            }
            let already = if prefix.is_empty() {
                el.attrs.iter().any(|(ek, _)| ek == "xmlns")
            } else {
                el.attrs.iter().any(|(ek, _)| ek.strip_prefix("xmlns:") == Some(prefix.as_str()))
            };
            if already {
                continue;
            }
            if el.attrs.len() >= MAX_ATTRS {
                budget.fail();
                return false;
            }
            let key_len = if prefix.is_empty() { "xmlns".len() } else { "xmlns:".len().saturating_add(prefix.len()) };
            let cost = Cost { nodes: 0, bytes: key_len.saturating_add(uri.len()).saturating_add(ATTR_BYTES_OVERHEAD) };
            if !budget.charge(cost) {
                return false;
            }
            let key = if prefix.is_empty() { "xmlns".to_string() } else { format!("xmlns:{prefix}") };
            el.attrs.push((key, uri.clone()));
        }
    }
    true
}

/// Restore any namespace binding active in `ns` at `orig_depth` that frames in
/// `ns.frames[shadow_start..]` override with a different URI, so a cloned property element
/// (`pPr`/`rPr`/`sectPr`) keeps its original bindings.
fn restore_shadowed_ns_frames(target: &mut El, ns: &NsScope, orig_depth: usize, shadow_start: usize, budget: &mut Budget) -> bool {
    let shadow_frames = ns.frames.get(shadow_start..).unwrap_or_default();
    if shadow_frames.iter().all(|f| f.as_slice().is_empty()) {
        return true;
    }
    let mut seen: HashSet<&str> = HashSet::new();
    for frame in shadow_frames.iter().rev() {
        for (prefix, new_uri) in frame.as_slice().iter().rev() {
            if !seen.insert(prefix.as_str()) {
                continue;
            }
            let orig_uri = ns.uri_of_at_depth(prefix, orig_depth).unwrap_or("");
            if orig_uri == new_uri.as_str() || (!prefix.is_empty() && orig_uri.is_empty()) {
                continue;
            }
            let already = if prefix.is_empty() {
                target.attrs.iter().any(|(ek, _)| ek == "xmlns")
            } else {
                target.attrs.iter().any(|(ek, _)| ek.strip_prefix("xmlns:") == Some(prefix.as_str()))
            };
            if already {
                continue;
            }
            if target.attrs.len() >= MAX_ATTRS {
                budget.fail();
                return false;
            }
            let key_len = if prefix.is_empty() { "xmlns".len() } else { "xmlns:".len().saturating_add(prefix.len()) };
            let cost = Cost { nodes: 0, bytes: key_len.saturating_add(orig_uri.len()).saturating_add(ATTR_BYTES_OVERHEAD) };
            if !budget.charge(cost) {
                return false;
            }
            let key = if prefix.is_empty() { "xmlns".to_string() } else { format!("xmlns:{prefix}") };
            target.attrs.push((key, orig_uri.to_string()));
        }
    }
    true
}

/// Count distinct outer `xmlns` declarations (excluding `xmlns:pkg`) that Flat OPC unpacking will
/// hoist onto the part's root element when absent from `root.attrs`.
fn outer_hoisted_ns_count(root: &El, outer_frames: &[NsFrame]) -> usize {
    let mut seen: HashSet<&str> = HashSet::new();
    let mut extra = 0usize;
    for frame in outer_frames.iter().rev() {
        for (prefix, _) in frame.as_slice().iter().rev() {
            if prefix == "pkg" || !seen.insert(prefix.as_str()) {
                continue;
            }
            let declared = if prefix.is_empty() {
                root.attrs.iter().any(|(k, _)| k == "xmlns")
            } else {
                root.attrs.iter().any(|(k, _)| k.strip_prefix("xmlns:") == Some(prefix.as_str()))
            };
            if !declared {
                extra += 1;
            }
        }
    }
    extra
}

/// Compute the byte overhead that Flat OPC unpacking (`craft_docx::flat::ns_decls` + `with_scope`)
/// adds when hoisting cached raw inherited `xmlns` declarations onto an inline root tag whose
/// already-declared `xmlns` / `xmlns:*` keys are in `declared`.
fn flat_hoisted_ns_bytes(declared: &HashSet<&str>, outer_frames: &[FlatHoistFrame]) -> usize {
    if declared.is_empty() {
        let mut non_empty = outer_frames.iter().filter_map(|f| f.0.as_deref());
        match (non_empty.next(), non_empty.next()) {
            (None, _) => return 0,
            (Some(only), None) => return only.total_bytes,
            (Some(_), Some(_)) => {}
        }
    }
    let mut seen: HashSet<&str> = HashSet::new();
    let mut extra = 0usize;
    for frame in outer_frames.iter().rev() {
        for (key, bytes) in frame.decls() {
            if seen.insert(key.as_str()) && !declared.contains(key.as_str()) {
                extra = extra.saturating_add(*bytes);
            }
        }
    }
    extra
}

/// Verify that every prefixed element and attribute name in `root` resolves to an in-scope
/// namespace declaration, no element carries duplicate attribute names, no element exceeds
/// `MAX_ATTRS`, and total attributes across the tree do not exceed `max_attrs_total`.
#[cfg(test)]
fn is_tree_ns_well_formed(root: &El) -> bool {
    is_tree_ns_well_formed_with_limit(root, MAX_ATTRS_TOTAL)
}

fn is_tree_ns_well_formed_with_limit(root: &El, max_attrs_total: usize) -> bool {
    validate_tree_ns_in_scope(root, &[], max_attrs_total).is_some()
}

fn validate_tree_ns_in_scope(root: &El, outer_frames: &[NsFrame], max_attrs_total: usize) -> Option<usize> {
    fn check(
        el: &El,
        ns: &mut NsScope,
        depth: usize,
        live_ns_decls: usize,
        total_attrs: &mut usize,
        total_elements: &mut usize,
        max_attrs_total: usize,
    ) -> bool {
        if depth > MAX_DEPTH || el.attrs.len() > MAX_ATTRS {
            return false;
        }
        *total_elements = total_elements.saturating_add(1);
        if *total_elements > MAX_ELEMENTS {
            return false;
        }
        *total_attrs = total_attrs.saturating_add(el.attrs.len());
        if *total_attrs > max_attrs_total {
            return false;
        }
        if el.attrs.len() <= 8 {
            for (i, (k, _)) in el.attrs.iter().enumerate() {
                if el.attrs.get(i + 1..).is_some_and(|rest| rest.iter().any(|(ok, _)| ok == k)) {
                    return false;
                }
            }
        } else {
            let mut seen_attrs: HashSet<&str> = HashSet::with_capacity(el.attrs.len());
            for (k, _) in &el.attrs {
                if !seen_attrs.insert(k.as_str()) {
                    return false;
                }
            }
        }
        ns.push(el);
        let el_ns_decls = ns.frames.last().map_or(0, |f| f.as_slice().len());
        let next_live_ns = live_ns_decls.saturating_add(el_ns_decls);
        if next_live_ns > MAX_ATTRS {
            ns.pop();
            return false;
        }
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
                Node::El(c) => check(c, ns, depth + 1, next_live_ns, total_attrs, total_elements, max_attrs_total),
                _ => true,
            });
        ns.pop();
        children_ok
    }
    let hoisted = outer_hoisted_ns_count(root, outer_frames);
    if root.attrs.len().saturating_add(hoisted) > MAX_ATTRS {
        return None;
    }
    let mut total_attrs = hoisted;
    let mut total_elements = 0usize;
    let mut ns = NsScope { frames: outer_frames.to_vec(), preserve_space: vec![false; outer_frames.len()] };
    check(root, &mut ns, 0, hoisted, &mut total_attrs, &mut total_elements, max_attrs_total).then_some(total_elements)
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
    is_block_element_at_depth(ns, el, 0)
}

fn sdt_content_has_block(ns: &mut NsScope, container: &El, depth: usize) -> bool {
    if depth > MAX_DEPTH {
        return false;
    }
    ns.push(container);
    let has_blk = container.children.iter().any(|cn| match cn {
        Node::El(b) if ns.mc_local_el(b) == Some("AlternateContent") => {
            if let Some(branch) = select_mc_branch(ns, b) {
                ns.push(b);
                let found = sdt_content_has_block(ns, branch, depth + 2);
                ns.pop();
                found
            } else {
                false
            }
        }
        Node::El(b) if matches!(ns.w_local_el(b), Some("customXml" | "smartTag" | "ins" | "moveTo")) => sdt_content_has_block(ns, b, depth + 1),
        Node::El(b) => is_block_element_at_depth(ns, b, depth + 1),
        _ => false,
    });
    ns.pop();
    has_blk
}

fn is_block_element_at_depth(ns: &mut NsScope, el: &El, depth: usize) -> bool {
    if depth > MAX_DEPTH {
        return false;
    }
    if ns.mc_local_el(el) == Some("AlternateContent") {
        return classify_mc_alternate_content(ns, el, depth) == McBranchKind::Block;
    }
    ns.push(el);
    let res = match ns.w_local(&el.name) {
        Some("p" | "tbl") => true,
        Some("sdt") => el.children.iter().any(|n| match n {
            Node::El(c) if ns.w_local_el(c) == Some("sdtContent") => sdt_content_has_block(ns, c, depth + 1),
            _ => false,
        }),
        _ => false,
    };
    ns.pop();
    res
}

fn is_marker_element_at_depth(ns: &NsScope, el: &El, depth: usize) -> bool {
    matches!(
        ns.w_local_el_at_depth(el, depth),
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
    if ctx.ns.mc_local_el(el) == Some("AlternateContent") {
        let Some(branch_idx) = select_mc_branch_index(&mut ctx.ns, el) else {
            return;
        };
        ctx.ns.push(el);
        if let Some(Node::El(branch)) = el.children.get_mut(branch_idx) {
            normalize_el(branch, ctx, in_block_container, depth + 1);
        }
        ctx.ns.pop();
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
    ns_depth: usize,
    ppr: Option<El>,
    shell_cost: Cost,
    ppr_cost: Cost,
}

struct RunTemplate {
    name: String,
    attrs: Vec<(String, String)>,
    ns_depth: usize,
    rpr: Option<El>,
    shell_cost: Cost,
    rpr_cost: Cost,
}

struct TextTag<'a> {
    name: &'a str,
    attrs: &'a [(String, String)],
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

struct PprShell {
    name: String,
    attrs: Vec<(String, String)>,
}

fn split_sect_pr(ppr: Option<El>, ctx: &mut NormCtx) -> (Option<El>, Option<(El, PprShell)>) {
    let Some(mut pr) = ppr else {
        return (None, None);
    };
    let ppr_start = ctx.ns.depth();
    ctx.ns.push(&pr);
    let mut sect_pr: Option<El> = None;
    let mut kept = Vec::with_capacity(pr.children.len());
    for child in pr.children {
        match child {
            Node::El(mut s) if ctx.ns.w_local_el(&s) == Some("sectPr") => {
                if sect_pr.is_none() {
                    if !apply_ns_frames(&mut s, ctx.ns.frames.get(ppr_start..).unwrap_or_default(), &mut ctx.budget) {
                        ctx.ns.pop();
                        return (None, None);
                    }
                    sect_pr = Some(s);
                }
            }
            other => kept.push(other),
        }
    }
    ctx.ns.pop();
    pr.children = kept;
    let Some(sect) = sect_pr else {
        return (Some(pr), None);
    };
    let shell = PprShell { name: pr.name.clone(), attrs: pr.attrs.clone() };
    let has_other_props = !pr.children.is_empty() || pr.attrs.iter().any(|(k, _)| !is_ns_decl_attr(k));
    (has_other_props.then_some(pr), Some((sect, shell)))
}

fn attach_sect_pr(out: &mut Vec<Node>, mut sect_pr: El, ppr_shell: PprShell, ptpl: &ParaTemplate, ctx: &mut NormCtx) {
    if ctx.budget.exhausted {
        return;
    }
    let last_idx = out.iter().rposition(|n| match n {
        Node::El(e) => !is_marker_element_at_depth(&ctx.ns, e, ptpl.ns_depth),
        _ => false,
    });
    if let Some(idx) = last_idx
        && let Some(Node::El(last_p)) = out.get_mut(idx)
        && ctx.ns.w_local_el_at_depth(last_p, ptpl.ns_depth) == Some("p")
    {
        let shadow_start = ctx.ns.depth();
        ctx.ns.push(last_p);
        let existing_ppr_idx = last_p.children.iter().position(|n| matches!(n, Node::El(c) if ctx.ns.w_local_el(c) == Some("pPr")));
        if let Some(ppr_idx) = existing_ppr_idx {
            if let Some(Node::El(existing_ppr)) = last_p.children.get_mut(ppr_idx) {
                ctx.ns.push(existing_ppr);
                let already_has_sect = existing_ppr.children.iter().any(|n| matches!(n, Node::El(c) if ctx.ns.w_local_el(c) == Some("sectPr")));
                if !already_has_sect {
                    if restore_shadowed_ns_frames(&mut sect_pr, &ctx.ns, ptpl.ns_depth, shadow_start, &mut ctx.budget) {
                        existing_ppr.children.push(Node::El(sect_pr));
                    }
                    ctx.ns.pop();
                    ctx.ns.pop();
                    return;
                }
                ctx.ns.pop();
            }
        } else {
            let ppr_cost = el_shell_cost(&ppr_shell.name, &ppr_shell.attrs);
            if ctx.budget.charge(ppr_cost) {
                let mut new_ppr = El { name: ppr_shell.name, attrs: ppr_shell.attrs, children: vec![Node::El(sect_pr)] };
                if restore_shadowed_ns_frames(&mut new_ppr, &ctx.ns, ptpl.ns_depth, shadow_start, &mut ctx.budget) {
                    last_p.children.insert(0, Node::El(new_ppr));
                }
            }
            ctx.ns.pop();
            return;
        }
        ctx.ns.pop();
    }

    let cost = ptpl.shell_cost.add(el_shell_cost(&ppr_shell.name, &ppr_shell.attrs));
    if !ctx.budget.charge(cost) {
        return;
    }
    let ppr_el = El { name: ppr_shell.name, attrs: ppr_shell.attrs, children: vec![Node::El(sect_pr)] };
    let trailing = El { name: ptpl.name.clone(), attrs: ptpl.attrs.clone(), children: vec![Node::El(ppr_el)] };
    let insert_at = last_idx.map_or(0, |i| i + 1);
    out.insert(insert_at, Node::El(trailing));
}

/// Split a `<w:p>` whose direct `<w:r>/<w:t>` contains block elements (`w:p`, `w:tbl`, `w:sdt`)
/// into sibling block elements, keeping leading/trailing inline content in its own `<w:p>` only
/// when non-empty.
fn lift_blocks_from_para(para: El, ctx: &mut NormCtx) -> Vec<Node> {
    ctx.ns.push(&para);
    let para_ns_depth = ctx.ns.depth();
    let shell_cost = el_shell_cost(&para.name, &para.attrs);
    let (raw_ppr, children) = extract_first_prop(para.children, &ctx.ns, "pPr");
    let (ppr, sect_pr) = split_sect_pr(raw_ppr, ctx);
    if ctx.budget.exhausted {
        ctx.ns.pop();
        return Vec::new();
    }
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
    let ptpl = ParaTemplate { name: para.name, attrs: para.attrs, ns_depth: para_ns_depth, ppr, shell_cost, ppr_cost };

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
        if let Some((sect, shell)) = sect_pr {
            attach_sect_pr(&mut out, sect, shell, &ptpl, ctx);
        }
    }
    ctx.ns.pop();
    out
}

fn build_run_template(run: El, ctx: &mut NormCtx) -> Option<(RunTemplate, Vec<Node>)> {
    let run_ns_depth = ctx.ns.depth();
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
    Some((RunTemplate { name: run.name, attrs: run.attrs, ns_depth: run_ns_depth, rpr, shell_cost, rpr_cost }, children))
}

fn text_tag_has_block(ns: &mut NsScope, t: &El) -> bool {
    ns.push(t);
    let has_blk = t.children.iter().any(|cn| matches!(cn, Node::El(b) if is_block_element(ns, b)));
    ns.pop();
    has_blk
}

fn lift_blocks_from_run(run: El, ptpl: &ParaTemplate, ctx: &mut NormCtx, cur_inline: &mut Vec<Node>, out: &mut Vec<Node>) {
    ctx.ns.push(&run);
    let Some((rtpl, children)) = build_run_template(run, ctx) else {
        ctx.ns.pop();
        return;
    };

    let mut pending: Vec<El> = Vec::new();
    for child in children {
        if ctx.budget.exhausted {
            break;
        }
        match child {
            Node::El(mut t) if is_text_tag(&ctx.ns, &t) && text_tag_has_block(&mut ctx.ns, &t) => {
                attach_custom_note_mark(&mut t, &mut pending, ctx);
                flush_pending_run(&mut pending, &rtpl, &mut ctx.budget, cur_inline);
                if ctx.budget.exhausted {
                    break;
                }
                lift_blocks_from_text_tag(t, ptpl, &rtpl, ctx, cur_inline, out);
            }
            Node::El(other) => {
                pending.push(other);
            }
            _ => {}
        }
    }
    flush_pending_run(&mut pending, &rtpl, &mut ctx.budget, cur_inline);
    ctx.ns.pop();
}

#[derive(Default)]
struct PendingText(Vec<String>);

impl PendingText {
    fn push(&mut self, s: String) {
        if !s.is_empty() {
            self.0.push(s);
        }
    }

    fn take_if_significant(&mut self, preserve_space: bool, budget: &mut Budget) -> Option<String> {
        if self.0.is_empty() {
            return None;
        }
        let keep = preserve_space || self.0.iter().any(|s| !is_xml_blank(s));
        if !keep {
            self.0.clear();
            return None;
        }
        if self.0.len() == 1 {
            return self.0.pop();
        }
        let total_len = self.0.iter().fold(0usize, |acc, s| acc.saturating_add(s.len()));
        if budget.used_bytes.saturating_add(total_len) > budget.max_bytes {
            self.0.clear();
            budget.fail();
            return None;
        }
        let mut joined = String::with_capacity(total_len);
        for part in self.0.drain(..) {
            joined.push_str(&part);
        }
        Some(joined)
    }

    fn drain_if_significant_into(&mut self, preserve_space: bool, dst: &mut PendingText) {
        if self.0.is_empty() {
            return;
        }
        let keep = preserve_space || self.0.iter().any(|s| !is_xml_blank(s));
        if keep {
            dst.0.append(&mut self.0);
        } else {
            self.0.clear();
        }
    }

    fn flush_into_run(&mut self, preserve_space: bool, rtpl: &RunTemplate, tag: &TextTag<'_>, budget: &mut Budget, out: &mut Vec<Node>) {
        if let Some(text) = self.take_if_significant(preserve_space, budget)
            && let Some(run_el) = make_text_run(rtpl, tag, text, budget)
        {
            out.push(Node::El(run_el));
        }
    }
}

fn mc_selected_branch_has_preserved_text(ns: &mut NsScope, ac: &El, depth: usize) -> bool {
    if depth > MAX_DEPTH {
        return false;
    }
    let Some(branch) = select_mc_branch(ns, ac) else {
        return false;
    };
    ns.push(ac);
    ns.push(branch);
    let preserve_space = ns.preserve_space();
    let found = branch.children.iter().any(|n| match n {
        Node::Text(s) | Node::CData(s) => preserve_space && !s.is_empty(),
        Node::El(c) if ns.mc_local_el(c) == Some("AlternateContent") => mc_selected_branch_has_preserved_text(ns, c, depth + 1),
        _ => false,
    });
    ns.pop();
    ns.pop();
    found
}

struct BlockLift<'a> {
    ptpl: &'a ParaTemplate,
    rtpl: &'a RunTemplate,
    tag: &'a TextTag<'a>,
    para_ns_start: usize,
    run_ns_start: usize,
    ctx: &'a mut NormCtx,
    cur_inline: &'a mut Vec<Node>,
    out: &'a mut Vec<Node>,
}

impl BlockLift<'_> {
    fn lift_children(&mut self, children: Vec<Node>, depth: usize) {
        let preserve_space = self.ctx.ns.preserve_space();
        let mut pending_text = PendingText::default();
        for item in children {
            if self.ctx.budget.exhausted {
                break;
            }
            match item {
                Node::Text(s) | Node::CData(s) => pending_text.push(s),
                Node::Pi { .. } | Node::Comment(_) => {}
                Node::El(mut blk) if is_block_element(&mut self.ctx.ns, &blk) => {
                    pending_text.flush_into_run(preserve_space, self.rtpl, self.tag, &mut self.ctx.budget, self.cur_inline);
                    if self.ctx.budget.exhausted {
                        break;
                    }
                    if depth < MAX_DEPTH
                        && self.ctx.ns.mc_local_el(&blk) == Some("AlternateContent")
                        && mc_selected_branch_has_preserved_text(&mut self.ctx.ns, &blk, depth)
                    {
                        self.lift_mc_block_branch(blk, depth);
                        continue;
                    }
                    flush_inline_to_blocks(self.cur_inline, self.ptpl, self.ctx, self.out);
                    if !apply_ns_frames(&mut blk, self.ctx.ns.frames.get(self.para_ns_start..).unwrap_or_default(), &mut self.ctx.budget) {
                        break;
                    }
                    inherit_para_and_run_props(&mut blk, self.ptpl, self.rtpl, self.ctx);
                    if !self.ctx.budget.exhausted {
                        self.out.push(Node::El(blk));
                    }
                }
                Node::El(inner) => {
                    pending_text.flush_into_run(preserve_space, self.rtpl, self.tag, &mut self.ctx.budget, self.cur_inline);
                    if !self.ctx.budget.exhausted {
                        push_nested_inline_node(inner, self.rtpl, self.tag, self.run_ns_start, self.ctx, self.cur_inline, &mut false);
                    }
                }
            }
        }
        if !self.ctx.budget.exhausted {
            pending_text.flush_into_run(preserve_space, self.rtpl, self.tag, &mut self.ctx.budget, self.cur_inline);
        }
    }

    fn lift_mc_block_branch(&mut self, ac: El, depth: usize) {
        let Some(branch_idx) = select_mc_branch_index(&mut self.ctx.ns, &ac) else {
            return;
        };
        self.ctx.ns.push(&ac);
        if let Some(Node::El(branch)) = ac.children.into_iter().nth(branch_idx) {
            self.ctx.ns.push(&branch);
            self.lift_children(branch.children, depth + 1);
            self.ctx.ns.pop();
        }
        self.ctx.ns.pop();
    }
}

fn lift_blocks_from_text_tag(t: El, ptpl: &ParaTemplate, rtpl: &RunTemplate, ctx: &mut NormCtx, cur_inline: &mut Vec<Node>, out: &mut Vec<Node>) {
    ctx.ns.push(&t);
    let shell_cost = el_shell_cost(&t.name, &t.attrs);
    let tag = TextTag { name: &t.name, attrs: &t.attrs, shell_cost };
    let para_ns_start = ptpl.ns_depth.saturating_sub(1);
    let run_ns_start = rtpl.ns_depth.saturating_sub(1);
    let mut lift = BlockLift { ptpl, rtpl, tag: &tag, para_ns_start, run_ns_start, ctx, cur_inline, out };
    lift.lift_children(t.children, 0);
    lift.ctx.ns.pop();
}

fn flush_inline_to_blocks(cur_inline: &mut Vec<Node>, ptpl: &ParaTemplate, ctx: &mut NormCtx, out: &mut Vec<Node>) {
    if cur_inline.is_empty() || ctx.budget.exhausted {
        return;
    }
    let has_content = cur_inline.iter().any(|n| match n {
        Node::El(e) => !is_marker_element_at_depth(&ctx.ns, e, ptpl.ns_depth),
        Node::Text(s) | Node::CData(s) => !is_xml_blank(s),
        _ => false,
    });
    if !has_content {
        let para_frame_start = ptpl.ns_depth.saturating_sub(1);
        for n in cur_inline.drain(..) {
            if let Node::El(mut e) = n
                && is_marker_element_at_depth(&ctx.ns, &e, ptpl.ns_depth)
            {
                if !apply_ns_frames(&mut e, ctx.ns.frames.get(para_frame_start..ptpl.ns_depth).unwrap_or_default(), &mut ctx.budget) {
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
    let run_ns_start = rtpl.ns_depth.saturating_sub(1);

    let mut out: Vec<Node> = Vec::new();
    let mut pending: Vec<El> = Vec::new();
    let mut seen_para = false;
    for child in children {
        if ctx.budget.exhausted {
            break;
        }
        match child {
            Node::El(mut t) if is_text_tag(&ctx.ns, &t) && has_element_child(&t) => {
                attach_custom_note_mark(&mut t, &mut pending, ctx);
                flush_pending_run(&mut pending, &rtpl, &mut ctx.budget, &mut out);
                if ctx.budget.exhausted {
                    break;
                }
                ctx.ns.push(&t);
                let shell_cost = el_shell_cost(&t.name, &t.attrs);
                let tag = TextTag { name: &t.name, attrs: &t.attrs, shell_cost };
                flatten_text_children(t.children, &rtpl, &tag, run_ns_start, ctx, &mut out, &mut seen_para);
                ctx.ns.pop();
            }
            Node::El(other) => {
                pending.push(other);
            }
            _ => {}
        }
    }
    flush_pending_run(&mut pending, &rtpl, &mut ctx.budget, &mut out);
    ctx.ns.pop();
    out
}

struct InlineFlatten<'a> {
    rtpl: &'a RunTemplate,
    tag: &'a TextTag<'a>,
    scope_ns_start: usize,
    ctx: &'a mut NormCtx,
    out: &'a mut Vec<Node>,
    seen_para: &'a mut bool,
}

impl InlineFlatten<'_> {
    fn flatten_nodes(&mut self, children: Vec<Node>, depth: usize) {
        let preserve_space = self.ctx.ns.preserve_space();
        let mut pending_text = PendingText::default();
        for item in children {
            if self.ctx.budget.exhausted {
                break;
            }
            match item {
                Node::Text(s) | Node::CData(s) => pending_text.push(s),
                Node::Pi { .. } | Node::Comment(_) => {}
                Node::El(p) if self.ctx.ns.w_local_el(&p) == Some("p") => {
                    pending_text.flush_into_run(preserve_space, self.rtpl, self.tag, &mut self.ctx.budget, self.out);
                    if self.ctx.budget.exhausted {
                        break;
                    }
                    if *self.seen_para {
                        let br_name = match self.rtpl.name.split_once(':') {
                            Some((prefix, _)) => format!("{prefix}:br"),
                            None => "br".to_string(),
                        };
                        let br_cost = Cost { nodes: 1, bytes: NODE_BYTES_OVERHEAD.saturating_add(br_name.len()) };
                        if !self.ctx.budget.charge(br_cost) {
                            break;
                        }
                        let Some(wrapped) = wrap_in_run(self.rtpl, El::new(br_name), &mut self.ctx.budget) else {
                            break;
                        };
                        self.out.push(Node::El(wrapped));
                    }
                    *self.seen_para = true;
                    flatten_nested_para(p, self.rtpl, self.tag, self.scope_ns_start, self.ctx, self.out);
                }
                Node::El(ac)
                    if depth <= MAX_DEPTH
                        && self.ctx.ns.mc_local_el(&ac) == Some("AlternateContent")
                        && classify_mc_alternate_content(&mut self.ctx.ns, &ac, depth) == McBranchKind::Block =>
                {
                    pending_text.flush_into_run(preserve_space, self.rtpl, self.tag, &mut self.ctx.budget, self.out);
                    if !self.ctx.budget.exhausted {
                        self.flatten_mc_block(ac, depth);
                    }
                }
                Node::El(inner) => {
                    pending_text.flush_into_run(preserve_space, self.rtpl, self.tag, &mut self.ctx.budget, self.out);
                    if !self.ctx.budget.exhausted {
                        push_nested_inline_node(inner, self.rtpl, self.tag, self.scope_ns_start, self.ctx, self.out, self.seen_para);
                    }
                }
            }
        }
        if !self.ctx.budget.exhausted {
            pending_text.flush_into_run(preserve_space, self.rtpl, self.tag, &mut self.ctx.budget, self.out);
        }
    }

    fn flatten_mc_block(&mut self, ac: El, depth: usize) {
        let Some(branch_idx) = select_mc_branch_index(&mut self.ctx.ns, &ac) else {
            return;
        };
        self.ctx.ns.push(&ac);
        if let Some(Node::El(branch)) = ac.children.into_iter().nth(branch_idx) {
            self.ctx.ns.push(&branch);
            self.flatten_nodes(branch.children, depth + 1);
            self.ctx.ns.pop();
        }
        self.ctx.ns.pop();
    }

    fn flatten_mc_run_child(&mut self, ac: El, depth: usize) {
        if self.ctx.budget.exhausted || depth > MAX_DEPTH {
            return;
        }
        let Some(branch_idx) = select_mc_branch_index(&mut self.ctx.ns, &ac) else {
            return;
        };
        self.ctx.ns.push(&ac);
        if let Some(Node::El(branch)) = ac.children.into_iter().nth(branch_idx) {
            self.ctx.ns.push(&branch);
            let preserve_space = self.ctx.ns.preserve_space();
            let mut pending: Vec<El> = Vec::new();
            let mut pending_text = PendingText::default();
            for item in branch.children {
                if self.ctx.budget.exhausted {
                    break;
                }
                match item {
                    Node::Text(s) | Node::CData(s) => pending_text.push(s),
                    Node::Pi { .. } | Node::Comment(_) => {}
                    Node::El(mut c) => {
                        if let Some(text) = pending_text.take_if_significant(preserve_space, &mut self.ctx.budget) {
                            flush_pending_run(&mut pending, self.rtpl, &mut self.ctx.budget, self.out);
                            if !self.ctx.budget.exhausted
                                && let Some(run_el) = make_text_run(self.rtpl, self.tag, text, &mut self.ctx.budget)
                            {
                                self.out.push(Node::El(run_el));
                            }
                        }
                        if self.ctx.budget.exhausted {
                            break;
                        }
                        if self.ctx.ns.mc_local_el(&c) == Some("AlternateContent")
                            && classify_mc_alternate_content(&mut self.ctx.ns, &c, depth + 1) == McBranchKind::RunChild
                        {
                            if mc_run_child_needs_flatten(&mut self.ctx.ns, &c, depth + 1) {
                                flush_pending_run(&mut pending, self.rtpl, &mut self.ctx.budget, self.out);
                                self.flatten_mc_run_child(c, depth + 1);
                            } else if apply_ns_frames(&mut c, self.ctx.ns.frames.get(self.rtpl.ns_depth..).unwrap_or_default(), &mut self.ctx.budget)
                            {
                                pending.push(c);
                            }
                        } else if is_text_tag(&self.ctx.ns, &c) && has_element_child(&c) {
                            if !apply_ns_frames(&mut c, self.ctx.ns.frames.get(self.rtpl.ns_depth..).unwrap_or_default(), &mut self.ctx.budget) {
                                break;
                            }
                            attach_custom_note_mark(&mut c, &mut pending, self.ctx);
                            flush_pending_run(&mut pending, self.rtpl, &mut self.ctx.budget, self.out);
                            if self.ctx.budget.exhausted {
                                break;
                            }
                            self.ctx.ns.push(&c);
                            let shell_cost = el_shell_cost(&c.name, &c.attrs);
                            let inner_tag = TextTag { name: &c.name, attrs: &c.attrs, shell_cost };
                            flatten_text_children(c.children, self.rtpl, &inner_tag, self.scope_ns_start, self.ctx, self.out, self.seen_para);
                            self.ctx.ns.pop();
                        } else if is_run_child_element(&self.ctx.ns, &c)
                            && apply_ns_frames(&mut c, self.ctx.ns.frames.get(self.rtpl.ns_depth..).unwrap_or_default(), &mut self.ctx.budget)
                        {
                            pending.push(c);
                        }
                    }
                }
            }
            if !self.ctx.budget.exhausted {
                flush_pending_run(&mut pending, self.rtpl, &mut self.ctx.budget, self.out);
                pending_text.flush_into_run(preserve_space, self.rtpl, self.tag, &mut self.ctx.budget, self.out);
            }
            self.ctx.ns.pop();
        }
        self.ctx.ns.pop();
    }

    fn flatten_mc_inline(&mut self, ac: El, depth: usize) {
        if self.ctx.budget.exhausted || depth > MAX_DEPTH {
            return;
        }
        let Some(branch_idx) = select_mc_branch_index(&mut self.ctx.ns, &ac) else {
            return;
        };
        self.ctx.ns.push(&ac);
        if let Some(Node::El(branch)) = ac.children.into_iter().nth(branch_idx) {
            self.ctx.ns.push(&branch);
            let preserve_space = self.ctx.ns.preserve_space();
            let mut pending_text = PendingText::default();
            for item in branch.children {
                if self.ctx.budget.exhausted {
                    break;
                }
                match item {
                    Node::Text(s) | Node::CData(s) => pending_text.push(s),
                    Node::Pi { .. } | Node::Comment(_) => {}
                    Node::El(mut c) => {
                        pending_text.flush_into_run(preserve_space, self.rtpl, self.tag, &mut self.ctx.budget, self.out);
                        if self.ctx.budget.exhausted {
                            break;
                        }
                        if self.ctx.ns.mc_local_el(&c) == Some("AlternateContent")
                            && classify_mc_alternate_content(&mut self.ctx.ns, &c, depth + 1) == McBranchKind::Inline
                            && mc_selected_branch_has_preserved_text(&mut self.ctx.ns, &c, depth + 1)
                        {
                            self.flatten_mc_inline(c, depth + 1);
                        } else if apply_ns_frames(&mut c, self.ctx.ns.frames.get(self.scope_ns_start..).unwrap_or_default(), &mut self.ctx.budget) {
                            inherit_run_props(&mut c, self.rtpl, self.ctx);
                            if !self.ctx.budget.exhausted {
                                self.out.push(Node::El(c));
                            }
                        }
                    }
                }
            }
            if !self.ctx.budget.exhausted {
                pending_text.flush_into_run(preserve_space, self.rtpl, self.tag, &mut self.ctx.budget, self.out);
            }
            self.ctx.ns.pop();
        }
        self.ctx.ns.pop();
    }
}

fn flatten_text_children(
    children: Vec<Node>,
    rtpl: &RunTemplate,
    tag: &TextTag<'_>,
    scope_ns_start: usize,
    ctx: &mut NormCtx,
    out: &mut Vec<Node>,
    seen_para: &mut bool,
) {
    let mut state = InlineFlatten { rtpl, tag, scope_ns_start, ctx, out, seen_para };
    state.flatten_nodes(children, 0);
}

fn flatten_nested_para(p: El, rtpl: &RunTemplate, tag: &TextTag<'_>, scope_ns_start: usize, ctx: &mut NormCtx, out: &mut Vec<Node>) {
    ctx.ns.push(&p);
    let preserve_space = ctx.ns.preserve_space();
    let mut pending_text = PendingText::default();
    for pc in p.children {
        if ctx.budget.exhausted {
            break;
        }
        match pc {
            Node::Text(s) | Node::CData(s) => pending_text.push(s),
            Node::Pi { .. } | Node::Comment(_) => {}
            Node::El(c) if ctx.ns.w_local_el(&c) == Some("pPr") => {
                pending_text.flush_into_run(preserve_space, rtpl, tag, &mut ctx.budget, out);
            }
            Node::El(mut c) => {
                pending_text.flush_into_run(preserve_space, rtpl, tag, &mut ctx.budget, out);
                if ctx.budget.exhausted || !apply_ns_frames(&mut c, ctx.ns.frames.get(scope_ns_start..).unwrap_or_default(), &mut ctx.budget) {
                    break;
                }
                inherit_run_props(&mut c, rtpl, ctx);
                if !ctx.budget.exhausted {
                    out.push(Node::El(c));
                }
            }
        }
    }
    if !ctx.budget.exhausted {
        pending_text.flush_into_run(preserve_space, rtpl, tag, &mut ctx.budget, out);
    }
    ctx.ns.pop();
}

fn push_nested_inline_node(
    mut inner: El,
    rtpl: &RunTemplate,
    tag: &TextTag<'_>,
    scope_ns_start: usize,
    ctx: &mut NormCtx,
    out: &mut Vec<Node>,
    seen_para: &mut bool,
) {
    if ctx.budget.exhausted {
        return;
    }
    let mc_kind = (ctx.ns.mc_local_el(&inner) == Some("AlternateContent")).then(|| classify_mc_alternate_content(&mut ctx.ns, &inner, 0));
    if is_run_child_element(&ctx.ns, &inner) {
        if apply_ns_frames(&mut inner, ctx.ns.frames.get(rtpl.ns_depth..).unwrap_or_default(), &mut ctx.budget)
            && let Some(wrapped) = wrap_in_run(rtpl, inner, &mut ctx.budget)
        {
            out.push(Node::El(wrapped));
        }
    } else if mc_kind == Some(McBranchKind::RunChild) {
        if mc_run_child_needs_flatten(&mut ctx.ns, &inner, 0) {
            let mut state = InlineFlatten { rtpl, tag, scope_ns_start, ctx, out, seen_para };
            state.flatten_mc_run_child(inner, 0);
        } else if apply_ns_frames(&mut inner, ctx.ns.frames.get(rtpl.ns_depth..).unwrap_or_default(), &mut ctx.budget)
            && let Some(wrapped) = wrap_in_run(rtpl, inner, &mut ctx.budget)
        {
            out.push(Node::El(wrapped));
        }
    } else if mc_kind == Some(McBranchKind::Inline) && mc_selected_branch_has_preserved_text(&mut ctx.ns, &inner, 0) {
        let mut state = InlineFlatten { rtpl, tag, scope_ns_start, ctx, out, seen_para };
        state.flatten_mc_inline(inner, 0);
    } else if is_inline_element(&ctx.ns, &inner) || mc_kind == Some(McBranchKind::Inline) {
        if apply_ns_frames(&mut inner, ctx.ns.frames.get(scope_ns_start..).unwrap_or_default(), &mut ctx.budget) {
            inherit_run_props(&mut inner, rtpl, ctx);
            if !ctx.budget.exhausted {
                out.push(Node::El(inner));
            }
        }
    } else {
        let Some(len) = fallback_text_len(&mut ctx.ns, &inner) else {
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
        let fallback = collect_fallback_text(&mut ctx.ns, &inner);
        if !fallback.is_empty()
            && let Some(run_el) = make_text_run(rtpl, tag, fallback, &mut ctx.budget)
        {
            out.push(Node::El(run_el));
        }
    }
}

fn mc_run_child_needs_flatten(ns: &mut NsScope, ac: &El, depth: usize) -> bool {
    if depth > MAX_DEPTH {
        return false;
    }
    let Some(branch) = select_mc_branch(ns, ac) else {
        return false;
    };
    ns.push(ac);
    ns.push(branch);
    let preserve_space = ns.preserve_space();
    let found = branch.children.iter().any(|n| match n {
        Node::Text(s) | Node::CData(s) => preserve_space && !s.is_empty(),
        Node::El(c) if ns.mc_local_el(c) == Some("AlternateContent") => mc_run_child_needs_flatten(ns, c, depth + 1),
        Node::El(c) => is_text_tag(ns, c) && has_element_child(c),
        _ => false,
    });
    ns.pop();
    ns.pop();
    found
}

fn inherit_para_and_run_props(blk: &mut El, ptpl: &ParaTemplate, rtpl: &RunTemplate, ctx: &mut NormCtx) {
    let shadow_start = ctx.ns.depth();
    inherit_para_and_run_props_at_depth(blk, ptpl, rtpl, ctx, shadow_start, 0);
}

fn inherit_para_and_run_props_at_depth(blk: &mut El, ptpl: &ParaTemplate, rtpl: &RunTemplate, ctx: &mut NormCtx, shadow_start: usize, depth: usize) {
    if ctx.budget.exhausted || depth > MAX_DEPTH {
        return;
    }
    if ctx.ns.mc_local_el(blk) == Some("AlternateContent") {
        let Some(branch_idx) = select_mc_branch_index(&mut ctx.ns, blk) else {
            return;
        };
        ctx.ns.push(blk);
        if let Some(Node::El(branch)) = blk.children.get_mut(branch_idx) {
            ctx.ns.push(branch);
            for grand in &mut branch.children {
                if ctx.budget.exhausted {
                    break;
                }
                if let Node::El(g) = grand {
                    inherit_para_and_run_props_at_depth(g, ptpl, rtpl, ctx, shadow_start, depth + 1);
                }
            }
            ctx.ns.pop();
        }
        ctx.ns.pop();
        return;
    }
    if ctx.ns.w_local_el(blk) != Some("p") {
        return;
    }
    ctx.ns.push(blk);
    if let Some(pr) = &ptpl.ppr
        && !blk.children.iter().any(|n| matches!(n, Node::El(c) if ctx.ns.w_local_el(c) == Some("pPr")))
    {
        if !ctx.budget.charge(ptpl.ppr_cost) {
            ctx.ns.pop();
            return;
        }
        let mut pr = pr.clone();
        if !restore_shadowed_ns_frames(&mut pr, &ctx.ns, ptpl.ns_depth, shadow_start, &mut ctx.budget) {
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
                inherit_run_props_at_depth(r, rtpl, ctx, shadow_start, 0);
            }
        }
    }
    ctx.ns.pop();
}

fn inherit_run_props(el: &mut El, rtpl: &RunTemplate, ctx: &mut NormCtx) {
    let shadow_start = ctx.ns.depth();
    inherit_run_props_at_depth(el, rtpl, ctx, shadow_start, 0);
}

fn inherit_run_props_at_depth(el: &mut El, rtpl: &RunTemplate, ctx: &mut NormCtx, shadow_start: usize, depth: usize) {
    let Some(pr) = &rtpl.rpr else {
        return;
    };
    if ctx.budget.exhausted || depth > MAX_DEPTH {
        return;
    }
    if ctx.ns.mc_local_el(el) == Some("AlternateContent") {
        let Some(branch_idx) = select_mc_branch_index(&mut ctx.ns, el) else {
            return;
        };
        ctx.ns.push(el);
        if let Some(Node::El(branch)) = el.children.get_mut(branch_idx) {
            ctx.ns.push(branch);
            for grand in &mut branch.children {
                if ctx.budget.exhausted {
                    break;
                }
                if let Node::El(g) = grand {
                    inherit_run_props_at_depth(g, rtpl, ctx, shadow_start, depth + 1);
                }
            }
            ctx.ns.pop();
        }
        ctx.ns.pop();
        return;
    }
    if ctx.ns.w_local_el(el) == Some("hyperlink") {
        ctx.ns.push(el);
        for child in &mut el.children {
            if ctx.budget.exhausted {
                break;
            }
            if let Node::El(c) = child {
                inherit_run_props_at_depth(c, rtpl, ctx, shadow_start, depth + 1);
            }
        }
        ctx.ns.pop();
        return;
    }
    if ctx.ns.w_local_el(el) != Some("r") {
        return;
    }
    ctx.ns.push(el);
    let has_rpr = el.children.iter().any(|n| matches!(n, Node::El(c) if ctx.ns.w_local_el(c) == Some("rPr")));
    if has_rpr || !ctx.budget.charge(rtpl.rpr_cost) {
        ctx.ns.pop();
        return;
    }
    let mut pr = pr.clone();
    let ok = restore_shadowed_ns_frames(&mut pr, &ctx.ns, rtpl.ns_depth, shadow_start, &mut ctx.budget);
    ctx.ns.pop();
    if ok {
        el.children.insert(0, Node::El(pr));
    }
}

fn wrap_children_in_run(rtpl: &RunTemplate, items: Vec<El>, budget: &mut Budget) -> Option<El> {
    if !budget.charge(rtpl.shell_cost.add(rtpl.rpr_cost)) {
        return None;
    }
    let mut children = Vec::with_capacity(items.len() + usize::from(rtpl.rpr.is_some()));
    if let Some(pr) = &rtpl.rpr {
        children.push(Node::El(pr.clone()));
    }
    children.extend(items.into_iter().map(Node::El));
    Some(El { name: rtpl.name.clone(), attrs: rtpl.attrs.clone(), children })
}

fn flush_pending_run(pending: &mut Vec<El>, rtpl: &RunTemplate, budget: &mut Budget, out: &mut Vec<Node>) {
    if pending.is_empty() || budget.exhausted {
        pending.clear();
        return;
    }
    let items = std::mem::take(pending);
    if let Some(wrapped) = wrap_children_in_run(rtpl, items, budget) {
        out.push(Node::El(wrapped));
    }
}

fn has_custom_mark_follows(ns: &NsScope, el: &El) -> bool {
    let mut unqualified: Option<&str> = None;
    for (k, v) in &el.attrs {
        if let Some((prefix, local)) = k.split_once(':') {
            if local == "customMarkFollows" && matches!(ns.uri_of_with_at_depth(el, prefix, ns.depth()), Some(W_NS | W_NS_STRICT)) {
                return !matches!(v.trim(), "0" | "false" | "off" | "False" | "FALSE");
            }
        } else if k == "customMarkFollows" && unqualified.is_none() {
            unqualified = Some(v.as_str());
        }
    }
    unqualified.is_some_and(|v| !matches!(v.trim(), "0" | "false" | "off" | "False" | "FALSE"))
}

fn el_ends_with_custom_note_ref(ns: &mut NsScope, el: &El, depth: usize) -> bool {
    if depth > MAX_DEPTH {
        return false;
    }
    if ns.mc_local_el(el) == Some("AlternateContent") {
        let Some(branch) = select_mc_branch(ns, el) else {
            return false;
        };
        ns.push(el);
        ns.push(branch);
        let found = branch
            .children
            .iter()
            .rev()
            .filter_map(|n| match n {
                Node::El(c) if ns.w_local_el(c) != Some("rPr") => Some(c),
                _ => None,
            })
            .next()
            .is_some_and(|last| el_ends_with_custom_note_ref(ns, last, depth + 1));
        ns.pop();
        ns.pop();
        return found;
    }
    matches!(ns.w_local_el(el), Some("footnoteReference" | "endnoteReference")) && has_custom_mark_follows(ns, el)
}

fn pending_expects_custom_note_mark(ns: &mut NsScope, pending: &[El]) -> bool {
    pending.iter().rev().find(|el| ns.w_local_el(el) != Some("rPr")).is_some_and(|last| el_ends_with_custom_note_ref(ns, last, 0))
}

/// If `pending` ends with a custom-mark footnote/endnote reference (`w:customMarkFollows` on, with
/// no unwrapped `<w:t>` after it yet) and `t` is a `<w:t>` about to be repaired, collect `t`'s
/// significant direct text groups in document order (excluding descendant text) into a `<w:t>`
/// appended to `pending` so the mark stays paired with its reference in the same run while nested
/// elements remain in `t` for normal repair.
fn attach_custom_note_mark(t: &mut El, pending: &mut Vec<El>, ctx: &mut NormCtx) {
    if ctx.budget.exhausted || ctx.ns.w_local_el(t) != Some("t") || !pending_expects_custom_note_mark(&mut ctx.ns, pending) {
        return;
    }
    if !t.children.iter().any(|n| matches!(n, Node::Text(_) | Node::CData(_))) {
        return;
    }
    ctx.ns.push(t);
    let preserve_space = ctx.ns.preserve_space();
    ctx.ns.pop();

    let mut kept: Vec<Node> = Vec::with_capacity(t.children.len());
    let mut group = PendingText::default();
    let mut mark = PendingText::default();

    for node in std::mem::take(&mut t.children) {
        match node {
            Node::Text(s) | Node::CData(s) => group.push(s),
            Node::Pi { .. } | Node::Comment(_) => {}
            Node::El(_) => {
                group.drain_if_significant_into(preserve_space, &mut mark);
                kept.push(node);
            }
        }
    }
    group.drain_if_significant_into(preserve_space, &mut mark);
    t.children = kept;

    let Some(mark_text) = mark.take_if_significant(true, &mut ctx.budget) else {
        return;
    };
    let shell_cost = el_shell_cost(&t.name, &t.attrs);
    let tag = TextTag { name: &t.name, attrs: &t.attrs, shell_cost };
    if let Some(mark_el) = make_text_el(&tag, mark_text, &mut ctx.budget) {
        pending.push(mark_el);
    }
}

fn wrap_in_run(rtpl: &RunTemplate, child: El, budget: &mut Budget) -> Option<El> {
    wrap_children_in_run(rtpl, vec![child], budget)
}

fn make_text_el(tag: &TextTag<'_>, text: String, budget: &mut Budget) -> Option<El> {
    let add_space_attr =
        (text.starts_with(char::is_whitespace) || text.ends_with(char::is_whitespace)) && !tag.attrs.iter().any(|(k, _)| k == "xml:space");
    if add_space_attr && tag.attrs.len() >= MAX_ATTRS {
        budget.fail();
        return None;
    }
    let extra_attr_bytes = if add_space_attr { "xml:space".len() + "preserve".len() + ATTR_BYTES_OVERHEAD } else { 0 };
    let text_cost = Cost { nodes: 1, bytes: NODE_BYTES_OVERHEAD.saturating_add(text.len()).saturating_add(extra_attr_bytes) };
    if !budget.charge(tag.shell_cost.add(text_cost)) {
        return None;
    }
    let mut attrs = tag.attrs.to_vec();
    if add_space_attr {
        attrs.push(("xml:space".into(), "preserve".into()));
    }
    Some(El { name: tag.name.to_string(), attrs, children: vec![Node::Text(text)] })
}

fn make_text_run(rtpl: &RunTemplate, tag: &TextTag<'_>, text: String, budget: &mut Budget) -> Option<El> {
    let t = make_text_el(tag, text, budget)?;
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
    fn inline_flatten_drops_xml_indentation_and_preserves_explicit_space() {
        let para_text = |xml: &str| -> String {
            let out = normalize_xml(xml.as_bytes()).expect("should normalize");
            let root = parse_strict_ns(&out);
            let body = root
                .children
                .iter()
                .find_map(|n| match n {
                    Node::El(e) if e.name == "w:body" => Some(e),
                    _ => None,
                })
                .expect("expected w:body");
            let paras: Vec<String> = body
                .children
                .iter()
                .filter_map(|n| match n {
                    Node::El(e) if e.name == "w:p" => Some(e.deep_text()),
                    _ => None,
                })
                .collect();
            assert_eq!(paras.len(), 1, "expected one paragraph: {}", String::from_utf8_lossy(&out));
            paras.into_iter().next().unwrap_or_default()
        };

        // Pretty-printed paragraph nested inside a hyperlink (no xml:space="preserve").
        let pretty_hyperlink =
            format!("{DOC_OPEN}<w:p><w:hyperlink><w:r><w:t>\n  <w:p><w:r><w:t>X</w:t></w:r></w:p>\n</w:t></w:r></w:hyperlink></w:p>{DOC_CLOSE}");
        assert_eq!(para_text(&pretty_hyperlink), "X");

        // Pretty-printed inline children inside a body paragraph's w:t (no xml:space="preserve").
        let pretty_inline = format!("{DOC_OPEN}<w:p><w:r><w:t>\n  <w:r><w:t>X</w:t></w:r>\n</w:t></w:r></w:p>{DOC_CLOSE}");
        assert_eq!(para_text(&pretty_inline), "X");

        // Explicit xml:space="preserve" keeps whitespace-only fragments in both inline flatten paths.
        let preserved_hyperlink = format!(
            r#"{DOC_OPEN}<w:p><w:hyperlink><w:r><w:t xml:space="preserve"> <w:p><w:r><w:t>X</w:t></w:r></w:p> </w:t></w:r></w:hyperlink></w:p>{DOC_CLOSE}"#
        );
        assert_eq!(para_text(&preserved_hyperlink), " X ");

        let preserved_inline = format!(r#"{DOC_OPEN}<w:p><w:r><w:t xml:space="preserve"> <w:r><w:t>X</w:t></w:r> </w:t></w:r></w:p>{DOC_CLOSE}"#);
        assert_eq!(para_text(&preserved_inline), " X ");

        // Adjacent text and CDATA coalesce before applying the blank-indentation filter:
        // spaces belonging to a neighboring text fragment survive, while standalone blank CDATA
        // around nested elements is still discarded.
        let adjacent_cdata_inline = format!(r#"{DOC_OPEN}<w:p><w:r><w:t>A<![CDATA[ ]]><w:r><w:t>B</w:t></w:r></w:t></w:r></w:p>{DOC_CLOSE}"#);
        assert_eq!(para_text(&adjacent_cdata_inline), "A B");

        let leading_cdata_inline = format!(r#"{DOC_OPEN}<w:p><w:r><w:t><![CDATA[ ]]>A<w:r><w:t>B</w:t></w:r></w:t></w:r></w:p>{DOC_CLOSE}"#);
        assert_eq!(para_text(&leading_cdata_inline), " AB");

        let standalone_blank_cdata = format!(r#"{DOC_OPEN}<w:p><w:r><w:t><![CDATA[  ]]><w:r><w:t>B</w:t></w:r></w:t></w:r></w:p>{DOC_CLOSE}"#);
        assert_eq!(para_text(&standalone_blank_cdata), "B");

        let nested_para_cdata = format!(
            r#"{DOC_OPEN}<w:p><w:hyperlink><w:r><w:t><w:p>A<![CDATA[ ]]><w:r><w:t>B</w:t></w:r></w:p></w:t></w:r></w:hyperlink></w:p>{DOC_CLOSE}"#
        );
        assert_eq!(para_text(&nested_para_cdata), "A B");

        let fallback_cdata = format!(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:x="urn:x"><w:body><w:p><w:r><w:t><x:box>A<![CDATA[ ]]><w:r><w:t>B</w:t></w:r></x:box></w:t></w:r></w:p>{DOC_CLOSE}"#
        );
        assert_eq!(para_text(&fallback_cdata), "A B");

        // Block-lift path also preserves space coalesced from adjacent CDATA before a lifted block.
        let block_lift_cdata = format!(r#"{DOC_OPEN}<w:p><w:r><w:t>A<![CDATA[ ]]><w:p><w:r><w:t>B</w:t></w:r></w:p></w:t></w:r></w:p>{DOC_CLOSE}"#);
        let block_out = normalize_xml(block_lift_cdata.as_bytes()).expect("block lift cdata");
        let block_root = parse_strict_ns(&block_out);
        let block_paras: Vec<String> = block_root
            .children
            .iter()
            .find_map(|n| match n {
                Node::El(e) if e.name == "w:body" => Some(e),
                _ => None,
            })
            .expect("w:body")
            .children
            .iter()
            .filter_map(|n| match n {
                Node::El(e) if e.name == "w:p" => Some(e.deep_text()),
                _ => None,
            })
            .collect();
        assert_eq!(block_paras, vec!["A ", "B"]);
    }

    #[test]
    fn fallback_text_drops_xml_indentation_and_preserves_explicit_space() {
        let parse_single_para = |xml: &str| -> (String, usize) {
            let out = normalize_xml(xml.as_bytes()).expect("should normalize");
            let root = parse_strict_ns(&out);
            let body = root
                .children
                .iter()
                .find_map(|n| match n {
                    Node::El(e) if e.name == "w:body" => Some(e),
                    _ => None,
                })
                .expect("expected w:body");
            let paras: Vec<&El> = body
                .children
                .iter()
                .filter_map(|n| match n {
                    Node::El(e) if e.name == "w:p" => Some(e),
                    _ => None,
                })
                .collect();
            assert_eq!(paras.len(), 1, "expected one paragraph: {}", String::from_utf8_lossy(&out));
            let runs = paras[0].children.iter().filter(|n| matches!(n, Node::El(e) if e.name == "w:r")).count();
            (paras[0].deep_text(), runs)
        };

        // Mixed fallback: unrecognized wrapper with pretty-printed indentation around nested run.
        let mixed_fallback = format!(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:x="urn:x"><w:body><w:p><w:r><w:t><x:box>
  <w:r><w:t>X</w:t></w:r>
</x:box></w:t></w:r></w:p>{DOC_CLOSE}"#
        );
        assert_eq!(parse_single_para(&mixed_fallback), ("X".to_string(), 1));

        // Mixed fallback with whitespace-only CDATA fragment drops blank CDATA when not preserved.
        let cdata_fallback = format!(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:x="urn:x"><w:body><w:p><w:r><w:t><x:box><![CDATA[  ]]><w:r><w:t>X</w:t></w:r></x:box></w:t></w:r></w:p>{DOC_CLOSE}"#
        );
        assert_eq!(parse_single_para(&cdata_fallback), ("X".to_string(), 1));

        // Blank-only fallback followed by a sibling run must not emit a separate indentation run.
        let blank_fallback = format!(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:x="urn:x"><w:body><w:p><w:r><w:t><x:box>
  
</x:box><w:r><w:t>X</w:t></w:r></w:t></w:r></w:p>{DOC_CLOSE}"#
        );
        assert_eq!(parse_single_para(&blank_fallback), ("X".to_string(), 1));

        // Explicit xml:space="preserve" on the enclosing w:t preserves fallback spaces (mixed and blank).
        let preserved_mixed = format!(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:x="urn:x"><w:body><w:p><w:r><w:t xml:space="preserve"><x:box> <w:r><w:t>X</w:t></w:r> </x:box></w:t></w:r></w:p>{DOC_CLOSE}"#
        );
        assert_eq!(parse_single_para(&preserved_mixed), (" X ".to_string(), 1));

        let preserved_blank = format!(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:x="urn:x"><w:body><w:p><w:r><w:t xml:space="preserve"><x:box>  </x:box><w:r><w:t>X</w:t></w:r></w:t></w:r></w:p>{DOC_CLOSE}"#
        );
        assert_eq!(parse_single_para(&preserved_blank), ("  X".to_string(), 2));

        // Explicit xml:space="preserve" scoped on the fallback element itself keeps its spaces.
        let scoped_preserve = format!(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:x="urn:x"><w:body><w:p><w:r><w:t><x:box xml:space="preserve"> </x:box><w:r><w:t>X</w:t></w:r></w:t></w:r></w:p>{DOC_CLOSE}"#
        );
        assert_eq!(parse_single_para(&scoped_preserve), (" X".to_string(), 2));

        // Explicit xml:space="default" on the fallback element overrides an outer preserve scope.
        let scoped_default = format!(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:x="urn:x"><w:body><w:p><w:r><w:t xml:space="preserve"><x:box xml:space="default">
  <w:r><w:t>X</w:t></w:r>
</x:box></w:t></w:r></w:p>{DOC_CLOSE}"#
        );
        assert_eq!(parse_single_para(&scoped_default), ("X".to_string(), 1));

        // Verify fallback_text_len stays consistent with collect_fallback_text under both scopes.
        let el = parse_strict_ns(
            br#"<x:box xmlns:x="urn:x" xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:r><w:t>X</w:t></w:r>
</x:box>"#,
        );
        let mut ns = NsScope::default();
        assert_eq!(fallback_text_len(&mut ns, &el), Some(1));
        assert_eq!(collect_fallback_text(&mut ns, &el), "X");
        ns.push_attrs(&[("xml:space".to_string(), "preserve".to_string())]);
        let preserved_text = collect_fallback_text(&mut ns, &el);
        assert_eq!(fallback_text_len(&mut ns, &el), Some(preserved_text.len()));
        assert_eq!(preserved_text, "\n  X\n");

        // Spaces inside recovered `w:t` and `w:delText` leaves survive even without xml:space="preserve",
        // while pretty-printed indentation directly under the unknown wrapper is still dropped.
        let space_leaf_t = format!(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:x="urn:x"><w:body><w:p><w:r><w:t><x:box>
  <w:r><w:t>A</w:t></w:r>
  <w:r><w:t> </w:t></w:r>
  <w:r><w:t>B</w:t></w:r>
</x:box></w:t></w:r></w:p>{DOC_CLOSE}"#
        );
        assert_eq!(parse_single_para(&space_leaf_t), ("A B".to_string(), 1));

        let space_leaf_del = format!(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:x="urn:x"><w:body><w:p><w:r><w:delText><x:box>
  <w:r><w:delText>A</w:delText></w:r>
  <w:r><w:delText> </w:delText></w:r>
  <w:r><w:delText>B</w:delText></w:r>
</x:box></w:delText></w:r></w:p>{DOC_CLOSE}"#
        );
        assert_eq!(parse_single_para(&space_leaf_del), ("A B".to_string(), 1));

        // Direct check that `fallback_text_len` matches `collect_fallback_text` for space-only leaves.
        let leaf_box = parse_strict_ns(
            br#"<x:box xmlns:x="urn:x" xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:r><w:t>A</w:t></w:r>
  <w:r><w:t> </w:t></w:r>
  <w:r><w:t>B</w:t></w:r>
</x:box>"#,
        );
        let mut ns2 = NsScope::default();
        assert_eq!(fallback_text_len(&mut ns2, &leaf_box), Some(3));
        assert_eq!(collect_fallback_text(&mut ns2, &leaf_box), "A B");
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

    #[test]
    fn zip_repair_shares_budget_across_multiple_story_parts() {
        let root_rels = br#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/></Relationships>"#;
        let doc_rels = br#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rIdH1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/header" Target="header1.xml"/><Relationship Id="rIdH2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/header" Target="header2.xml"/></Relationships>"#;
        let rpr = format!(r#"<w:rPr><w:rStyle w:val="{}"/></w:rPr>"#, "S".repeat(2048));
        let wrapped = format!(r#"<w:p><w:r>{rpr}<w:t>{}</w:t></w:r></w:p>"#, "x<w:tab/>".repeat(4));
        let doc = format!("{DOC_OPEN}{wrapped}{DOC_CLOSE}");
        let hdr = format!(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:hdr xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">{wrapped}</w:hdr>"#
        );

        let mut zw = ZipWriter::new();
        zw.add("_rels/.rels", root_rels, Compression::Deflated).expect("rels");
        zw.add("word/_rels/document.xml.rels", doc_rels, Compression::Deflated).expect("doc rels");
        zw.add("word/document.xml", doc.as_bytes(), Compression::Deflated).expect("doc");
        zw.add("word/header1.xml", hdr.as_bytes(), Compression::Deflated).expect("h1");
        zw.add("word/header2.xml", hdr.as_bytes(), Compression::Deflated).expect("h2");
        let zip = zw.finish().expect("zip");

        // Measure one story's added-byte cost by choosing a cap between 1x and 3x a single story's expansion.
        let one_part_fits = PackageLimits { max_added_bytes: 32 * 1024, ..PackageLimits::DEFAULT };
        let mut single_budget = Budget::new(one_part_fits.max_added_nodes, one_part_fits.max_added_bytes);
        assert!(
            normalize_xml_into_budget(doc.as_bytes(), &mut single_budget, one_part_fits.max_part, one_part_fits.max_attrs_total).is_some(),
            "single story fits 32 KiB"
        );

        let tight_combined = PackageLimits { max_added_bytes: 32 * 1024, ..PackageLimits::DEFAULT };
        assert!(
            normalize_package_with_limits(&zip, tight_combined).is_none(),
            "combined expansion across 3 stories must exceed the shared package budget"
        );

        let roomy_combined = PackageLimits { max_added_bytes: 256 * 1024, ..PackageLimits::DEFAULT };
        assert!(normalize_package_with_limits(&zip, roomy_combined).is_some(), "roomy shared budget repairs all three stories");
    }

    #[test]
    fn encrypted_zip_repair_zeroizes_partial_output_on_budget_fallback() {
        use std::cell::Cell;

        let sentinel: &'static [u8] = b"ENCRYPTED_STORED_PLAINTEXT_SENTINEL";
        let root_rels = br#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/></Relationships>"#;
        let big_rpr = format!(r#"<w:rPr><w:rStyle w:val="{}"/></w:rPr>"#, "S".repeat(2048));
        let doc = format!(r#"{DOC_OPEN}<w:p><w:r>{big_rpr}<w:t>{}</w:t></w:r></w:p>{DOC_CLOSE}"#, "x<w:tab/>".repeat(8));

        let mut zw = ZipWriter::new();
        zw.add("_rels/.rels", root_rels, Compression::Deflated).expect("rels");
        zw.add("word/media/secret.bin", sentinel, Compression::Stored).expect("stored secret");
        zw.add("word/document.xml", doc.as_bytes(), Compression::Deflated).expect("doc");
        let zip = zw.finish().expect("zip");

        let tight = PackageLimits { max_added_bytes: 4 * 1024, ..PackageLimits::DEFAULT };
        let before_len = Rc::new(Cell::new(0usize));
        let saw_sentinel = Rc::new(Cell::new(false));
        let wiped_on_drop = Rc::new(Cell::new(false));
        let drop_wipes = Rc::new(Cell::new(0usize));
        let observer: WipeObserver = {
            let before_len = Rc::clone(&before_len);
            let saw_sentinel = Rc::clone(&saw_sentinel);
            let wiped_on_drop = Rc::clone(&wiped_on_drop);
            let drop_wipes = Rc::clone(&drop_wipes);
            Rc::new(move |phase, bytes| match phase {
                WipePhase::BeforeDrop => {
                    before_len.set(bytes.len());
                    if bytes.windows(sentinel.len()).any(|w| w == sentinel) {
                        saw_sentinel.set(true);
                    }
                }
                WipePhase::AfterDrop => {
                    drop_wipes.set(drop_wipes.get() + 1);
                    let expected = before_len.get();
                    // Check the full initialized slice before `clear()` resets len to 0, so a
                    // `Vec::clear()`-only cleanup fails (`bytes.len() == 0 != expected`).
                    if expected >= sentinel.len() && bytes.len() == expected && bytes.iter().all(|&b| b == 0) {
                        wiped_on_drop.set(true);
                    }
                }
                WipePhase::BeforeGrow | WipePhase::AfterGrow => {}
            })
        };

        let res = normalize_package_into(&zip, true, tight, || ZipWriter::to_writer(ZeroizingCursor::with_observer(observer)));
        assert!(res.is_none(), "budget exhaustion must abort ZIP repair");
        assert_eq!(drop_wipes.get(), 1, "production ZeroizingCursor::drop must run once on fallback");
        assert!(saw_sentinel.get(), "stored entry plaintext must have been written into the ZIP sink before fallback");
        assert!(wiped_on_drop.get(), "production Drop must overwrite all initialized bytes with zeros before clearing");

        assert!(normalize_package_encrypted_with_limits(&zip, tight).is_none());
        let ok = normalize_package_encrypted_with_limits(&zip, PackageLimits::DEFAULT).expect("roomy budget succeeds");
        let mut archive = Archive::open(&ok, ZipLimits { max_entries: 64, max_total_bytes: MAX_TOTAL }).expect("valid zip");
        assert_eq!(archive.read("word/media/secret.bin", 1024).expect("read secret").as_deref(), Some(sentinel));
    }

    #[test]
    fn zeroizing_cursor_wipes_old_buffer_before_write_reallocates() {
        use std::cell::Cell;
        use std::io::Write as _;

        let sentinel: &'static [u8] = b"ENCRYPTED_REALLOC_PLAINTEXT_SENTINEL_1234567890";
        let before_len = Rc::new(Cell::new(0usize));
        let saw_sentinel_before_grow_wipe = Rc::new(Cell::new(false));
        let wiped_before_grow_release = Rc::new(Cell::new(false));
        let grow_wipes = Rc::new(Cell::new(0usize));

        let observer: WipeObserver = {
            let before_len = Rc::clone(&before_len);
            let saw_sentinel = Rc::clone(&saw_sentinel_before_grow_wipe);
            let wiped = Rc::clone(&wiped_before_grow_release);
            let grow_wipes = Rc::clone(&grow_wipes);
            Rc::new(move |phase, bytes| match phase {
                WipePhase::BeforeGrow => {
                    before_len.set(bytes.len());
                    if bytes.windows(sentinel.len()).any(|w| w == sentinel) {
                        saw_sentinel.set(true);
                    }
                }
                WipePhase::AfterGrow => {
                    grow_wipes.set(grow_wipes.get() + 1);
                    let expected = before_len.get();
                    if expected >= sentinel.len() && bytes.len() == expected && bytes.iter().all(|&b| b == 0) {
                        wiped.set(true);
                    }
                }
                WipePhase::BeforeDrop | WipePhase::AfterDrop => {}
            })
        };

        let mut cursor = ZeroizingCursor::with_observer(observer);
        cursor.write_all(sentinel).expect("write sentinel");
        let initial_cap = cursor.inner.get_ref().capacity();
        let padding = vec![b'P'; initial_cap.saturating_mul(4).max(4096)];
        cursor.write_all(&padding).expect("write padding forcing growth");

        assert!(cursor.inner.get_ref().capacity() > initial_cap, "second write must grow the buffer");
        assert!(grow_wipes.get() > 0, "buffer growth must invoke the explicit grow-wipe path");
        assert!(saw_sentinel_before_grow_wipe.get(), "old allocation must have held sentinel before grow wipe");
        assert!(wiped_before_grow_release.get(), "old allocation must be overwritten with zeros before release");

        let live_ptr = cursor.inner.get_ref().as_ptr();
        let final_buf = cursor.into_zeroizing();
        assert_eq!(final_buf.as_ptr(), live_ptr, "into_zeroizing must transfer final allocation without reallocating");
        assert_eq!(&final_buf[..sentinel.len()], sentinel);
        assert_eq!(&final_buf[sentinel.len()..], padding.as_slice());
    }

    #[test]
    fn encrypted_story_serialization_over_max_part_zeroizes_output_before_fallback() {
        use std::cell::Cell;

        let sentinel = "ENCRYPTED_SERIALIZED_STORY_SENTINEL";
        let doc = format!(r#"{DOC_OPEN}<w:p><w:r><w:rPr><w:b/></w:rPr><w:t>{sentinel}<w:tab/>A<w:tab/>B</w:t></w:r></w:p>{DOC_CLOSE}"#);
        let fixed_doc = normalize_xml(doc.as_bytes()).expect("story normalizes");
        let fixed_len = fixed_doc.len();
        assert!(fixed_len > doc.len(), "normalization expands story bytes");
        let tight_part_cap = (fixed_len - 1) as u64;
        assert!(doc.len() as u64 <= tight_part_cap, "input fits before repair");

        let before_len = Rc::new(Cell::new(0usize));
        let saw_sentinel = Rc::new(Cell::new(false));
        let wiped_on_drop = Rc::new(Cell::new(false));
        let drop_wipes = Rc::new(Cell::new(0usize));
        let observer: WipeObserver = {
            let before_len = Rc::clone(&before_len);
            let saw_sentinel = Rc::clone(&saw_sentinel);
            let wiped_on_drop = Rc::clone(&wiped_on_drop);
            let drop_wipes = Rc::clone(&drop_wipes);
            Rc::new(move |phase, bytes| match phase {
                WipePhase::BeforeDrop => {
                    before_len.set(bytes.len());
                    if bytes.windows(sentinel.len()).any(|w| w == sentinel.as_bytes()) {
                        saw_sentinel.set(true);
                    }
                }
                WipePhase::AfterDrop => {
                    drop_wipes.set(drop_wipes.get() + 1);
                    let expected = before_len.get();
                    if expected == fixed_len && bytes.len() == expected && bytes.iter().all(|&b| b == 0) {
                        wiped_on_drop.set(true);
                    }
                }
                WipePhase::BeforeGrow | WipePhase::AfterGrow => {}
            })
        };

        let mut budget = Budget::new(MAX_ADDED_NODES, MAX_ADDED_BYTES);
        let observers = NormalizeObservers { output_wipe: Some(observer), ..Default::default() };
        let res = normalize_xml_into_budget_inner(doc.as_bytes(), &mut budget, tight_part_cap, MAX_ATTRS_TOTAL, true, &observers);
        assert!(res.is_none(), "serialized story exceeding max_part must return None");
        assert!(budget.exhausted, "post-serialization max_part breach must mark budget exhausted");
        assert_eq!(drop_wipes.get(), 1, "MaybeWipe::drop must wipe serialized output before returning None");
        assert!(saw_sentinel.get(), "serialized output buffer must hold the plaintext sentinel before wipe");
        assert!(wiped_on_drop.get(), "MaybeWipe::drop must overwrite all serialized bytes with zeros");

        // Full encrypted package path falls back cleanly when max_part is exceeded post-serialization,
        // and succeeds once max_part fits the serialized output.
        let root_rels = br#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/></Relationships>"#;
        let mut zw = ZipWriter::new();
        zw.add("_rels/.rels", root_rels, Compression::Deflated).expect("rels");
        zw.add("word/document.xml", doc.as_bytes(), Compression::Deflated).expect("doc");
        let zip = zw.finish().expect("zip");

        let tight = PackageLimits { max_part: tight_part_cap, ..PackageLimits::DEFAULT };
        assert!(normalize_package_encrypted_with_limits(&zip, tight).is_none());
        let roomy = PackageLimits { max_part: fixed_len as u64, ..PackageLimits::DEFAULT };
        assert!(normalize_package_encrypted_with_limits(&zip, roomy).is_some());
    }

    #[test]
    fn encrypted_story_serialization_wipes_superseded_buffers_on_growth_and_matches_writer() {
        use std::cell::Cell;

        // 1. Byte-for-byte parity with `craft_xml::Writer::document()` + `Writer::tree()`.
        let rich = El {
            name: "w:document".into(),
            attrs: vec![("xmlns:w".into(), W_NS.into()), ("w:attr".into(), "a&b<c>\"d\t\n\r\0".into()), ("bad name".into(), "ignored".into())],
            children: vec![
                Node::Text("plain & <tag> > \r\n\0".into()),
                Node::CData("cdata ]]> tail\0".into()),
                Node::Pi { target: "custom".into(), data: "v\0".into() },
                Node::Pi { target: "xml".into(), data: "skip".into() },
                Node::Comment("ok\0".into()),
                Node::Comment("bad--comment".into()),
                Node::El(El::new("w:empty")),
                Node::El(El { name: "w:collapsed".into(), attrs: Vec::new(), children: vec![Node::Comment("bad-".into())] }),
                Node::El(El::new("1invalid")),
            ],
        };
        let mut w = Writer::document();
        w.tree(&rich);
        let expected_xml = w.finish().into_bytes();
        let actual = serialize_document_maybe_wipe(&rich, false, None).expect("serialize").into_unwiped();
        assert_eq!(actual, expected_xml, "wiping serializer must match craft_xml::Writer byte-for-byte");

        // 2. Encrypted repair wipes every superseded buffer allocation during growth, including
        //    after story plaintext has been appended, and wipes the final buffer on drop.
        let sentinel = "ENCRYPTED_GROWTH_SERIALIZATION_SENTINEL";
        let payload = format!("{sentinel}:{}", "P".repeat(2048));
        let doc = format!(r#"{DOC_OPEN}<w:p><w:r><w:t>{payload}<w:tab/>Tail</w:t></w:r></w:p>{DOC_CLOSE}"#);

        let pending_grow_len = Rc::new(Cell::new(None::<usize>));
        let grow_wipes = Rc::new(Cell::new(0usize));
        let saw_sentinel_before_grow = Rc::new(Cell::new(false));
        let all_grows_zeroed = Rc::new(Cell::new(true));
        let pending_drop_len = Rc::new(Cell::new(None::<usize>));
        let drop_wipes = Rc::new(Cell::new(0usize));
        let all_drops_zeroed = Rc::new(Cell::new(true));

        let observer: WipeObserver = {
            let pending_grow_len = Rc::clone(&pending_grow_len);
            let grow_wipes = Rc::clone(&grow_wipes);
            let saw_sentinel_before_grow = Rc::clone(&saw_sentinel_before_grow);
            let all_grows_zeroed = Rc::clone(&all_grows_zeroed);
            let pending_drop_len = Rc::clone(&pending_drop_len);
            let drop_wipes = Rc::clone(&drop_wipes);
            let all_drops_zeroed = Rc::clone(&all_drops_zeroed);
            Rc::new(move |phase, bytes| match phase {
                WipePhase::BeforeGrow => {
                    pending_grow_len.set(Some(bytes.len()));
                    if bytes.windows(sentinel.len()).any(|w| w == sentinel.as_bytes()) {
                        saw_sentinel_before_grow.set(true);
                    }
                }
                WipePhase::AfterGrow => {
                    grow_wipes.set(grow_wipes.get() + 1);
                    if pending_grow_len.take() != Some(bytes.len()) || !bytes.iter().all(|&b| b == 0) {
                        all_grows_zeroed.set(false);
                    }
                }
                WipePhase::BeforeDrop => {
                    pending_drop_len.set(Some(bytes.len()));
                }
                WipePhase::AfterDrop => {
                    drop_wipes.set(drop_wipes.get() + 1);
                    if pending_drop_len.take() != Some(bytes.len()) || !bytes.iter().all(|&b| b == 0) {
                        all_drops_zeroed.set(false);
                    }
                }
            })
        };

        let mut budget = Budget::new(MAX_ADDED_NODES, MAX_ADDED_BYTES);
        let observers = NormalizeObservers { output_wipe: Some(observer), ..Default::default() };
        {
            let out = normalize_xml_into_budget_inner(doc.as_bytes(), &mut budget, MAX_PART, MAX_ATTRS_TOTAL, true, &observers)
                .expect("encrypted story normalizes");
            assert!(out.bytes.windows(sentinel.len()).any(|w| w == sentinel.as_bytes()));
            assert_eq!(drop_wipes.get(), 0, "final buffer remains live while MaybeWipe is held");
        }
        assert!(grow_wipes.get() > 0, "serialization must exercise growth-wipe path");
        assert!(saw_sentinel_before_grow.get(), "at least one superseded allocation must hold plaintext before wipe");
        assert!(all_grows_zeroed.get(), "every superseded growth allocation must be zeroized before release");
        assert_eq!(drop_wipes.get(), 1, "completed MaybeWipe must wipe once on drop");
        assert!(all_drops_zeroed.get(), "completed buffer must be zeroized on drop");
    }

    fn encode_utf16(s: &str, little_endian: bool, with_bom: bool) -> Vec<u8> {
        let mut out = Vec::with_capacity(s.len().saturating_mul(2) + 2);
        if with_bom {
            out.extend_from_slice(if little_endian { &[0xFF, 0xFE] } else { &[0xFE, 0xFF] });
        }
        for unit in s.encode_utf16() {
            out.extend_from_slice(&if little_endian { unit.to_le_bytes() } else { unit.to_be_bytes() });
        }
        out
    }

    struct ParseCallRecord {
        ptr: usize,
        len: usize,
        borrowed_cow: bool,
        borrowed_same_slice: bool,
    }

    struct WipeRecord {
        ptr: usize,
        len: usize,
        saw_sentinel: bool,
        all_zero_after: bool,
    }

    struct TranscodeProbe {
        parse_calls: Rc<std::cell::RefCell<Vec<ParseCallRecord>>>,
        wiped_inputs: Rc<std::cell::RefCell<Vec<WipeRecord>>>,
        wiped_outputs: Rc<std::cell::RefCell<Vec<WipeRecord>>>,
    }

    impl TranscodeProbe {
        fn new(sentinel: &'static [u8]) -> (Self, NormalizeObservers) {
            let parse_calls: Rc<std::cell::RefCell<Vec<ParseCallRecord>>> = Rc::new(std::cell::RefCell::new(Vec::new()));
            let wiped_inputs: Rc<std::cell::RefCell<Vec<WipeRecord>>> = Rc::new(std::cell::RefCell::new(Vec::new()));
            let wiped_outputs: Rc<std::cell::RefCell<Vec<WipeRecord>>> = Rc::new(std::cell::RefCell::new(Vec::new()));

            let make_wipe_observer = |records: Rc<std::cell::RefCell<Vec<WipeRecord>>>| -> WipeObserver {
                let pending: Rc<std::cell::Cell<(usize, usize, bool)>> = Rc::new(std::cell::Cell::new((0, 0, false)));
                Rc::new(move |phase, bytes| match phase {
                    WipePhase::BeforeDrop => {
                        let saw = !sentinel.is_empty() && bytes.windows(sentinel.len()).any(|w| w == sentinel);
                        pending.set((bytes.as_ptr() as usize, bytes.len(), saw));
                    }
                    WipePhase::AfterDrop => {
                        let (ptr, len, saw_sentinel) = pending.get();
                        let all_zero_after = bytes.len() == len && bytes.iter().all(|&b| b == 0);
                        records.borrow_mut().push(WipeRecord { ptr, len, saw_sentinel, all_zero_after });
                    }
                    WipePhase::BeforeGrow | WipePhase::AfterGrow => {}
                })
            };

            let parse_input: ParseInputObserver = {
                let parse_calls = Rc::clone(&parse_calls);
                Rc::new(move |bytes| {
                    let cow = craft_xml::to_utf8(bytes);
                    let (borrowed_cow, borrowed_same_slice) = match cow {
                        std::borrow::Cow::Borrowed(slice) => (true, slice.as_ptr() == bytes.as_ptr() && slice.len() == bytes.len()),
                        std::borrow::Cow::Owned(_) => (false, false),
                    };
                    parse_calls.borrow_mut().push(ParseCallRecord {
                        ptr: bytes.as_ptr() as usize,
                        len: bytes.len(),
                        borrowed_cow,
                        borrowed_same_slice,
                    });
                })
            };

            let observers = NormalizeObservers {
                input_wipe: Some(make_wipe_observer(Rc::clone(&wiped_inputs))),
                parse_input: Some(parse_input),
                output_wipe: Some(make_wipe_observer(Rc::clone(&wiped_outputs))),
            };

            (Self { parse_calls, wiped_inputs, wiped_outputs }, observers)
        }

        fn assert_single_guarded_parse(&self, ctx: &str) {
            let parses = self.parse_calls.borrow();
            let wipes = self.wiped_inputs.borrow();
            assert_eq!(parses.len(), 1, "{ctx}: expected one parser invocation");
            assert!(parses[0].borrowed_cow && parses[0].borrowed_same_slice, "{ctx}: parser input must borrow via to_utf8");
            assert_eq!(wipes.len(), 1, "{ctx}: guarded transcode must wipe once");
            assert_eq!((parses[0].ptr, parses[0].len), (wipes[0].ptr, wipes[0].len), "{ctx}: parser must read the exact MaybeWipe buffer");
            assert!(wipes[0].saw_sentinel && wipes[0].all_zero_after, "{ctx}: transcode buffer must hold sentinel then zeroize");
        }
    }

    #[test]
    fn encrypted_utf16_story_transcode_is_borrowed_by_parser_and_wiped_across_outcomes() {
        let sentinel = "ENCRYPTED_UTF16_STORY_SENTINEL";
        let sentinel_bytes = sentinel.as_bytes();
        let big_rpr = format!(r#"<w:rPr><w:rStyle w:val="{}"/></w:rPr>"#, "S".repeat(160));
        let valid_doc =
            format!(r#"{DOC_OPEN}<w:p><w:r>{big_rpr}<w:t>{sentinel}<w:tab/>A<w:tab/>B<w:tab/>C<w:tab/>D<w:tab/>E</w:t></w:r></w:p>{DOC_CLOSE}"#);
        let malformed_doc = format!(r#"{DOC_OPEN}<w:p><w:r><w:t>{sentinel}<w:tab/>B</w:t></w:z></w:p>{DOC_CLOSE}"#);
        let plain_doc = format!(r#"{DOC_OPEN}<w:p><w:r><w:t>{sentinel}</w:t></w:r></w:p>{DOC_CLOSE}"#);
        let fixed_ref = normalize_xml(valid_doc.as_bytes()).expect("valid story normalizes");

        for (label, little_endian, with_bom) in
            [("utf16le+bom", true, true), ("utf16le-nobom", true, false), ("utf16be+bom", false, true), ("utf16be-nobom", false, false)]
        {
            let valid_u16 = encode_utf16(&valid_doc, little_endian, with_bom);
            assert!(fixed_ref.len() > valid_u16.len(), "{label}: repaired output must exceed raw UTF-16 length for size-fallback test");

            // 1. Success: parser borrows guarded transcode buffer and wipes it on drop; serialized output also wipes on drop.
            let (probe, observers) = TranscodeProbe::new(sentinel_bytes);
            let mut budget = Budget::new(MAX_ADDED_NODES, MAX_ADDED_BYTES);
            let fixed = normalize_xml_into_budget_inner(&valid_u16, &mut budget, MAX_PART, MAX_ATTRS_TOTAL, true, &observers)
                .unwrap_or_else(|| panic!("{label}: valid UTF-16 story must repair"));
            assert_eq!(fixed.bytes, fixed_ref, "{label}: repaired UTF-16 output matches UTF-8 reference");
            probe.assert_single_guarded_parse(&format!("{label} success"));
            drop(fixed);
            let out_wipes = probe.wiped_outputs.borrow();
            assert_eq!(out_wipes.len(), 1, "{label} success: serialized output must wipe on drop");
            assert!(out_wipes[0].saw_sentinel && out_wipes[0].all_zero_after, "{label} success: serialized output must zeroize");

            // 2. Malformed XML after positive scan: parse fails and guarded transcode buffer is wiped.
            let malformed_u16 = encode_utf16(&malformed_doc, little_endian, with_bom);
            let (probe, observers) = TranscodeProbe::new(sentinel_bytes);
            let mut budget = Budget::new(MAX_ADDED_NODES, MAX_ADDED_BYTES);
            assert!(normalize_xml_into_budget_inner(&malformed_u16, &mut budget, MAX_PART, MAX_ATTRS_TOTAL, true, &observers).is_none());
            probe.assert_single_guarded_parse(&format!("{label} malformed"));
            assert!(probe.wiped_outputs.borrow().is_empty(), "{label} malformed: no serialized output created");

            // 3. Size fallback: raw UTF-16 fits max_part, repaired UTF-8 exceeds max_part -> both input transcode and output wipe.
            let tight_cap = (fixed_ref.len() - 1) as u64;
            assert!(valid_u16.len() as u64 <= tight_cap, "{label} size fallback: raw UTF-16 fits tight_cap");
            let (probe, observers) = TranscodeProbe::new(sentinel_bytes);
            let mut budget = Budget::new(MAX_ADDED_NODES, MAX_ADDED_BYTES);
            assert!(normalize_xml_into_budget_inner(&valid_u16, &mut budget, tight_cap, MAX_ATTRS_TOTAL, true, &observers).is_none());
            assert!(budget.exhausted, "{label} size fallback: must mark budget exhausted");
            probe.assert_single_guarded_parse(&format!("{label} size fallback"));
            let out_wipes = probe.wiped_outputs.borrow();
            assert_eq!(out_wipes.len(), 1, "{label} size fallback: serialized output must wipe");
            assert_eq!(out_wipes[0].len, fixed_ref.len(), "{label} size fallback: wiped output len matches serialized size");
            assert!(out_wipes[0].saw_sentinel && out_wipes[0].all_zero_after, "{label} size fallback: serialized output must zeroize");

            // 4. Negative scan: ordinary UTF-16 text skips parser and wipes its scan transcode buffer.
            let plain_u16 = encode_utf16(&plain_doc, little_endian, with_bom);
            let (probe, observers) = TranscodeProbe::new(sentinel_bytes);
            let mut budget = Budget::new(MAX_ADDED_NODES, MAX_ADDED_BYTES);
            assert!(normalize_xml_into_budget_inner(&plain_u16, &mut budget, MAX_PART, MAX_ATTRS_TOTAL, true, &observers).is_none());
            assert!(probe.parse_calls.borrow().is_empty(), "{label} negative scan: parser must not run");
            let wipes = probe.wiped_inputs.borrow();
            assert_eq!(wipes.len(), 1, "{label} negative scan: scan transcode must wipe");
            assert!(wipes[0].saw_sentinel && wipes[0].all_zero_after, "{label} negative scan: scan transcode must zeroize");
        }
    }

    #[test]
    fn encrypted_utf16_metadata_and_package_parses_borrow_guarded_transcode() {
        let sentinel = "META_AND_STORY_SENTINEL";
        let sentinel_bytes = sentinel.as_bytes();
        let ct_xml = format!(
            r#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Override PartName="/word/ct_{sentinel}.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.header+xml"/></Types>"#
        );
        let root_rels_xml = format!(
            r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/main_{sentinel}.xml"/></Relationships>"#
        );
        let main_doc = format!(r#"{DOC_OPEN}<w:p><w:r><w:t>{sentinel}<w:tab/>Main</w:t></w:r></w:p>{DOC_CLOSE}"#);
        let hdr_doc = format!(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:hdr xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:p><w:r><w:t>{sentinel}<w:tab/>Hdr</w:t></w:r></w:p></w:hdr>"#
        );
        let malformed_ct_xml =
            format!(r#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Override PartName="/word/{sentinel}.xml""#);
        let malformed_rels_xml = format!(
            r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Target="word/{sentinel}.xml""#
        );

        for (label, little_endian, with_bom) in
            [("utf16le+bom", true, true), ("utf16le-nobom", true, false), ("utf16be+bom", false, true), ("utf16be-nobom", false, false)]
        {
            let mut zw = ZipWriter::new();
            zw.add("[Content_Types].xml", &encode_utf16(&ct_xml, little_endian, with_bom), Compression::Deflated).expect("ct");
            zw.add("_rels/.rels", &encode_utf16(&root_rels_xml, little_endian, with_bom), Compression::Deflated).expect("rels");
            zw.add(&format!("word/main_{sentinel}.xml"), &encode_utf16(&main_doc, little_endian, with_bom), Compression::Deflated).expect("main");
            zw.add(&format!("word/ct_{sentinel}.xml"), &encode_utf16(&hdr_doc, little_endian, with_bom), Compression::Deflated).expect("hdr");
            let zip = zw.finish().expect("zip");

            let (probe, observers) = TranscodeProbe::new(sentinel_bytes);
            let cursor =
                normalize_package_into_inner(&zip, true, PackageLimits::DEFAULT, || ZipWriter::to_writer(ZeroizingCursor::new()), &observers)
                    .unwrap_or_else(|| panic!("{label}: encrypted package with UTF-16 metadata and stories must repair"));
            let repaired = cursor.into_zeroizing();

            // Verify both custom stories discovered via UTF-16 [Content_Types].xml and UTF-16 _rels/.rels were repaired.
            let mut archive = Archive::open(&repaired, ZipLimits { max_entries: 64, max_total_bytes: MAX_TOTAL }).expect("valid zip");
            let main_out = archive.read(&format!("word/main_{sentinel}.xml"), MAX_PART).expect("read main").expect("main present");
            let hdr_out = archive.read(&format!("word/ct_{sentinel}.xml"), MAX_PART).expect("read hdr").expect("hdr present");
            assert!(!might_have_element_inside_text_tag(&main_out), "{label}: main story must be repaired");
            assert!(!might_have_element_inside_text_tag(&hdr_out), "{label}: header discovered via content types must be repaired");

            // Every parser invocation across metadata and story parts must borrow a wiped MaybeWipe buffer.
            let parses = probe.parse_calls.borrow();
            let wipes = probe.wiped_inputs.borrow();
            assert_eq!(parses.len(), 4, "{label}: expected 4 parses (content types, root rels, main story, header story)");
            for (idx, p) in parses.iter().enumerate() {
                assert!(p.borrowed_cow && p.borrowed_same_slice, "{label} parse #{idx}: must borrow via to_utf8");
                let matched = wipes.iter().any(|w| w.ptr == p.ptr && w.len == p.len && w.saw_sentinel && w.all_zero_after);
                assert!(matched, "{label} parse #{idx}: parser buffer must match a zeroized MaybeWipe drop");
            }

            // Malformed UTF-16 metadata parses also borrow and wipe their transcoded buffers.
            let mut bad_zw = ZipWriter::new();
            bad_zw.add("[Content_Types].xml", &encode_utf16(&malformed_ct_xml, little_endian, with_bom), Compression::Deflated).expect("bad ct");
            bad_zw.add("_rels/.rels", &encode_utf16(&malformed_rels_xml, little_endian, with_bom), Compression::Deflated).expect("bad rels");
            let bad_zip = bad_zw.finish().expect("bad zip");
            let mut scan = Archive::open(&bad_zip, ZipLimits { max_entries: 16, max_total_bytes: MAX_TOTAL }).expect("open bad zip");
            let mut by_lower = HashMap::new();
            for i in 0..scan.len() {
                let name = scan.virtual_entry_name(i).expect("name").expect("present");
                by_lower.insert(normalize_opc_path(&name).to_ascii_lowercase(), i);
            }
            let (bad_probe, bad_observers) = TranscodeProbe::new(sentinel_bytes);
            let _ = select_zip_story_parts_inner(&mut scan, &by_lower, true, MAX_PART, &bad_observers);
            let bad_parses = bad_probe.parse_calls.borrow();
            let bad_wipes = bad_probe.wiped_inputs.borrow();
            assert_eq!(bad_parses.len(), 2, "{label} malformed metadata: expected parses for content types and root rels");
            assert_eq!(bad_wipes.len(), 2, "{label} malformed metadata: expected two wiped transcode buffers");
            for (p, w) in bad_parses.iter().zip(bad_wipes.iter()) {
                assert!(p.borrowed_cow && p.borrowed_same_slice, "{label} malformed metadata: parser must borrow");
                assert_eq!((p.ptr, p.len), (w.ptr, w.len), "{label} malformed metadata: parser must read the MaybeWipe buffer");
                assert!(w.saw_sentinel && w.all_zero_after, "{label} malformed metadata: transcode must zeroize");
            }
        }
    }

    #[test]
    fn utf8_fast_path_and_encoding_detection_are_preserved() {
        let sentinel = "FAST_PATH_ENCODING_SENTINEL";
        let sentinel_bytes = sentinel.as_bytes();
        let doc = format!(r#"{DOC_OPEN}<w:p><w:r><w:t>{sentinel}<w:tab/>B</w:t></w:r></w:p>{DOC_CLOSE}"#);
        let mut doc_with_utf8_bom = vec![0xEF, 0xBB, 0xBF];
        doc_with_utf8_bom.extend_from_slice(doc.as_bytes());
        let ct = r#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Override PartName="/word/header1.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.header+xml"/></Types>"#;
        let mut ct_with_utf8_bom = vec![0xEF, 0xBB, 0xBF];
        ct_with_utf8_bom.extend_from_slice(ct.as_bytes());

        // Borrowed UTF-8 fast path (with and without UTF-8 BOM, both non-encrypted and encrypted):
        // zero MaybeWipe transcode allocations and parser borrows directly from the original slice.
        for (label, raw) in [("utf8", doc.as_bytes()), ("utf8+bom", doc_with_utf8_bom.as_slice())] {
            for wipe in [false, true] {
                let (probe, observers) = TranscodeProbe::new(sentinel_bytes);
                let mut budget = Budget::new(MAX_ADDED_NODES, MAX_ADDED_BYTES);
                let fixed = normalize_xml_into_budget_inner(raw, &mut budget, MAX_PART, MAX_ATTRS_TOTAL, wipe, &observers)
                    .unwrap_or_else(|| panic!("{label} wipe={wipe}: UTF-8 story must repair"));
                assert!(!fixed.bytes.is_empty());
                let parses = probe.parse_calls.borrow();
                assert_eq!(parses.len(), 1, "{label} wipe={wipe}: expected one parse");
                assert_eq!(parses[0].ptr, raw.as_ptr() as usize, "{label} wipe={wipe}: parser must borrow original UTF-8 slice");
                assert!(parses[0].borrowed_cow, "{label} wipe={wipe}: to_utf8 on parser input must borrow");
                assert!(probe.wiped_inputs.borrow().is_empty(), "{label} wipe={wipe}: borrowed UTF-8 must not allocate MaybeWipe transcode");
            }
        }
        for (label, raw) in [("meta-utf8", ct.as_bytes()), ("meta-utf8+bom", ct_with_utf8_bom.as_slice())] {
            let (probe, observers) = TranscodeProbe::new(b"header1");
            assert!(parse_metadata_xml(raw, MAX_PART, true, &observers).is_some(), "{label}: metadata parses");
            let parses = probe.parse_calls.borrow();
            assert_eq!(parses.len(), 1);
            assert_eq!(parses[0].ptr, raw.as_ptr() as usize, "{label}: metadata parser borrows original UTF-8");
            assert!(parses[0].borrowed_cow);
            assert!(probe.wiped_inputs.borrow().is_empty());
        }

        // UTF-8 BOM followed by UTF-16 BOM bytes stays borrowed on raw bytes (no re-transcoding).
        let mut utf8_bom_then_utf16_bom = vec![0xEF, 0xBB, 0xBF, 0xFF, 0xFE];
        utf8_bom_then_utf16_bom.extend_from_slice(doc.as_bytes());
        let (probe, observers) = TranscodeProbe::new(sentinel_bytes);
        let mut budget = Budget::new(MAX_ADDED_NODES, MAX_ADDED_BYTES);
        assert!(normalize_xml_into_budget_inner(&utf8_bom_then_utf16_bom, &mut budget, MAX_PART, MAX_ATTRS_TOTAL, true, &observers).is_none());
        let parses = probe.parse_calls.borrow();
        assert_eq!(parses.len(), 1);
        assert_eq!(parses[0].ptr, utf8_bom_then_utf16_bom.as_ptr() as usize);
        assert!(parses[0].borrowed_cow, "raw UTF-8 BOM input must stay borrowed in to_utf8");
        assert!(probe.wiped_inputs.borrow().is_empty());

        // UTF-16 with double BOM (U+FEFF after BOM) or NUL-interleaved leading bytes is rejected
        // before Options::parse so the parser never re-strips a BOM or allocates Cow::Owned, and
        // the guarded transcode buffer is wiped.
        let double_bom_u16 = encode_utf16(&format!("\u{FEFF}{doc}"), true, true);
        let nul_prefix_u16 = encode_utf16(&format!("<\0a\0{doc}"), true, true);
        for (label, raw) in [("double-bom-utf16", double_bom_u16.as_slice()), ("nul-prefix-utf16", nul_prefix_u16.as_slice())] {
            let (probe, observers) = TranscodeProbe::new(sentinel_bytes);
            let mut budget = Budget::new(MAX_ADDED_NODES, MAX_ADDED_BYTES);
            assert!(
                normalize_xml_into_budget_inner(raw, &mut budget, MAX_PART, MAX_ATTRS_TOTAL, true, &observers).is_none(),
                "{label}: must decline parsing"
            );
            assert!(probe.parse_calls.borrow().is_empty(), "{label}: must reject before Options::parse");
            let wipes = probe.wiped_inputs.borrow();
            assert_eq!(wipes.len(), 1, "{label}: guarded transcode must wipe on rejection");
            assert!(wipes[0].saw_sentinel && wipes[0].all_zero_after, "{label}: transcode buffer must zeroize");
        }
    }

    #[test]
    fn utf16_raw_and_decoded_size_limits_are_preserved() {
        let sentinel = "UTF16_LIMITS_SENTINEL";
        let sentinel_bytes = sentinel.as_bytes();
        let doc = format!(r#"{DOC_OPEN}<w:p><w:r><w:t>{sentinel}<w:tab/>B</w:t></w:r></w:p>{DOC_CLOSE}"#);
        let ct = r#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Override PartName="/word/header1.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.header+xml"/></Types>"#;

        // 1. Raw size limit is checked BEFORE transcoding: an ASCII UTF-16 part exceeding max_part
        //    is rejected even though its decoded UTF-8 length would fit max_part.
        let doc_u16 = encode_utf16(&doc, true, true);
        let raw_cap = (doc_u16.len() - 1) as u64;
        assert!(doc.len() as u64 <= raw_cap, "decoded UTF-8 fits raw_cap while raw UTF-16 exceeds it");
        let (probe, observers) = TranscodeProbe::new(sentinel_bytes);
        let mut budget = Budget::new(MAX_ADDED_NODES, MAX_ADDED_BYTES);
        assert!(normalize_xml_into_budget_inner(&doc_u16, &mut budget, raw_cap, MAX_ATTRS_TOTAL, true, &observers).is_none());
        assert!(probe.parse_calls.borrow().is_empty(), "over-limit raw UTF-16 must not reach parser");
        assert!(probe.wiped_inputs.borrow().is_empty(), "over-limit raw UTF-16 must reject before transcoding");

        let ct_u16 = encode_utf16(ct, true, true);
        let ct_raw_cap = (ct_u16.len() - 1) as u64;
        assert!(ct.len() as u64 <= ct_raw_cap);
        let (probe, observers) = TranscodeProbe::new(b"header1");
        assert!(parse_metadata_xml(&ct_u16, ct_raw_cap, true, &observers).is_none());
        assert!(probe.parse_calls.borrow().is_empty() && probe.wiped_inputs.borrow().is_empty());

        // 2. Decoded UTF-8 expansion up to 1.5x (3-byte CJK chars in UTF-16): raw fits max_part
        //    while decoded UTF-8 exceeds max_part, matching single-pass parse(raw) limits.
        let cjk = "\u{4E00}".repeat(512);
        let cjk_ct = format!(
            r#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Override PartName="/word/{cjk}.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.header+xml"/></Types>"#
        );
        let cjk_ct_u16 = encode_utf16(&cjk_ct, true, true);
        assert!(cjk_ct.len() > cjk_ct_u16.len(), "CJK UTF-8 must exceed raw UTF-16 byte length");
        let (probe, observers) = TranscodeProbe::new(b"header+xml");
        assert!(
            parse_metadata_xml(&cjk_ct_u16, cjk_ct_u16.len() as u64, true, &observers).is_some(),
            "UTF-16 metadata within raw max_part and 1.5x decoded bound must parse"
        );
        probe.assert_single_guarded_parse("cjk-metadata");

        // Same 1.5x decoded case for a story whose repaired UTF-8 output exceeds max_part ->
        // triggers post-serialization size fallback and wipes both transcoded input and output.
        let cjk_doc = format!(r#"{DOC_OPEN}<w:p><w:r><w:t>{sentinel}{cjk}<w:tab/>B</w:t></w:r></w:p>{DOC_CLOSE}"#);
        let cjk_doc_u16 = encode_utf16(&cjk_doc, true, true);
        assert!(cjk_doc.len() > cjk_doc_u16.len(), "CJK story UTF-8 exceeds raw UTF-16");
        let (probe, observers) = TranscodeProbe::new(sentinel_bytes);
        let mut budget = Budget::new(MAX_ADDED_NODES, MAX_ADDED_BYTES);
        let res = normalize_xml_into_budget_inner(&cjk_doc_u16, &mut budget, cjk_doc_u16.len() as u64, MAX_ATTRS_TOTAL, true, &observers);
        assert!(res.is_none() && budget.exhausted, "repaired CJK story exceeding max_part must fall back");
        probe.assert_single_guarded_parse("cjk-story");
        let out_wipes = probe.wiped_outputs.borrow();
        assert_eq!(out_wipes.len(), 1);
        assert!(out_wipes[0].saw_sentinel && out_wipes[0].all_zero_after);
    }

    #[test]
    fn zip_repair_aborts_when_rewritten_part_or_total_exceeds_reader_limits() {
        let root_rels = br#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/></Relationships>"#;
        let doc = format!(
            r#"{DOC_OPEN}<w:p><w:r><w:rPr><w:b/></w:rPr><w:t xml:space="preserve">A<w:tab/>B<w:tab/>C<w:p><w:r><w:t>Lifted</w:t></w:r></w:p></w:t></w:r></w:p>{DOC_CLOSE}"#
        );
        let fixed_doc = normalize_xml(doc.as_bytes()).expect("story normalizes");
        assert!(fixed_doc.len() > doc.len(), "normalization expands story bytes");
        // Size the unchanged padding so every original entry fits tight_part_cap and only the
        // rewritten story exceeds it.
        let pad = vec![b'P'; 128];
        let tight_part_cap = (fixed_doc.len() - 1) as u64;
        assert!(root_rels.len() as u64 <= tight_part_cap && pad.len() as u64 <= tight_part_cap && doc.len() as u64 <= tight_part_cap);

        // Test both entry orderings: story before unchanged padding, and unchanged padding before story.
        for pad_first in [false, true] {
            let mut zw = ZipWriter::new();
            zw.add("_rels/.rels", root_rels, Compression::Deflated).expect("rels");
            if pad_first {
                zw.add("word/media/pad.bin", &pad, Compression::Stored).expect("pad");
                zw.add("word/document.xml", doc.as_bytes(), Compression::Deflated).expect("doc");
            } else {
                zw.add("word/document.xml", doc.as_bytes(), Compression::Deflated).expect("doc");
                zw.add("word/media/pad.bin", &pad, Compression::Stored).expect("pad");
            }
            let zip = zw.finish().expect("zip");

            let orig_total = (root_rels.len() + doc.len() + pad.len()) as u64;
            let repaired_total = (root_rels.len() + fixed_doc.len() + pad.len()) as u64;
            assert!(repaired_total > orig_total);

            // Original package fits max_total, but the repaired package would exceed it -> return None.
            let tight_total = PackageLimits { max_total: orig_total, ..PackageLimits::DEFAULT };
            assert!(
                normalize_package_with_limits(&zip, tight_total).is_none(),
                "pad_first={pad_first}: must return None when repair pushes total over max_total"
            );

            // Allowing the exact repaired total succeeds.
            let exact_total = PackageLimits { max_total: repaired_total, ..PackageLimits::DEFAULT };
            assert!(normalize_package_with_limits(&zip, exact_total).is_some(), "pad_first={pad_first}: exact repaired total fits");

            // Every original entry fits max_part, and only the rewritten story exceeds it -> return None.
            let tight_part = PackageLimits { max_part: tight_part_cap, ..PackageLimits::DEFAULT };
            assert!(
                normalize_package_with_limits(&zip, tight_part).is_none(),
                "pad_first={pad_first}: must return None when repair pushes story over max_part"
            );

            // Allowing the exact rewritten story size succeeds.
            let exact_part = PackageLimits { max_part: fixed_doc.len() as u64, ..PackageLimits::DEFAULT };
            assert!(normalize_package_with_limits(&zip, exact_part).is_some(), "pad_first={pad_first}: exact repaired part fits");
        }
    }

    #[test]
    fn lift_aborts_when_emitted_element_exceeds_max_attrs() {
        let mut inner_attrs = String::new();
        for i in 0..512 {
            inner_attrs.push_str(&format!(r#" a{i}="{i}""#));
        }
        let mut ns_512 = String::new();
        for i in 0..512 {
            ns_512.push_str(&format!(r#" xmlns:n{i}="urn:n{i}""#));
        }
        let ns_513 = format!(r#"{ns_512} xmlns:n512="urn:n512""#);

        // 512 ordinary attributes + 513 namespace declarations = 1,025 > MAX_ATTRS (1,024) -> abort.
        let over =
            format!(r#"{DOC_OPEN}<w:p><w:r><w:t{ns_513}>Direct<w:p{inner_attrs}><w:r><w:t>Lifted</w:t></w:r></w:p></w:t></w:r></w:p>{DOC_CLOSE}"#);
        assert!(normalize_xml(over.as_bytes()).is_none(), "emitted element over MAX_ATTRS must abort normalization");

        // 512 ordinary attributes + 512 namespace declarations = 1,024 == MAX_ATTRS -> succeeds.
        let exact =
            format!(r#"{DOC_OPEN}<w:p><w:r><w:t{ns_512}>Direct<w:p{inner_attrs}><w:r><w:t>Lifted</w:t></w:r></w:p></w:t></w:r></w:p>{DOC_CLOSE}"#);
        let fixed = normalize_xml(exact.as_bytes()).expect("exact MAX_ATTRS must succeed");
        let _ = parse_strict_ns(&fixed);
        assert!(String::from_utf8_lossy(&fixed).contains(">Lifted</w:t>"));
    }

    #[test]
    fn run_split_aborts_when_aggregate_attrs_exceed_max_attrs_total() {
        fn count_all_attrs(el: &El) -> usize {
            el.attrs.len()
                + el.children
                    .iter()
                    .map(|n| match n {
                        Node::El(c) => count_all_attrs(c),
                        _ => 0,
                    })
                    .sum::<usize>()
        }

        let mut run_attrs = String::new();
        for i in 0..8 {
            run_attrs.push_str(&format!(r#" a{i}="{i}""#));
        }
        let story = format!(r#"{DOC_OPEN}<w:p><w:r{run_attrs}><w:t>A<w:tab/>B<w:tab/>C</w:t></w:r></w:p>{DOC_CLOSE}"#);
        let orig_root = parse_strict_ns(story.as_bytes());
        let orig_attrs = count_all_attrs(&orig_root);
        let fixed = normalize_xml(story.as_bytes()).expect("story normalizes under default limits");
        let repaired_root = parse_strict_ns(&fixed);
        let repaired_attrs = count_all_attrs(&repaired_root);
        assert!(repaired_attrs > orig_attrs, "splitting an attributed run clones its attributes");

        // Tight cap sits just below the repaired aggregate attribute count (original story fits).
        let tight_cap = repaired_attrs - 1;
        assert!(orig_attrs <= tight_cap);
        assert!(parse_options_for_limit(MAX_PART, tight_cap).parse(story.as_bytes()).is_ok(), "original opens before repair");
        assert!(
            matches!(parse_options_for_limit(MAX_PART, tight_cap).parse(&fixed), Err(craft_xml::Error::TooManyAttrsTotal(_))),
            "repaired output would fail craft-xml with TooManyAttrsTotal under tight_cap"
        );

        let mut b_tight = Budget::new(MAX_ADDED_NODES, MAX_ADDED_BYTES);
        assert!(
            normalize_xml_into_budget(story.as_bytes(), &mut b_tight, MAX_PART, tight_cap).is_none(),
            "must refuse to publish when split pushes aggregate attributes over max_attrs_total"
        );
        let mut b_exact = Budget::new(MAX_ADDED_NODES, MAX_ADDED_BYTES);
        let ok = normalize_xml_into_budget(story.as_bytes(), &mut b_exact, MAX_PART, repaired_attrs)
            .expect("exact repaired aggregate attribute count must publish");
        assert!(parse_options_for_limit(MAX_PART, repaired_attrs).parse(&ok).is_ok());

        // ZIP package path honors max_attrs_total as well.
        let root_rels = br#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/></Relationships>"#;
        let mut zw = ZipWriter::new();
        zw.add("_rels/.rels", root_rels, Compression::Deflated).expect("rels");
        zw.add("word/document.xml", story.as_bytes(), Compression::Deflated).expect("doc");
        let zip = zw.finish().expect("zip");
        assert!(normalize_package_with_limits(&zip, PackageLimits { max_attrs_total: tight_cap, ..PackageLimits::DEFAULT }).is_none());
        assert!(normalize_package_with_limits(&zip, PackageLimits { max_attrs_total: repaired_attrs, ..PackageLimits::DEFAULT }).is_some());

        // Flat OPC path accounts for outer package xmlns declarations hoisted onto the story root.
        let flat = format!(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><pkg:package xmlns:pkg="http://schemas.microsoft.com/office/2006/xmlPackage" xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><pkg:part pkg:name="/_rels/.rels" pkg:contentType="application/vnd.openxmlformats-package.relationships+xml"><pkg:xmlData>{}</pkg:xmlData></pkg:part><pkg:part pkg:name="/word/document.xml" pkg:contentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"><pkg:xmlData><w:document><w:body><w:p><w:r{run_attrs}><w:t>A<w:tab/>B<w:tab/>C</w:t></w:r></w:p></w:body></w:document></pkg:xmlData></pkg:part></pkg:package>"#,
            String::from_utf8_lossy(root_rels),
        );
        assert!(normalize_flat_opc_with_limits(flat.as_bytes(), PackageLimits { max_attrs_total: tight_cap, ..PackageLimits::DEFAULT }).is_none());
        assert!(
            normalize_flat_opc_with_limits(flat.as_bytes(), PackageLimits { max_attrs_total: repaired_attrs, ..PackageLimits::DEFAULT }).is_some()
        );
    }

    #[test]
    fn flat_opc_shares_package_ns_and_preserves_part_level_overrides() {
        // Two part descriptors materializing against one package frame share the same Rc allocation.
        let pkg_ns = NsFrame::from_vec(vec![("w".into(), W_NS.into()), ("q".into(), "urn:pkg".into())]);
        let s1 = FlatOpcPartSpan {
            key: "word/document.xml".into(),
            range: 0..1,
            part_ns: NsFrame::from_vec(vec![("q".into(), W_NS.into())]),
            xml_data_ns: NsFrame::default(),
            part_hoist: FlatHoistFrame::default(),
            xml_data_hoist: FlatHoistFrame::default(),
            preserve_space: false,
            part_elements: 0,
            orig_xml_elements: 0,
        };
        let s2 = FlatOpcPartSpan {
            key: "word/header1.xml".into(),
            range: 1..2,
            part_ns: NsFrame::default(),
            xml_data_ns: NsFrame::from_vec(vec![("z".into(), W_NS.into())]),
            part_hoist: FlatHoistFrame::default(),
            xml_data_hoist: FlatHoistFrame::default(),
            preserve_space: true,
            part_elements: 0,
            orig_xml_elements: 0,
        };
        let m1 = s1.materialize_scope(&pkg_ns);
        let m2 = s2.materialize_scope(&pkg_ns);
        let (Some(r0), Some(r1), Some(r2)) = (&pkg_ns.0, &m1[0].0, &m2[0].0) else {
            panic!("expected non-empty package namespace frame");
        };
        assert!(Rc::ptr_eq(r0, r1) && Rc::ptr_eq(r0, r2), "inherited package namespace frame must be shared without cloning strings");
        assert_eq!(m1[1].as_slice(), &[("q".to_string(), W_NS.to_string())]);
        assert_eq!(m2[2].as_slice(), &[("z".to_string(), W_NS.to_string())]);

        // End-to-end Flat OPC: many package-level xmlns decls + many non-story parts + part/xmlData overrides.
        let mut pkg_decls = String::new();
        for i in 0..200 {
            pkg_decls.push_str(&format!(r#" xmlns:p{i}="urn:p{i}""#));
        }
        let mut non_story_parts = String::new();
        for i in 0..50 {
            non_story_parts.push_str(&format!(
                r#"<pkg:part pkg:name="/customXml/item{i}.xml" pkg:contentType="application/xml"><pkg:xmlData><item id='{i}'><w:t><w:p/></w:t></item></pkg:xmlData></pkg:part>"#
            ));
        }
        let flat = format!(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><pkg:package xmlns:pkg="http://schemas.microsoft.com/office/2006/xmlPackage" xmlns:w="{W_NS}" xmlns:q="urn:pkg"{pkg_decls}><pkg:part pkg:name="/_rels/.rels" pkg:contentType="application/vnd.openxmlformats-package.relationships+xml"><pkg:xmlData><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/></Relationships></pkg:xmlData></pkg:part>{non_story_parts}<pkg:part pkg:name="/word/document.xml" pkg:contentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml" xmlns:q="{W_NS}"><pkg:xmlData xmlns:z="{W_NS}" xml:space="preserve"><w:document><w:body><w:p><w:r><w:t> <q:p><z:r><z:t>Scoped</z:t></z:r></q:p> </w:t></w:r></w:p></w:body></w:document></pkg:xmlData></pkg:part></pkg:package>"#
        );
        let fixed = normalize_flat_opc(flat.as_bytes()).expect("Flat OPC story must normalize");
        let fixed_str = String::from_utf8(fixed).expect("utf-8");
        assert!(fixed_str.contains("<q:p><z:r><z:t>Scoped</z:t></z:r></q:p>"), "part/xmlData overrides must lift paragraph: {fixed_str}");
        assert!(fixed_str.contains(r#"<item id='49'><w:t><w:p/></w:t></item>"#), "non-story parts must remain byte-for-byte intact");
    }

    #[test]
    fn mc_unselected_branch_does_not_spend_prop_inheritance_budget() {
        let mc = r#"xmlns:mc="http://schemas.openxmlformats.org/markup-compatibility/2006" xmlns:w14="http://schemas.microsoft.com/office/word/2010/wordml""#;

        // Block AlternateContent: 500-element pPr x 600 Fallback paragraphs would exceed MAX_ADDED_NODES (250,000).
        // Only the selected Choice (1 paragraph) should receive the inherited pPr; Fallback stays intact.
        let big_ppr = format!(r#"<w:pPr><w:jc w:val="center"/>{}</w:pPr>"#, "<w:keepNext/>".repeat(500));
        let huge_fallback_paras = "<w:p><w:r><w:t>FB</w:t></w:r></w:p>".repeat(600);
        let block_input = format!(
            r#"{DOC_OPEN}<w:p>{big_ppr}<w:r><w:t {mc}><mc:AlternateContent><mc:Choice Requires="w14"><w:p><w:r><w:t>Chosen</w:t></w:r></w:p></mc:Choice><mc:Fallback>{huge_fallback_paras}</mc:Fallback></mc:AlternateContent></w:t></w:r></w:p>{DOC_CLOSE}"#
        );
        let block_out = normalize_xml(block_input.as_bytes()).expect("unselected Fallback must not exhaust pPr budget");
        let block_root = parse_strict_ns(&block_out);
        let block_str = String::from_utf8(block_out).expect("utf-8");
        assert_eq!(block_str.matches("<w:pPr>").count(), 1, "only the selected Choice paragraph should inherit pPr");
        assert_eq!(block_str.matches("<w:t>FB</w:t>").count(), 600, "unselected Fallback must remain intact");
        assert!(block_root.deep_text().contains("Chosen"));

        // Inline AlternateContent: 500-element rPr x 600 Fallback runs would exceed MAX_ADDED_NODES (250,000).
        // Only the selected Choice (1 run) should receive the inherited rPr; Fallback stays intact.
        let big_rpr = format!("<w:rPr><w:b/>{}</w:rPr>", "<w:i/>".repeat(500));
        let huge_fallback_runs = "<w:r><w:t>FB</w:t></w:r>".repeat(600);
        let inline_input = format!(
            r#"{DOC_OPEN}<w:p><w:r>{big_rpr}<w:t {mc}><mc:AlternateContent><mc:Choice Requires="w14"><w:r><w:t>Chosen</w:t></w:r></mc:Choice><mc:Fallback>{huge_fallback_runs}</mc:Fallback></mc:AlternateContent></w:t></w:r></w:p>{DOC_CLOSE}"#
        );
        let inline_out = normalize_xml(inline_input.as_bytes()).expect("unselected Fallback must not exhaust rPr budget");
        let _ = parse_strict_ns(&inline_out);
        let inline_str = String::from_utf8(inline_out).expect("utf-8");
        assert_eq!(inline_str.matches("<w:rPr>").count(), 1, "only the selected Choice run should inherit rPr");
        assert_eq!(inline_str.matches("<w:t>FB</w:t>").count(), 600, "unselected Fallback must remain intact");
    }

    #[test]
    fn flat_opc_binary_data_bounded_decode_and_unrelated_parts() {
        // Bounded decode handles whitespace, CDATA, and numeric character refs, and rejects named entities or oversize payloads.
        let b64_hello = base64::engine::general_purpose::STANDARD.encode(b"Hello");
        let with_cdata = format!("  <![CDATA[{}]]> &#x3d; ", b64_hello.trim_end_matches('='));
        assert_eq!(decode_flat_binary_data(with_cdata.as_bytes(), 16).as_deref(), Some(b"Hello".as_slice()));
        assert!(decode_flat_binary_data(b64_hello.as_bytes(), 4).is_none(), "decoded payload exceeding max_part must be rejected");
        assert!(decode_flat_binary_data(b"SGVs&amp;bG8=", 16).is_none(), "named entity in binaryData must be rejected");

        // Unrelated binary part with invalid/oversize base64 does not prevent a binaryData story from repairing.
        let doc = format!(r#"{DOC_OPEN}<w:p><w:r><w:t><w:p><w:r><w:t>Recovered</w:t></w:r></w:p></w:t></w:r></w:p>{DOC_CLOSE}"#);
        let doc_b64 = base64::engine::general_purpose::STANDARD.encode(doc.as_bytes());
        let unrelated_raw = "NOT-DECODED-UNRELATED-BINARY-DATA";
        let flat = format!(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><pkg:package xmlns:pkg="http://schemas.microsoft.com/office/2006/xmlPackage"><pkg:part pkg:name="/word/document.xml" pkg:contentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"><pkg:binaryData>{doc_b64}</pkg:binaryData></pkg:part><pkg:part pkg:name="/word/media/blob.bin" pkg:contentType="application/octet-stream"><pkg:binaryData>{unrelated_raw}</pkg:binaryData></pkg:part></pkg:package>"#
        );
        let repaired = normalize_flat_opc(flat.as_bytes()).expect("binaryData story must normalize");
        let repaired_str = String::from_utf8(repaired).expect("utf-8");
        assert!(
            repaired_str.contains(&format!("<pkg:binaryData>{unrelated_raw}</pkg:binaryData>")),
            "unrelated binaryData part must remain byte-for-byte untouched"
        );
    }

    #[test]
    fn flat_opc_checks_part_size_after_namespace_hoisting() {
        // ~8 KiB of inherited namespace declarations on <pkg:package> that craft_docx::flat::with_scope
        // will hoist onto <w:document>.
        let mut pkg_ns_decls = String::new();
        for i in 0..160 {
            pkg_ns_decls.push_str(&format!(r#" xmlns:ns{i:03}="urn:example:padding:{i:03}:0123456789abcdef""#));
        }
        assert!(pkg_ns_decls.len() >= 8 * 1024);

        let rpr = format!(r#"<w:rPr><w:rStyle w:val="{}"/></w:rPr>"#, "R".repeat(512));
        let story = format!(r#"<w:document><w:body><w:p><w:r>{rpr}<w:t>{}</w:t></w:r></w:p></w:body></w:document>"#, "x<w:tab/>".repeat(6));
        let flat = format!(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><pkg:package xmlns:pkg="http://schemas.microsoft.com/office/2006/xmlPackage" xmlns:w="{W_NS}"{pkg_ns_decls}><pkg:part pkg:name="/word/document.xml" pkg:contentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"><pkg:xmlData>{story}</pkg:xmlData></pkg:part></pkg:package>"#
        );

        let full_repaired = normalize_flat_opc(flat.as_bytes()).expect("default limits repair Flat OPC story");
        let full_str = String::from_utf8(full_repaired).expect("utf-8");
        let start = full_str.find("<pkg:xmlData>").expect("xmlData start") + "<pkg:xmlData>".len();
        let end = full_str.find("</pkg:xmlData>").expect("xmlData end");
        let fixed_story = &full_str[start..end];
        assert!(fixed_story.len() > story.len(), "repair must grow the raw story");

        // Exact hoisted overhead matches ` xmlns:w="{W_NS}"` + `pkg_ns_decls`.
        let hoisted_overhead = format!(r#" xmlns:w="{W_NS}""#).len() + pkg_ns_decls.len();
        let orig_unpacked = story.len() + hoisted_overhead;
        let repaired_unpacked = fixed_story.len() + hoisted_overhead;
        assert!(fixed_story.len() < orig_unpacked && orig_unpacked < repaired_unpacked);

        // Tight cap sits between the original unpacked size (and raw repaired size) and the hoisted
        // repaired size: original fits, raw repaired fits, hoisted repaired overflows -> keep original.
        let tight_cap = (repaired_unpacked - 1) as u64;
        assert!(orig_unpacked as u64 <= tight_cap && (fixed_story.len() as u64) <= tight_cap);
        assert!(
            normalize_flat_opc_with_limits(flat.as_bytes(), PackageLimits { max_part: tight_cap, ..PackageLimits::DEFAULT }).is_none(),
            "replacement that exceeds max_part only after namespace hoisting must keep original bytes"
        );

        // Allowing the exact hoisted unpacked size publishes the replacement.
        let exact_cap = repaired_unpacked as u64;
        assert!(
            normalize_flat_opc_with_limits(flat.as_bytes(), PackageLimits { max_part: exact_cap, ..PackageLimits::DEFAULT }).is_some(),
            "replacement that fits max_part after namespace hoisting must publish"
        );
    }

    #[test]
    fn block_mc_unselected_fallback_wrap_does_not_exhaust_repair_budget() {
        let mc = r#"xmlns:mc="http://schemas.openxmlformats.org/markup-compatibility/2006" xmlns:w14="http://schemas.microsoft.com/office/word/2010/wordml""#;
        let big_rpr = format!("<w:rPr>{}</w:rPr>", "<w:b/>".repeat(500));
        let huge_wrapped_run = format!("<w:p><w:r>{big_rpr}<w:t>{}</w:t></w:r></w:p>", "x<w:tab/>".repeat(600));
        let input = format!(
            r#"{DOC_OPEN}<mc:AlternateContent {mc}><mc:Choice Requires="w14"><w:p><w:r><w:t><w:p><w:r><w:t>Chosen</w:t></w:r></w:p></w:t></w:r></w:p></mc:Choice><mc:Fallback>{huge_wrapped_run}</mc:Fallback></mc:AlternateContent>{DOC_CLOSE}"#
        );
        let out = normalize_xml(input.as_bytes()).expect("unselected Fallback wrap must not exhaust shared repair budget");
        let _ = parse_strict_ns(&out);
        let out_str = String::from_utf8(out).expect("utf-8");
        assert!(
            out_str.contains("<mc:Choice Requires=\"w14\"><w:p><w:r><w:t>Chosen</w:t></w:r></w:p></mc:Choice>"),
            "Choice must be repaired: {out_str}"
        );
        assert!(out_str.contains(&format!("<mc:Fallback>{huge_wrapped_run}</mc:Fallback>")), "unselected Fallback must stay intact");
    }

    #[test]
    fn nested_mc_block_walk_shares_ns_frames_and_charges_budget_before_materializing() {
        let mc = r#"xmlns:mc="http://schemas.openxmlformats.org/markup-compatibility/2006" xmlns:w14="http://schemas.microsoft.com/office/word/2010/wordml""#;
        let big_uri = format!("urn:big:{}", "a".repeat(64 * 1024));
        // 80 nested selected MC block branches inside an inline hyperlink wrap (160 XML elements + outer shell < MAX_DEPTH).
        let depth = 80;
        let mut inner = String::from(r#"<q:p><q:r><q:t>Deep</q:t></q:r></q:p>"#);
        for level in (0..depth).rev() {
            let override_attr = if level == depth - 1 { format!(r#" xmlns:q="{W_NS}""#) } else { String::new() };
            inner = format!(r#"<mc:AlternateContent><mc:Choice Requires="w14"{override_attr}>{inner}</mc:Choice></mc:AlternateContent>"#);
        }
        let doc = format!(
            r#"{DOC_OPEN}<w:p><w:hyperlink><w:r><w:t {mc} xmlns:big="{big_uri}" xmlns:q="urn:outer">{inner}</w:t></w:r></w:hyperlink></w:p>{DOC_CLOSE}"#
        );

        // With a budget smaller than the 64 KiB declaration, budget charges and aborts before copying big_uri onto the moved run.
        let mut tight = Budget::new(MAX_ADDED_NODES, 32 * 1024);
        assert!(
            normalize_xml_into_budget(doc.as_bytes(), &mut tight, MAX_PART, MAX_ATTRS_TOTAL).is_none(),
            "tight budget must abort before copying oversized inherited namespace onto moved run"
        );
        assert!(tight.exhausted);

        // With a roomy budget, the single moved run receives big_uri and the innermost q override (W_NS).
        let mut roomy = Budget::new(MAX_ADDED_NODES, 256 * 1024);
        let out = normalize_xml_into_budget(doc.as_bytes(), &mut roomy, MAX_PART, MAX_ATTRS_TOTAL)
            .expect("roomy budget must flatten deeply nested MC block branch");
        let _ = parse_strict_ns(&out);
        let out_str = String::from_utf8(out).expect("utf-8");
        assert!(out_str.contains(">Deep</q:t>"), "deeply nested text must survive: {out_str}");
        assert!(out_str.contains(&format!(r#"xmlns:q="{W_NS}""#)), "innermost namespace override must win");
        assert_eq!(out_str.matches(&big_uri).count(), 1, "large namespace must be materialized only on the moved run");
    }

    #[test]
    fn mc_run_child_branch_repairs_nested_wrapped_text_and_keeps_plain_branch_intact() {
        let mc = r#"xmlns:mc="http://schemas.openxmlformats.org/markup-compatibility/2006" xmlns:w14="http://schemas.microsoft.com/office/word/2010/wordml""#;

        // Selected Choice has wrapped `<w:t><w:r><w:t>X</w:t></w:r></w:t>` -> flattened into valid runs.
        let wrapped = format!(
            r#"{DOC_OPEN}<w:p><w:r><w:rPr><w:b/></w:rPr><w:t {mc}><mc:AlternateContent><mc:Choice Requires="w14" xmlns:q="{W_NS}"><q:t>Before<q:r><q:t>X</q:t></q:r>After</q:t><w:tab/><q:t>Tail</q:t></mc:Choice><mc:Fallback><w:t>FB</w:t></mc:Fallback></mc:AlternateContent></w:t></w:r></w:p>{DOC_CLOSE}"#
        );
        let out = normalize_xml(wrapped.as_bytes()).expect("wrapped run-child MC must normalize");
        let _ = parse_strict_ns(&out);
        let out_str = String::from_utf8(out).expect("utf-8");
        assert!(out_str.contains(">X</q:t>"), "inner wrapped text X must survive: {out_str}");
        assert!(!out_str.contains("FB"), "unselected fallback must not leak: {out_str}");

        // Selected Choice has only plain direct-text `<w:t>` -> preserves `<mc:AlternateContent>` wrapper.
        let plain = format!(
            r#"{DOC_OPEN}<w:p><w:r><w:t {mc}><mc:AlternateContent><mc:Choice Requires="w14"><w:t>Direct</w:t></mc:Choice><mc:Fallback><w:t>FB</w:t></mc:Fallback></mc:AlternateContent></w:t></w:r></w:p>{DOC_CLOSE}"#
        );
        let plain_out = normalize_xml(plain.as_bytes()).expect("plain run-child MC must normalize");
        let _ = parse_strict_ns(&plain_out);
        let plain_str = String::from_utf8(plain_out).expect("utf-8");
        assert!(
            plain_str.contains("<mc:AlternateContent") && plain_str.contains("</mc:AlternateContent>"),
            "direct-text run-child MC must keep wrapper: {plain_str}"
        );
    }

    #[test]
    fn selected_mc_branch_preserves_explicit_whitespace_while_keeping_structure() {
        let mc = r#"xmlns:mc="http://schemas.openxmlformats.org/markup-compatibility/2006" xmlns:u="urn:unsupported""#;
        let read_paras = |body_xml: &str| -> Vec<String> {
            let story = format!(r#"{DOC_OPEN}{body_xml}{DOC_CLOSE}"#);
            let rels = br#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/></Relationships>"#;
            let mut zw = ZipWriter::new();
            zw.add("_rels/.rels", rels, Compression::Deflated).expect("rels");
            zw.add("word/document.xml", story.as_bytes(), Compression::Deflated).expect("doc");
            let doc = crate::read(&zw.finish().expect("zip")).expect("read repaired docx");
            doc.body.iter().filter_map(|b| b.as_para().map(|p| p.plain_text())).collect()
        };

        // 1. Inline flattening (`w:hyperlink`): `mc:Fallback xml:space="preserve"` with leading space + paragraphs
        //    keeps both the preserved space and the paragraph break structure.
        let inline_preserved = format!(
            r#"<w:p><w:hyperlink><w:r><w:t {mc}><mc:AlternateContent><mc:Choice Requires="u"><w:p><w:r><w:t>No</w:t></w:r></w:p></mc:Choice><mc:Fallback xml:space="preserve"> <w:p><w:r><w:t>X</w:t></w:r></w:p><w:p><w:r><w:t>Y</w:t></w:r></w:p></mc:Fallback></mc:AlternateContent></w:t></w:r></w:hyperlink></w:p>"#
        );
        assert_eq!(read_paras(&inline_preserved), vec![" X\nY"]);

        // 2. Non-preserving MC block branch (and explicit xml:space="default" overriding outer preserve)
        //    continues to omit indentation.
        let inline_indent = format!(
            r#"<w:p><w:hyperlink><w:r><w:t {mc}><mc:AlternateContent><mc:Choice Requires="u"><w:p/></mc:Choice><mc:Fallback>
  <w:p><w:r><w:t>X</w:t></w:r></w:p>
</mc:Fallback></mc:AlternateContent></w:t></w:r></w:hyperlink></w:p>"#
        );
        assert_eq!(read_paras(&inline_indent), vec!["X"]);

        let inline_default_override = format!(
            r#"<w:p><w:hyperlink><w:r><w:t xml:space="preserve" {mc}><mc:AlternateContent><mc:Choice Requires="u"><w:p/></mc:Choice><mc:Fallback xml:space="default">
  <w:p><w:r><w:t>X</w:t></w:r></w:p>
</mc:Fallback></mc:AlternateContent></w:t></w:r></w:hyperlink></w:p>"#
        );
        assert_eq!(read_paras(&inline_default_override), vec!["X"]);

        // 3. Run-child MC branch removing wrapper keeps preserved space alongside wrapped text & tabs,
        //    while omitting indentation when not preserved.
        let run_child_preserved = format!(
            r#"<w:p><w:r><w:t {mc}><mc:AlternateContent><mc:Choice Requires="u"><w:t>No</w:t></mc:Choice><mc:Fallback xml:space="preserve"> <w:t>A<w:r><w:t>B</w:t></w:r></w:t><w:tab/><w:t>C</w:t></mc:Fallback></mc:AlternateContent></w:t></w:r></w:p>"#
        );
        assert_eq!(read_paras(&run_child_preserved), vec![" AB\tC"]);

        let run_child_indent = format!(
            r#"<w:p><w:r><w:t {mc}><mc:AlternateContent><mc:Choice Requires="u"><w:t>No</w:t></mc:Choice><mc:Fallback>
  <w:t>A<w:r><w:t>B</w:t></w:r></w:t>
</mc:Fallback></mc:AlternateContent></w:t></w:r></w:p>"#
        );
        assert_eq!(read_paras(&run_child_indent), vec!["AB"]);

        let run_child_plain_preserved = format!(
            r#"<w:p><w:r><w:t {mc}><mc:AlternateContent><mc:Choice Requires="u"><w:t>No</w:t></mc:Choice><mc:Fallback xml:space="preserve"> <w:t>Direct</w:t></mc:Fallback></mc:AlternateContent></w:t></w:r></w:p>"#
        );
        assert_eq!(read_paras(&run_child_plain_preserved), vec![" Direct"]);

        // 4. Block-lifting and inline MC branches also keep preserved space from the selected branch.
        let block_lift_preserved = format!(
            r#"<w:p><w:r><w:t {mc}><mc:AlternateContent><mc:Choice Requires="u"><w:p/></mc:Choice><mc:Fallback xml:space="preserve"> <w:p><w:r><w:t>X</w:t></w:r></w:p></mc:Fallback></mc:AlternateContent></w:t></w:r></w:p>"#
        );
        assert_eq!(read_paras(&block_lift_preserved), vec![" ", "X"]);

        let inline_mc_preserved = format!(
            r#"<w:p><w:r><w:t {mc}><mc:AlternateContent><mc:Choice Requires="u"><w:r/></mc:Choice><mc:Fallback xml:space="preserve"> <w:r><w:t>X</w:t></w:r></mc:Fallback></mc:AlternateContent></w:t></w:r></w:p>"#
        );
        assert_eq!(read_paras(&inline_mc_preserved), vec![" X"]);
    }

    #[test]
    fn flat_opc_aborts_when_unpacked_total_exceeds_max_total() {
        // Shared package-level xmlns declarations (~8 KiB) hoisted onto each unchanged inline XML part,
        // plus a duplicate-name part (which craft_docx::flat::store still charges against MAX_TOTAL),
        // and a binaryData main story whose repair grows decoded bytes past max_total while keeping the
        // serialized Flat OPC envelope far below MAX_XML_FILE and the story far below max_part.
        let mut pkg_ns_decls = String::new();
        for i in 0..160 {
            pkg_ns_decls.push_str(&format!(r#" xmlns:ns{i:03}="urn:example:padding:{i:03}:0123456789abcdef""#));
        }
        let hoisted_per_xml_part = format!(r#" xmlns:w="{W_NS}""#).len() + pkg_ns_decls.len();

        let rels_xml = r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/></Relationships>"#;
        let unchanged_xml = "<item/>";
        let unchanged_count = 4usize;

        let rpr = format!(r#"<w:rPr><w:rStyle w:val="{}"/></w:rPr>"#, "R".repeat(256));
        let story = format!(r#"{DOC_OPEN}<w:p><w:r>{rpr}<w:t>{}</w:t></w:r></w:p>{DOC_CLOSE}"#, "x<w:tab/>".repeat(6));
        let fixed_story = normalize_xml(story.as_bytes()).expect("story normalizes");
        assert!(fixed_story.len() > story.len(), "repair must grow decoded story bytes");
        let story_b64 = base64::engine::general_purpose::STANDARD.encode(story.as_bytes());

        let mut extra_parts = String::new();
        for i in 0..unchanged_count {
            extra_parts.push_str(&format!(
                r#"<pkg:part pkg:name="/customXml/item{i}.xml" pkg:contentType="application/xml"><pkg:xmlData>{unchanged_xml}</pkg:xmlData></pkg:part>"#
            ));
        }
        // Duplicate-name part: craft_docx::flat::store still counts its unpacked bytes in total.
        extra_parts.push_str(&format!(
            r#"<pkg:part pkg:name="/customXml/item0.xml" pkg:contentType="application/xml"><pkg:xmlData>{unchanged_xml}</pkg:xmlData></pkg:part>"#
        ));

        let flat = format!(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><pkg:package xmlns:pkg="http://schemas.microsoft.com/office/2006/xmlPackage" xmlns:w="{W_NS}"{pkg_ns_decls}><pkg:part pkg:name="/_rels/.rels" pkg:contentType="application/vnd.openxmlformats-package.relationships+xml"><pkg:xmlData>{rels_xml}</pkg:xmlData></pkg:part>{extra_parts}<pkg:part pkg:name="/word/document.xml" pkg:contentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"><pkg:binaryData>{story_b64}</pkg:binaryData></pkg:part></pkg:package>"#
        );

        let xml_parts_unpacked = (rels_xml.len() + hoisted_per_xml_part) + (unchanged_count + 1) * (unchanged_xml.len() + hoisted_per_xml_part);
        let orig_unpacked_total = (xml_parts_unpacked + story.len()) as u64;
        let repaired_unpacked_total = (xml_parts_unpacked + fixed_story.len()) as u64;
        assert!(flat.len() < orig_unpacked_total as usize, "serialized envelope must be much smaller than unpacked total");
        assert!(repaired_unpacked_total > orig_unpacked_total);

        // Original fits max_total, repaired pushes unpacked total over max_total -> must keep original.
        let tight_total = PackageLimits { max_total: orig_unpacked_total, ..PackageLimits::DEFAULT };
        assert!(
            normalize_flat_opc_with_limits(flat.as_bytes(), tight_total).is_none(),
            "must refuse to publish Flat OPC repair when unpacked total exceeds max_total"
        );

        // Exact repaired unpacked total succeeds.
        let exact_total = PackageLimits { max_total: repaired_unpacked_total, ..PackageLimits::DEFAULT };
        assert!(normalize_flat_opc_with_limits(flat.as_bytes(), exact_total).is_some(), "exact repaired unpacked total must publish");

        // Inline XML main story + unchanged binaryData part pushing unpacked total over max_total.
        let blob = vec![b'B'; 4096];
        let blob_b64 = base64::engine::general_purpose::STANDARD.encode(&blob);
        let inline_story = format!(r#"<w:document><w:body><w:p><w:r>{rpr}<w:t>{}</w:t></w:r></w:p></w:body></w:document>"#, "x<w:tab/>".repeat(6));
        let inline_flat = format!(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><pkg:package xmlns:pkg="http://schemas.microsoft.com/office/2006/xmlPackage" xmlns:w="{W_NS}"{pkg_ns_decls}><pkg:part pkg:name="/_rels/.rels" pkg:contentType="application/vnd.openxmlformats-package.relationships+xml"><pkg:xmlData>{rels_xml}</pkg:xmlData></pkg:part><pkg:part pkg:name="/word/media/blob.bin" pkg:contentType="application/octet-stream"><pkg:binaryData>{blob_b64}</pkg:binaryData></pkg:part><pkg:part pkg:name="/word/document.xml" pkg:contentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"><pkg:xmlData>{inline_story}</pkg:xmlData></pkg:part></pkg:package>"#
        );
        let full_inline = normalize_flat_opc(inline_flat.as_bytes()).expect("default limits repair inline story");
        let full_inline_str = String::from_utf8(full_inline).expect("utf-8");
        let doc_tag = r#"pkg:name="/word/document.xml""#;
        let doc_pos = full_inline_str.find(doc_tag).expect("doc part");
        let xd_start = full_inline_str[doc_pos..].find("<pkg:xmlData>").expect("xmlData") + doc_pos + "<pkg:xmlData>".len();
        let xd_end = full_inline_str[xd_start..].find("</pkg:xmlData>").expect("xmlData end") + xd_start;
        let fixed_inline_story = &full_inline_str[xd_start..xd_end];
        let inline_orig_total = ((rels_xml.len() + hoisted_per_xml_part) + blob.len() + (inline_story.len() + hoisted_per_xml_part)) as u64;
        let inline_repaired_total = ((rels_xml.len() + hoisted_per_xml_part) + blob.len() + (fixed_inline_story.len() + hoisted_per_xml_part)) as u64;
        assert!(inline_repaired_total > inline_orig_total);
        assert!(
            normalize_flat_opc_with_limits(inline_flat.as_bytes(), PackageLimits { max_total: inline_orig_total, ..PackageLimits::DEFAULT })
                .is_none(),
            "inline story growth pushing unpacked total over max_total must keep original"
        );
        assert!(
            normalize_flat_opc_with_limits(inline_flat.as_bytes(), PackageLimits { max_total: inline_repaired_total, ..PackageLimits::DEFAULT })
                .is_some(),
            "exact inline unpacked total must publish"
        );
    }

    #[test]
    fn flat_opc_hoisted_ns_uses_raw_spelling_and_filters_before_256_cap() {
        let story = r#"<w:document><w:body><w:p><w:r><w:t>a<w:tab/>b</w:t></w:r></w:p></w:body></w:document>"#;
        let w_hoisted = format!(r#" xmlns:w="{W_NS}""#).len();
        // Raw spelling `urn:&#65;...` is 4 bytes longer per char ref than decoded `urn:A...`.
        let raw_val = format!("urn:{}", "&#65;".repeat(40));
        let q_hoisted = format!(r#" xmlns:q="{raw_val}""#).len();
        // Single-quoted value containing `&quot;` has no literal `"` in raw bytes -> kept by flat.rs.
        let quot_raw = "urn:a&quot;b";
        let quot_hoisted = format!(r#" xmlns:e="{quot_raw}""#).len();
        // Single-quoted value containing literal `"` -> filtered BEFORE `.take(256)`.
        let flat = format!(
            r#"<pkg:package xmlns:pkg="http://schemas.microsoft.com/office/2006/xmlPackage" xmlns:bad='has"quote' xmlns:w="{W_NS}" xmlns:q="{raw_val}" xmlns:e='{quot_raw}'><pkg:part pkg:name="/word/document.xml" pkg:contentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"><pkg:xmlData>{story}</pkg:xmlData></pkg:part><pkg:part pkg:name="/customXml/a.xml" pkg:contentType="application/xml"><pkg:xmlData><a/></pkg:xmlData></pkg:part></pkg:package>"#
        );
        let full = normalize_flat_opc(flat.as_bytes()).expect("default limits repair");
        let full_str = String::from_utf8(full).expect("utf8");
        let s = full_str.find("<pkg:xmlData>").expect("s") + "<pkg:xmlData>".len();
        let e = full_str.find("</pkg:xmlData>").expect("e");
        let fixed_story_len = e - s;
        let hoisted_per_part = w_hoisted + q_hoisted + quot_hoisted;
        let orig_total = (story.len() + hoisted_per_part + 4 + hoisted_per_part) as u64;
        let repaired_total = (fixed_story_len + hoisted_per_part + 4 + hoisted_per_part) as u64;
        assert!(repaired_total > orig_total);
        assert!(
            normalize_flat_opc_with_limits(flat.as_bytes(), PackageLimits { max_total: orig_total, ..PackageLimits::DEFAULT }).is_none(),
            "raw inherited xmlns spelling must prevent publishing past max_total"
        );
        assert!(
            normalize_flat_opc_with_limits(flat.as_bytes(), PackageLimits { max_total: repaired_total, ..PackageLimits::DEFAULT }).is_some(),
            "exact raw inherited xmlns unpacked total must publish"
        );

        // Verify filter-before-256 cap directly: `xmlns:bad='x"y'` does not consume one of the 256
        // slots, while `xmlns:pkg` does consume a slot and is then excluded from hoisting.
        let mut tag = String::from(r#"<pkg:package xmlns:bad='x"y' xmlns:pkg="http://schemas.microsoft.com/office/2006/xmlPackage""#);
        let mut expected_bytes = 0usize;
        for i in 0..256 {
            let decl = format!(r#" xmlns:n{i:03}="urn:{i:03}""#);
            // Slot 0 is xmlns:pkg; slots 1..=255 are n000..=n254; n255 is past the 256 cap.
            if i < 255 {
                expected_bytes += decl.len();
            }
            tag.push_str(&decl);
        }
        tag.push('>');
        let frame = FlatHoistFrame::from_raw_start_tag(tag.as_bytes());
        assert_eq!(frame.decls().len(), 255, "xmlns:bad must not consume a slot, xmlns:pkg must consume one");
        assert_eq!(flat_hoisted_ns_bytes(&HashSet::new(), &[frame]), expected_bytes);
    }

    #[test]
    fn flat_opc_large_inherited_ns_cached_across_many_parts() {
        let big_uri = format!("urn:{}", "a".repeat(4 * 1024 * 1024));
        let n_parts = 2000usize;
        let mut flat = String::with_capacity(big_uri.len() + n_parts * 120 + 512);
        flat.push_str(&format!(
            r#"<pkg:package xmlns:pkg="http://schemas.microsoft.com/office/2006/xmlPackage" xmlns:w="{W_NS}" xmlns:big="{big_uri}">"#
        ));
        flat.push_str(
            r#"<pkg:part pkg:name="/word/document.xml" pkg:contentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"><pkg:xmlData><w:document><w:body><w:p><w:r><w:t>a<w:tab/>b</w:t></w:r></w:p></w:body></w:document></pkg:xmlData></pkg:part>"#,
        );
        for i in 0..n_parts {
            flat.push_str(&format!(r#"<pkg:part pkg:name="/p{i}.xml" pkg:contentType="application/xml"><pkg:xmlData><a/></pkg:xmlData></pkg:part>"#));
        }
        flat.push_str("</pkg:package>");
        let res = normalize_flat_opc(flat.as_bytes());
        // Total unpacked bytes exceed MAX_TOTAL (2001 * 4 MiB > 256 MiB), so repair must decline
        // without rescanning the 4 MiB URI on every part.
        assert!(res.is_none());
    }

    #[test]
    fn flat_opc_root_decl_scan_matches_unpacker_on_quoted_gt_and_unnamed_part() {
        let ns_q = format!("urn:long-inherited-namespace-padding-{}", "a".repeat(200));
        let q_hoisted = format!(r#" xmlns:q="{ns_q}""#).len();
        let w_hoisted = format!(r#" xmlns:w="{W_NS}""#).len();
        let story = r#"<w:document><w:body><w:p><w:r><w:t>a<w:tab/>b</w:t></w:r></w:p></w:body></w:document>"#;
        let item_frag = r#"<item label=">" xmlns:q="urn:inner"/>"#;
        // Direct check: quoted `>` cuts off `xmlns:q` just like `craft_docx::flat::with_scope`.
        assert!(root_tag_declared_ns_keys(item_frag.as_bytes()).is_empty());
        assert!(root_tag_declared_ns_keys(br#"<item xmlns:q="urn:a>b"/>"#).is_empty());

        for part_tag in
            [r#"<pkg:part pkg:name="/customXml/item.xml" pkg:contentType="application/xml">"#, r#"<pkg:part pkg:contentType="application/xml">"#]
        {
            let flat = format!(
                r#"<pkg:package xmlns:pkg="http://schemas.microsoft.com/office/2006/xmlPackage" xmlns:w="{W_NS}" xmlns:q="{ns_q}"><pkg:part pkg:name="/word/document.xml" pkg:contentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"><pkg:xmlData>{story}</pkg:xmlData></pkg:part>{part_tag}<pkg:xmlData>{item_frag}</pkg:xmlData></pkg:part></pkg:package>"#
            );
            let full = normalize_flat_opc(flat.as_bytes()).expect("default limits repair");
            let full_str = String::from_utf8(full).expect("utf8");
            let s = full_str.find("<pkg:xmlData>").expect("s") + "<pkg:xmlData>".len();
            let e = full_str.find("</pkg:xmlData>").expect("e");
            let fixed_story_len = e - s;
            let orig_total = (story.len() + w_hoisted + q_hoisted + item_frag.len() + w_hoisted + q_hoisted) as u64;
            let repaired_total = (fixed_story_len + w_hoisted + q_hoisted + item_frag.len() + w_hoisted + q_hoisted) as u64;
            assert!(repaired_total > orig_total);
            assert!(
                normalize_flat_opc_with_limits(flat.as_bytes(), PackageLimits { max_total: orig_total, ..PackageLimits::DEFAULT }).is_none(),
                "must account for inherited xmlns:q hoisted after quoted > for {part_tag}"
            );
            assert!(
                normalize_flat_opc_with_limits(flat.as_bytes(), PackageLimits { max_total: repaired_total, ..PackageLimits::DEFAULT }).is_some(),
                "exact unpacked total with hoisted xmlns:q must publish for {part_tag}"
            );
        }
    }

    #[test]
    fn flat_opc_binary_accounting_counts_text_after_nested_element_and_checks_b64_room() {
        let story = r#"<w:document><w:body><w:p><w:r><w:t>a<w:tab/>b</w:t></w:r></w:p></w:body></w:document>"#;
        let w_hoisted = format!(r#" xmlns:w="{W_NS}""#).len();
        let story_orig_u = story.len() + w_hoisted;

        // 1. Nested element inside `<pkg:binaryData>`: text on both sides at depth 3 is counted,
        // while text inside the nested element (depth 4) is ignored, matching `craft_docx::flat`.
        let tail_b64 = base64::engine::general_purpose::STANDARD.encode(vec![b'Z'; 150]);
        for bin_frag in [format!("QUJD<x/>{tail_b64}"), format!("QUJD<x>IGNORED_DEPTH_4</x>{tail_b64}")] {
            let flat = format!(
                r#"<pkg:package xmlns:pkg="http://schemas.microsoft.com/office/2006/xmlPackage" xmlns:w="{W_NS}"><pkg:part pkg:name="/word/document.xml" pkg:contentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"><pkg:xmlData>{story}</pkg:xmlData></pkg:part><pkg:part pkg:name="/word/media/b.bin" pkg:contentType="application/octet-stream"><pkg:binaryData>{bin_frag}</pkg:binaryData></pkg:part></pkg:package>"#
            );
            let full = normalize_flat_opc(flat.as_bytes()).expect("default limits repair");
            let full_str = String::from_utf8(full).expect("utf8");
            let s = full_str.find("<pkg:xmlData>").expect("s") + "<pkg:xmlData>".len();
            let e = full_str.find("</pkg:xmlData>").expect("e");
            let fixed_story_len = e - s;
            let orig_total = (story_orig_u + 153) as u64;
            let repaired_total = (fixed_story_len + w_hoisted + 153) as u64;
            assert!(repaired_total > orig_total);
            assert!(
                normalize_flat_opc_with_limits(flat.as_bytes(), PackageLimits { max_total: orig_total, ..PackageLimits::DEFAULT }).is_none(),
                "must count binary text following nested element in {bin_frag}"
            );
            assert!(
                normalize_flat_opc_with_limits(flat.as_bytes(), PackageLimits { max_total: repaired_total, ..PackageLimits::DEFAULT }).is_some(),
                "exact unpacked total including text after nested element must publish"
            );
        }

        // 2. Over-padded `QQ======` (8 base64 chars -> 1 decoded byte): fits when room >= 3
        // (`max_base64_len(3) == 8`), rejected when room == 1 (`max_base64_len(1) == 4`), whereas
        // canonical `QQ==` (4 base64 chars -> 1 decoded byte) still fits when room == 1.
        let overpadded = format!(
            r#"<pkg:package xmlns:pkg="http://schemas.microsoft.com/office/2006/xmlPackage" xmlns:w="{W_NS}"><pkg:part pkg:name="/word/document.xml" pkg:contentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"><pkg:xmlData>{story}</pkg:xmlData></pkg:part><pkg:part pkg:name="/word/media/b.bin" pkg:contentType="application/octet-stream"><pkg:binaryData>QQ======</pkg:binaryData></pkg:part></pkg:package>"#
        );
        let canonical = overpadded.replace("QQ======", "QQ==");
        let full = normalize_flat_opc(overpadded.as_bytes()).expect("default limits repair");
        let full_str = String::from_utf8(full).expect("utf8");
        let s = full_str.find("<pkg:xmlData>").expect("s") + "<pkg:xmlData>".len();
        let e = full_str.find("</pkg:xmlData>").expect("e");
        let story_repaired_u = (e - s) + w_hoisted;

        let room1_cap = (story_repaired_u + 1) as u64;
        let room3_cap = (story_repaired_u + 3) as u64;
        assert!(
            normalize_flat_opc_with_limits(overpadded.as_bytes(), PackageLimits { max_total: room1_cap, ..PackageLimits::DEFAULT }).is_none(),
            "over-padded QQ====== (8 chars) must be rejected when room == 1 (max_base64_len(1) == 4)"
        );
        assert!(
            normalize_flat_opc_with_limits(overpadded.as_bytes(), PackageLimits { max_total: room3_cap, ..PackageLimits::DEFAULT }).is_some(),
            "over-padded QQ====== (8 chars) must publish when room == 3 (max_base64_len(3) == 8)"
        );
        assert!(
            normalize_flat_opc_with_limits(canonical.as_bytes(), PackageLimits { max_total: room1_cap, ..PackageLimits::DEFAULT }).is_some(),
            "canonical QQ== (4 chars) must still publish when room == 1"
        );
    }

    #[test]
    fn flat_opc_accounts_for_subsequent_xml_and_binary_siblings_in_same_part() {
        let story = r#"<w:document><w:body><w:p><w:r><w:t>a<w:tab/>b</w:t></w:r></w:p></w:body></w:document>"#;
        let w_hoisted = format!(r#" xmlns:w="{W_NS}""#).len();
        let story_orig_u = story.len() + w_hoisted;

        // 1. Unchanged part with two nonempty `pkg:xmlData` siblings: reader charges both.
        let second_xml = format!("<pad>{}</pad>", "X".repeat(200));
        let flat_two_xml = format!(
            r#"<pkg:package xmlns:pkg="http://schemas.microsoft.com/office/2006/xmlPackage" xmlns:w="{W_NS}"><pkg:part pkg:name="/word/document.xml" pkg:contentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"><pkg:xmlData>{story}</pkg:xmlData></pkg:part><pkg:part pkg:name="/customXml/dup.xml" pkg:contentType="application/xml"><pkg:xmlData><a/></pkg:xmlData><pkg:xmlData>{second_xml}</pkg:xmlData></pkg:part></pkg:package>"#
        );
        let full = normalize_flat_opc(flat_two_xml.as_bytes()).expect("default limits repair");
        let full_str = String::from_utf8(full).expect("utf8");
        let s = full_str.find("<pkg:xmlData>").expect("s") + "<pkg:xmlData>".len();
        let e = full_str.find("</pkg:xmlData>").expect("e");
        let fixed_story_len = e - s;
        let dup_both_u = (4 + w_hoisted) + (second_xml.len() + w_hoisted);
        let orig_total = (story_orig_u + dup_both_u) as u64;
        let repaired_total = (fixed_story_len + w_hoisted + dup_both_u) as u64;
        assert!(repaired_total > orig_total);
        assert!(
            normalize_flat_opc_with_limits(flat_two_xml.as_bytes(), PackageLimits { max_total: orig_total, ..PackageLimits::DEFAULT }).is_none(),
            "second nonempty pkg:xmlData sibling must be charged against max_total"
        );
        assert!(
            normalize_flat_opc_with_limits(flat_two_xml.as_bytes(), PackageLimits { max_total: repaired_total, ..PackageLimits::DEFAULT }).is_some(),
            "exact total including both pkg:xmlData siblings must publish"
        );

        // 2. Story part with a repairable first `pkg:xmlData` followed by a `pkg:binaryData`
        // sibling: only the first payload is repaired, and the trailing binary sibling is still
        // accounted for (and remains byte-for-byte untouched).
        let trailing_bin_b64 = base64::engine::general_purpose::STANDARD.encode(vec![b'B'; 150]);
        let flat_xml_then_bin = format!(
            r#"<pkg:package xmlns:pkg="http://schemas.microsoft.com/office/2006/xmlPackage" xmlns:w="{W_NS}"><pkg:part pkg:name="/word/document.xml" pkg:contentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"><pkg:xmlData>{story}</pkg:xmlData><pkg:binaryData>{trailing_bin_b64}</pkg:binaryData></pkg:part></pkg:package>"#
        );
        let orig_xb = (story_orig_u + 150) as u64;
        let repaired_xb = (fixed_story_len + w_hoisted + 150) as u64;
        assert!(
            normalize_flat_opc_with_limits(flat_xml_then_bin.as_bytes(), PackageLimits { max_total: orig_xb, ..PackageLimits::DEFAULT }).is_none(),
            "trailing pkg:binaryData sibling after pkg:xmlData must be charged"
        );
        let repaired_out =
            normalize_flat_opc_with_limits(flat_xml_then_bin.as_bytes(), PackageLimits { max_total: repaired_xb, ..PackageLimits::DEFAULT })
                .expect("exact total including trailing pkg:binaryData sibling must publish");
        let repaired_out_str = String::from_utf8(repaired_out).expect("utf8");
        assert!(
            repaired_out_str.contains(&format!("<pkg:binaryData>{trailing_bin_b64}</pkg:binaryData>")),
            "trailing pkg:binaryData sibling must stay untouched"
        );
    }

    #[test]
    fn flat_opc_mc_branch_selection_uses_only_hoisted_outer_namespaces() {
        let build_flat = |extra_padding: usize| {
            let mut padding = String::new();
            for i in 0..extra_padding {
                padding.push_str(&format!(r#" xmlns:p{i}="urn:pad:{i}""#));
            }
            // `xmlns:pkg`, `xmlns:w`, and `xmlns:mc` occupy 3 of the 256 eligible slots.
            format!(
                r#"<pkg:package xmlns:pkg="http://schemas.microsoft.com/office/2006/xmlPackage" xmlns:w="{W_NS}" xmlns:mc="{MC_NS}"{padding} xmlns:w14="http://schemas.microsoft.com/office/word/2010/wordml"><pkg:part pkg:name="/word/document.xml" pkg:contentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"><pkg:xmlData><w:document><w:body><w:p><w:r><w:t><mc:AlternateContent><mc:Choice Requires="w14"><w:t>Pre<w:r><w:t>Choice</w:t></w:r></w:t></mc:Choice><mc:Fallback><w:t>Pre<w:r><w:t>Fallback</w:t></w:r></w:t></mc:Fallback></mc:AlternateContent></w:t></w:r></w:p></w:body></w:document></pkg:xmlData></pkg:part></pkg:package>"#
            )
        };

        // 253 padding decls -> `xmlns:w14` is at slot 257 (omitted by unpacker) -> Fallback selected.
        let past_cap = String::from_utf8(normalize_flat_opc(build_flat(253).as_bytes()).expect("past-cap normalizes")).expect("utf8");
        assert!(past_cap.contains("Fallback"), "alias past 256-decl cap must select Fallback: {past_cap}");
        assert!(!past_cap.contains("Choice"), "unselected Choice must not be emitted: {past_cap}");

        // 252 padding decls -> `xmlns:w14` is at slot 256 (hoisted by unpacker) -> Choice selected.
        let in_cap = String::from_utf8(normalize_flat_opc(build_flat(252).as_bytes()).expect("in-cap normalizes")).expect("utf8");
        assert!(in_cap.contains("Choice"), "alias inside 256-decl cap must select Choice: {in_cap}");
        assert!(!in_cap.contains("Fallback"), "unselected Fallback must not be emitted: {in_cap}");
    }

    #[test]
    fn flat_opc_checks_enclosing_part_element_count_before_publishing() {
        // Enclosing `<pkg:part>` has:
        // - `<pkg:part>` (1) + `<pkg:xmlData>` (1)
        // - wrapped story: document, body, p, r, t, tab (6)
        // - ignored sibling subtree: ignored + 4 `<e/>` (5)
        // Total original part elements = 13.
        // Splitting `<w:t>a<w:tab/>b</w:t>` adds 3 elements (2 `<w:r>` + 1 `<w:t>`), totaling 16.
        let flat = format!(
            r#"<pkg:package xmlns:pkg="http://schemas.microsoft.com/office/2006/xmlPackage" xmlns:w="{W_NS}"><pkg:part pkg:name="/word/document.xml" pkg:contentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"><pkg:xmlData><w:document><w:body><w:p><w:r><w:t>a<w:tab/>b</w:t></w:r></w:p></w:body></w:document></pkg:xmlData><ignored><e/><e/><e/><e/></ignored></pkg:part></pkg:package>"#
        );

        assert!(
            normalize_flat_opc_with_limits(flat.as_bytes(), PackageLimits { max_part_elements: 13, ..PackageLimits::DEFAULT }).is_none(),
            "must decline splicing when repaired part exceeds max_part_elements (16 > 13)"
        );
        assert!(
            normalize_flat_opc_with_limits(flat.as_bytes(), PackageLimits { max_part_elements: 15, ..PackageLimits::DEFAULT }).is_none(),
            "must decline splicing one element below repaired total (16 > 15)"
        );
        let ok = normalize_flat_opc_with_limits(flat.as_bytes(), PackageLimits { max_part_elements: 16, ..PackageLimits::DEFAULT })
            .expect("must publish when repaired enclosing part fits exact element cap (16 <= 16)");
        assert!(String::from_utf8(ok).expect("utf8").contains("<w:r><w:tab/></w:r>"));
    }

    #[test]
    fn validator_detects_duplicate_attributes_across_small_and_large_attr_lists() {
        let mut distinct = El::new("root");
        for i in 0..64 {
            distinct.attrs.push((format!("a{i}"), "1".into()));
        }
        assert!(is_tree_ns_well_formed(&distinct));

        let mut dup_large = distinct.clone();
        dup_large.attrs.push(("a0".into(), "2".into()));
        assert!(!is_tree_ns_well_formed(&dup_large));

        let mut dup_small = El::new("root");
        dup_small.attrs.push(("x".into(), "1".into()));
        dup_small.attrs.push(("y".into(), "2".into()));
        dup_small.attrs.push(("x".into(), "3".into()));
        assert!(!is_tree_ns_well_formed(&dup_small));
    }

    #[test]
    fn validator_rejects_live_namespace_scope_over_max_attrs_including_shadowed_and_hoisted() {
        let make_story = |extra_root_ns: usize| -> String {
            let mut extra = String::new();
            for i in 0..extra_root_ns {
                extra.push_str(&format!(r#" xmlns:n{i}="urn:ns:{i}""#));
            }
            // Root declares `w`, `q` (bound to W_NS), plus `extra_root_ns` bindings.
            // Outer run has `<w:rPr><q:b/></w:rPr>`; `<w:t xmlns:q="urn:other">` shadows `q`
            // (peak 1 + root_ns in the original). Lifting copies `xmlns:q="urn:other"` onto the
            // lifted `<w:p>` and restores `xmlns:q=W_NS` on the inherited `<w:rPr>` (+2 over root).
            format!(
                r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:document xmlns:w="{W_NS}" xmlns:q="{W_NS}"{extra}><w:body><w:p><w:r><w:rPr><q:b/></w:rPr><w:t xmlns:q="urn:other"><w:p><w:r><w:t>Lifted</w:t></w:r></w:p></w:t></w:r></w:p></w:body></w:document>"#
            )
        };

        // 1,023 root decls -> original peaks at 1,024; repaired peaks at 1,025 -> reject repair,
        // keeping the original package readable through `crate::read`.
        let over_story = make_story(1_021);
        assert!(normalize_xml(over_story.as_bytes()).is_none(), "must reject repair whose live ns scope reaches 1,025");

        let wrap_zip = |story: &str| -> Vec<u8> {
            let rels = br#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/></Relationships>"#;
            let mut zw = ZipWriter::new();
            zw.add("_rels/.rels", rels, Compression::Deflated).expect("rels");
            zw.add("word/document.xml", story.as_bytes(), Compression::Deflated).expect("doc");
            zw.finish().expect("zip")
        };
        let over_zip = wrap_zip(&over_story);
        assert!(normalize_package(&over_zip).is_none(), "package normalizer must keep original at 1,025");
        assert!(crate::read(&over_zip).is_ok(), "original ZIP at 1,024 peak must remain readable");

        // 1,022 root decls -> repaired peaks at exact 1,024 -> allow repair and verify full read.
        let exact_story = make_story(1_020);
        assert!(normalize_xml(exact_story.as_bytes()).is_some(), "must allow repair at exact 1,024 live ns scope");
        let exact_zip = wrap_zip(&exact_story);
        assert!(normalize_package(&exact_zip).is_some(), "package normalizer must publish repair at 1,024");
        let doc = crate::read(&exact_zip).expect("repaired ZIP at 1,024 must read cleanly");
        assert_eq!(doc.body.first().and_then(|b| b.as_para()).map(|p| p.plain_text()), Some("Lifted".to_string()));

        // Flat OPC: spread declarations across `<pkg:package>`, `<pkg:part>`, `<pkg:xmlData>`
        // (hoisted onto `<w:document>`), `<w:document>`, and `<w:body>` (each start tag <= 256
        // decls for `quick-xml`'s `NsReader`) so hoisted + nested + shadowed crosses 1,024 -> 1,025.
        let make_decls = |prefix: &str, count: usize| -> String {
            let mut s = String::new();
            for i in 0..count {
                s.push_str(&format!(r#" xmlns:{prefix}{i}="urn:{prefix}:{i}""#));
            }
            s
        };
        let make_flat = |body_extra: usize| -> String {
            let p_ns = make_decls("p", 248);
            let part_ns = make_decls("r", 250);
            let data_ns = make_decls("x", 250);
            let doc_ns = make_decls("d", 250);
            let body_ns = make_decls("b", body_extra);
            // Hoisted onto `<w:document>`: 2 (w, q) + 248 + 250 + 250 = 750.
            // Plus `<w:document>` (250) + `<w:body>` (body_extra) = 1,000 + body_extra.
            format!(
                r#"<pkg:package xmlns:pkg="http://schemas.microsoft.com/office/2006/xmlPackage" xmlns:w="{W_NS}" xmlns:q="{W_NS}"{p_ns}><pkg:part pkg:name="/_rels/.rels" pkg:contentType="application/vnd.openxmlformats-package.relationships+xml"><pkg:xmlData><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/></Relationships></pkg:xmlData></pkg:part><pkg:part pkg:name="/word/document.xml" pkg:contentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"{part_ns}><pkg:xmlData{data_ns}><w:document{doc_ns}><w:body{body_ns}><w:p><w:r><w:rPr><q:b/></w:rPr><w:t xmlns:q="urn:other"><w:p><w:r><w:t>Lifted</w:t></w:r></w:p></w:t></w:r></w:p></w:body></w:document></pkg:xmlData></pkg:part></pkg:package>"#
            )
        };
        // 1,023 live decls at `<w:body>` -> original peaks at 1,024; repaired peaks at 1,025 at `<w:rPr>`.
        let flat_over = make_flat(23);
        assert!(normalize_flat_opc(flat_over.as_bytes()).is_none(), "Flat OPC must reject repair reaching 1,025 live ns decls");
        crate::read_xml(flat_over.as_bytes()).expect("original Flat OPC at 1,024 peak must remain readable");

        // One fewer `<w:body>` declaration -> 1,022 at `<w:body>` -> 1,024 at `<w:rPr>` -> repair published & readable.
        let flat_exact = make_flat(22);
        assert!(normalize_flat_opc(flat_exact.as_bytes()).is_some(), "Flat OPC must allow repair at exact 1,024 live ns decls");
        let flat_doc = crate::read_xml(flat_exact.as_bytes()).expect("repaired Flat OPC at 1,024 must read cleanly");
        assert_eq!(flat_doc.body.first().and_then(|b| b.as_para()).map(|p| p.plain_text()), Some("Lifted".to_string()));
    }
}
