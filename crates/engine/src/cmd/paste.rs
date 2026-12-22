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
        CommandSpec::new("edit.pasteSpecial", "Paste Special", "Home 鈥?Clipboard 鈥?Paste", paste_special)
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
    let mut frag = match fmt {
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
            // #10131 review 6318661150 (outside diff): a native section copy can carry an empty
            // heading in a custom style that the destination lacks. Ordinary Paste adopts the
            // fragment's styles before insertion; Paste Special's formatted arm must do the same
            // or structural heading detection resolves the missing style through Normal and drops
            // the copied heading silently.
            let mut frag = s.clipboard.clone().ok_or_else(|| CmdError::Failed("the clipboard is empty".into()))?;
            let styles = s.clipboard_styles.clone().unwrap_or_else(|| s.doc.styles.clone());
            let numbering = s.clipboard_numbering.clone().unwrap_or_else(|| s.doc.numbering.clone());
            let source_revisions = s.clipboard_revisions.clone();
            adopt_fragment_styles(s, &mut frag, &styles, &numbering, &source_revisions);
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

/// The left and right margins (points) the payload's `<style>` sheets give `blockquote` 鈥?LibreOffice
/// writes `blockquote { margin-left: 1cm; margin-right: 1cm }` 鈥?else [`BLOCKQUOTE_INDENT`].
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

/// The HTML itself from a Windows "HTML Format" (CF_HTML) clipboard payload 鈥?a `Version:` header
/// giving byte offsets 鈥?or the text unchanged. Hostile offsets fall back to the text after the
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
    let (pasted, _, _, _) = paste_content_with_styles(s, v)?;
    Ok(pasted)
}

/// [`paste_content`] with the source document's styles and list definitions at Copy time. The
/// actual inserting commands use these to import styles the destination lacks and to remap their
/// numbering references; callers that only ask what Paste would insert can keep using
/// `paste_content`.
pub(crate) fn paste_content_with_styles(s: &mut Session, v: &Value) -> Result<(Pasted, Arc<StyleSheet>, Arc<Numbering>, Arc<Vec<wordcraft_doc::Revision>>), CmdError> {
    let (pasted, styles, numbering, _source_styles, revisions) = clipboard_content(s, v)?;
    // Formatting Backspace carried over is for typing, not for what is pasted (#6518). An empty
    // clipboard pastes nothing, so it stays.
    s.forget_carried();
    Ok((pasted, styles, numbering, revisions))
}

/// A WordCraft-to-WordCraft paste carries style *ids* in its fragment but not the definitions.
/// When the destination is another document it may not know them: `insert_fragment()` then
/// resolves them to Normal and even loses the heading structure. Import the definitions the
/// pasted blocks actually use, together with their style chains, before insertion. Numbering
/// definitions referenced by those styles (or directly by the fragment) are imported with fresh
/// ids and every reference is remapped, so a source list `1` cannot silently become an unrelated
/// destination list `1`. Existing definitions in the destination win, so pasting inside the
/// copied document is unchanged.
pub(crate) fn adopt_fragment_styles(
    s: &mut Session,
    frag: &mut Fragment,
    source_styles: &Arc<StyleSheet>,
    source_numbering: &Arc<Numbering>,
    source_revisions: &Option<Arc<Vec<wordcraft_doc::Revision>>>,
) {
    // #10131 review 4918756167: shared style/numbering snapshots are not proof that the
    // revision tables agree. Accept All in the source can clear its live table while a copied
    // fragment still refers to the older revision records; skipping adoption then resolves those
    // indices against the destination's table. Only take the shortcut when the revision snapshot
    // is absent or actually equal to the destination's.
    let revisions_aligned = source_revisions.as_ref().map_or(true, |r| !revisions_differ(s, r));
    if revisions_aligned
        && Arc::ptr_eq(source_styles, &s.doc.styles)
        && Arc::ptr_eq(source_numbering, &s.doc.numbering)
    {
        return;
    }
    let mut used = Vec::new();
    let mut has_numbers = false;
    for b in &mut frag.blocks {
        scan_para_styles(b, &mut used, &mut has_numbers);
        collect_table_styles(b, &mut used);
    }
    for part in frag.parts.values_mut() {
        for b in &mut part.blocks {
            let b = Arc::make_mut(b);
            scan_para_styles(b, &mut used, &mut has_numbers);
            collect_table_styles(b, &mut used);
        }
    }
    // A list label can take its colour/font from a character style on a numbering level. That
    // reference is not on any run, so a run-only scan would import the list definition but leave
    // the label style behind (#10122 review).
    if !Arc::ptr_eq(source_numbering, &s.doc.numbering) {
        collect_numbering_char_styles(source_numbering, &mut used);
    }
    let missing = used.iter().any(|id| s.doc.styles.get(id).is_none() && source_styles.get(id).is_some());
    // #10131 review 6332550334 (eliets2): pasted paragraphs/runs/marks keep source ins/del and
    // fmt_change revision indices. When those indices come from a different revision table they
    // attribute changes to the wrong author or dangle on Reject. Detect them here so a plain
    // cross-document paste remaps them even when no style needs importing.
    let frag_has_revisions = fragment_has_revisions(frag);
    let revs_differ = || source_revisions.as_ref().is_some_and(|r| revisions_differ(s, r));
    if !missing && !has_numbers && !(frag_has_revisions && revs_differ()) {
        return;
    }
    let numbering_shared = Arc::ptr_eq(source_numbering, &s.doc.numbering);
    // A number table the destination already owns needs no import: importing it again would
    // add an unused list definition on every paste inside the copied document.
    // Import only when the fragment actually references a list. An inline word paste carries no
    // numbering of its own, and a table the destination already owns needs no import either: doing
    // it anyway would leave an unused definition behind on every paste (#10123 R11 review).
    let num_map = if numbering_shared || !has_numbers { BTreeMap::new() } else { import_numbering(s, source_numbering) };
    // #10131 review 4918756173: an empty import is not the same as shared numbering. A source
    // whose numbering table is empty (so the heading shows no list label) can still hold a positive
    // `num` reference; leaving it unchanged binds the pasted heading to an unrelated destination
    // list that happens to own that id. For distinct tables, map unresolved positive references to
    // 0 even when the import produced no entries; a genuinely shared snapshot keeps its references.
    let force_zero = !numbering_shared && num_map.is_empty();
    if !numbering_shared {
        for b in &mut frag.blocks {
            each_para(b, 0, &mut |p| remap_para_props(&mut p.props, &num_map, force_zero));
        }
        for part in frag.parts.values_mut() {
            for b in &mut part.blocks {
                each_para(Arc::make_mut(b), 0, &mut |p| remap_para_props(&mut p.props, &num_map, force_zero));
            }
        }
    }
    // #10131 review 6319107769: an imported style can carry its own tracked formatting change.
    // Its `rev`, and a pasted paragraph/run/mark's ins/del/fmt_change, index the source's revision
    // table, which is not the destination's. Carry the source records across once and map every
    // reference to the appended slot so Review attributes changes to the original author/date.
    // The clipboard revision snapshot is paired with its styles/numbering at Copy or Cut, and
    // passed in explicitly so Paste All uses each history item's own table (#10131 review 4903570779).
    let mut rev_map = BTreeMap::new();
    if let Some(source_revisions) = source_revisions {
        // #10131 review 4903570782: `used` holds only directly referenced styles, but a missing
        // `based_on`/`next`/`linked` dependency can carry a tracked change whose `rev` must join
        // the closure too, or it resolves against the wrong table on Reject.
        let mut closure: Vec<String> = used.clone();
        let mut seen: HashSet<String> = closure.iter().cloned().collect();
        let mut i = 0;
        while i < closure.len() {
            if let Some(st) = source_styles.get(&closure[i]) {
                for dep in [st.based_on.as_deref(), st.next.as_deref(), st.linked.as_deref()]
                    .into_iter().flatten()
                {
                    if seen.insert(dep.to_string()) {
                        closure.push(dep.to_string());
                    }
                }
            }
            i += 1;
        }
        // Follow the same stop rule as `import_style_chain`: a style the destination keeps is
        // not imported, so its tracked change is dead weight (#10131 review 4904552752). A pasted
        // revision, however, is always live 鈥?`frag_has_revisions` forces the table across.
        let has_tracked_style = closure.iter().any(|id| {
            s.doc.styles.get(id).is_none()
                && source_styles.get(id).is_some_and(|st| st.para_change.is_some() || st.chr_change.is_some())
        });
        // #10131 review: even when the revision records match, a cross-document paste
        // must carry revisions so tracked moves are separated from the destination's
        // existing moves with the same metadata (#10131 review, finding paste.rs:481).
        let cross_doc = frag.source != Some(s.document_id());
        let carry = (has_tracked_style || frag_has_revisions || cross_doc) && revisions_differ(s, source_revisions);
        if carry {
            // #10131 review: import only the revision records the pasted content actually
            // references (fragment indices + the tracked changes of the styles being imported)
            // instead of appending the whole source revision table.
            let mut referenced = fragment_revision_indices(frag);
            for id in &closure {
                if s.doc.styles.get(id).is_none()
                    && let Some(st) = source_styles.get(id)
                {
                    if let Some(c) = &st.para_change { referenced.insert(c.rev); }
                    if let Some(c) = &st.chr_change { referenced.insert(c.rev); }
                }
            }
            let offset = s.doc.revisions.len();
            // #10131 review: a tracked move keeps its source `move_name` (both documents can use
            // "move1"); accepting or rejecting the pasted change would then also resolve the
            // destination's unrelated move. Rename each imported move to a destination-unique
            // name, the same new name for both of its ends.
            let mut taken: std::collections::BTreeSet<String> =
                s.doc.revisions.iter().filter_map(|r| r.move_name.clone()).collect();
            let mut moved: std::collections::BTreeMap<String, String> = std::collections::BTreeMap::new();
            let mut next_num = 1u64;
            let mut carried = 0usize;
            for &i in &referenced {
                let Some(rev) = source_revisions.get(i as usize) else { continue };
                let new_rev = u32::try_from(offset.saturating_add(carried)).unwrap_or(u32::MAX);
                let mut clone = rev.clone();
                if let Some(name) = &rev.move_name {
                    let dest_name = moved.entry(name.clone()).or_insert_with(|| {
                        if taken.contains(name) {
                            let fresh = loop {
                                let cand = format!("move{next_num}");
                                next_num += 1;
                                if !taken.contains(&cand) {
                                    break cand;
                                }
                            };
                            taken.insert(fresh.clone());
                            fresh
                        } else {
                            taken.insert(name.clone());
                            name.clone()
                        }
                    });
                    clone.move_name = Some(dest_name.clone());
                }
                s.doc.revisions.push(clone);
                rev_map.insert(i, new_rev);
                carried += 1;
            }
        }
    }
    if missing {
        let mut visited = HashSet::new();
        for id in &used {
            import_style_chain(s, source_styles, id, &num_map, &mut visited, &rev_map, force_zero);
        }
    }
    if !rev_map.is_empty() {
        remap_fragment_revisions(frag, &rev_map);
    }
}

