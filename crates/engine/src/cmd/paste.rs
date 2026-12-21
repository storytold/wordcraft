//! Paste Special: paste the clipboard in a chosen format (formatted, RTF, HTML, picture,
//! unformatted), and the formatted content Paste and Merge Formatting take from other programs.
//!
//! The clipboard can hold several representations of the same content. WordCraft's own copy keeps
//! a rich fragment; the system clipboard gives text, and callers (agents, the CLI, a front end
//! with a richer clipboard) may pass `html`, `rtf` or a `picture` too. Text that is itself RTF or
//! HTML source can also be pasted as that format. Paste keeps the source formatting of another
//! program's HTML or RTF; Merge Formatting keeps only its emphasis (#687).
//! Plain text has no formatting to keep, so Paste inserts it as Keep Text Only does.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::sync::Arc;

use serde_json::{Value, json};
use wordcraft_doc::edit::Fragment;
use wordcraft_doc::numbering::{AbstractNum, Num};
use wordcraft_doc::para::OBJ;
use wordcraft_doc::props::{NumRef, ParaProps};
use wordcraft_doc::resolve::ResolvedChar;
use wordcraft_doc::styles::{StyleKind, StyleSheet};
use wordcraft_doc::{Block, CharProps, Document, InlineObject, Numbering, Paragraph, Pos};

use super::{delete_selection, sel_result};
use crate::{CmdError, CmdResult, CommandSpec, Selection, Session, p};

/// Largest clipboard payload Paste Special accepts, in bytes.
pub const MAX_PASTE_BYTES: usize = 16 << 20;
/// Largest clipboard picture Paste Special accepts (base64), in bytes.
pub const MAX_PICTURE_BYTES: usize = 96 << 20;
/// Nesting depth we follow when adjusting pasted tables.
const MAX_DEPTH: usize = 64;

/// The formats, in the order the dialog lists them: (id, label).
pub const FORMATS: [(&str, &str); 5] = [
    ("formatted", "Formatted Text"),
    ("rtf", "Rich Text Format (RTF)"),
    ("html", "HTML Format"),
    ("picture", "Picture"),
    ("text", "Unformatted Text"),
];

pub fn specs() -> Vec<CommandSpec> {
    vec![
        CommandSpec::new("edit.pasteSpecial", "Paste Special", "Home › Clipboard › Paste", paste_special)
            .key("Mod+Alt+V")
            .params(r#"{"as"?: "formatted"|"rtf"|"html"|"picture"|"text", "text"?: string, "html"?: string, "rtf"?: string, "picture"?: base64, "privateClipboard"?: bool}"#),
    ]
}

/// Clipboard text from the params (system clipboard), else WordCraft's own copy.
fn clip_text(s: &Session, v: &Value) -> Option<String> {
    match p::str(v, "text") {
        Some(t) => Some(t.replace("\r\n", "\n")),
        None => s.clipboard.as_ref().map(Fragment::plain_text),
    }
}

/// Whether the string starts with an RTF file header.
fn looks_like_rtf(t: &str) -> bool {
    t.trim_start().starts_with("{\\rtf")
}

/// Whether the string looks like an HTML fragment.
fn looks_like_html(t: &str) -> bool {
    let t = t.trim_start();
    t.starts_with('<') && (t.contains("</") || t.contains("/>"))
}

/// Whether the system clipboard still holds this window's copy. A front end that can check says
/// so in `privateClipboard`; callers that cannot (an agent, the CLI) omit it, and the session's
/// copy is used as before.
fn owns_clipboard(v: &Value) -> bool {
    p::bool(v, "privateClipboard").unwrap_or(true)
}

/// Accommodate macOS arboard wrapping: `<html><head>...</head><body>...</body></html>`.
fn extract_body(html: &str) -> Option<&str> {
    let lower = html.to_ascii_lowercase();
    let body_start = lower.find("<body")?;
    let after_body = html.get(body_start..)?;
    let tag_end_rel = after_body.find('>')?;
    let tag_end = body_start.checked_add(tag_end_rel)?.checked_add(1)?;
    let end = lower.rfind("</body>")?;
    if tag_end <= end { html.get(tag_end..end) } else { None }
}

/// Whether the supplied HTML string matches WordCraft's session clipboard HTML,
/// accounting for macOS arboard wrapping.
fn html_matches_clipboard(h: &str, clip: &str) -> bool {
    if h == clip {
        return true;
    }
    if clip.is_empty() {
        return false;
    }
    extract_body(h).is_some_and(|body| body == clip || body.trim() == clip.trim())
}

/// Whether the clipboard payload matches WordCraft's session clipboard copy, so the session's
/// formatted fragment can be used.
pub(crate) fn matches_session_clipboard(s: &Session, v: &Value) -> bool {
    let text = p::str(v, "text").map(|t| t.replace("\r\n", "\n"));
    let html = p::str(v, "html");
    let rtf = p::str(v, "rtf");
    let has_rich = html.is_some_and(|h| !h.is_empty()) || rtf.is_some_and(|r| !r.is_empty());
    let html_matches = html.is_none_or(|h| html_matches_clipboard(h, &s.clipboard_html));
    let rtf_matches = rtf.is_none_or(|r| r == s.clipboard_rtf);

    owns_clipboard(v)
        && s.clipboard.as_ref().is_some_and(|f| {
            text.as_ref().is_none_or(|t| f.clipboard_text() == *t || (t.is_empty() && has_rich))
                && html_matches
                && rtf_matches
                && (text.is_some() || has_rich || (html.is_none() && rtf.is_none()))
        })
}

/// The source for a format, if the clipboard has it.
fn source(s: &Session, v: &Value, fmt: &str) -> Option<String> {
    let non_empty = |t: String| if t.is_empty() { None } else { Some(t) };
    match fmt {
        "formatted" if matches_session_clipboard(s, v) => Some(String::new()),
        "formatted" => None,
        "rtf" => p::str(v, "rtf").map(str::to_string).or_else(|| clip_text(s, v).filter(|t| looks_like_rtf(t))).and_then(non_empty),
        "html" => p::str(v, "html").map(str::to_string).or_else(|| clip_text(s, v).filter(|t| looks_like_html(t))).and_then(non_empty),
        "picture" => p::str(v, "picture").map(str::to_string).and_then(non_empty),
        "text" => clip_text(s, v).and_then(non_empty),
        _ => None,
    }
}

/// Formats the clipboard can be pasted as, best first.
pub fn available(s: &Session, v: &Value) -> Vec<&'static str> {
    FORMATS.iter().map(|(id, _)| *id).filter(|id| source(s, v, id).is_some()).collect()
}

fn formats_json(ids: &[&str]) -> Value {
    json!(ids.iter().map(|id| json!({"id": id, "label": FORMATS.iter().find(|(f, _)| f == id).map(|(_, l)| *l).unwrap_or(*id)})).collect::<Vec<_>>())
}

fn paste_special(s: &mut Session, v: &Value) -> CmdResult {
    for k in ["text", "html", "rtf"] {
        if p::str(v, k).is_some_and(|t| t.len() > MAX_PASTE_BYTES) {
            return Err(CmdError::Params(format!("`{k}` is larger than {} MB", MAX_PASTE_BYTES >> 20)));
        }
    }
    if p::str(v, "picture").is_some_and(|t| t.len() > MAX_PICTURE_BYTES) {
        return Err(CmdError::Params(format!("`picture` is larger than {} MB", MAX_PICTURE_BYTES >> 20)));
    }
    let ids = available(s, v);
    let Some(fmt) = p::str(v, "as") else {
        // No format chosen: list them and ask a front end (if any) to show the dialog.
        let mut req = json!({"open": "pasteSpecial", "formats": ids});
        for k in ["text", "html", "rtf", "picture"] {
            if let Some(t) = p::str(v, k) {
                req[k] = json!(t);
            }
        }
        // Keep the ownership result so the dialog's list is the same as this one.
        if let Some(own) = p::bool(v, "privateClipboard") {
            req["privateClipboard"] = json!(own);
        }
        // Only the newest dialog request matters; older ones would pin their payloads.
        s.ui_requests.retain(|r| r["open"] != "pasteSpecial");
        s.push_ui_request(req);
        return Ok(json!({"formats": formats_json(&ids)}));
    };
    let fmt = match fmt.to_ascii_lowercase().as_str() {
        "formatted" | "keep" | "wordcraft" => "formatted",
        "rtf" => "rtf",
        "html" => "html",
        "picture" | "png" | "image" => "picture",
        "text" | "unformatted" | "plain" => "text",
        other => return Err(CmdError::Params(format!("unknown format `{other}` (formatted, rtf, html, picture or text)"))),
    };
    let Some(src) = source(s, v, fmt) else {
        return Err(CmdError::Failed(if ids.is_empty() {
            "the clipboard is empty".into()
        } else {
            format!("the clipboard has no {fmt} content (available: {})", ids.join(", "))
        }));
    };
    let frag = match fmt {
        "text" => {
            super::paste_text_spaced(s, &src.replace("\r\n", "\r").replace('\n', "\r"))?;
            let mut r = sel_result(s)?;
            r["pastedAs"] = json!(fmt);
            return Ok(r);
        }
        "picture" => {
            let mut r = super::insert::picture(s, &json!({"data": src}))?;
            r["pastedAs"] = json!(fmt);
            return Ok(r);
        }
        "formatted" => {
            let mut frag = s.clipboard.clone().ok_or_else(|| CmdError::Failed("the clipboard is empty".into()))?;
            // Restore definition adoption for formatted Paste Special (#10122 review):
            // import the clipboard's captured styles and numbering so custom styles are
            // defined and list IDs refer to the right lists.
            let styles = s.clipboard_styles.clone().unwrap_or_else(|| s.doc.styles.clone());
            let numbering = s.clipboard_numbering.clone().unwrap_or_else(|| s.doc.numbering.clone());
            adopt_fragment_styles(s, &mut frag, &styles, &numbering);
            frag
        }
        "html" => {
            // Without an HTML flavour `src` is the text itself, which says nothing about its line feeds.
            let text = p::str(v, "html").and(p::str(v, "text"));
            adopt(s, import_html(&src, text).map_err(|e| CmdError::Failed(format!("bad HTML: {e}")))?)
        }
        _ => adopt(s, wordcraft_formats::rtf::import(src.as_bytes()).map_err(|e| CmdError::Failed(format!("bad RTF: {e}")))?),
    };
    insert_spaced(s, frag)?;
    let mut r = sel_result(s)?;
    r["pastedAs"] = json!(fmt);
    Ok(r)
}

