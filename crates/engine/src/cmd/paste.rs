//! Paste Special: paste the clipboard in a chosen format (formatted, RTF, HTML, picture,
//! unformatted), and the formatted content Paste and Merge Formatting take from other programs.
//!
//! The clipboard can hold several representations of the same content. WordCraft's own copy keeps
//! a rich fragment; the system clipboard gives text, and callers (agents, the CLI, a front end
//! with a richer clipboard) may pass `html`, `rtf` or a `picture` too. Text that is itself RTF or
//! HTML source can also be pasted as that format. Paste keeps the source formatting of another
//! program's HTML or RTF; Merge Formatting keeps only its emphasis (#687).
//! Plain text has no formatting to keep, so Paste inserts it as Keep Text Only does.

use std::borrow::Cow;
use std::sync::Arc;

use serde_json::{Value, json};
use wordcraft_doc::edit::Fragment;
use wordcraft_doc::para::OBJ;
use wordcraft_doc::resolve::ResolvedChar;
use wordcraft_doc::styles::{StyleKind, StyleSheet};
use wordcraft_doc::{Block, CharProps, Document, InlineObject, Paragraph, Pos};
use wordcraft_layout::fields::FieldCtx;

use super::sel_result;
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
        "formatted" => copied_fragment(s, s.clipboard.as_ref().ok_or_else(|| CmdError::Failed("the clipboard is empty".into()))?)?,
        "html" => {
            // Without an HTML flavour `src` is the text itself, which says nothing about its line feeds.
            let text = p::str(v, "html").and(p::str(v, "text"));
            let doc = import_html(&src, text, s.remote_images).map_err(|e| CmdError::Failed(format!("bad HTML: {e}")))?;
            adopt(s, doc)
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
/// `text` is the plain text of the same copy: it tells the line breaks of the page from the line
/// feeds of its source when the HTML came without the page's `white-space` (#6193).
/// `remote_images` lets `http://` and `https://` pictures in it be fetched ([`Session::remote_images`]);
/// without it they stay as their alt text, and WASM builds never fetch.
fn import_html(html: &str, text: Option<&str>, remote_images: bool) -> Result<Document, String> {
    let fragment = wordcraft_formats::html::keep_text_breaks(html_fragment(html), text.unwrap_or_default());
    #[cfg(not(target_arch = "wasm32"))]
    let mut doc = if remote_images {
        let images = RemoteImages::new(source_url(html));
        wordcraft_formats::html::import_with(&fragment, &|src| images.load(src))?
    } else {
        wordcraft_formats::html::import(&fragment)?
    };
    #[cfg(target_arch = "wasm32")]
    let mut doc = {
        let _ = remote_images;
        wordcraft_formats::html::import(&fragment)?
    };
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

/// `SourceURL:` from a Windows "HTML Format" (CF_HTML) clipboard header, if present.
#[cfg(not(target_arch = "wasm32"))]
fn source_url(html: &str) -> Option<&str> {
    if !html.starts_with("Version:") {
        return None;
    }
    let header_end = html.find('<').unwrap_or(html.len());
    let header = html.get(..header_end)?;
    let at = header.find("SourceURL:")?.checked_add("SourceURL:".len())?;
    let url = header.get(at..)?.split(['\r', '\n']).next()?.trim();
    (!url.is_empty()).then_some(url)
}

/// Longest image URL a paste resolves or fetches, bytes. Longer `<img src>` values, and relative
/// ones under a longer base, are skipped, so each reference costs work bounded by this and not by
/// the clipboard's `SourceURL` (#3292).
#[cfg(not(target_arch = "wasm32"))]
const MAX_URL: usize = 16 << 10;

/// Whether `s` starts with the ASCII `prefix`, ignoring case, without copying `s`.
#[cfg(not(target_arch = "wasm32"))]
fn starts_with_ci(s: &str, prefix: &str) -> bool {
    s.as_bytes().get(..prefix.len()).is_some_and(|head| head.eq_ignore_ascii_case(prefix.as_bytes()))
}

/// A paste's base URL (e.g. CF_HTML `SourceURL`), parsed once per paste.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Default)]
struct BaseUrl {
    /// Whether the base is `http://`, so protocol-relative references keep plain HTTP.
    http: bool,
    /// `scheme://authority`, `path?query` (`/` when absent), the length of its path, and of its
    /// directory (through the last `/`). `None` unless the base is HTTP(S) and at most [`MAX_URL`].
    parts: Option<(String, String, usize, usize)>,
}

#[cfg(not(target_arch = "wasm32"))]
impl BaseUrl {
    fn parse(base: Option<&str>) -> Self {
        let Some(base) = base.map(str::trim) else { return Self::default() };
        let http = starts_with_ci(base, "http://");
        if (!http && !starts_with_ci(base, "https://")) || base.len() > MAX_URL {
            return Self { http, parts: None };
        }
        let parts = base.find("://").map(|i| i + 3).and_then(|scheme_end| {
            let after_scheme = base.get(scheme_end..)?;
            // The authority ends at the first `/`, `?` or `#`; a pathless base gets path `/`.
            let end = after_scheme.find(['/', '?', '#']).unwrap_or(after_scheme.len());
            let authority = &base[..scheme_end + end];
            let rest = after_scheme[end..].split('#').next().unwrap_or("");
            let path_and_query = if rest.starts_with('/') { rest.to_string() } else { format!("/{rest}") };
            let path = path_and_query.split('?').next().unwrap_or("/");
            let dir = path.rfind('/').map_or(0, |i| i + 1);
            Some((authority.to_string(), path_and_query.clone(), path.len(), dir))
        });
        Self { http, parts }
    }
}

/// Resolve an HTML `<img src>` to an `http://` or `https://` URL, using `base` for relative or
/// protocol-relative references. Non-HTTP schemes (`data:`, `file:`, etc.) and URLs longer than
/// [`MAX_URL`] return `None`.
#[cfg(not(target_arch = "wasm32"))]
fn resolve_remote_url(src: &str, base: &BaseUrl) -> Option<String> {
    let src = src.trim();
    if src.is_empty() || src.len() > MAX_URL {
        return None;
    }
    if starts_with_ci(src, "http://") || starts_with_ci(src, "https://") {
        return Some(src.to_string());
    }
    if src.starts_with("//") {
        let scheme = if base.http { "http:" } else { "https:" };
        if scheme.len() + src.len() > MAX_URL {
            return None;
        }
        return Some(format!("{scheme}{src}"));
    }
    // Reject any other explicit scheme (`data:`, `file:`, `javascript:`, ...).
    let before_delim = src.split(['/', '?', '#']).next().unwrap_or("");
    if before_delim.contains(':') {
        return None;
    }
    let (authority, path_and_query, path_len, dir_len) = base.parts.as_ref()?;
    let middle = match src.as_bytes()[0] {
        b'/' => "",
        b'#' => path_and_query.as_str(),
        b'?' => &path_and_query[..*path_len],
        _ if *dir_len == 0 => "/",
        _ => &path_and_query[..*dir_len],
    };
    if authority.len() + middle.len() + src.len() > MAX_URL {
        return None;
    }
    Some(format!("{authority}{middle}{src}"))
}

/// Bounded HTTP/HTTPS image fetcher for pasted HTML fragments (#3292).
#[cfg(not(target_arch = "wasm32"))]
struct RemoteImages {
    agent: ureq::Agent,
    base: BaseUrl,
    started: std::time::Instant,
    left: std::cell::Cell<u64>,
    fetches: std::cell::Cell<usize>,
    cache: std::cell::RefCell<std::collections::HashMap<String, Option<Arc<Vec<u8>>>>>,
}

#[cfg(not(target_arch = "wasm32"))]
impl RemoteImages {
    const MAX_FILE: u64 = 32 << 20;
    const BUDGET: u64 = 128 << 20;
    const MAX_IMAGES: usize = 64;
    /// How long a lookup, a connection, the response headers or any one read may stall.
    const TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);
    /// The longest a response body may take once its headers are in: a ceiling for a server that
    /// trickles bytes, not the bound for a big picture on a slow line.
    const BODY_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(60);
    const TOTAL_DEADLINE: std::time::Duration = std::time::Duration::from_secs(10);

    fn new(base: Option<&str>) -> Self {
        // No whole-request timeout: it would also cover the body, so a large picture that is
        // still arriving would be dropped. Stalls are bounded phase by phase instead.
        let config = ureq::Agent::config_builder()
            .timeout_resolve(Some(Self::TIMEOUT))
            .timeout_connect(Some(Self::TIMEOUT))
            .timeout_send_request(Some(Self::TIMEOUT))
            .timeout_recv_response(Some(Self::TIMEOUT))
            .timeout_per_read(Some(Self::TIMEOUT))
            .timeout_recv_body(Some(Self::BODY_TIMEOUT))
            .max_redirects(5)
            .http_status_as_error(false)
            .build();
        Self {
            agent: config.into(),
            base: BaseUrl::parse(base),
            started: std::time::Instant::now(),
            left: std::cell::Cell::new(Self::BUDGET),
            fetches: std::cell::Cell::new(0),
            cache: Default::default(),
        }
    }

    fn charge(&self, n: usize) -> Option<()> {
        let left = self.left.get().checked_sub(n as u64);
        self.left.set(left.unwrap_or(0));
        left.map(|_| ())
    }

    /// The picture at `src`. The cache is keyed by the trimmed `src` (the base is fixed for the
    /// paste) and by the resolved URL, so a repeated reference is answered without resolving it again, even after the
    /// deadline or the fetch limit; a new reference after either is skipped before resolution.
    fn load(&self, src: &str) -> Option<Arc<Vec<u8>>> {
        let src = src.trim();
        if let Some(cached) = self.cache.borrow().get(src) {
            let data = cached.as_ref()?.clone();
            self.charge(data.len())?;
            return Some(data);
        }
        if self.fetches.get() >= Self::MAX_IMAGES || self.started.elapsed() >= Self::TOTAL_DEADLINE {
            return None;
        }
        let url = resolve_remote_url(src, &self.base)?;
        // Equivalent relative and absolute references share one fetch slot.
        let by_url = self.cache.borrow().get(&url).cloned();
        if let Some(cached) = by_url {
            self.cache.borrow_mut().insert(src.to_string(), cached.clone());
            let data = cached?;
            self.charge(data.len())?;
            return Some(data);
        }
        self.fetches.set(self.fetches.get() + 1);
        let data = self.fetch(&url).map(Arc::new);
        let mut cache = self.cache.borrow_mut();
        cache.insert(url, data.clone());
        cache.insert(src.to_string(), data.clone());
        data
    }

    fn fetch(&self, url: &str) -> Option<Vec<u8>> {
        let limit = Self::MAX_FILE.min(self.left.get());
        if limit == 0 {
            return None;
        }
        let mut resp = self.agent.get(url).call().ok()?;
        if !resp.status().is_success() {
            return None;
        }
        let bytes = resp.body_mut().with_config().limit(limit.saturating_add(1)).read_to_vec().ok()?;
        if bytes.len() as u64 > limit {
            return None;
        }
        self.charge(bytes.len())?;
        Some(bytes)
    }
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
    rich_document(v, s.remote_images).map(|doc| adopt(s, doc))
}

fn rich_document(v: &Value, remote_images: bool) -> Option<Document> {
    let fits = |k: &str| p::str(v, k).filter(|t| !t.trim().is_empty() && t.len() <= MAX_PASTE_BYTES);
    let text = p::str(v, "text").filter(|t| t.len() <= MAX_PASTE_BYTES);
    let doc = fits("html").and_then(|html| import_html(html, text, remote_images).ok());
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
    let (pasted, _) = clipboard_content(s, v)?;
    // Formatting Backspace carried over is for typing, not for what is pasted (#6518). An empty
    // clipboard pastes nothing, so it stays.
    s.forget_carried();
    Ok(pasted)
}

fn copied_fragment(s: &Session, source: &Fragment) -> Result<Fragment, CmdError> {
    let mut fragment = source.clone();
    s.remap_pasted_radio_forms(&mut fragment)?;
    Ok(fragment)
}

fn clipboard_content(s: &mut Session, v: &Value) -> Result<(Pasted, Arc<StyleSheet>), CmdError> {
    if matches_session_clipboard(s, v)
        && let Some(f) = &s.clipboard
    {
        let styles = s.clipboard_styles.as_ref().unwrap_or(&s.doc.styles).clone();
        return Ok((Pasted::Fragment(copied_fragment(s, f)?), styles));
    }
    if let Some(doc) = rich_document(v, s.remote_images) {
        let styles = doc.styles.clone();
        return Ok((Pasted::Fragment(adopt(s, doc)), styles));
    }
    let text = p::str(v, "text").map(|t| t.replace("\r\n", "\n"));
    match text {
        Some(t) if !t.is_empty() => Ok((Pasted::Text(t), s.doc.styles.clone())),
        _ => Err(CmdError::ClipboardEmpty),
    }
}

/// [`paste_content`] as a fragment. Text becomes paragraphs with no formatting of their own.
pub fn paste_fragment(s: &mut Session, v: &Value) -> Result<Fragment, CmdError> {
    Ok(paste_content(s, v)?.into_fragment())
}

pub(super) fn merge_fragment(s: &mut Session, v: &Value) -> Result<Fragment, CmdError> {
    let (pasted, source_styles) = clipboard_content(s, v)?;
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
    let (filename, filepath) = s.resolved_filenames();
    let fields = FieldCtx {
        title: s.doc.core.title.as_str().into(),
        author: s.doc.core.creator.as_str().into(),
        filename: filename.into(),
        filepath: filepath.into(),
        ..Default::default()
    };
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
                let (bold, italic) = shown_emphasis(text, run_objects, &e, &source_para, &fields);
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

/// Which of the run's own bold and italic its source text and inline objects show.
/// Paragraph properties can choose the complex-script channel or provide its own toggle,
/// which prevents borrowing Latin. `fields` gives the document's title, author and file name.
fn shown_emphasis(text: &str, objects: &[InlineObject], run: &CharProps, para: &CharProps, fields: &FieldCtx) -> (bool, bool) {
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
    let field_text: String = objects.iter().filter_map(|o| drawn_text(o, fields)).collect();
    for ch in text.chars().chain(field_text.chars()).filter(|c| wordcraft_layout::para::draws_something(*c)) {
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

/// The text an inline object draws in the run's font, as far as the fragment can know it: a
/// field's stored result, or one digit standing for a mark or a number that layout generates (a
/// note reference's mark, PAGE, an EQ result), which the fragment cannot reproduce but which
/// shows the run's emphasis. Other fields draw what layout shows for them with the document's
/// properties in `fields` (TITLE, AUTHOR and FILENAME with no stored result show the document's
/// title, author and file name); ASK and SET draw nothing. Fields shown as their code and legacy
/// form fields are left out: the fragment cannot reproduce how they are displayed.
fn drawn_text<'a>(object: &'a InlineObject, fields: &FieldCtx) -> Option<Cow<'a, str>> {
    match object {
        InlineObject::NoteRef { custom, .. } => Some(Cow::Borrowed(if custom.is_empty() { "1" } else { custom })),
        InlineObject::Field { instr, result, code: false, form, .. } if form.is_empty() => {
            match wordcraft_layout::fields::field_name(instr).as_str() {
                "STYLEREF" if !result.is_empty() => Some(Cow::Borrowed(result.as_str())),
                "PAGE" | "NUMPAGES" | "SECTION" | "SECTIONPAGES" | "PAGEREF" | "STYLEREF" | "EQ" => Some(Cow::Borrowed("1")),
                _ => Some(wordcraft_layout::fields::field_text(instr, result, fields).0).filter(|t| !t.is_empty()).map(Cow::Owned),
            }
        }
        _ => None,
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
fn insert_fragment(s: &mut Session, frag: Fragment, spaced: bool) -> Result<(), CmdError> {
    // Repaired once the new content is in, not by the deletion: a copy of a linked text box
    // pasted over that box takes its place in the chain (#11477).
    let before = super::anchored_text_boxes_before_delete(s);
    replace_with_fragment(s, frag, spaced)?;
    if let Some(before) = before {
        super::repair_deleted_text_boxes(s, &before);
    }
    Ok(())
}

/// [`insert_fragment`], leaving the chains of the linked text boxes it removes to its caller.
fn replace_with_fragment(s: &mut Session, mut frag: Fragment, spaced: bool) -> Result<(), CmdError> {
    // The pasted text keeps its own formatting; what Backspace carried over is not for after it (#6518).
    s.forget_carried();
    super::controls::prepare_edit(s)?;
    let space = spaced && wants_space(s, first_char(&frag));
    let mut at = super::delete_selection_effect(s)?.at;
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
    let end = if frag.source == Some(s.document_id()) { s.doc.insert_fragment_linked(&at, &frag)? } else { s.doc.insert_fragment(&at, &frag)? };
    // The first of several pasted paragraphs brings its paragraph mark and formatting.
    if frag.blocks.len() > 1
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
    if track && let Some(before) = before_props {
        crate::cmd::fmt_revisions::record_para_props(s, at.story, &at.path, &before)?;
    }
    // The paragraph marks the paste added are inserted too, so rejecting it joins the
    // paragraphs again. The last paragraph ends with the original mark and keeps it.
    if let Some(r) = rid
        && at.story == end.story
        && at.path.parent() == end.path.parent()
    {
        for i in at.path.last()..end.path.last() {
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
/// (#7724). Only when the family has a lighter regular face (#10993) and with those flags draws
/// in the very face the name picked.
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
    // The face Bold off would draw in (#10993; the italic one for a bold italic name, #11449).
    let unbolded = wordcraft_fonts::word::resolve(&family, false, italic).face;
    if unbolded.weight >= 600.0 {
        return;
    }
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

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;

    #[test]
    fn image_urls_resolve_against_an_ordinary_base_but_not_an_oversized_one() {
        let base = BaseUrl::parse(Some(" http://example.com/a/post.html?x=1#top "));
        let r = |src| resolve_remote_url(src, &base);
        assert_eq!(r("pic.png").as_deref(), Some("http://example.com/a/pic.png"));
        assert_eq!(r("/pic.png").as_deref(), Some("http://example.com/pic.png"));
        assert_eq!(r("?y=2").as_deref(), Some("http://example.com/a/post.html?y=2"));
        assert_eq!(r("#f").as_deref(), Some("http://example.com/a/post.html?x=1#f"));
        assert_eq!(r("//cdn.example.com/p.png").as_deref(), Some("http://cdn.example.com/p.png"));
        assert_eq!(r("data:image/png;base64,AAAA"), None);

        // A pathless base's authority ends at its query or fragment, not at a later `/`.
        let query = BaseUrl::parse(Some("https://example.com?next=/a/b"));
        assert_eq!(resolve_remote_url("pic.png", &query).as_deref(), Some("https://example.com/pic.png"));
        assert_eq!(resolve_remote_url("#f", &query).as_deref(), Some("https://example.com/?next=/a/b#f"));
        let fragment = BaseUrl::parse(Some("https://example.com#/a/b"));
        assert_eq!(resolve_remote_url("pic.png", &fragment).as_deref(), Some("https://example.com/pic.png"));
        assert_eq!(resolve_remote_url("?y=2", &fragment).as_deref(), Some("https://example.com/?y=2"));

        // A clipboard `SourceURL` past the bound resolves no relative reference, so each one
        // costs no more than the bound, while absolute and protocol-relative ones still resolve.
        let huge = BaseUrl::parse(Some(&format!("http://example.com/{}/post.html", "d".repeat(MAX_URL))));
        assert_eq!(resolve_remote_url("pic.png", &huge), None);
        assert_eq!(resolve_remote_url("/pic.png", &huge), None);
        assert_eq!(resolve_remote_url("//cdn.example.com/p.png", &huge).as_deref(), Some("http://cdn.example.com/p.png"));
        assert!(resolve_remote_url("https://example.com/p.png", &huge).is_some());
        assert_eq!(resolve_remote_url(&format!("https://example.com/{}", "p".repeat(MAX_URL)), &huge), None);

        // A protocol-relative reference is bounded with its scheme: exactly `MAX_URL` resolves.
        let https = BaseUrl::parse(None);
        let fits = format!("//e.com/{}", "p".repeat(MAX_URL - "https://e.com/".len()));
        assert_eq!(resolve_remote_url(&fits, &https).map(|u| u.len()), Some(MAX_URL));
        assert_eq!(resolve_remote_url(&format!("{fits}p"), &https), None);
    }

    #[test]
    fn equivalent_relative_and_absolute_image_urls_share_one_fetch() {
        let images = RemoteImages::new(Some("http://example.com/a/post.html"));
        let pic = Arc::new(vec![1u8, 2, 3]);
        images.cache.borrow_mut().insert("http://example.com/a/pic.png".into(), Some(pic.clone()));
        assert_eq!(images.load("pic.png"), Some(pic.clone()));
        assert_eq!(images.load("/a/pic.png"), Some(pic.clone()));
        assert_eq!(images.fetches.get(), 0);
        assert_eq!(images.left.get(), RemoteImages::BUDGET - 6);
    }
}