/// Whether `c` names a revision: an ins/del mark or a retained format change.
fn char_has_revision(c: &CharProps) -> bool {
    c.ins.is_some() || c.del.is_some() || c.fmt_change.is_some()
}

/// Whether a pasted fragment carries any revision index into a source revision table.
fn fragment_has_revisions(frag: &Fragment) -> bool {
    fn block_has(b: &Block) -> bool {
        let mut found = false;
        walk_paras(b, &mut |p| {
            found |= p.props.fmt_change.is_some()
                || p.props.num_change.is_some()
                || char_has_revision(&p.mark)
                || p.runs.iter().any(|r| char_has_revision(&r.props));
        });
        // #10131 review 4918756183 / eliets2 6346158826: a retained table/row/cell format
        // change carries a source revision index too. Detect it or a cross-document paste with
        // only a structural tracked change never carries the source revision table across.
        found || structural_has_revision(b)
    }
    frag.blocks.iter().any(block_has)
        || frag.parts.values().flat_map(|part| part.blocks.iter()).any(|b| block_has(b))
}

/// Whether a table, row, cell or any nested table inside a cell retains a tracked format
/// change in its structural properties. These revisions index the source table just like
/// paragraph/run changes, and an inner table's change must be detected too or it keeps its
/// source revision index and resolves to the wrong author in the destination (#10131 review).
fn structural_has_revision(b: &Block) -> bool {
    let Block::Table(t) = b else { return false };
    if t.props.fmt_change.is_some() {
        return true;
    }
    for row in &t.rows {
        if row.props.fmt_change.is_some() {
            return true;
        }
        for cell in &row.cells {
            // A tracked cell merge or split carries its own revision index too (#10131 review).
            if cell.props.fmt_change.is_some() || cell.props.merge_change.is_some() {
                return true;
            }
            for cb in &cell.blocks {
                if structural_has_revision(cb) {
                    return true;
                }
            }
        }
    }
    false
}

/// The source revision indices a fragment references: paragraph/run/mark ins/del/fmt_change,
/// retained paragraph/table/row/cell format changes, cell merge/split changes, in nested tables
/// and fragment parts too. Only these records need carrying across (#10131 review).
fn fragment_revision_indices(frag: &Fragment) -> std::collections::BTreeSet<u32> {
    fn char(c: &CharProps, out: &mut std::collections::BTreeSet<u32>) {
        if let Some(v) = c.ins { out.insert(v); }
        if let Some(v) = c.del { out.insert(v); }
        if let Some(ch) = &c.fmt_change { out.insert(ch.rev); }
    }
    fn block(b: &Block, out: &mut std::collections::BTreeSet<u32>) {
        walk_paras(b, &mut |p| {
            char(&p.mark, out);
            if let Some(ch) = &p.props.fmt_change { out.insert(ch.rev); }
            if let Some(ch) = &p.props.num_change { out.insert(ch.rev); }
            for run in &p.runs { char(&run.props, out); }
        });
        if let Block::Table(t) = b {
            if let Some(ch) = &t.props.fmt_change { out.insert(ch.rev); }
            for row in &t.rows {
                if let Some(ch) = &row.props.fmt_change { out.insert(ch.rev); }
                for cell in &row.cells {
                    if let Some(ch) = &cell.props.fmt_change { out.insert(ch.rev); }
                    if let Some(ch) = &cell.props.merge_change { out.insert(ch.rev); }
                    for cb in &cell.blocks { block(cb, out); }
                }
            }
        }
    }
    let mut out = std::collections::BTreeSet::new();
    for b in &frag.blocks { block(b, &mut out); }
    for part in frag.parts.values() {
        for b in &part.blocks { block(b, &mut out); }
    }
    out
}

/// Visit every paragraph of a block (tables included), without mutating it.
fn walk_paras(b: &Block, f: &mut dyn FnMut(&Paragraph)) {
    match b {
        Block::Para(p) => f(p),
        Block::Table(t) => {
            for row in &t.rows {
                for cell in &row.cells {
                    for cb in &cell.blocks {
                        walk_paras(cb, f);
                    }
                }
            }
        }
    }
}

/// Whether the source revision table differs from the destination's. When they are the same
/// (a paste inside one document) the indices already resolve and must be left alone.
fn revisions_differ(s: &Session, source: &Arc<Vec<wordcraft_doc::Revision>>) -> bool {
    let dest = &s.doc.revisions;
    if dest.len() != source.len() {
        return true;
    }
    dest.iter().zip(source.iter()).any(|(a, b)| a != b)
}

/// Remap every revision index in the fragment from the source table to the appended slots.
fn remap_fragment_revisions(frag: &mut Fragment, rev_map: &BTreeMap<u32, u32>) {
    fn char(c: &mut CharProps, rev_map: &BTreeMap<u32, u32>) {
        if let Some(v) = &mut c.ins { *v = rev_map.get(v).copied().unwrap_or(*v); }
        if let Some(v) = &mut c.del { *v = rev_map.get(v).copied().unwrap_or(*v); }
        if let Some(ch) = &mut c.fmt_change { ch.rev = rev_map.get(&ch.rev).copied().unwrap_or(ch.rev); }
    }
    fn block(b: &mut Block, rev_map: &BTreeMap<u32, u32>) {
        let mut apply = |p: &mut Paragraph| {
            char(&mut p.mark, rev_map);
            if let Some(ch) = &mut p.props.fmt_change { ch.rev = rev_map.get(&ch.rev).copied().unwrap_or(ch.rev); }
            if let Some(ch) = &mut p.props.num_change { ch.rev = rev_map.get(&ch.rev).copied().unwrap_or(ch.rev); }
            for run in &mut p.runs { char(&mut run.props, rev_map); }
        };
        each_para(b, 0, &mut apply);
        // #10131 review 4918756183: the same remap must reach retained table, row and cell
        // format changes or Reject All attributes them to the wrong author in the destination.
        // A tracked cell merge/split (`merge_change`) carries a revision index too; recurse into
        // nested tables so their structural revisions are remapped as well (#10131 review).
        fn structure(b: &mut Block, rev_map: &BTreeMap<u32, u32>) {
            if let Block::Table(t) = b {
                if let Some(ch) = &mut t.props.fmt_change { ch.rev = rev_map.get(&ch.rev).copied().unwrap_or(ch.rev); }
                for row in &mut t.rows {
                    if let Some(ch) = &mut row.props.fmt_change { ch.rev = rev_map.get(&ch.rev).copied().unwrap_or(ch.rev); }
                    for cell in &mut row.cells {
                        if let Some(ch) = &mut cell.props.fmt_change { ch.rev = rev_map.get(&ch.rev).copied().unwrap_or(ch.rev); }
                        if let Some(ch) = &mut cell.props.merge_change { ch.rev = rev_map.get(&ch.rev).copied().unwrap_or(ch.rev); }
                        for cb in &mut cell.blocks { structure(Arc::make_mut(cb), rev_map); }
                    }
                }
            }
        }
        structure(b, rev_map);
    }
    for b in &mut frag.blocks { block(b, rev_map); }
    for part in frag.parts.values_mut() {
        for b in &mut part.blocks { block(Arc::make_mut(b), rev_map); }
    }
}

fn scan_para_styles(b: &mut wordcraft_doc::Block, used: &mut Vec<String>, has_numbers: &mut bool) {
    each_para(b, 0, &mut |p| {
        push_style(used, p.props.style.as_deref());
        // #10131 review 4903013912: a retained paragraph-format revision can restore an old
        // style on Reject All. Import its dependencies too, as for retained old numbering.
        push_style(used, p.props.fmt_change.as_ref().and_then(|c| c.old.style.as_deref()));
        push_style(used, p.mark.style.as_deref());
        // #10131 review 6318723012: retained formatting revisions can restore an old character
        // style on Reject All too. Import their definitions as well as the current ones.
        push_style(used, p.mark.fmt_change.as_ref().and_then(|c| c.old.style.as_deref()));
        for r in &p.runs {
            push_style(used, r.props.style.as_deref());
            push_style(used, r.props.fmt_change.as_ref().and_then(|c| c.old.style.as_deref()));
        }
        *has_numbers |= para_has_number(p);
    });
}

/// Character styles referenced by list levels, both abstract definitions and per-list overrides.
fn collect_numbering_char_styles(numbering: &Numbering, used: &mut Vec<String>) {
    for a in &numbering.abstracts {
        for level in &a.levels {
            push_style(used, level.chr.style.as_deref());
        }
    }
    for n in &numbering.nums {
        for (_, level) in &n.level_overrides {
            push_style(used, level.chr.style.as_deref());
        }
    }
}

fn para_has_number(p: &Paragraph) -> bool {
    let numbered = |n: Option<NumRef>| n.is_some_and(|n| n.num != 0);
    numbered(p.props.numbering) || p.props.fmt_change.as_ref().is_some_and(|c| numbered(c.old.numbering))
}

/// One past `largest`, or the lowest free id at or above `min` once that would overflow.
/// `wordcraft_doc::parts::free_id` has the same rule but its module is private to the doc crate,
/// so numbering import keeps a local copy instead of widening another crate's public surface.
fn free_numbering_id(largest: Option<u32>, used: impl Iterator<Item = u32>, min: u32) -> Option<u32> {
    let Some(largest) = largest else { return Some(min) };
    if let Some(next) = largest.checked_add(1) {
        return Some(next.max(min));
    }
    let mut ids: Vec<u32> = used.filter(|&id| id >= min).collect();
    ids.sort_unstable();
    ids.dedup();
    let mut want = min;
    for id in ids {
        if id > want {
            break;
        }
        want = want.checked_add(1)?;
    }
    Some(want)
}

fn remap_num(n: &mut Option<NumRef>, map: &BTreeMap<u32, u32>, force_unresolved_to_zero: bool) {
    // An empty map normally means the clipboard and destination share their numbering, so the
    // references are already valid and must be left alone (#10131 review 4903771211). But when a
    // distinct source snapshot produced no importable list, positive references are unresolved and
    // must be disabled to 0 rather than silently bind to an unrelated destination list
    // (#10131 review 4918756173).
    if map.is_empty() && !force_unresolved_to_zero {
        return;
    }
    if let Some(n) = n.as_mut()
        && n.num != 0
    {
        n.num = map.get(&n.num).copied().unwrap_or(0);
    }
}

fn remap_para_props(p: &mut ParaProps, map: &BTreeMap<u32, u32>, force_zero: bool) {
    // A distinct source with an empty import must disable unresolved numbering everywhere,
    // including the properties restored by Reject All.
    remap_num(&mut p.numbering, map, force_zero);
    if let Some(c) = &mut p.fmt_change {
        remap_num(&mut c.old.numbering, map, force_zero);
    }
}