/// Indent each side of a pasted `<blockquote>` whose page gives it no margins, points.
const BLOCKQUOTE_INDENT: f32 = 36.0;

/// Another program's HTML clipboard payload as a document. A `<blockquote>` there is how
/// LibreOffice (and many web pages) write a paragraph indented on both sides, not a quotation
/// (#1270): it pastes as a Normal paragraph indented by the page's `blockquote` margins, else half
/// an inch each side, rather than in the (centred, italic) Quote style. Opening an .html file keeps
/// `<blockquote>` as Quote, so HTML round-trips.
///
/// `text` is the plain text of the same copy: it tells the line breaks of the page from the line
/// feeds of its source when the HTML came without the page's `white-space` (#6193).
fn import_html(html: &str, text: Option<&str>) -> Result<Document, String> {
    let fragment = wordcraft_formats::html::keep_text_breaks(html_fragment(html), text.unwrap_or_default());
    let mut doc = wordcraft_formats::html::import(&fragment)?;
    let (left, right) = blockquote_margins(html);
    for b in &mut doc.body {
        each_para(Arc::make_mut(b), 0, &mut |p| {
            if p.props.style.as_deref() == Some("Quote") {
                p.props.style = None;
                p.props.indent_left.get_or_insert(left);
                p.props.indent_right.get_or_insert(right);
                p.touch();
            }
        });
    }
    Ok(doc)
}

/// The left and right margins (points) the payload's `<style>` sheets give `blockquote` — LibreOffice
/// writes `blockquote { margin-left: 1cm; margin-right: 1cm }` — else [`BLOCKQUOTE_INDENT`].
fn blockquote_margins(html: &str) -> (f32, f32) {
    let len = |v: &str| wordcraft_formats::html::css_len_pt(v).map(|x| x.clamp(0.0, 1584.0));
    let (mut left, mut right) = (BLOCKQUOTE_INDENT, BLOCKQUOTE_INDENT);
    let lower = html.to_ascii_lowercase();
    let mut rest = lower.as_str();
    while let Some(at) = rest.find("<style") {
        let tag = rest.get(at..).unwrap_or("");
        let sheet = tag.find('>').and_then(|j| tag.get(j + 1..)).unwrap_or("");
        let end = sheet.find("</style").unwrap_or(sheet.len());
        for rule in sheet.get(..end).unwrap_or("").split('}') {
            let Some((sel, decls)) = rule.split_once('{') else { continue };
            if !sel.split(',').any(|s| s.trim().trim_start_matches("<!--").trim() == "blockquote") {
                continue;
            }
            for d in decls.split(';') {
                let Some((name, v)) = d.split_once(':') else { continue };
                match name.trim() {
                    "margin-left" => left = len(v).unwrap_or(left),
                    "margin-right" => right = len(v).unwrap_or(right),
                    "margin" => {
                        let vals: Vec<&str> = v.split_whitespace().take(4).collect();
                        let (r, l) = match vals.as_slice() {
                            [a] => (*a, *a),
                            [_, h] | [_, h, _] => (*h, *h),
                            [_, r, _, l] => (*r, *l),
                            _ => continue,
                        };
                        right = len(r).unwrap_or(right);
                        left = len(l).unwrap_or(left);
                    }
                    _ => {}
                }
            }
        }
        rest = sheet.get(end..).unwrap_or("");
    }
    (left, right)
}

/// The HTML itself from a Windows "HTML Format" (CF_HTML) clipboard payload — a `Version:` header
/// giving byte offsets — or the text unchanged. Hostile offsets fall back to the text after the
/// header.
pub fn html_fragment(html: &str) -> &str {
    if !html.starts_with("Version:") {
        return html;
    }
    let offset = |key: &str| -> Option<usize> {
        let at = html.find(key)?.checked_add(key.len())?;
        let digits: &str = html.get(at..)?.split(['\r', '\n']).next()?;
        digits.trim().parse().ok()
    };
    if let (Some(a), Some(b)) = (offset("StartFragment:"), offset("EndFragment:"))
        && let Some(frag) = html.get(a..b)
    {
        return frag;
    }
    html.find('<').and_then(|i| html.get(i..)).unwrap_or("")
}

/// Whether an imported document has anything to paste: text, a table, or a picture it carries.
fn has_content(d: &Document) -> bool {
    d.body.iter().any(|b| match &**b {
        Block::Para(p) => !p.text.trim().is_empty() || (!p.objects.is_empty() && !d.media.is_empty()),
        Block::Table(_) => true,
    })
}

/// Another program's formatted copy, from the system clipboard's HTML, else its RTF (#687), as a
/// fragment of this document. `None` when neither is given, either is larger than
/// [`MAX_PASTE_BYTES`], or it holds nothing to paste (the caller pastes the text then).
pub fn rich_fragment(s: &mut Session, v: &Value) -> Option<Fragment> {
    rich_document(v).map(|doc| adopt(s, doc))
}

fn rich_document(v: &Value) -> Option<Document> {
    let fits = |k: &str| p::str(v, k).filter(|t| !t.trim().is_empty() && t.len() <= MAX_PASTE_BYTES);
    let text = p::str(v, "text").filter(|t| t.len() <= MAX_PASTE_BYTES);
    let doc = fits("html").and_then(|html| import_html(html, text).ok());
    let doc = match doc.filter(has_content) {
        Some(d) => d,
        None => {
            let rtf = fits("rtf").filter(|t| looks_like_rtf(t))?;
            wordcraft_formats::rtf::import(rtf.as_bytes()).ok().filter(has_content)?
        }
    };
    Some(doc)
}

/// What a Paste brings in.
pub enum Pasted {
    /// WordCraft's own copy, or another program's HTML or RTF: it keeps the formatting it carries.
    Fragment(Fragment),
    /// The system clipboard's text, lines separated by `\n`.
    Text(String),
}

impl Pasted {
    fn into_fragment(self) -> Fragment {
        match self {
            Self::Fragment(f) => f,
            Self::Text(t) => Fragment::from_text(&t),
        }
    }
}

/// What Paste inserts: WordCraft's own copy while the system clipboard still holds it, else
/// another program's formatted copy (HTML, RTF), else the system clipboard's text. A front end
/// that knows another program owns the clipboard passes `privateClipboard: false`, which keeps
/// the fragment out even when the text matches.
pub fn paste_content(s: &mut Session, v: &Value) -> Result<Pasted, CmdError> {
    let (pasted, _, _) = paste_content_with_styles(s, v)?;
    Ok(pasted)
}

/// [`paste_content`] with the style and list definitions the fragment's ids refer to. For
/// WordCraft's own copy these are the source document's at Copy time; for another program's HTML
/// or RTF and for plain text they are the destination's, as [`clipboard_content`] has already
/// imported what the pasted content needs. The actual inserting commands use these to import
/// styles the destination lacks and to remap their numbering references; callers that only ask
/// what Paste would insert can keep using `paste_content`.
pub(crate) fn paste_content_with_styles(s: &mut Session, v: &Value) -> Result<(Pasted, Arc<StyleSheet>, Arc<Numbering>), CmdError> {
    let (pasted, styles, numbering, _) = clipboard_content(s, v)?;
    // Formatting Backspace carried over is for typing, not for what is pasted (#6518). An empty
    // clipboard pastes nothing, so it stays.
    s.forget_carried();
    Ok((pasted, styles, numbering))
}