/// Copy the source list definitions into the destination, reusing definitions that are already
/// there, and return the old鈫抧ew map. An empty map means the two sides already share the same
/// numbering. Arc identity is not a reliable same-document test: an unrelated edit calls
/// `Arc::make_mut` and separates a snapshot from the live document even though the pasted list
/// definition is still present and unchanged. Compare definitions (ignoring ids) instead, so a
/// same-document paste keeps its list and only genuinely conflicting cross-document definitions
/// get fresh ids.
// #10131 review 4903771213: compare numbering definitions by reference, ignoring only the id.
// The old `clone` + set-id-to-zero copied every candidate (millions of Level records in large
// documents) just to compare two definitions; these helpers borrow both sides instead.
fn abstract_eq_ignoring_id(a: &AbstractNum, b: &AbstractNum) -> bool {
    a.name == b.name && a.levels == b.levels && a.nsid == b.nsid && a.tmpl == b.tmpl
        && a.multi_level_type == b.multi_level_type
        && a.restart_after_section_break == b.restart_after_section_break
}

fn import_numbering(s: &mut Session, source: &Arc<Numbering>) -> BTreeMap<u32, u32> {
    // #10131 review 4904552758: cache the source鈫抎estination mapping per clipboard snapshot so
    // repeated pastes of equivalent lists keep their identities instead of swapping when an id
    // allocated in the first paste becomes a same-ID candidate in the second.
    // #10131 review 4907331714: scope the cache to the destination document too. Document
    // switches keep this cache, and equivalent list definitions in another document do not mean
    // the same counters 鈥?replaying X's map into Y picks Y's wrong list. Repeats within one
    // document still reuse the map.
    let dest = s.document_id();
    let weak = Arc::downgrade(source);
    let (prev_abs, prev_num) = s.numbering_import_cache.as_ref()
        .filter(|(d, k, _, _)| {
            *d == dest && k.upgrade().is_some_and(|live| Arc::ptr_eq(&live, source))
        })
        .map(|(_, _, a, n)| (Some(a.clone()), Some(n.clone())))
        .unwrap_or((None, None));
    let mut final_abstracts = BTreeMap::new();
    let map = import_numbering_with(s, source, prev_abs.as_ref(), prev_num.as_ref(), Some(&mut final_abstracts));
    s.numbering_import_cache = Some((dest, weak, final_abstracts, map.clone()));
    map
}

fn import_numbering_with(
    s: &mut Session,
    source: &Arc<Numbering>,
    prev_abstracts: Option<&BTreeMap<u32, u32>>,
    prev_nums: Option<&BTreeMap<u32, u32>>,
    mut out_abstracts: Option<&mut BTreeMap<u32, u32>>,
) -> BTreeMap<u32, u32> {
    if Arc::ptr_eq(source, &s.doc.numbering) {
        return BTreeMap::new();
    }
    // Only definitions that existed before this import may be reused. Two independent source
    // lists can have identical definitions; matching against an abstract inserted a moment ago
    // would give both the same identity and make `Counters` continue the first list.
    let existing_abstracts = s.doc.numbering.abstracts.clone();
    let existing_nums = s.doc.numbering.nums.clone();
    let mut taken_abs: BTreeSet<u32> = existing_abstracts.iter().map(|a| a.id).collect();
    // eliets2 review `paste.rs:480`: `find` alone maps every identical source definition to the
    // first matching destination one. Consume each matched definition so two distinct source
    // lists already present in the destination stay independent and keep separate counters.
    let mut consumed_abs: BTreeSet<u32> = BTreeSet::new();
    let mut abstracts = BTreeMap::new();
    // eliets2 review 4903013915: reserve same-ID definitions before content-only matching. A
    // source snapshot can hold list A's old definition alongside list B's identical one after A
    // was redefined in the destination; content matching alone consumes B for A and restarts B.
    // #10131 review 6318981512: reserve only *equivalent* same-ID definitions. A cross-document
    // source can use id 1 for a decimal list while the destination's id 1 is a bullet list; an
    // unconditional reserve would bind pasted decimal paragraphs to the unrelated bullet list.
    // A conflicting same-ID definition goes through the normal path below and gets a fresh id.
    // #10131 review 4903771211: abstract ID 0 is valid; only *num* ID 0 means no list.
    // Reserving an equivalent same-ID abstract must include ID 0 too, or a redefined
    // abstract 1 can consume destination abstract 0 and orphan the source's own abstract 0.
    // #10131 review 4904552758: replay the previous mapping first. It pins each source list to
    // the destination id it already owns, so a same-ID reservation cannot hand an equivalent
    // list's id to a different source list on the next paste. Only replay when the destination
    // still holds an equivalent definition at that id.
    if let Some(previous) = prev_abstracts {
        for a in source.abstracts.iter() {
            if let Some(&dest_id) = previous.get(&a.id)
                && existing_abstracts.iter().any(|d| d.id == dest_id && abstract_eq_ignoring_id(a, d))
            {
                consumed_abs.insert(dest_id);
                abstracts.insert(a.id, dest_id);
            }
        }
    }
    for a in source.abstracts.iter() {
        if abstracts.contains_key(&a.id) { continue; }
        if existing_abstracts.iter().any(|d| {
                d.id == a.id && abstract_eq_ignoring_id(a, d) && !consumed_abs.contains(&d.id)
            })
        {
            consumed_abs.insert(a.id);
            abstracts.insert(a.id, a.id);
        }
    }
    for a in source.abstracts.iter() {
        if abstracts.contains_key(&a.id) {
            continue;
        }
        let reused = existing_abstracts.iter().find(|d| {
            !consumed_abs.contains(&d.id) && abstract_eq_ignoring_id(a, d)
        });
        if let Some(existing) = reused {
            consumed_abs.insert(existing.id);
            abstracts.insert(a.id, existing.id);
            continue;
        }
        let Some(id) = free_numbering_id(taken_abs.iter().copied().max(), taken_abs.iter().copied(), 0) else {
            // No abstract id is free: map to 0 so references are disabled rather than reusing
            // an occupied id from the destination.
            abstracts.insert(a.id, 0);
            continue;
        };
        taken_abs.insert(id);
        abstracts.insert(a.id, id);
        Arc::make_mut(&mut s.doc.numbering).abstracts.push(AbstractNum { id, ..a.clone() });
    }
    // A fixed `max + 1 + index` can collide with an id the destination gained after the
    // clipboard snapshot (for example num 9 added while num 1 stayed unchanged). Allocate by
    // skipping every id already present, including ones this import just added.
    let mut taken: BTreeSet<u32> = existing_nums.iter().map(|n| n.id).collect();
    let mut consumed_nums: BTreeSet<u32> = BTreeSet::new();
    let mut nums = BTreeMap::new();
    // #10131 review 4904552758: replay the previous num mapping before same-ID reservation,
    // matching on the *remapped* abstract so a swap cannot reassign two equivalent lists.
    if let Some(previous) = prev_nums {
        for n in source.nums.iter() {
            if n.id == 0 { continue; }
            let Some(&remapped) = abstracts.get(&n.abstract_id) else { continue; };
            if let Some(&dest_id) = previous.get(&n.id)
                && dest_id != 0
                && existing_nums.iter().any(|d| {
                    d.id == dest_id && d.abstract_id == remapped
                        && d.start_overrides == n.start_overrides && d.level_overrides == n.level_overrides
                })
            {
                consumed_nums.insert(dest_id);
                nums.insert(n.id, dest_id);
            }
        }
    }
    for n in source.nums.iter() {
        if n.id == 0 || nums.contains_key(&n.id) {
            continue;
        }
        // #10131 review 6318981512: compare the remapped abstract and the overrides, not just
        // the id. A source num that points at a decimal abstract must not be reserved onto a
        // destination num of the same id that points at a bullet abstract.
        // #10131 review 4904552762: a source num whose abstract has no mapping must become
        // num 0 (no list), not be backed by a coincidental abstract 0. Abstract ID 0 is a real
        // definition and stays valid when it genuinely maps; only a *missing* mapping disables.
        let Some(remapped_abstract) = abstracts.get(&n.abstract_id).copied() else {
            nums.insert(n.id, 0);
            continue;
        };
        // #10131 review 4904552768: num 0 means "no list" to layout regardless of its stored
        // definition, so it can never be a reuse/reservation candidate even when equivalent.
        if existing_nums.iter().any(|d| {
            d.id != 0
                && !consumed_nums.contains(&d.id)
                && d.id == n.id
                && d.abstract_id == remapped_abstract
                && d.start_overrides == n.start_overrides
                && d.level_overrides == n.level_overrides
        }) {
            consumed_nums.insert(n.id);
            nums.insert(n.id, n.id);
        }
    }
    for n in source.nums.iter() {
        if nums.contains_key(&n.id) || n.id == 0 {
            continue;
        }
        // #10131 review 4904552762: a missing source abstract mapping disables the list; abstract
        // 0 is only valid when it is a genuinely mapped definition, not a fallback.
        let Some(abstract_id) = abstracts.get(&n.abstract_id).copied() else {
            nums.insert(n.id, 0);
            continue;
        };
        // #10131 review 4903972828: compare the candidate against the *source* overrides directly.
        // #10131 review 4904552768: num 0 is "no list" and never a reuse candidate.
        let reused = existing_nums.iter().find(|d| {
            d.id != 0
                && !consumed_nums.contains(&d.id)
                && d.abstract_id == abstract_id
                && d.start_overrides == n.start_overrides
                && d.level_overrides == n.level_overrides
        });
        if let Some(existing) = reused {
            consumed_nums.insert(existing.id);
            nums.insert(n.id, existing.id);
            continue;
        }
        let Some(id) = free_numbering_id(taken.iter().copied().max(), taken.iter().copied(), 1) else {
            nums.insert(n.id, 0);
            continue;
        };
        taken.insert(id);
        nums.insert(n.id, id);
        Arc::make_mut(&mut s.doc.numbering).nums.push(Num { id, abstract_id, ..n.clone() });
    }
    if let Some(out) = out_abstracts {
        *out = abstracts;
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
        // #10131 review 4907467482: a retained table-format revision restores its old style on
        // Reject All. Import that definition too, as `scan_para_styles` does for paragraphs, or
        // layout cannot resolve the OldTable id once the change is rejected.
        push_style(out, t.props.fmt_change.as_ref().and_then(|c| c.old.style.as_deref()));
        for row in &t.rows {
            for cell in &row.cells {
                for cb in &cell.blocks {
                    collect_table_styles(cb, out);
                }
            }
        }
    }
}