/// A WordCraft-to-WordCraft paste carries style *ids* in its fragment but not the definitions.
/// When the destination is another document it may not know them: `insert_fragment()` then
/// resolves them to Normal and even loses the heading structure. Import the definitions the
/// pasted blocks actually use, together with their style chains, before insertion. Only the
/// numbering definitions the pasted blocks (or the styles imported for them) refer to, and the
/// label character styles of those lists, come along; every reference is remapped, so a source
/// list `1` cannot silently become an unrelated destination list `1`. A list definition the
/// destination already has an equal copy of is reused, and existing styles in the destination
/// win. A fragment copied from this very document is left alone: its ids already mean what they
/// meant at Copy time, even if a list was edited since.
pub(crate) fn adopt_fragment_styles(s: &mut Session, frag: &mut Fragment, source_styles: &Arc<StyleSheet>, source_numbering: &Arc<Numbering>) {
    if frag.source == Some(s.document_id()) {
        return;
    }
    if Arc::ptr_eq(source_styles, &s.doc.styles) && Arc::ptr_eq(source_numbering, &s.doc.numbering) {
        return;
    }
    let mut used = Vec::new();
    let mut nums = BTreeSet::new();
    for b in &mut frag.blocks {
        scan_para_styles(b, &mut used, &mut nums);
        collect_table_styles(b, &mut used);
    }
    for part in frag.parts.values_mut() {
        for b in &mut part.blocks {
            let b = Arc::make_mut(b);
            scan_para_styles(b, &mut used, &mut nums);
            collect_table_styles(b, &mut used);
        }
    }
    // A list label can take its colour/font from a character style on a numbering level. That
    // reference is not on any run, so a run-only scan would import the list definition but leave
    // the label style behind (#10122 review). Only the lists the paste uses count: those the
    // blocks refer to and those of the paragraph styles that are imported with them.
    if !Arc::ptr_eq(source_numbering, &s.doc.numbering) {
        style_chain_nums(source_styles, &s.doc.styles, &used, &mut nums);
        collect_numbering_char_styles(source_numbering, &nums, &mut used);
    }
    let missing = used.iter().any(|id| s.doc.styles.get(id).is_none() && source_styles.get(id).is_some());
    if !missing && nums.is_empty() {
        return;
    }
    let num_map = import_numbering(s, source_numbering, &nums);
    if !num_map.is_empty() {
        for b in &mut frag.blocks {
            each_para(b, 0, &mut |p| remap_para_props(&mut p.props, &num_map));
        }
        for part in frag.parts.values_mut() {
            for b in &mut part.blocks {
                each_para(Arc::make_mut(b), 0, &mut |p| remap_para_props(&mut p.props, &num_map));
            }
        }
    }
    if missing {
        let mut visited = HashSet::new();
        for id in used {
            import_style_chain(s, source_styles, &id, &num_map, &mut visited);
        }
    }
}

fn scan_para_styles(b: &mut wordcraft_doc::Block, used: &mut Vec<String>, nums: &mut BTreeSet<u32>) {
    each_para(b, 0, &mut |p| {
        push_style(used, p.props.style.as_deref());
        push_style(used, p.mark.style.as_deref());
        for r in &p.runs {
            push_style(used, r.props.style.as_deref());
        }
        para_props_nums(&p.props, nums);
    });
}

/// The list ids a paragraph's properties refer to, now and in their recorded format change.
fn para_props_nums(p: &ParaProps, out: &mut BTreeSet<u32>) {
    let mut add = |n: Option<NumRef>| {
        if let Some(n) = n.filter(|n| n.num != 0) {
            out.insert(n.num);
        }
    };
    add(p.numbering);
    if let Some(c) = &p.fmt_change {
        add(c.old.numbering);
    }
}

/// The list ids of the paragraph styles that importing `roots` would bring over: those the
/// destination lacks, with the styles they are based on, link to or continue with.
fn style_chain_nums(source: &StyleSheet, dest: &StyleSheet, roots: &[String], out: &mut BTreeSet<u32>) {
    let mut seen: HashSet<String> = HashSet::new();
    let mut stack: Vec<String> = roots.to_vec();
    while let Some(id) = stack.pop() {
        if dest.get(&id).is_some() || !seen.insert(id.clone()) {
            continue;
        }
        let Some(st) = source.get(&id) else { continue };
        para_props_nums(&st.para, out);
        if let Some(c) = &st.para_change {
            para_props_nums(&c.old, out);
        }
        stack.extend([st.linked.as_deref(), st.next.as_deref(), st.based_on.as_deref()].into_iter().flatten().map(str::to_string));
    }
}

/// Character styles referenced by the levels of the `wanted` lists, both abstract definitions
/// and per-list overrides.
fn collect_numbering_char_styles(numbering: &Numbering, wanted: &BTreeSet<u32>, used: &mut Vec<String>) {
    for n in numbering.nums.iter().filter(|n| wanted.contains(&n.id)) {
        for (_, level) in &n.level_overrides {
            push_style(used, level.chr.style.as_deref());
        }
        for a in numbering.abstracts.iter().filter(|a| a.id == n.abstract_id) {
            for level in &a.levels {
                push_style(used, level.chr.style.as_deref());
            }
        }
    }
}

fn remap_num(n: &mut Option<NumRef>, map: &BTreeMap<u32, u32>) {
    if let Some(n) = n.as_mut()
        && n.num != 0
    {
        n.num = map.get(&n.num).copied().unwrap_or(0);
    }
}

fn remap_para_props(p: &mut ParaProps, map: &BTreeMap<u32, u32>) {
    remap_num(&mut p.numbering, map);
    if let Some(c) = &mut p.fmt_change {
        remap_num(&mut c.old.numbering, map);
    }
}

/// Copy the `wanted` source lists (and the abstract definitions they use) into the destination,
/// reusing definitions that are already there, and return the old→new map. An empty map means
/// nothing needed importing, or the two sides already share the same numbering. Arc identity is
/// not a reliable same-document test: an unrelated edit calls `Arc::make_mut` and separates a
/// snapshot from the live document even though the pasted list definition is still present and
/// unchanged. Compare definitions (ignoring ids) instead, so a list the destination already has
/// is kept and only genuinely conflicting cross-document definitions get fresh ids. A source
/// list whose abstract definition is missing is left out: it would otherwise bind to an
/// unrelated destination abstract that happens to have the same id.
fn import_numbering(s: &mut Session, source: &Arc<Numbering>, wanted: &BTreeSet<u32>) -> BTreeMap<u32, u32> {
    if Arc::ptr_eq(source, &s.doc.numbering) {
        return BTreeMap::new();
    }
    let source_nums: Vec<&Num> = source.nums.iter().filter(|n| wanted.contains(&n.id)).collect();
    let wanted_abstracts: BTreeSet<u32> = source_nums.iter().map(|n| n.abstract_id).collect();
    // Snapshot before the loop: an abstract pushed for an earlier source list must not be
    // matched by a later equal-definition source abstract. Counters are keyed by abstract id,
    // so folding two distinct source abstracts onto one destination abstract makes their
    // rendered lists share a counter (#10122 review). Ids are zeroed once here, so the
    // comparisons below do not copy a destination definition for every source one.
    let existing_abstracts: Vec<(u32, AbstractNum)> = s.doc.numbering.abstracts.iter().map(|d| (d.id, AbstractNum { id: 0, ..d.clone() })).collect();
    let mut reused_dest_abs_ids = HashSet::new();
    let mut abstracts = BTreeMap::new();
    for a in source.abstracts.iter().filter(|a| wanted_abstracts.contains(&a.id)) {
        let probe = AbstractNum { id: 0, ..a.clone() };
        let reused = existing_abstracts.iter().find(|(id, d)| !reused_dest_abs_ids.contains(id) && *d == probe);
        if let Some((id, _)) = reused {
            reused_dest_abs_ids.insert(*id);
            abstracts.insert(a.id, *id);
            continue;
        }
        // Allocate against the live destination: each abstract pushed above is already in it.
        // Saturating at max+1 would reuse an existing u32::MAX id and shadow its definition.
        let id = wordcraft_doc::free_id(s.doc.numbering.abstracts.iter().map(|a| a.id).max(), s.doc.numbering.abstracts.iter().map(|a| a.id), 0)
            .unwrap_or(a.id);
        abstracts.insert(a.id, id);
        Arc::make_mut(&mut s.doc.numbering).abstracts.push(AbstractNum { id, ..a.clone() });
    }
    // Deduplicate only against the destination definitions that existed *before* this loop.
    // A `Num` pushed on an earlier iteration is a distinct source list (e.g. one restarted via
    // `Numbering::restart`), and a later source `Num` with the same definition must keep its own
    // id instead of being folded onto it. Comparing against the live `s.doc.numbering.nums`
    // would also match our own just-pushed entry and collapse both onto one counter key.
    let existing_nums: Vec<(u32, Num)> = s.doc.numbering.nums.iter().map(|d| (d.id, Num { id: 0, ..d.clone() })).collect();
    // One destination Num may be reused by at most one source Num. Distinct source lists
    // with equal definitions (a restarted list, for example) need distinct counter keys;
    // otherwise a later pasted list continues the first one's numbering.
    let mut reused_dest_ids = HashSet::new();
    let mut nums = BTreeMap::new();
    for n in source_nums {
        let Some(&abstract_id) = abstracts.get(&n.abstract_id) else { continue };
        let probe = Num { id: 0, abstract_id, ..n.clone() };
        let reused = existing_nums.iter().find(|(id, d)| !reused_dest_ids.contains(id) && *d == probe);
        if let Some((id, _)) = reused {
            reused_dest_ids.insert(*id);
            nums.insert(n.id, *id);
            continue;
        }
        // Same allocation rule as `Numbering::free_num_id`: num 0 means "no list".
        let id =
            wordcraft_doc::free_id(s.doc.numbering.nums.iter().map(|n| n.id).max(), s.doc.numbering.nums.iter().map(|n| n.id), 1).unwrap_or(n.id);
        nums.insert(n.id, id);
        Arc::make_mut(&mut s.doc.numbering).nums.push(Num { id, abstract_id, ..n.clone() });
    }
    nums
}

fn push_style(out: &mut Vec<String>, id: Option<&str>) {
    if let Some(id) = id
        && !id.is_empty()
    {
        out.push(id.to_string());
    }
}

fn collect_table_styles(b: &Block, out: &mut Vec<String>) {
    if let Block::Table(t) = b {
        push_style(out, t.props.style.as_deref());
        for row in &t.rows {
            for cell in &row.cells {
                for cb in &cell.blocks {
                    collect_table_styles(cb, out);
                }
            }
        }
    }
}

fn import_style_chain(s: &mut Session, source: &StyleSheet, id: &str, num_map: &BTreeMap<u32, u32>, visited: &mut HashSet<String>) {
    // Import dependencies iteratively: a long acyclic `next`/`based_on`/`linked` chain is
    // common in copied stylesheets, and recursive descent can exhaust the thread stack. The
    // two-phase stack preserves the original dependency-first insertion order.
    let mut queued: HashSet<String> = HashSet::new();
    let mut stack: Vec<(String, bool)> = vec![(id.to_string(), false)];
    while let Some((current, deps_done)) = stack.pop() {
        if deps_done {
            if s.doc.styles.get(&current).is_some() {
                continue;
            }
            let Some(mut st) = source.get(&current).cloned() else { continue };
            // An empty map means the two sides already share numbering (import_numbering
            // returns empty when source numbering is the destination's Arc). remap_num maps
            // every non-zero ref it cannot find to 0, so remapping against an empty map would
            // zero the style's valid numbering references (#10122 review by @eliets2).
            if !num_map.is_empty() {
                remap_para_props(&mut st.para, num_map);
                if let Some(c) = &mut st.para_change {
                    remap_para_props(&mut c.old, num_map);
                }
            }
            Arc::make_mut(&mut s.doc.styles).upsert(st);
            visited.insert(current);
            continue;
        }
        if visited.contains(&current) || !queued.insert(current.clone()) || s.doc.styles.get(&current).is_some() {
            continue;
        }
        let Some(st) = source.get(&current).cloned() else { continue };
        stack.push((current, true));
        for dep in [st.linked.as_deref(), st.next.as_deref(), st.based_on.as_deref()].into_iter().flatten().rev() {
            stack.push((dep.to_string(), false));
        }
    }
}

/// The fourth element is the stylesheet that defines the fragment's style ids as the source
/// meant them. For rich input the returned styles are destination-aligned, and a style id the
/// destination already has keeps the destination's definition, so emphasis must be read from this
/// one instead.
type ClipboardContent = (Pasted, Arc<StyleSheet>, Arc<Numbering>, Arc<StyleSheet>);

pub(crate) fn clipboard_content(s: &mut Session, v: &Value) -> Result<ClipboardContent, CmdError> {
    if matches_session_clipboard(s, v)
        && let Some(f) = &s.clipboard
    {
        let styles = s.clipboard_styles.as_ref().unwrap_or(&s.doc.styles).clone();
        let numbering = s.clipboard_numbering.as_ref().unwrap_or(&s.doc.numbering).clone();
        return Ok((Pasted::Fragment(f.clone()), styles.clone(), numbering, styles));
    }
    if let Some(doc) = rich_document(v) {
        // `adopt` already imports the source definitions into the destination and remaps the
        // fragment's style/list ids. Returning the *original* definitions here makes the caller
        // adopt them a second time: a list that became 2 gets remapped 1→3 and loses its number.
        // Hand back the destination-aligned definitions so the second adoption is a no-op for
        // rich input; native clipboard fragments still carry their original definitions.
        let source_styles = doc.styles.clone();
        let fragment = adopt(s, doc);
        let styles = s.doc.styles.clone();
        let numbering = s.doc.numbering.clone();
        return Ok((Pasted::Fragment(fragment), styles, numbering, source_styles));
    }
    let text = p::str(v, "text").map(|t| t.replace("\r\n", "\n"));
    match text {
        Some(t) if !t.is_empty() => Ok((Pasted::Text(t), s.doc.styles.clone(), s.doc.numbering.clone(), s.doc.styles.clone())),
        _ => Err(CmdError::ClipboardEmpty),
    }
}

/// [`paste_content`] as a fragment. Text becomes paragraphs with no formatting of their own.
pub fn paste_fragment(s: &mut Session, v: &Value) -> Result<Fragment, CmdError> {
    let (pasted, styles, numbering) = paste_content_with_styles(s, v)?;
    let mut frag = pasted.into_fragment();
    adopt_fragment_styles(s, &mut frag, &styles, &numbering);
    Ok(frag)
}

pub(super) fn merge_fragment(s: &mut Session, v: &Value) -> Result<Fragment, CmdError> {
    let (pasted, _, _, source_styles) = clipboard_content(s, v)?;
    s.forget_carried();
    let mut fragment = pasted.into_fragment();
    merge_formatting_from(s, &mut fragment, &source_styles);
    Ok(fragment)
}

/// Paste plain text the way Keep Text Only does, which is what Word does with text that carries
/// no formatting: the text takes the formatting before the caret, and each line after the first
/// starts a paragraph formatted like the one the text lands in (direction, style, alignment,
/// indents, list). Empty lines become empty paragraphs.
pub fn insert_text(s: &mut Session, text: &str) -> Result<(), CmdError> {
    // Only our own cut, pasted straight after it, becomes a move (see `insert`).
    s.pending_move = None;
    super::paste_text_spaced(s, &text.replace("\r\n", "\r").replace('\n', "\r"))
}

/// Merge Formatting (#687): the pasted text takes the formatting where it lands — the paragraph's
/// and the caret's — keeping only its emphasis (bold, italic, underline, strikethrough).
pub fn merge_formatting(s: &Session, frag: &mut Fragment) {
    merge_formatting_from(s, frag, &s.doc.styles);
}

fn merge_formatting_from(s: &Session, frag: &mut Fragment, source_styles: &StyleSheet) {
    let mut base = s.typing_props();
    base.ins = None;
    base.del = None;
    base.fmt_change = None;
    let (start, _) = s.sel.ordered();
    let para = s.doc.para_at(&start).map(|p| p.props.clone()).unwrap_or_default();
    for b in &mut frag.blocks {
        each_para(b, 0, &mut |p| {
            let (_, source_para) = source_styles.para_style_props(p.props.style.as_deref().unwrap_or("Normal"));
            p.props = para.clone();
            let mut start: usize = 0;
            let mut objects = p.objects.as_slice();
            for run in &mut p.runs {
                let end = start.saturating_add(run.len);
                let text = p.text.get(start..end).unwrap_or_default();
                start = end;
                // Objects are ordered by their placeholders. Split once per run instead of
                // searching the paragraph again for each field.
                let count = if objects.is_empty() { 0 } else { text.matches(OBJ).count().min(objects.len()) };
                let (run_objects, rest) = objects.split_at(count);
                objects = rest;
                let src = std::mem::replace(&mut run.props, base.clone());
                let e = emphasis_of(source_styles, &src);
                let (bold, italic) = shown_emphasis(text, run_objects, &e, &source_para);
                // Apply visible emphasis to both scripts, as the Bold and Italic buttons do.
                if bold {
                    run.props.bold = Some(true);
                    run.props.bold_cs = Some(true);
                }
                if italic {
                    run.props.italic = Some(true);
                    run.props.italic_cs = Some(true);
                }
                if e.underline.is_some_and(|u| u != wordcraft_doc::props::Underline::None) {
                    run.props.underline = e.underline;
                }
                if e.strike == Some(true) {
                    run.props.strike = Some(true);
                }
                run.props.link = src.link;
                // Tracked changes are not formatting: text deleted in the source stays deleted.
                run.props.ins = src.ins;
                run.props.del = src.del;
            }
            p.touch();
        });
    }
}

/// Only emphasis from the run and its character style chain can become direct formatting.
fn emphasis_of(styles: &StyleSheet, src: &CharProps) -> CharProps {
    let mut e = CharProps::default();
    if let Some(id) = src.style.as_deref() {
        for st in styles.chain(id) {
            if st.kind == StyleKind::Character || st.kind == StyleKind::Paragraph {
                e.overlay(&st.chr);
            }
        }
    }
    e.overlay(&CharProps { style: None, ..src.clone() });
    e
}

/// Which of the run's own bold and italic its source text and stored field results show.
/// Paragraph properties can choose the complex-script channel or provide its own toggle,
/// which prevents borrowing Latin.
fn shown_emphasis(text: &str, objects: &[InlineObject], run: &CharProps, para: &CharProps) -> (bool, bool) {
    let shown = ResolvedChar::from(&CharProps {
        cs: run.cs.or(para.cs),
        rtl: run.rtl.or(para.rtl),
        bold: run.bold,
        italic: run.italic,
        bold_cs: run.bold_cs.or(para.bold_cs.map(|_| false)),
        italic_cs: run.italic_cs.or(para.italic_cs.map(|_| false)),
        ..Default::default()
    });
    let (mut bold, mut italic) = (false, false);
    let field_chars = objects.iter().filter_map(stored_field_text).flat_map(str::chars);
    for ch in text.chars().chain(field_chars).filter(|c| wordcraft_layout::para::draws_something(*c)) {
        if shown.uses_complex(ch) {
            bold |= shown.bold_cs;
            italic |= shown.italic_cs;
        } else {
            bold |= shown.bold;
            italic |= shown.italic;
        }
        if bold && italic {
            break;
        }
    }
    (bold, italic)
}