fn import_style_chain(s: &mut Session, source: &StyleSheet, id: &str, num_map: &BTreeMap<u32, u32>, visited: &mut HashSet<String>, rev_map: &BTreeMap<u32, u32>, force_zero: bool) {
    // Use an explicit post-order worklist instead of recursing once per missing dependency: a
    // long acyclic `based_on`/`next`/`linked` chain in a native document can otherwise exhaust
    // the thread stack. Dependencies are still inserted before the style that references them,
    // and the visited/destination checks keep the old insertion order and results (#10131 review).
    let mut work: Vec<(String, bool)> = vec![(id.to_string(), false)];
    while let Some((current, expanded)) = work.pop() {
        // Only unexpanded visits mark `visited`: an expanded entry was queued by exactly that
        // visit, and suppressing it here would drop the style that is actually missing (#10131
        // review). Destination check and cycle suppression stay in force for both kinds.
        if (!expanded && !visited.insert(current.clone())) || s.doc.styles.get(&current).is_some() {
            continue;
        }
        let Some(mut st) = source.get(&current).cloned() else { continue };
        if !expanded {
            work.push((current, true));
            for dep in [st.based_on.as_deref(), st.next.as_deref(), st.linked.as_deref()].into_iter().flatten() {
                work.push((dep.to_string(), false));
            }
            continue;
        }
        remap_para_props(&mut st.para, num_map, force_zero);
        if let Some(c) = &mut st.para_change {
            remap_para_props(&mut c.old, num_map, force_zero);
            c.rev = rev_map.get(&c.rev).copied().unwrap_or(c.rev);
        }
        if let Some(c) = &mut st.chr_change {
            c.rev = rev_map.get(&c.rev).copied().unwrap_or(c.rev);
        }
        Arc::make_mut(&mut s.doc.styles).upsert(st);
    }
}

/// What a paste reads: the content, the destination-aligned style sheet and numbering, and the
/// source style sheet (which keeps the source's definitions where the destination already has one,
/// so emphasis must be read from this one instead).
/// The revision provenance the pasted fragment's tracked changes index: the native clipboard's
/// snapshot for our own copies, the destination's own revisions for external rich input (whose
/// `adopt` already aligned the ids), none for plain text (#10131 review).
type ClipboardContent = (
    Pasted,
    Arc<StyleSheet>,
    Arc<Numbering>,
    Arc<StyleSheet>,
    Arc<Vec<wordcraft_doc::Revision>>,
);

pub(crate) fn clipboard_content(s: &mut Session, v: &Value) -> Result<ClipboardContent, CmdError> {
    if matches_session_clipboard(s, v)
        && let Some(f) = &s.clipboard
    {
        let styles = s.clipboard_styles.as_ref().unwrap_or(&s.doc.styles).clone();
        let numbering = s.clipboard_numbering.as_ref().unwrap_or(&s.doc.numbering).clone();
        let revisions = s.clipboard_revisions.clone().unwrap_or_else(|| Arc::new(s.doc.revisions.clone()));
        return Ok((Pasted::Fragment(f.clone()), styles.clone(), numbering, styles, revisions));
    }
    if let Some(doc) = rich_document(v) {
        // `adopt` already imports the source definitions into the destination and remaps the
        // fragment's style/list ids. Returning the *original* definitions here makes the caller
        // adopt them a second time: a list that became 2 gets remapped 1鈫? and loses its number.
        // Hand back the destination-aligned definitions so the second adoption is a no-op for
        // rich input; native clipboard fragments still carry their original definitions.
        // Keep the *source* sheet for emphasis: Merge Formatting must read what the source run
        // showed, and `adopt` keeps the destination's definition for a style id both documents
        // have (CodeRabbit on #10122).
        let source_styles = doc.styles.clone();
        let fragment = adopt(s, doc);
        let styles = s.doc.styles.clone();
        let numbering = s.doc.numbering.clone();
        // `adopt` aligned the fragment's revision ids with the destination, so the pasted change
        // indexes the destination's own revisions - not the unrelated native clipboard snapshot.
        return Ok((Pasted::Fragment(fragment), styles, numbering, source_styles, Arc::new(s.doc.revisions.clone())));
    }
    let text = p::str(v, "text").map(|t| t.replace("\r\n", "\n"));
    match text {
        Some(t) if !t.is_empty() => Ok((Pasted::Text(t), s.doc.styles.clone(), s.doc.numbering.clone(), s.doc.styles.clone(), Arc::new(Vec::new()))),
        _ => Err(CmdError::ClipboardEmpty),
    }
}

/// [`paste_content`] as a fragment. Text becomes paragraphs with no formatting of their own.
pub fn paste_fragment(s: &mut Session, v: &Value) -> Result<Fragment, CmdError> {
    let (pasted, styles, numbering, source_revisions) = paste_content_with_styles(s, v)?;
    let mut frag = pasted.into_fragment();
    adopt_fragment_styles(s, &mut frag, &styles, &numbering, &Some(source_revisions));
    Ok(frag)
}