/// A field whose text comes from its stored result. The fragment cannot reproduce the source's
/// pagination, field-code view, or generated labels.
fn stored_field_text(object: &InlineObject) -> Option<&str> {
    let InlineObject::Field { instr, result, code: false, form, .. } = object else { return None };
    if result.is_empty() || !form.is_empty() {
        return None;
    }
    match wordcraft_layout::fields::field_name(instr).as_str() {
        "ASK" | "SET" | "PAGE" | "NUMPAGES" | "SECTION" | "SECTIONPAGES" | "PAGEREF" | "STYLEREF" | "EQ" => None,
        _ => Some(result),
    }
}

/// Smart spacing (#6931): words pasted right after the end of a sentence get the space the
/// full stop, `!` or `?` is missing, as Word does with its paste spacing option on (File ›
/// Options › Advanced, `pasteAdjustsSpacing`; on by default). `first` is the first character about
/// to be pasted. Call it after [`super::controls::prepare_edit`] (a placeholder about to be
/// replaced is the selection, not the text before the caret) and before the selection is deleted;
/// the paste then puts the space in front of the pasted text, in the same revision and undo step.
///
/// Nothing is added after `,` `;` `:` (the text goes on within the sentence), before a digit or
/// symbol (`3.` + `14`), before a letter of a script written without spaces between words (Han,
/// Hiragana, Katakana, Thai: `你好.` + `世界`), after punctuation that does not follow a word or a
/// closing bracket or quote (`...`), in front of a letter or digit (inside `e.g`), or when the
/// selection being replaced starts with a letter or digit (`com` in `www.example.com`; for a
/// column or cell block, see [`block_starts_with_word`]). Tracked deletions and zero-width markers
/// (fields, comments, bookmarks, permission ranges, content-control edges) are skipped: the text
/// is read as it reads with the changes accepted, and a caret just before a field's end marker is
/// read as just after it, where text goes. A tracked-deleted paragraph mark is skipped too: the
/// paragraph reads as joined to the next one in its container.
pub(super) fn wants_space(s: &Session, first: Option<char>) -> bool {
    if !s.prefs.paste_adjusts_spacing || !first.is_some_and(|c| c.is_alphabetic() && !is_unspaced_script(c)) {
        return false;
    }
    let (mut a, mut b) = s.sel.ordered();
    if a == b {
        a = s.doc.past_field_ends(&a);
        b = a.clone();
    }
    if s.doc.para_at(&a).is_some() {
        // The selection is replaced: a word replaced by a word keeps what is around it.
        if a != b && read_after(&s.doc, &a, Some(&b), 1).first().is_some_and(|c| c.is_alphanumeric()) {
            return false;
        }
        let mut before = read_before(&s.doc, &a, 2).into_iter();
        if !(matches!(before.next(), Some('.' | '!' | '?'))
            && before.next().is_some_and(|c| c.is_alphanumeric() || matches!(c, ')' | ']' | '}' | '"' | '\u{201D}' | '\u{2019}')))
        {
            return false;
        }
    } else {
        return false;
    }
    let inside_word = read_after(&s.doc, &b, None, 1).first().is_some_and(|c| c.is_alphanumeric());
    !inside_word
}

/// Is `c` from a script that doesn't put spaces between words (Han, Hiragana, Katakana, Thai)?
/// Text starting with one is not spaced from the sentence before it: `你好.` + `世界`.
fn is_unspaced_script(c: char) -> bool {
    matches!(u32::from(c),
        0x0E00..=0x0E7F // Thai
        | 0x3040..=0x309F // Hiragana
        | 0x30A0..=0x30FF | 0x31F0..=0x31FF | 0xFF66..=0xFF9D // Katakana, halfwidth katakana
        | 0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xF900..=0xFAFF | 0x20000..=0x2FA1F) // Han
}

/// Does the first non-empty piece of a column or cell block start with a letter or digit? A paste
/// that replaces the block (deleting it first) then adds no space, as for an ordinary selection.
pub(super) fn block_starts_with_word(s: &Session, segs: &[(Pos, Pos)]) -> bool {
    segs.iter()
        .map(|(a, b)| (s.doc.clamp(a), s.doc.clamp(b)))
        .find(|(a, b)| a != b && a.story == b.story && a.path == b.path)
        .is_some_and(|(a, b)| read_after(&s.doc, &a, Some(&b), 1).first().is_some_and(|c| c.is_alphanumeric()))
}

/// The paragraph after the one at `at` in the same container, if there is one.
fn next_sibling(doc: &Document, at: &Pos) -> Option<Pos> {
    let path = at.path.with_last(at.path.last().saturating_add(1));
    match doc.block(at.story, &path) {
        Some(Block::Para(_)) => Some(Pos { story: at.story, path, off: 0 }),
        _ => None,
    }
}

/// Up to `n` shown characters before `at`, nearest first ([`shown_before`]), continuing at the end
/// of the previous paragraph of the container while that paragraph's mark is tracked-deleted
/// (accepted, it joins this one). A surviving mark or the container's start ends the walk.
fn read_before(doc: &Document, at: &Pos, n: usize) -> Vec<char> {
    let mut at = at.clone();
    let mut out = Vec::new();
    while let Some(p) = doc.para_at(&at) {
        out.extend(shown_before(p, &p.deleted_ranges(), at.off, n - out.len()));
        if out.len() >= n || at.path.last() == 0 {
            break;
        }
        let path = at.path.with_last(at.path.last() - 1);
        match doc.block(at.story, &path) {
            Some(Block::Para(q)) if q.mark.del.is_some() => at = Pos { story: at.story, off: q.text.len(), path },
            _ => break,
        }
    }
    out
}

/// Up to `n` shown characters from `at` on ([`shown_after`]), continuing into the next paragraph
/// of the container while the paragraph's mark is tracked-deleted. With `end` (the end of a
/// replaced selection) nothing at or past it is read.
fn read_after(doc: &Document, at: &Pos, end: Option<&Pos>, n: usize) -> Vec<char> {
    let mut at = at.clone();
    let mut out = Vec::new();
    while let Some(p) = doc.para_at(&at) {
        let limit = end.filter(|e| e.story == at.story && e.path == at.path).map_or(usize::MAX, |e| e.off);
        out.extend(shown_after(p, &p.deleted_ranges(), at.off, limit, n - out.len()));
        if out.len() >= n || limit != usize::MAX || p.mark.del.is_none() {
            break;
        }
        let Some(next) = next_sibling(doc, &at) else { break };
        at = next;
    }
    out
}

/// Is object `k` of `p` one a reader doesn't see: a zero-width marker (field, comment, bookmark,
/// permission range or content-control edge)? A control's edges count too: its placeholder is
/// replaced before the text is read, so what is left of the control is its text, and the edges
/// around it are no more visible than a field's.
fn is_hidden_marker(p: &Paragraph, k: usize) -> bool {
    p.objects.get(k).is_some_and(InlineObject::is_marker)
}

/// Up to `n` characters of `p` before byte `off`, nearest first, without tracked deletions
/// (`deleted`, in order) and zero-width markers. It stops once it has them: a long paragraph with many
/// deletions costs no more than the few characters it reads and the deletions it steps over.
fn shown_before(p: &Paragraph, deleted: &[std::ops::Range<usize>], off: usize, n: usize) -> Vec<char> {
    let mut out = Vec::with_capacity(n);
    let Some(head) = p.text.get(..off) else { return out };
    let mut j = deleted.partition_point(|r| r.start < off);
    // The index of the next object back, walked with the characters: one count, not one per marker.
    let mut k = head.chars().filter(|c| *c == OBJ).count();
    for (i, c) in head.char_indices().rev() {
        while j > 0 && deleted[j - 1].start > i {
            j -= 1;
        }
        let marker = c == OBJ && {
            k -= 1;
            is_hidden_marker(p, k)
        };
        if (j > 0 && deleted[j - 1].end > i) || marker {
            continue;
        }
        out.push(c);
        if out.len() == n {
            break;
        }
    }
    out
}

/// Up to `n` characters of `p` from byte `off` on and before byte `limit`, without tracked
/// deletions and zero-width markers; the mirror of [`shown_before`].
fn shown_after(p: &Paragraph, deleted: &[std::ops::Range<usize>], off: usize, limit: usize, n: usize) -> Vec<char> {
    let mut out = Vec::with_capacity(n);
    let Some(tail) = p.text.get(off..) else { return out };
    let mut k = deleted.partition_point(|r| r.end <= off);
    // The index of the next object, walked with the characters (see `shown_before`).
    let mut obj = p.text[..off].chars().filter(|c| *c == OBJ).count();
    for (d, c) in tail.char_indices() {
        let i = off + d;
        if i >= limit {
            break;
        }
        while k < deleted.len() && deleted[k].end <= i {
            k += 1;
        }
        let marker = c == OBJ && {
            obj += 1;
            is_hidden_marker(p, obj - 1)
        };
        if (k < deleted.len() && deleted[k].start <= i) || marker {
            continue;
        }
        out.push(c);
        if out.len() == n {
            break;
        }
    }
    out
}

/// The first character a reader sees of the text a fragment starts with: tracked deletions and
/// zero-width markers are skipped, so deleted text in front doesn't hide the first word, and a visible
/// leading space still means no space is added.
pub(super) fn first_char(frag: &Fragment) -> Option<char> {
    match frag.blocks.first() {
        Some(Block::Para(p)) => shown_after(p, &p.deleted_ranges(), 0, usize::MAX, 1).first().copied(),
        _ => None,
    }
}

/// Paste `frag` at the selection. A copied table pasted with the caret in a table cell goes the way
/// Word's Paste does it (rows inserted or cells overwritten, #6739; see [`super::paste_cells`]);
/// anything else is [`insert_as_is`].
pub fn insert(s: &mut Session, frag: Fragment) -> Result<(), CmdError> {
    if super::paste_cells::paste_cells(s, &frag)? {
        return Ok(());
    }
    insert_as_is(s, frag)
}

/// [`insert`] for a paste: the pasted words get the space that sentence punctuation before them
/// is missing (see [`wants_space`]).
pub fn insert_spaced(s: &mut Session, frag: Fragment) -> Result<(), CmdError> {
    if super::paste_cells::paste_cells(s, &frag)? {
        return Ok(());
    }
    insert_as_is_spaced(s, frag)
}

/// Replace the selection with `frag`, marking it as an insertion under Track Changes. A table pasted
/// with the caret in a cell nests in that cell (Word's Paste as Nested Table).
pub fn insert_as_is(s: &mut Session, frag: Fragment) -> Result<(), CmdError> {
    insert_fragment(s, frag, false)
}

/// [`insert_as_is`] for a paste that may need the space after sentence punctuation (see [`wants_space`]).
pub fn insert_as_is_spaced(s: &mut Session, frag: Fragment) -> Result<(), CmdError> {
    insert_fragment(s, frag, true)
}

/// [`insert_as_is`]; `spaced` = add the space a paste right after sentence punctuation is missing.
/// The space is added once the control placeholder is gone and the selection deleted, and gets the
/// revision of the pasted text (also when that is a tracked move), so it is rejected, accepted and
/// undone with it.
fn insert_fragment(s: &mut Session, mut frag: Fragment, spaced: bool) -> Result<(), CmdError> {
    // The pasted text keeps its own formatting; what Backspace carried over is not for after it (#6518).
    s.forget_carried();
    super::controls::prepare_edit(s)?;
    let space = spaced && wants_space(s, first_char(&frag));
    let mut at = delete_selection(s)?;
    let track = s.doc.settings.track_changes;
    let mut rid = None;
    if track {
        // What the last command cut, pasted again: the two ends of a move.
        let r = match super::moves::take_paste(s, &frag) {
            Some(r) => r,
            None => super::new_revision(s, wordcraft_doc::RevisionKind::Insert),
        };
        rid = Some(r);
        for b in &mut frag.blocks {
            each_para(b, 0, &mut |p| {
                for run in &mut p.runs {
                    // Text deleted in the source stays deleted: inserted, then deleted.
                    run.props.ins = Some(r);
                    run.props.fmt_change = None;
                }
                p.mark.ins = None;
                p.mark.del = None;
            });
        }
    }
    if space {
        super::paste_text_in(s, " ", rid)?;
        at = s.sel.focus.clone();
    }
    let before_props = track.then(|| s.doc.para_at(&at).map(|p| p.props.clone())).flatten();
    // Cut from this document, a text box comes back linked as it was (#10051); a copy stands alone.
    let (end, structural_breaks, structural) = if frag.source == Some(s.document_id()) {
        // Same-document paste: use linked insertion (keeps text box links) and get
        // structural metadata so the caller knows whether this was a structural heading
        // paste (#10122 review).
        s.doc.insert_fragment_linked_with_breaks(&at, &frag)?
    } else {
        // Cross-document paste: normalize foreign section references (header/footer IDs)
        // before structural insertion so the pasted section doesn't display the
        // destination's unrelated headers/footers (#10122 review).
        if frag.includes_paragraph_boundary {
            unlink_sections(&mut frag.blocks);
        }
        s.doc.insert_fragment_with_breaks(&at, &frag)?
    };
    // A structural heading paste inserts whole paragraphs around the destination; the first
    // pasted paragraph does not replace the original destination's properties. Apply the
    // multi-block property overwrite only to an ordinary inline merge.
    if !structural
        && frag.blocks.len() > 1
        && let Some(Block::Para(first)) = frag.blocks.first()
    {
        let p = s.doc.para_mut(at.story, &at.path)?;
        p.props = first.props.clone();
        if let Some(before) = &before_props {
            // Tracked: the destination's own revisions stay, and the change below records the rest.
            p.props.fmt_change = before.fmt_change.clone();
            p.props.num_change = before.num_change.clone();
        }
        p.touch();
    }
    // Structural insertion does not reformat an existing paragraph: the added heading is a new
    // paragraph. Recording its style against the destination's old props invents a format
    // revision that Reject All would apply to a paragraph nobody changed (#10122 review).
    if track
        && !structural
        && let Some(before) = before_props
    {
        crate::cmd::fmt_revisions::record_para_props(s, at.story, &at.path, &before)?;
    }
    // The paragraph marks the paste added are inserted too, so rejecting it joins the
    // paragraphs again. Structural heading pastes report the exact new-break bounds: at a
    // paragraph boundary those differ from the caret-to-end range (and at the end the caret
    // still points at the original paragraph).
    if let Some(r) = rid
        && at.story == end.story
        && at.path.parent() == end.path.parent()
    {
        let (from, to) = structural_breaks.unwrap_or((at.path.last(), end.path.last()));
        for i in from..to {
            if let Ok(p) = s.doc.para_mut(at.story, &at.path.with_last(i)) {
                p.mark.ins = Some(r);
                p.mark.del = None;
                p.touch();
            }
        }
    }
    s.sel = Selection::caret(end);
    Ok(())
}

/// Every paragraph in a block, tables included (bounded depth).
pub(crate) fn each_para(b: &mut Block, depth: usize, f: &mut dyn FnMut(&mut Paragraph)) {
    if depth > MAX_DEPTH {
        return;
    }
    match b {
        Block::Para(p) => f(p),
        Block::Table(t) => {
            for row in &mut t.rows {
                for cell in &mut row.cells {
                    for cb in &mut cell.blocks {
                        each_para(Arc::make_mut(cb), depth + 1, f);
                    }
                }
            }
        }
    }
}

/// Section breaks brought in from another document keep their page, but their header and
/// footer ids are that document's: clear them (and the different first page that went with
/// them) so the sections link to the previous section's headers and footers, as in Word.
pub(crate) fn unlink_sections(blocks: &mut [Block]) {
    for b in blocks {
        each_para(b, 0, &mut |p| {
            if let Some(sec) = p.section.as_deref_mut() {
                sec.headers = Default::default();
                sec.footers = Default::default();
                sec.title_page = false;
            }
        });
    }
}

/// Turn an imported document into a fragment of the session's document: bring over the media,
/// lists and styles it refers to (renumbered so they can't collide with ours).
fn adopt(s: &mut Session, src: Document) -> Fragment {
    let mut frag = s.doc.adopt(src);
    // Pasted pictures fit the room where they go, like Insert › Pictures: the table cell, the
    // column, its own section (#5428; layout keeps their size). Measured (a layout) only when
    // the fragment holds an inline picture.
    let mut has_picture = false;
    for b in &mut frag.blocks {
        each_para(b, 0, &mut |p| {
            has_picture |= p
                .objects
                .iter()
                .any(|o| matches!(o, wordcraft_doc::InlineObject::Image { float, .. } if float.wrap == wordcraft_doc::para::Wrap::Inline));
        });
    }
    if has_picture {
        let max_w = s.room_at(&s.sel.ordered().0);
        for b in &mut frag.blocks {
            crate::io::fit_block_pictures(b, max_w);
        }
    }
    unlink_sections(&mut frag.blocks);
    for b in &mut frag.blocks {
        each_para(b, 0, &mut |p| {
            for run in &mut p.runs {
                bold_face_to_flag(&mut run.props);
            }
        });
    }
    frag
}

/// Another program's bold face named as a font ("Arial-BoldMT", "LiberationSans-BoldItalic")
/// becomes the face's family with the bold (and italic) flags, so the Bold button turns it off
/// (#7724). Only when the family with those flags draws in the very face the name picked.
fn bold_face_to_flag(c: &mut CharProps) {
    const BOLD: [&str; 3] = ["-boldmt", "-bold", " bold"];
    const BOLD_ITALIC: [&str; 7] = ["-bolditalicmt", "-bolditalic", "-boldobliquemt", "-boldoblique", "-boldit", " bold italic", " bold oblique"];
    let Some(font) = c.font.as_deref() else { return };
    let lower = font.to_ascii_lowercase();
    let italic = BOLD_ITALIC.iter().any(|suffix| lower.ends_with(suffix));
    if !italic && !BOLD.iter().any(|suffix| lower.ends_with(suffix)) {
        return;
    }
    let named = wordcraft_fonts::word::resolve(font, false, false);
    if named.substituted || named.face.weight < 600.0 {
        return;
    }
    let family = named.face.family.to_string();
    let with_flags = wordcraft_fonts::word::resolve(&family, true, italic).face;
    if with_flags.id() == named.face.id() {
        c.font = Some(family);
        c.bold = Some(true);
        c.bold_cs = Some(true);
        if italic {
            c.italic = Some(true);
            c.italic_cs = Some(true);
        }
    }
}