pub(super) fn merge_fragment(s: &mut Session, v: &Value) -> Result<Fragment, CmdError> {
    let (pasted, _aligned, _, source_styles, _revisions) = clipboard_content(s, v)?;
    s.forget_carried();
    let mut fragment = pasted.into_fragment();
    merge_formatting_from(s, &mut fragment, &source_styles);
    // #10131 review 6318723012: Merge Formatting adopts the destination's heading style, which
    // would otherwise make a copied boundary flag look structural and split the destination.
    // Merge is always an inline edit; only ordinary Paste may take the structural heading path.
    fragment.includes_paragraph_boundary = false;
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

/// Merge Formatting (#687): the pasted text takes the formatting where it lands 鈥?the paragraph's
/// and the caret's 鈥?keeping only its emphasis (bold, italic, underline, strikethrough).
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
/// full stop, `!` or `?` is missing, as Word does with its paste spacing option on (File 鈥?/// Options 鈥?Advanced, `pasteAdjustsSpacing`; on by default). `first` is the first character about
/// to be pasted. Call it after [`super::controls::prepare_edit`] (a placeholder about to be
/// replaced is the selection, not the text before the caret) and before the selection is deleted;
/// the paste then puts the space in front of the pasted text, in the same revision and undo step.
///
/// Nothing is added after `,` `;` `:` (the text goes on within the sentence), before a digit or
/// symbol (`3.` + `14`), before a letter of a script written without spaces between words (Han,
/// Hiragana, Katakana, Thai: `浣犲ソ.` + `涓栫晫`), after punctuation that does not follow a word or a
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
/// Text starting with one is not spaced from the sentence before it: `浣犲ソ.` + `涓栫晫`.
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
    let link_source = frag.source == Some(s.document_id());
    // #10122 review: cross-document structural paste must normalize foreign section references
    // (header/footer IDs) before insertion so the pasted section doesn't display the
    // destination's unrelated headers/footers.
    if !link_source && frag.includes_paragraph_boundary {
        super::paste::unlink_sections(&mut frag.blocks);
    }
    // Structural heading paste needs break/caret reports; ordinary insertion uses the linked/plain path.
    let (end, structural_breaks, structural, caret) =
        s.doc.insert_fragment_with_breaks(&at, &frag, link_source)?;
    // #10131 review (outside-diff paste.rs:789): a structural heading paste inserts whole
    // paragraphs around the destination; the first pasted paragraph does not replace the
    // original's properties. Apply the multi-block overwrite only to an ordinary inline merge.
    // `structural_breaks` is None off Track Changes, so it cannot stand in for this signal.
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
    // Structural insertion does not reformat an existing paragraph, so recording its style
    // against the destination's old props would invent a revision Reject All would misapply.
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
    // #10131 review 4904552775: place the caret after the pasted content using the dedicated
    // caret, not the tracked-break bound (`end`), so Paste All's next item follows the heading.
    s.sel = Selection::caret(caret);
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
    // Pasted pictures fit the room where they go, like Insert 鈥?Pictures: the table cell, the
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
    use wordcraft_doc::{Pos, Revision, RevisionKind, StoryRef};
    use wordcraft_doc::numbering::Level;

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
        let map = import_numbering(&mut s, &source);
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

        let map = import_numbering(&mut s, &source);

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

        let map = import_numbering(&mut s, &source);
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

        let map = import_numbering(&mut s, &source);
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
                fmt_change: wordcraft_doc::props::PropChange::boxed(1, ParaProps {
                    numbering: Some(NumRef { num: 7, level: 1 }),
                    ..Default::default()
                }),
                ..Default::default()
            },
            ..Default::default()
        });

        let mut s = Session::new(Document::from_text("Dest"));
        let mut visited = HashSet::new();
        import_style_chain(&mut s, &source, "ListStyle", &BTreeMap::new(), &mut visited, &BTreeMap::new(), false);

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

        let map = import_numbering(&mut s, &source);
        let new_num = map.get(&1).copied().expect("list imported");
        let new_abs = s.doc.numbering.num(new_num).unwrap().abstract_id;
        assert_ne!(new_num, u32::MAX, "a new Num must not shadow the existing maximum id");
        assert_ne!(new_abs, u32::MAX, "a new abstract must not shadow the existing maximum id");
        assert_eq!(s.doc.numbering.num(u32::MAX).unwrap().abstract_id, u32::MAX, "the original list stays intact");
    }

    #[test]
    fn imported_style_revision_is_remapped_to_the_source_author() {
        // #10131 review 6319107769: importing a style with a tracked formatting change must not
        // resolve its `rev` against the destination's revision table. Source index 0 is Alice;
        // destination index 0 is Bob. After the paste the style must point at Alice's record.
        let mut source = Document::from_text("Heading\nnext");
        source.revisions.push(Revision::new(RevisionKind::Format, "Alice", "2026-01-01T00:00:00Z"));
        Arc::make_mut(&mut source.styles).upsert(wordcraft_doc::Style {
            id: "TrackedHeading".into(), name: "TrackedHeading".into(), kind: StyleKind::Paragraph,
            para_change: wordcraft_doc::props::PropChange::boxed(
                0, ParaProps { indent_first: Some(24.0), ..Default::default() },
            ),
            ..Default::default()
        });
        source.para_mut(StoryRef::Body, &wordcraft_doc::Path::top(0)).unwrap().props.style =
            Some("TrackedHeading".into());
        let frag = source.copy_range(&Pos::body(0, 0), &Pos::body(1, 0));

        let mut dest = Document::from_text("target");
        dest.revisions.push(Revision::new(RevisionKind::Format, "Bob", "2026-02-02T00:00:00Z"));
        let mut s = Session::new(dest);
        s.clipboard = Some(frag);
        s.clipboard_styles = Some(source.styles.clone());
        s.clipboard_numbering = Some(source.numbering.clone());
        s.clipboard_revisions = Some(Arc::new(source.revisions.clone()));
        s.sel = Selection::caret(Pos::body(0, 3));
        s.run("edit.pasteSpecial", &json!({"as": "formatted"})).unwrap();

        let imported = s.doc.styles.get("TrackedHeading").expect("the style must be imported");
        let rev = imported.para_change.as_ref().unwrap().rev as usize;
        assert_eq!(s.doc.revisions[rev].author, "Alice", "the imported change keeps its own author");
        assert_ne!(rev, 0, "it must not resolve against the destination's index 0 (Bob)");
    }

    #[test]
    fn table_retained_style_change_imports_the_old_table_style() {
        // #10131 review 4907467482: a pasted table with a retained format change restores the old
        // style on Reject All. Both the current and the old table style must be imported, or the
        // rejected id cannot be resolved by layout.
        use wordcraft_doc::props::TableProps;
        use wordcraft_doc::{Path, Table};
        let mut source = Document::from_text("before");
        Arc::make_mut(&mut source.styles).upsert(wordcraft_doc::Style {
            id: "OldTable".into(), name: "OldTable".into(), kind: StyleKind::Table, ..Default::default()
        });
        Arc::make_mut(&mut source.styles).upsert(wordcraft_doc::Style {
            id: "CurrentTable".into(), name: "CurrentTable".into(), kind: StyleKind::Table, ..Default::default()
        });
        source.revisions.push(Revision::new(RevisionKind::Format, "Alice", "2026-01-01T00:00:00Z"));
        let mut table = Table::new(1, 1, 100.0);
        table.props.style = Some("CurrentTable".into());
        table.props.fmt_change = wordcraft_doc::props::PropChange::boxed(
            0, TableProps { style: Some("OldTable".into()), ..Default::default() },
        );
        source.body.push(Arc::new(Block::Table(table)));
        let frag = source.copy_range(&Pos::body(0, 0), &Pos { story: StoryRef::Body, path: Path::top(1), off: 0 });

        let mut dest = Document::from_text("target");
        dest.revisions.push(Revision::new(RevisionKind::Format, "Bob", "2026-02-02T00:00:00Z"));
        let mut s = Session::new(dest);
        s.clipboard = Some(frag);
        s.clipboard_styles = Some(source.styles.clone());
        s.clipboard_numbering = Some(source.numbering.clone());
        s.clipboard_revisions = Some(Arc::new(source.revisions.clone()));
        s.sel = Selection::caret(Pos::body(0, 3));
        s.run("edit.pasteSpecial", &json!({"as": "formatted"})).unwrap();

        assert!(s.doc.styles.get("CurrentTable").is_some(), "the current table style is imported");
        assert!(s.doc.styles.get("OldTable").is_some(), "the old table style is imported for Reject All");
        // #10131 review 4918756183: the retained table format change's rev must resolve to the
        // source author (Alice), not the destination's index 0 (Bob).
        let pasted_rev = s.doc.body.iter().find_map(|b| {
            if let Block::Table(t) = b.as_ref() {
                t.props.fmt_change.as_ref().map(|c| c.rev as usize)
            } else {
                None
            }
        }).expect("the pasted table keeps its retained format change");
        assert_eq!(s.doc.revisions[pasted_rev].author, "Alice",
            "the table's retained revision must remap to the source author");
    }

    #[test]
    fn cross_document_paste_remaps_pasted_revision_ids_to_the_source_author() {
        // #10131 review 6332550334 (eliets2): a pasted tracked run keeps source `ins`, which
        // indexes the source revision table. In the destination it must resolve to the source's
        // author, not a coincidentally-indexed destination record.
        let mut source = Document::from_text("tracked text");
        source.revisions.push(Revision::new(RevisionKind::Insert, "Alice", "2026-01-01T00:00:00Z"));
        source.format_range(&Pos::body(0, 0), &Pos::body(0, 7), &|c| c.ins = Some(0)).unwrap();
        let frag = source.copy_range(&Pos::body(0, 0), &Pos::body(0, 12));

        let mut dest = Document::from_text("target");
        dest.revisions.push(Revision::new(RevisionKind::Insert, "Bob", "2026-02-02T00:00:00Z"));
        let mut s = Session::new(dest);
        s.clipboard = Some(frag);
        s.clipboard_styles = Some(source.styles.clone());
        s.clipboard_numbering = Some(source.numbering.clone());
        s.clipboard_revisions = Some(Arc::new(source.revisions.clone()));
        s.sel = Selection::caret(Pos::body(0, 3));
        s.run("edit.pasteSpecial", &json!({"as": "formatted"})).unwrap();

        // Find the pasted run carrying an `ins` index and check whose record it resolves to.
        let ins = s.doc.para_paths(StoryRef::Body).into_iter()
            .flat_map(|path| s.doc.para(StoryRef::Body, &path).unwrap().runs.iter())
            .find_map(|r| r.props.ins)
            .expect("the pasted tracked run keeps its ins index");
        let author = &s.doc.revisions[ins as usize].author;
        assert_eq!(author, "Alice", "the pasted revision resolves to the source author, not Bob");
    }

    #[test]
    fn importing_a_plain_style_does_not_duplicate_revisions() {
        // A style without tracked changes must not grow the destination's revision table.
        let mut source = Document::from_text("Body\nnext");
        source.revisions.push(Revision::new(RevisionKind::Format, "Alice", "2026-01-01T00:00:00Z"));
        Arc::make_mut(&mut source.styles).upsert(wordcraft_doc::Style {
            id: "PlainStyle".into(), name: "PlainStyle".into(), kind: StyleKind::Paragraph,
            ..Default::default()
        });
        source.para_mut(StoryRef::Body, &wordcraft_doc::Path::top(0)).unwrap().props.style =
            Some("PlainStyle".into());
        let frag = source.copy_range(&Pos::body(0, 0), &Pos::body(1, 0));

        let mut s = Session::new(Document::from_text("target"));
        s.clipboard = Some(frag);
        s.clipboard_styles = Some(source.styles.clone());
        s.clipboard_numbering = Some(source.numbering.clone());
        s.clipboard_revisions = Some(Arc::new(source.revisions.clone()));
        s.sel = Selection::caret(Pos::body(0, 3));
        s.run("edit.pasteSpecial", &json!({"as": "formatted"})).unwrap();

        assert!(s.doc.styles.get("PlainStyle").is_some());
        assert!(s.doc.revisions.is_empty(), "no revision was carried for a plain style");
    }


    #[test]
    fn dependency_style_tracked_change_is_remapped_from_the_source_table() {
        // #10131 review 4903570782: the paragraph uses `Child`, which is present in the source
        // sheet, but its missing `based_on` dependency `Base` carries the tracked change.
        // `used` holds only Child, so building rev_map from `used` alone left Base's `rev`
        // pointing at the source table and resolving to an unrelated destination author.
        let mut source = Document::from_text("Child\nnext");
        source.revisions.push(Revision::new(RevisionKind::Format, "Alice", "2026-01-01T00:00:00Z"));
        Arc::make_mut(&mut source.styles).upsert(wordcraft_doc::Style {
            id: "Base".into(), name: "Base".into(), kind: StyleKind::Paragraph,
            para_change: wordcraft_doc::props::PropChange::boxed(
                0, ParaProps { indent_first: Some(36.0), ..Default::default() },
            ),
            ..Default::default()
        });
        Arc::make_mut(&mut source.styles).upsert(wordcraft_doc::Style {
            id: "Child".into(), name: "Child".into(), kind: StyleKind::Paragraph,
            based_on: Some("Base".into()),
            ..Default::default()
        });
        source.para_mut(StoryRef::Body, &wordcraft_doc::Path::top(0)).unwrap().props.style =
            Some("Child".into());
        let frag = source.copy_range(&Pos::body(0, 0), &Pos::body(1, 0));

        let mut dest = Document::from_text("target");
        dest.revisions.push(Revision::new(RevisionKind::Format, "Bob", "2026-02-02T00:00:00Z"));
        let mut s = Session::new(dest);
        s.clipboard = Some(frag);
        s.clipboard_styles = Some(source.styles.clone());
        s.clipboard_numbering = Some(source.numbering.clone());
        s.clipboard_revisions = Some(Arc::new(source.revisions.clone()));
        s.sel = Selection::caret(Pos::body(0, 3));
        s.run("edit.pasteSpecial", &json!({"as": "formatted"})).unwrap();

        let base = s.doc.styles.get("Base").expect("the missing dependency must be imported");
        let rev = base.para_change.as_ref().unwrap().rev as usize;
        assert_eq!(s.doc.revisions[rev].author, "Alice",
            "the dependency's tracked change keeps its own author");
        assert_ne!(rev, 0, "it must not resolve against the destination's index 0 (Bob)");
    }

    #[test]
    fn paste_all_uses_each_history_items_own_revisions() {
        // #10131 review 4903570779: Paste All supplies each item's styles but adoption read the
        // live clipboard revision table. Two tracked styles with the same revision index 0 but
        // different authors then gave the first style the second one's author.
        fn tracked_doc(style_id: &str, author: &str) -> Document {
            let mut doc = Document::from_text("Tracked\nnext");
            doc.revisions.push(Revision::new(RevisionKind::Format, author, "2026-01-01T00:00:00Z"));
            Arc::make_mut(&mut doc.styles).upsert(wordcraft_doc::Style {
                id: style_id.into(), name: style_id.into(), kind: StyleKind::Paragraph,
                para_change: wordcraft_doc::props::PropChange::boxed(
                    0, ParaProps { indent_first: Some(24.0), ..Default::default() },
                ),
                ..Default::default()
            });
            doc.para_mut(StoryRef::Body, &wordcraft_doc::Path::top(0)).unwrap().props.style =
                Some(style_id.into());
            doc
        }

        let a = tracked_doc("StyleA", "Alice");
        let b = tracked_doc("StyleB", "Bob");
        let frag_a = a.copy_range(&Pos::body(0, 0), &Pos::body(1, 0));
        let frag_b = b.copy_range(&Pos::body(0, 0), &Pos::body(1, 0));

        let mut s = Session::new(Document::from_text("target"));
        s.clip_history.push(&frag_a, "Tracked", a.styles.clone(), a.numbering.clone(),
            Arc::new(a.revisions.clone()));
        s.clip_history.push(&frag_b, "Tracked", b.styles.clone(), b.numbering.clone(),
            Arc::new(b.revisions.clone()));
        s.sel = Selection::caret(Pos::body(0, 3));
        s.run("edit.pasteAllClipboard", &json!({})).unwrap();

        let ra = s.doc.styles.get("StyleA").expect("StyleA imported").para_change.as_ref().unwrap().rev as usize;
        let rb = s.doc.styles.get("StyleB").expect("StyleB imported").para_change.as_ref().unwrap().rev as usize;
        assert_eq!(s.doc.revisions[ra].author, "Alice", "StyleA keeps its own author");
        assert_eq!(s.doc.revisions[rb].author, "Bob", "StyleB keeps its own author");
    }

    /// #10131 review 6318723012: a retained character-style revision on the copied paragraph
    /// mark must import its old style, or Reject All cannot restore the original formatting.
    #[test]
    fn style_scan_collects_the_old_style_of_a_retained_mark_revision() {
        let mut source = Document::from_text("Heading\nnext");
        source.revisions.push(wordcraft_doc::Revision::new(wordcraft_doc::RevisionKind::Insert, "Alice", ""));
        Arc::make_mut(&mut source.styles).upsert(wordcraft_doc::Style {
            id: "OldChar".into(), name: "OldChar".into(), kind: StyleKind::Character,
            ..Default::default()
        });
        source.para_mut(StoryRef::Body, &wordcraft_doc::Path::top(0)).unwrap().props.style = Some("Heading2".into());
        let mark = source.para_mut(StoryRef::Body, &wordcraft_doc::Path::top(0)).unwrap();
        mark.mark.fmt_change = wordcraft_doc::props::PropChange::boxed(
            0, CharProps { style: Some("OldChar".into()), ..Default::default() },
        );
        let frag = source.copy_range(&Pos::body(0, 0), &Pos::body(1, 0));

        let mut s = Session::new(Document::from_text("target"));
        s.clipboard = Some(frag);
        s.clipboard_styles = Some(source.styles.clone());
        s.clipboard_numbering = Some(source.numbering.clone());
        s.sel = Selection::caret(Pos::body(0, 3));
        s.run("edit.pasteSpecial", &json!({"as": "formatted"})).unwrap();

        assert!(s.doc.styles.get("OldChar").is_some(), "the retained old character style must be adopted");
    }

    #[test]
    fn same_id_list_definitions_are_reserved_before_content_matching() {
        // #10131 review 4903013915: source A holds list A's old definition while the destination
        // has already redefined A; both source lists look identical by content. Same-ID matches
        // must win, or source B gets a fresh id and its pasted paragraphs restart at 1.
        let mut source = Document::from_text("");
        for (id, nsid) in [(1u32, "decimal"), (2, "decimal")] {
            Arc::make_mut(&mut source.numbering).abstracts.push(AbstractNum { id, nsid: Some(nsid.into()), ..Default::default() });
            Arc::make_mut(&mut source.numbering).nums.push(Num { id, abstract_id: id, ..Default::default() });
        }
        let snapshot = source.numbering.clone();
        let mut dest = Document::from_text("");
        Arc::make_mut(&mut dest.numbering).abstracts.push(AbstractNum { id: 1, nsid: Some("bullets".into()), ..Default::default() });
        Arc::make_mut(&mut dest.numbering).nums.push(Num { id: 1, abstract_id: 1, ..Default::default() });
        Arc::make_mut(&mut dest.numbering).abstracts.push(AbstractNum { id: 2, nsid: Some("decimal".into()), ..Default::default() });
        Arc::make_mut(&mut dest.numbering).nums.push(Num { id: 2, abstract_id: 2, ..Default::default() });
        let mut s = Session::new(dest);
        let map = import_numbering(&mut s, &snapshot);
        // #10131 review 6318981512: A's snapshot definition (decimal) no longer matches the
        // destination's redefined id 1 (bullets), so A must not be reserved onto it; it gets a
        // fresh decimal list instead. B's unchanged id 2 is still reserved before content
        // matching, which is the point of this regression: B must not restart at 1.
        let a = map.get(&1).copied().unwrap();
        assert_ne!(a, 1, "A's conflicting definition must not bind to the redefined id 1");
        assert_eq!(map.get(&2).copied(), Some(2), "B continues the unchanged destination list");
        assert_eq!(s.doc.numbering.nums.len(), 3, "only A's conflicting list is imported");
        let a_abstract = s.doc.numbering.nums.iter().find(|n| n.id == a).unwrap().abstract_id;
        let def = s.doc.numbering.abstracts.iter().find(|x| x.id == a_abstract).unwrap();
        assert_eq!(def.nsid.as_deref(), Some("decimal"), "A keeps its pasted definition");
    }

    #[test]
    fn abstract_id_zero_is_reserved_when_its_definition_is_unchanged() {
        // #10131 review 4903771211: abstract ID 0 is valid; only num ID 0 means no list.
        // Source has *equivalent* abstracts 1 and 0, and the valid list is num 2 -> abstract 0.
        // Destination redefines abstract 1. Without reserving abstract 0 first, source abstract 1
        // consumes the destination's abstract 0, source abstract 0 is imported under a fresh id,
        // and num 2 is remapped away from the equivalent list 鈥?restarting its counter. Asserting
        // on num 0 would pass either way because num 0 is the sentinel; num 2 is the regression.
        let mut source = Document::from_text("");
        for id in [1u32, 0] {
            Arc::make_mut(&mut source.numbering).abstracts.push(AbstractNum {
                id, nsid: Some("stable-decimal".into()), ..Default::default()
            });
        }
        Arc::make_mut(&mut source.numbering).nums.push(Num { id: 1, abstract_id: 1, ..Default::default() });
        Arc::make_mut(&mut source.numbering).nums.push(Num { id: 2, abstract_id: 0, ..Default::default() });
        let snapshot = source.numbering.clone();
        let mut dest = Document::from_text("");
        Arc::make_mut(&mut dest.numbering).abstracts.push(AbstractNum {
            id: 0, nsid: Some("stable-decimal".into()), ..Default::default()
        });
        Arc::make_mut(&mut dest.numbering).nums.push(Num { id: 2, abstract_id: 0, ..Default::default() });
        Arc::make_mut(&mut dest.numbering).abstracts.push(AbstractNum {
            id: 1, nsid: Some("bullet".into()), ..Default::default()
        });
        Arc::make_mut(&mut dest.numbering).nums.push(Num { id: 1, abstract_id: 1, ..Default::default() });
        let mut s = Session::new(dest);
        let map = import_numbering(&mut s, &snapshot);
        assert_eq!(map.get(&2).copied(), Some(2),
            "a valid list using abstract 0 must keep its num ID; dropping the abstract-0 reservation reallocates it");
    }

    #[test]
    fn cross_document_same_id_list_collision_does_not_rebind_the_pasted_paragraphs() {
        // #10131 review 6318981512: source id 1 is decimal, destination id 1 is bullets.
        // Reserving by id alone would bind pasted A paragraphs to the unrelated bullet list.
        let mut source = Document::from_text("");
        Arc::make_mut(&mut source.numbering).abstracts.push(AbstractNum {
            id: 1, nsid: Some("decimal-list".into()), ..Default::default()
        });
        Arc::make_mut(&mut source.numbering).nums.push(Num { id: 1, abstract_id: 1, ..Default::default() });
        let snapshot = source.numbering.clone();

        let mut dest = Document::from_text("");
        Arc::make_mut(&mut dest.numbering).abstracts.push(AbstractNum {
            id: 1, nsid: Some("bullet-list".into()), ..Default::default()
        });
        Arc::make_mut(&mut dest.numbering).nums.push(Num { id: 1, abstract_id: 1, ..Default::default() });
        let mut s = Session::new(dest);

        let map = import_numbering(&mut s, &snapshot);
        let mapped = map.get(&1).copied().unwrap();
        assert_ne!(mapped, 1, "the pasted decimal list must not reuse the destination bullet id");
        let num = s.doc.numbering.nums.iter().find(|n| n.id == mapped).unwrap();
        let def = s.doc.numbering.abstracts.iter().find(|a| a.id == num.abstract_id).unwrap();
        assert_eq!(def.nsid.as_deref(), Some("decimal-list"), "the pasted definition is imported intact");
    }

    #[test]
    #[allow(unused_imports)]
    fn style_scan_collects_the_old_style_of_a_retained_format_revision() {
        // #10131 review 4903013912: Reject All can restore an old style that the destination
        // does not have, so the old style's dependencies must be imported with the current one.
        use wordcraft_doc::props::PropChange;
        let mut p = Paragraph::default();
        p.props.style = Some("Heading2".into());
        p.props.fmt_change = PropChange::boxed(0, ParaProps { style: Some("Old".into()), ..Default::default() });
        let mut block = wordcraft_doc::para_block(p);
        let mut used = Vec::new();
        let mut numbered = false;
        super::scan_para_styles(Arc::make_mut(&mut block), &mut used, &mut numbered);
        assert!(used.iter().any(|id| id == "Heading2"));
        assert!(used.iter().any(|id| id == "Old"), "the old style must be adopted too");
    }

    #[test]
    fn paste_special_formatted_adopts_a_missing_empty_heading_style() {
        // #10131 review 6318661150 (outside diff): the formatted arm used to take the raw
        // clipboard fragment, so a custom style missing in the destination made structural
        // heading detection fail and the empty heading silently disappear.
        let mut source = Document::from_text("Custom heading\nnext");
        Arc::make_mut(&mut source.styles).upsert(wordcraft_doc::Style {
            id: "MyHeading".into(), name: "MyHeading".into(), kind: StyleKind::Paragraph,
            based_on: Some("Heading2".into()), ..Default::default()
        });
        source.para_mut(StoryRef::Body, &wordcraft_doc::Path::top(0)).unwrap().props.style = Some("MyHeading".into());
        let frag = source.copy_range(&Pos::body(0, 0), &Pos::body(1, 0));
        let mut s = Session::new(Document::from_text("target"));
        s.clipboard = Some(frag);
        s.clipboard_styles = Some(source.styles.clone());
        s.clipboard_numbering = Some(source.numbering.clone());
        s.sel = Selection::caret(Pos::body(0, 3));
        s.run("edit.pasteSpecial", &json!({"as": "formatted"})).unwrap();
        let styles: Vec<Option<String>> = s.doc.para_paths(StoryRef::Body).into_iter()
            .map(|p| s.doc.para(StoryRef::Body, &p).and_then(|x| x.props.style.clone())).collect();
        assert!(styles.iter().any(|x| x.as_deref() == Some("MyHeading")), "the empty custom heading must be inserted: {styles:?}");
        assert!(s.doc.styles.get("MyHeading").is_some(), "Paste Special must adopt the missing style definition, not just its id");
    }

    /// #10131 review 6318723012: Merge Formatting adopts the destination's heading style, so a
    /// copied boundary flag must not push it onto the structural heading path and split "left"
    /// from "right".
    #[test]
    fn paste_merge_keeps_an_inline_edit_when_the_destination_is_a_heading() {
        let src = Document::from_text("Body");
        let frag = src.copy_range(&Pos::body(0, 0), &Pos::body(0, 4));
        assert!(frag.includes_paragraph_boundary);

        let mut dest = Document::from_text("leftright");
        dest.para_mut(StoryRef::Body, &wordcraft_doc::Path::top(0)).unwrap().props.style = Some("Heading2".into());
        let mut s = Session::new(dest);
        s.clipboard = Some(frag);
        s.clipboard_styles = Some(src.styles.clone());
        s.clipboard_numbering = Some(src.numbering.clone());
        s.sel = Selection::caret(Pos::body(0, 4));
        s.run("edit.pasteMerge", &json!({})).unwrap();

        let text: Vec<String> = s.doc.para_paths(StoryRef::Body).into_iter()
            .filter_map(|p| s.doc.para(StoryRef::Body, &p).map(|x| x.text.clone())).collect();
        assert_eq!(text, ["leftBodyright"], "Merge Formatting must stay inline");
    }


    #[test]
    fn two_identical_source_lists_keep_distinct_identities() {
        let mut doc = Document::from_text("One\nTwo");
        Arc::make_mut(&mut doc.numbering).abstracts.push(AbstractNum { id: 1, ..Default::default() });
        Arc::make_mut(&mut doc.numbering).abstracts.push(AbstractNum { id: 2, ..Default::default() });
        Arc::make_mut(&mut doc.numbering).nums.push(Num { id: 1, abstract_id: 1, ..Default::default() });
        Arc::make_mut(&mut doc.numbering).nums.push(Num { id: 2, abstract_id: 2, ..Default::default() });
        let source = doc.numbering.clone();
        let mut s = Session::new(Document::from_text("dest"));
        // An unrelated edit makes the snapshot a different Arc; both source lists must still
        // import as two independent lists even though their definitions are identical.
        let map = import_numbering(&mut s, &source);
        let first = map.get(&1).copied().unwrap();
        let second = map.get(&2).copied().unwrap();
        assert_ne!(first, second, "{map:?}");
        let dest_first = s.doc.numbering.nums.iter().find(|n| n.id == first).unwrap().abstract_id;
        let dest_second = s.doc.numbering.nums.iter().find(|n| n.id == second).unwrap().abstract_id;
        assert_ne!(dest_first, dest_second, "Counters must not continue the first pasted list");
    }

    #[test]
    fn identical_source_lists_reuse_each_matching_destination_list_once() {
        // eliets2 review `paste.rs:480`: when the destination already holds two identical lists,
        // a non-consuming `find` collapses both source lists onto the first destination id.
        let mut source = Document::from_text("One\nTwo");
        for id in [1, 2] {
            Arc::make_mut(&mut source.numbering).abstracts.push(AbstractNum { id, ..Default::default() });
            Arc::make_mut(&mut source.numbering).nums.push(Num { id, abstract_id: id, ..Default::default() });
        }
        let src = source.numbering.clone();
        let mut dest = Document::from_text("dest");
        for id in [10, 20] {
            Arc::make_mut(&mut dest.numbering).abstracts.push(AbstractNum { id, ..Default::default() });
            Arc::make_mut(&mut dest.numbering).nums.push(Num { id, abstract_id: id, ..Default::default() });
        }
        let mut s = Session::new(dest);
        let map = import_numbering(&mut s, &src);
        let first = map.get(&1).copied().unwrap();
        let second = map.get(&2).copied().unwrap();
        assert_ne!(first, second, "{map:?}");
        let mut mapped = [first, second];
        mapped.sort_unstable();
        assert_eq!(mapped, [10, 20], "both existing destination lists must be consumed once");
        assert_eq!(s.doc.numbering.nums.len(), 2, "no new list was imported");
    }

    #[test]
    fn destination_num_zero_is_never_a_reuse_candidate() {
        // #10131 review 4904552768: num 0 means "no list" to layout, so even an equivalent
        // destination num 0 must not capture a valid positive source num.
        let mut source = Document::from_text("");
        Arc::make_mut(&mut source.numbering).abstracts.push(AbstractNum { id: 1, ..Default::default() });
        Arc::make_mut(&mut source.numbering).nums.push(Num { id: 1, abstract_id: 1, ..Default::default() });
        let snapshot = source.numbering.clone();
        let mut dest = Document::from_text("");
        Arc::make_mut(&mut dest.numbering).abstracts.push(AbstractNum { id: 1, ..Default::default() });
        Arc::make_mut(&mut dest.numbering).nums.push(Num { id: 1, abstract_id: 1, level_overrides: vec![(1, Level::default())], ..Default::default() });
        Arc::make_mut(&mut dest.numbering).nums.push(Num { id: 0, abstract_id: 1, ..Default::default() });
        let mut s = Session::new(dest);
        let map = import_numbering(&mut s, &snapshot);
        assert_ne!(map.get(&1).copied(), Some(0), "num 0 is not a list: {map:?}");
    }

    #[test]
    fn a_num_with_a_missing_abstract_maps_to_zero_not_abstract_zero() {
        // #10131 review 4904552762: a native num 1 pointing at absent abstract 5 must map to
        // num 0 (no list), not be backed by a coincidental abstract 0 definition.
        let mut source = Document::from_text("");
        Arc::make_mut(&mut source.numbering).nums.push(Num { id: 1, abstract_id: 5, ..Default::default() });
        let snapshot = source.numbering.clone();
        let mut dest = Document::from_text("");
        Arc::make_mut(&mut dest.numbering).abstracts.push(AbstractNum { id: 0, nsid: Some("bullet".into()), ..Default::default() });
        Arc::make_mut(&mut dest.numbering).nums.push(Num { id: 10, abstract_id: 0, ..Default::default() });
        let mut s = Session::new(dest);
        let map = import_numbering(&mut s, &snapshot);
        assert_eq!(map.get(&1).copied(), Some(0), "a dangling abstract reference disables the list: {map:?}");
    }

    #[test]
    fn repeated_paste_of_equivalent_lists_keeps_each_sources_mapping() {
        // #10131 review 4904552758: two equivalent source lists must not swap destinations on
        // the second paste. Source abstract 1 and 2 have the same definition; the destination
        // has an equivalent abstract 0. The first paste maps 1鈫? and 2鈫抋 new id; the second
        // paste must keep that mapping rather than reserving source 1 onto the id allocated for
        // source 2.
        let mut source = Document::from_text("");
        for id in [1, 2] {
            Arc::make_mut(&mut source.numbering).abstracts.push(AbstractNum {
                id, nsid: Some("same-list".into()), ..Default::default()
            });
            Arc::make_mut(&mut source.numbering).nums.push(Num {
                id, abstract_id: id, ..Default::default()
            });
        }
        let snapshot = source.numbering.clone();
        let mut dest = Document::from_text("");
        Arc::make_mut(&mut dest.numbering).abstracts.push(AbstractNum {
            id: 0, nsid: Some("same-list".into()), ..Default::default()
        });
        Arc::make_mut(&mut dest.numbering).nums.push(Num { id: 10, abstract_id: 0, ..Default::default() });
        let mut s = Session::new(dest);

        let first = import_numbering(&mut s, &snapshot);
        let second = import_numbering(&mut s, &snapshot);
        assert_eq!(first, second, "equivalent source lists must map consistently across pastes: {first:?} vs {second:?}");
        assert_ne!(first.get(&1), first.get(&2), "the two source lists stay independent");
    }

    #[test]
    fn numbering_import_cache_is_scoped_to_the_destination_document() {
        // #10131 review 4907331714: the cache survives a document switch. X's mapping for a
        // source snapshot must not be replayed into an equivalent Y, whose same-id list is the
        // right target. Repeats within X keep reusing the mapping.
        let mut source = Document::from_text("");
        Arc::make_mut(&mut source.numbering).abstracts.push(AbstractNum { id: 1, nsid: Some("list".into()), ..Default::default() });
        Arc::make_mut(&mut source.numbering).nums.push(Num { id: 1, abstract_id: 1, ..Default::default() });
        let snapshot = source.numbering.clone();

        let mut x = Document::from_text("");
        Arc::make_mut(&mut x.numbering).abstracts.push(AbstractNum { id: 10, nsid: Some("list".into()), ..Default::default() });
        Arc::make_mut(&mut x.numbering).nums.push(Num { id: 10, abstract_id: 10, ..Default::default() });
        let mut s = Session::new(x);
        let x_id = s.document_id();
        let in_x = import_numbering(&mut s, &snapshot);
        assert_eq!(in_x.get(&1).copied(), Some(10), "X has only its own equivalent list");
        assert_eq!(import_numbering(&mut s, &snapshot), in_x, "repeats in X reuse the map");

        // Y has the same two lists as the source: num 1 鈫?abstract 1 and an independent
        // equivalent num 10 鈫?abstract 10. Switching keeps the cache; the destination scope
        // must force a fresh selection that prefers Y's same-id list 1.
        let mut y = Document::from_text("");
        Arc::make_mut(&mut y.numbering).abstracts.push(AbstractNum { id: 1, nsid: Some("list".into()), ..Default::default() });
        Arc::make_mut(&mut y.numbering).abstracts.push(AbstractNum { id: 10, nsid: Some("list".into()), ..Default::default() });
        Arc::make_mut(&mut y.numbering).nums.push(Num { id: 1, abstract_id: 1, ..Default::default() });
        Arc::make_mut(&mut y.numbering).nums.push(Num { id: 10, abstract_id: 10, ..Default::default() });
        let y_id = s.add_document(y);
        s.switch_document(y_id).unwrap();
        assert_ne!(y_id, x_id, "a distinct destination document");

        let in_y = import_numbering(&mut s, &snapshot);
        let target_num = in_y.get(&1).copied().expect("source num 1 mapped in Y");
        let target = s.doc.numbering.nums.iter().find(|n| n.id == target_num).unwrap();
        assert_eq!(target.abstract_id, 1, "Y selects its same-id list, not X's list 10: {in_y:?}");
    }

    #[test]
    fn abstract_import_allocates_a_free_id_after_u32_max() {
        let mut source = Document::from_text("One");
        Arc::make_mut(&mut source.numbering).abstracts.push(AbstractNum {
            id: 1, nsid: Some("src-abs".into()), ..Default::default()
        });
        Arc::make_mut(&mut source.numbering).nums.push(Num { id: 1, abstract_id: 1, ..Default::default() });
        let mut dest = Document::from_text("dest");
        Arc::make_mut(&mut dest.numbering).abstracts.push(AbstractNum { id: u32::MAX, ..Default::default() });
        let mut s = Session::new(dest);

        let map = import_numbering(&mut s, &source.numbering);
        let imported = s.doc.numbering.abstracts.iter().find(|a| a.nsid.as_deref() == Some("src-abs")).unwrap();
        assert_ne!(imported.id, u32::MAX, "the occupied high abstract id must not be reused");
        assert_eq!(map.get(&1).copied(), Some(1));
    }

    #[test]
    fn paste_does_not_loop_when_the_highest_num_id_is_taken() {
        let mut source = Document::from_text("One");
        Arc::make_mut(&mut source.numbering).abstracts.push(AbstractNum {
            id: 1, nsid: Some("src-num".into()), ..Default::default()
        });
        Arc::make_mut(&mut source.numbering).nums.push(Num {
            id: 1, abstract_id: 1, start_overrides: vec![(0, 7)], ..Default::default()
        });
        let mut dest = Document::from_text("dest");
        Arc::make_mut(&mut dest.numbering).nums.push(Num { id: u32::MAX, abstract_id: 0, ..Default::default() });
        let mut s = Session::new(dest);

        let map = import_numbering(&mut s, &source.numbering);
        let id = map.get(&1).copied().unwrap();
        assert_ne!(id, u32::MAX, "{map:?}");
        assert!(s.doc.numbering.nums.iter().any(|n| n.id == id && n.start_overrides == vec![(0, 7)]));
    }

    #[test]
    fn repeated_cross_document_paste_reuses_a_list_with_start_overrides() {
        // #10131 review 4903972828: a source num with `start_overrides = [(0, 7)]` must reuse an
        // equivalent destination list. Comparing a default probe (no overrides) rejected it, so
        // each paste allocated a new id and Counters restarted the list at 7.
        let mut source = Document::from_text("One");
        Arc::make_mut(&mut source.numbering).abstracts.push(AbstractNum {
            id: 1, nsid: Some("override-list".into()), ..Default::default()
        });
        Arc::make_mut(&mut source.numbering).nums.push(Num {
            id: 1, abstract_id: 1, start_overrides: vec![(0, 7)], ..Default::default()
        });
        let snapshot = source.numbering.clone();

        // The destination already owns an equivalent list under a *different* num id, so the
        // reservation branch cannot match by id and the content-based reuse branch must run.
        let mut dest = Document::from_text("dest");
        Arc::make_mut(&mut dest.numbering).abstracts.push(AbstractNum {
            id: 9, nsid: Some("override-list".into()), ..Default::default()
        });
        Arc::make_mut(&mut dest.numbering).nums.push(Num {
            id: 4, abstract_id: 9, start_overrides: vec![(0, 7)], ..Default::default()
        });
        let mut s = Session::new(dest);
        let first = import_numbering(&mut s, &snapshot).get(&1).copied().unwrap();
        assert_eq!(first, 4, "the reuse branch must bind the equivalent list (num 4), not allocate a new id");
        let second = import_numbering(&mut s, &snapshot).get(&1).copied().unwrap();
        assert_eq!(second, first, "the equivalent list must be reused across pastes");
        assert_eq!(s.doc.numbering.nums.iter().filter(|n| n.start_overrides == vec![(0, 7)]).count(), 1,
            "only one start-override list exists");
    }

    #[test]
    fn missing_styles_in_a_chain_reach_upsert() {
        let mut doc = Document::from_text("One");
        {
            let styles = Arc::make_mut(&mut doc.styles);
            styles.upsert(wordcraft_doc::Style {
                id: "Derived".into(), name: "Derived".into(), kind: StyleKind::Paragraph,
                based_on: Some("Base".into()), ..Default::default()
            });
            styles.upsert(wordcraft_doc::Style {
                id: "Base".into(), name: "Base".into(), kind: StyleKind::Paragraph, ..Default::default()
            });
        }
        let source = doc.styles.clone();
        let mut s = Session::new(Document::from_text("dest"));
        assert!(s.doc.styles.get("Derived").is_none());
        assert!(s.doc.styles.get("Base").is_none());

        let mut visited = HashSet::new();
        import_style_chain(&mut s, &source, "Derived", &BTreeMap::new(), &mut visited, &BTreeMap::new(), false);
        assert!(s.doc.styles.get("Derived").is_some(), "the expanded entry must not be skipped by visited");
        assert!(s.doc.styles.get("Base").is_some(), "dependencies still arrive first");
    }

    #[test]
    fn a_shared_numbering_map_does_not_zero_existing_list_references() {
        let mut num = Some(NumRef { num: 1, level: 0 });
        remap_num(&mut num, &BTreeMap::new(), false);
        assert_eq!(num.map(|n| n.num), Some(1), "no import means no renumbering");

        let mut para = ParaProps { numbering: Some(NumRef { num: 1, level: 0 }), ..Default::default() };
        remap_para_props(&mut para, &BTreeMap::new(), false);
        assert_eq!(para.numbering.map(|n| n.num), Some(1));
    }

    /// #10131 review 4903013903: a heading+table paste at the end of the final paragraph
    /// creates its own caret paragraph; that new mark is inserted, while an already existing
    /// paragraph after the table must stay untouched.
    #[test]
    fn structural_heading_table_paste_tracks_only_a_new_caret_paragraph() {
        use wordcraft_doc::{Block, table::Table};
        let mut src = Document::from_text("Heading\nnext");
        src.para_mut(StoryRef::Body, &wordcraft_doc::Path::top(0)).unwrap().props.style = Some("Heading2".into());
        src.body.insert(1, Arc::new(Block::Table(Table::new(1, 1, 100.0))));
        let frag = src.copy_range(&Pos::body(0, 0), &Pos::body(2, 0));
        assert!(frag.includes_paragraph_boundary && frag.trailing_endpoint_is_placeholder);

        let mut dest = Document::from_text("target");
        dest.settings.track_changes = true;
        let mut s = Session::new(dest);
        s.sel = Selection::caret(Pos::body(0, 6));
        insert_as_is(&mut s, frag).unwrap();
        let last = s.doc.body.last().unwrap().as_para().unwrap();
        assert!(last.is_empty() && last.mark.ins.is_some(), "the new caret paragraph after the table must be tracked");

        let mut dest2 = Document::from_text("target\nnext");
        dest2.settings.track_changes = true;
        let mut s2 = Session::new(dest2);
        s2.sel = Selection::caret(Pos::body(0, 6));
        let frag2 = src.copy_range(&Pos::body(0, 0), &Pos::body(2, 0));
        insert_as_is(&mut s2, frag2).unwrap();
        let last2 = s2.doc.body.last().unwrap().as_para().unwrap();
        assert_eq!(last2.text, "next", "the original following paragraph survives");
        assert!(last2.mark.ins.is_none(), "an existing paragraph after the table must not be marked as inserted");
    }

    /// #10131 review 4903216259: a paste into the middle of a paragraph splits it; the right
    /// half carries the destination's original mark and must stay untracked.
    #[test]
    fn structural_heading_table_paste_in_the_middle_keeps_the_original_mark_untracked() {
        use wordcraft_doc::{Block, table::Table};
        let mut src = Document::from_text("Heading\nnext");
        src.para_mut(StoryRef::Body, &wordcraft_doc::Path::top(0)).unwrap().props.style = Some("Heading2".into());
        src.body.insert(1, Arc::new(Block::Table(Table::new(1, 1, 100.0))));
        let frag = src.copy_range(&Pos::body(0, 0), &Pos::body(2, 0));

        let mut dest = Document::from_text("target");
        dest.settings.track_changes = true;
        let mut s = Session::new(dest);
        s.sel = Selection::caret(Pos::body(0, 3));
        insert_as_is(&mut s, frag).unwrap();

        let tail = s.doc.body.last().unwrap().as_para().unwrap();
        assert_eq!(tail.text, "get", "the split right half survives the paste");
        assert!(tail.mark.ins.is_none(), "the split right half keeps the original, untracked mark");
        let pasted = s.doc.body[1].as_para().unwrap();
        assert_eq!(pasted.text, "Heading");
        assert!(pasted.mark.ins.is_some(), "the inserted heading's mark must still be tracked");
    }


    #[test]
    fn empty_numbering_import_disables_unresolved_list_references() {
        // #10131 review 4918756173: a source with no numbering table but a positive `num`
        // reference must not bind the pasted heading to an unrelated destination list.
        let mut source = Document::from_text("Heading\nnext");
        source.para_mut(StoryRef::Body, &wordcraft_doc::Path::top(0)).unwrap().props.numbering =
            Some(NumRef { num: 1, level: 0 });
        let frag = source.copy_range(&Pos::body(0, 0), &Pos::body(1, 0));

        // The destination owns a valid list 1; the unresolved reference must be disabled to 0.
        let mut dest = Document::from_text("target");
        Arc::make_mut(&mut dest.numbering).abstracts.push(wordcraft_doc::numbering::AbstractNum { id: 1, ..Default::default() });
        Arc::make_mut(&mut dest.numbering).nums.push(wordcraft_doc::numbering::Num { id: 1, abstract_id: 1, ..Default::default() });
        let mut s = Session::new(dest);
        s.clipboard = Some(frag);
        s.clipboard_styles = Some(source.styles.clone());
        s.clipboard_numbering = Some(source.numbering.clone());
        s.clipboard_revisions = Some(Arc::new(source.revisions.clone()));
        s.sel = Selection::caret(Pos::body(0, 3));
        s.run("edit.pasteSpecial", &json!({"as": "formatted"})).unwrap();

        let rebound = s.doc.para_paths(StoryRef::Body).into_iter().any(|path| {
            s.doc.para(StoryRef::Body, &path)
                .and_then(|p| p.props.numbering)
                .is_some_and(|n| n.num == 1)
        });
        assert!(!rebound,
            "an unresolved reference from an empty import must not bind to the destination list 1");
    }

    #[test]
    fn accept_all_then_paste_remaps_revisions_even_with_shared_snapshots() {
        // #10131 review 4918756167: shared style/numbering pointers do not mean the revision
        // tables agree. A copied tracked run pasted into a document whose index 0 is another
        // author must resolve to the source author despite equal styles/numbering snapshots.
        let mut source = Document::from_text("tracked");
        source.revisions.push(Revision::new(RevisionKind::Insert, "Alice", "2026-01-01T00:00:00Z"));
        source.format_range(&Pos::body(0, 0), &Pos::body(0, 7), &|c| c.ins = Some(0)).unwrap();
        let frag = source.copy_range(&Pos::body(0, 0), &Pos::body(0, 7));
        let styles = source.styles.clone();
        let numbering = source.numbering.clone();
        // Simulate Accept All in the source: the live revision table is cleared, but the copy
        // snapshot still holds Alice's record.
        let clone_revisions = Arc::new(source.revisions.clone());

        let mut dest = Document::from_text("target");
        dest.revisions.push(Revision::new(RevisionKind::Insert, "Bob", "2026-02-02T00:00:00Z"));
        // Genuinely share the style/numbering Arc with the source snapshot, so the old
        // definition-only shortcut would skip revision handling. Only the revision tables differ.
        dest.styles = styles.clone();
        dest.numbering = numbering.clone();
        let mut s = Session::new(dest);
        s.clipboard = Some(frag);
        s.clipboard_styles = Some(styles);
        s.clipboard_numbering = Some(numbering);
        s.clipboard_revisions = Some(clone_revisions);
        s.sel = Selection::caret(Pos::body(0, 3));
        s.run("edit.pasteSpecial", &json!({"as": "formatted"})).unwrap();

        let ins = s.doc.para_paths(StoryRef::Body).into_iter()
            .flat_map(|path| s.doc.para(StoryRef::Body, &path).unwrap().runs.iter())
            .find_map(|r| r.props.ins)
            .expect("the pasted run keeps its ins index");
        assert_eq!(s.doc.revisions[ins as usize].author, "Alice",
            "revision identity must override the shared snapshot shortcut");
    }
}