#[cfg(test)]
mod numbering_tests {
    use super::*;

    fn all_nums(numbering: &Numbering) -> BTreeSet<u32> {
        numbering.nums.iter().map(|n| n.id).collect()
    }

    #[test]
    fn same_document_list_is_reused_after_an_unrelated_arc_make_mut() {
        let mut doc = Document::from_text("One");
        Arc::make_mut(&mut doc.numbering).abstracts.push(AbstractNum { id: 1, ..Default::default() });
        Arc::make_mut(&mut doc.numbering).nums.push(Num { id: 1, abstract_id: 1, ..Default::default() });
        let source = doc.numbering.clone();
        let mut s = Session::new(doc);

        // An unrelated edit separates the snapshot from the live document; the pasted list
        // definition itself is unchanged and must keep its id instead of getting a new one.
        Arc::make_mut(&mut s.doc.numbering).nums.push(Num { id: 9, abstract_id: 1, ..Default::default() });
        let map = import_numbering(&mut s, &source, &all_nums(&source));
        assert_eq!(map.get(&1).copied(), Some(1), "the original list id is reused");
        assert_eq!(s.doc.numbering.nums.len(), 2, "no duplicate list was imported");
    }

    #[test]
    fn equal_definition_source_lists_keep_distinct_ids_after_import() {
        // Two source lists with the same definition (e.g. a list restarted via
        // `Numbering::restart`) must keep distinct ids after import. The old loop deduped
        // against `nums` it had just pushed, folding both onto one counter key.
        let mut source_doc = Document::from_text("Body");
        Arc::make_mut(&mut source_doc.numbering).abstracts.push(AbstractNum { id: 1, ..Default::default() });
        {
            let nums = &mut Arc::make_mut(&mut source_doc.numbering).nums;
            nums.push(Num { id: 1, abstract_id: 1, ..Default::default() });
            nums.push(Num { id: 2, abstract_id: 1, ..Default::default() });
        }
        let source = source_doc.numbering.clone();
        let mut s = Session::new(Document::from_text("Destination"));

        let map = import_numbering(&mut s, &source, &all_nums(&source));

        let first = map.get(&1).copied().expect("source list 1 imported");
        let second = map.get(&2).copied().expect("source list 2 imported");
        assert_ne!(first, second, "equal-definition source lists must not collapse onto one Num id");
        assert_eq!(s.doc.numbering.nums.iter().filter(|n| n.id == first).count(), 1);
        assert_eq!(s.doc.numbering.nums.iter().filter(|n| n.id == second).count(), 1);
    }

    #[test]
    fn equal_definition_sources_do_not_share_a_matching_destination_num() {
        // Two distinct source list instances must stay distinct even when the destination
        // already contains a Num with the same definition. Reusing that one destination id
        // for both sources makes a restarted second list continue the first list's counter.
        let mut source_doc = Document::from_text("Body");
        Arc::make_mut(&mut source_doc.numbering).abstracts.push(AbstractNum { id: 1, ..Default::default() });
        {
            let nums = &mut Arc::make_mut(&mut source_doc.numbering).nums;
            nums.push(Num { id: 1, abstract_id: 1, ..Default::default() });
            nums.push(Num { id: 2, abstract_id: 1, ..Default::default() });
        }
        let source = source_doc.numbering.clone();
        let mut s = Session::new(Document::from_text("Destination"));
        Arc::make_mut(&mut s.doc.numbering).abstracts.push(AbstractNum { id: 1, ..Default::default() });
        Arc::make_mut(&mut s.doc.numbering).nums.push(Num { id: 7, abstract_id: 1, ..Default::default() });

        let map = import_numbering(&mut s, &source, &all_nums(&source));
        let first = map.get(&1).copied().expect("source list 1 imported");
        let second = map.get(&2).copied().expect("source list 2 imported");
        assert_ne!(first, second, "equal-definition source lists must not share one destination Num id");
        assert!(first == 7 || second == 7, "the matching destination Num should still be reused once");
        assert_eq!(s.doc.numbering.nums.len(), 2, "only one additional Num should be imported");
    }

    #[test]
    fn equal_definition_abstracts_keep_independent_rendered_counters() {
        // Counters are keyed by abstract id, so keeping Num ids distinct is not enough: two
        // source abstracts with identical definitions must also map to distinct destination
        // abstracts, or the second pasted list continues the first one's numbering.
        let mut source_numbering = Numbering::default();
        source_numbering.add_list(wordcraft_doc::ListKind::Numbered);
        source_numbering.add_list(wordcraft_doc::ListKind::Numbered);
        let source = Arc::new(source_numbering);
        let mut destination_numbering = Numbering::default();
        destination_numbering.add_list(wordcraft_doc::ListKind::Numbered);
        let mut s = Session::new(Document::from_text("Destination"));
        s.doc.numbering = destination_numbering.into();

        let map = import_numbering(&mut s, &source, &all_nums(&source));
        let first = map.get(&1).copied().expect("source list 1 imported");
        let second = map.get(&2).copied().expect("source list 2 imported");
        let numbering = &s.doc.numbering;
        let a1 = numbering.num(first).expect("first list has an abstract").abstract_id;
        let a2 = numbering.num(second).expect("second list has an abstract").abstract_id;
        assert_ne!(a1, a2, "equal-definition source abstracts must not share one counter key");

        let mut counters = wordcraft_doc::numbering::Counters::default();
        let first_labels: Vec<String> = (0..3).map(|_| counters.next_label(numbering, first, 0).expect("label").0).collect();
        let second_label = counters.next_label(numbering, second, 0).expect("label").0;
        assert_eq!(first_labels, ["1.", "2.", "3."]);
        assert_eq!(second_label, "1.", "the second list restarts at 1, not 4");
    }

    /// #10122 review (@eliets2): an empty numbering map means both sides already share the
    /// numbering, so importing a style chain must leave its numbering references alone.
    /// `remap_num` maps every non-zero ref it cannot find to 0, which previously zeroed them.
    #[test]
    fn import_style_chain_with_empty_numbering_map_keeps_style_numbering() {
        let mut source = StyleSheet::default();
        source.styles.push(wordcraft_doc::Style {
            id: "ListStyle".into(),
            name: "ListStyle".into(),
            kind: StyleKind::Paragraph,
            para: ParaProps {
                numbering: Some(NumRef { num: 5, level: 0 }),
                fmt_change: wordcraft_doc::props::PropChange::boxed(
                    1,
                    ParaProps { numbering: Some(NumRef { num: 7, level: 1 }), ..Default::default() },
                ),
                ..Default::default()
            },
            ..Default::default()
        });

        let mut s = Session::new(Document::from_text("Dest"));
        let mut visited = HashSet::new();
        import_style_chain(&mut s, &source, "ListStyle", &BTreeMap::new(), &mut visited);

        let st = s.doc.styles.get("ListStyle").expect("style imported");
        assert_eq!(st.para.numbering, Some(NumRef { num: 5, level: 0 }), "style numbering survives an empty map");
        assert_eq!(
            st.para.fmt_change.as_ref().map(|c| c.old.numbering),
            Some(Some(NumRef { num: 7, level: 1 })),
            "format-change old numbering survives an empty map"
        );
    }

    #[test]
    fn paste_special_formatted_imports_styles_from_the_copy_snapshot() {
        // Across documents, "formatted" must import styles captured at copy time just like
        // the html/rtf and regular paste paths; otherwise the pasted paragraph loses its style.
        let mut s = Session::new(Document::from_text("Styled"));
        Arc::make_mut(&mut s.doc.styles).styles.push(wordcraft_doc::Style {
            id: "CustomPaste".into(),
            name: "CustomPaste".into(),
            kind: StyleKind::Paragraph,
            ..Default::default()
        });
        s.run("select.all", &json!({})).unwrap();
        s.run("para.style", &json!({"style": "CustomPaste"})).unwrap();
        s.run("edit.copy", &json!({})).unwrap();
        // Switching documents keeps the clipboard styles snapshot from the copy.
        s.set_document(Document::from_text("Dest"));
        assert!(!s.doc.styles.styles.iter().any(|st| st.id == "CustomPaste"));
        s.run("caret.docEnd", &json!({})).unwrap();
        let r = s.run("edit.pasteSpecial", &json!({"as": "formatted"})).unwrap();
        assert_eq!(r["pastedAs"], "formatted");
        assert!(s.doc.styles.styles.iter().any(|st| st.id == "CustomPaste"), "formatted paste across documents must import the source style");
    }

    #[test]
    fn pasted_list_imports_its_label_character_style() {
        // A label can get its colour from `Level.chr.style`, which is not on any run. The
        // fragment scan must import that style too or the pasted list loses its label colour
        // (#10122 review).
        let mut src = Document::from_text("Item");
        Arc::make_mut(&mut src.styles).styles.push(wordcraft_doc::Style {
            id: "LabelRed".into(),
            name: "LabelRed".into(),
            kind: StyleKind::Character,
            ..Default::default()
        });
        let mut numbering = Numbering::default();
        let num = numbering.add_list(wordcraft_doc::ListKind::Numbered);
        let aid = numbering.num(num).unwrap().abstract_id;
        numbering.abstracts.iter_mut().find(|a| a.id == aid).unwrap().levels[0].chr.style = Some("LabelRed".into());
        src.numbering = Arc::new(numbering);
        src.para_mut(wordcraft_doc::StoryRef::Body, &wordcraft_doc::Path::top(0)).unwrap().props.numbering = Some(NumRef { num, level: 0 });

        let mut s = Session::new(src);
        s.run("select.all", &json!({})).unwrap();
        s.run("edit.copy", &json!({})).unwrap();
        s.set_document(Document::from_text("Dest"));
        assert!(s.doc.styles.get("LabelRed").is_none());
        s.run("caret.docEnd", &json!({})).unwrap();
        s.run("edit.paste", &json!({})).unwrap();
        assert!(s.doc.styles.get("LabelRed").is_some(), "the list label style must travel with the list");
    }

    /// #10122 review (Major): a structural heading paste must not reformat the destination
    /// paragraph. Copy Heading2 through the next paragraph's start (so the fragment has a
    /// trailing endpoint placeholder and more than one block), then paste at the end of a
    /// Normal paragraph: the heading is inserted after it and its own style must stay.
    #[test]
    fn structural_heading_paste_keeps_the_destination_style() {
        let mut src = Document::from_text("Heading\nnext");
        src.para_mut(wordcraft_doc::StoryRef::Body, &wordcraft_doc::Path::top(0)).unwrap().props.style = Some("Heading2".into());
        let frag = src.copy_range(&wordcraft_doc::Pos::body(0, 0), &wordcraft_doc::Pos::body(1, 0));
        assert!(frag.includes_paragraph_boundary && frag.trailing_endpoint_is_placeholder);

        let mut s = Session::new(Document::from_text("target"));
        s.sel = Selection::caret(wordcraft_doc::Pos::body(0, 6)); // end of "target"
        insert_as_is(&mut s, frag).unwrap();

        assert_eq!(
            s.doc.para(wordcraft_doc::StoryRef::Body, &wordcraft_doc::Path::top(0)).unwrap().props.style,
            None,
            "the original Normal paragraph keeps its style"
        );
        assert_eq!(
            s.doc.para(wordcraft_doc::StoryRef::Body, &wordcraft_doc::Path::top(1)).unwrap().props.style.as_deref(),
            Some("Heading2"),
            "the pasted heading keeps its own style"
        );
    }

    /// #10122 review (Minor): with Track Changes + formatting tracking, an inserted heading is
    /// a new paragraph, not a reformat of the original destination. No format revision may be
    /// recorded against the destination's old Normal properties.
    #[test]
    fn structural_heading_paste_records_no_destination_format_revision() {
        let mut src = Document::from_text("Heading");
        src.para_mut(wordcraft_doc::StoryRef::Body, &wordcraft_doc::Path::top(0)).unwrap().props.style = Some("Heading2".into());
        let frag = src.copy_range(&wordcraft_doc::Pos::body(0, 0), &wordcraft_doc::Pos::body(0, 7));

        let mut s = Session::new(Document::from_text("target"));
        s.doc.settings.track_changes = true;
        s.prefs.markup.track_formatting = true;
        s.sel = Selection::caret(wordcraft_doc::Pos::body(0, 0)); // before Normal text
        insert_as_is(&mut s, frag).unwrap();

        let revisions = s.doc.revisions.clone();
        assert!(
            !revisions.iter().any(|r| format!("{r:?}").contains("Format")),
            "no bogus Normal-to-Heading2 format revision on the original paragraph: {revisions:?}"
        );
        assert_eq!(
            s.doc.para(wordcraft_doc::StoryRef::Body, &wordcraft_doc::Path::top(0)).unwrap().props.fmt_change,
            None,
            "the inserted heading has no format-change marker"
        );
    }

    #[test]
    fn same_document_paste_keeps_its_list_after_the_list_definition_is_edited() {
        let mut doc = Document::from_text("Item");
        let mut numbering = Numbering::default();
        let num = numbering.add_list(wordcraft_doc::ListKind::Numbered);
        doc.numbering = Arc::new(numbering);
        doc.para_mut(wordcraft_doc::StoryRef::Body, &wordcraft_doc::Path::top(0)).unwrap().props.numbering = Some(NumRef { num, level: 0 });
        let mut s = Session::new(doc);
        s.run("select.all", &json!({})).unwrap();
        s.run("edit.copy", &json!({})).unwrap();

        // The copied list's own definition changes after the copy.
        Arc::make_mut(&mut s.doc.numbering).nums.iter_mut().find(|n| n.id == num).unwrap().start_overrides.push((0, 5));
        let (nums, abstracts) = (s.doc.numbering.nums.len(), s.doc.numbering.abstracts.len());
        s.run("caret.docEnd", &json!({})).unwrap();
        s.run("edit.paste", &json!({})).unwrap();

        assert_eq!((s.doc.numbering.nums.len(), s.doc.numbering.abstracts.len()), (nums, abstracts), "no list was imported");
        let last = s.doc.body.len() - 1;
        let pasted = s.doc.para(wordcraft_doc::StoryRef::Body, &wordcraft_doc::Path::top(last)).unwrap();
        assert_eq!(pasted.props.numbering.map(|n| n.num), Some(num), "the pasted item stays in its list");
    }

    #[test]
    fn a_cross_document_paste_imports_only_the_lists_and_label_styles_it_uses() {
        let mut src = Document::from_text("Plain\nItem");
        Arc::make_mut(&mut src.styles).styles.push(wordcraft_doc::Style {
            id: "LabelRed".into(),
            name: "LabelRed".into(),
            kind: StyleKind::Character,
            ..Default::default()
        });
        let mut numbering = Numbering::default();
        let used = numbering.add_list(wordcraft_doc::ListKind::Numbered);
        let unused = numbering.add_list(wordcraft_doc::ListKind::Bullet);
        let unused_abs = numbering.num(unused).unwrap().abstract_id;
        numbering.abstracts.iter_mut().find(|a| a.id == unused_abs).unwrap().levels[0].chr.style = Some("LabelRed".into());
        src.numbering = Arc::new(numbering);
        src.para_mut(wordcraft_doc::StoryRef::Body, &wordcraft_doc::Path::top(1)).unwrap().props.numbering = Some(NumRef { num: used, level: 0 });

        let mut s = Session::new(src);
        // Copy only the unnumbered first paragraph.
        s.run("select.range", &json!({"anchor": wordcraft_doc::Pos::body(0, 0), "focus": wordcraft_doc::Pos::body(0, 5)})).unwrap();
        s.run("edit.copy", &json!({})).unwrap();
        s.set_document(Document::from_text("Dest"));
        s.run("caret.docEnd", &json!({})).unwrap();
        s.run("edit.paste", &json!({})).unwrap();
        assert!(s.doc.numbering.nums.is_empty() && s.doc.numbering.abstracts.is_empty(), "no list the text does not use was imported");
        assert!(s.doc.styles.get("LabelRed").is_none(), "no label style of an unused list was imported");

        // The numbered item brings its own list, but not the other one or its label style.
        s.set_document(Document::from_text("Dest"));
        let numbering = s.clipboard_numbering.clone().unwrap();
        let mut frag = Fragment::from_text("Item");
        for b in &mut frag.blocks {
            each_para(b, 0, &mut |p| p.props.numbering = Some(NumRef { num: used, level: 0 }));
        }
        let styles = s.clipboard_styles.clone().unwrap();
        adopt_fragment_styles(&mut s, &mut frag, &styles, &numbering);
        assert_eq!(s.doc.numbering.nums.len(), 1, "only the used list came over");
        assert!(s.doc.styles.get("LabelRed").is_none());
    }

    #[test]
    fn imported_ids_do_not_collide_with_an_existing_maximum_id() {
        // `max + 1` saturates at u32::MAX and would silently reuse the destination's own list.
        let mut src = Document::from_text("Body");
        Arc::make_mut(&mut src.numbering).abstracts.push(AbstractNum { id: 1, ..Default::default() });
        Arc::make_mut(&mut src.numbering).nums.push(Num { id: 1, abstract_id: 1, ..Default::default() });
        let source = src.numbering.clone();
        let mut s = Session::new(Document::from_text("Dest"));
        {
            let numbering = Arc::make_mut(&mut s.doc.numbering);
            // Give the existing max-id list a distinct definition: an identical one would be
            // legitimately reused, which is not the collision this test is about.
            numbering.abstracts.push(AbstractNum { id: u32::MAX, name: Some("Other".into()), ..Default::default() });
            numbering.nums.push(Num { id: u32::MAX, abstract_id: u32::MAX, start_overrides: vec![(0, 9)], ..Default::default() });
        }

        let map = import_numbering(&mut s, &source, &all_nums(&source));
        let new_num = map.get(&1).copied().expect("list imported");
        let new_abs = s.doc.numbering.num(new_num).unwrap().abstract_id;
        assert_ne!(new_num, u32::MAX, "a new Num must not shadow the existing maximum id");
        assert_ne!(new_abs, u32::MAX, "a new abstract must not shadow the existing maximum id");
        assert_eq!(s.doc.numbering.num(u32::MAX).unwrap().abstract_id, u32::MAX, "the original list stays intact");
    }
}
