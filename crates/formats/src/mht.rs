//! MHT / MHTML (Single File Web Page) import via `craft-mime` and `craft-html`.

use std::sync::Arc;

use craft_html::{Lexer, Options, Token};
use craft_mime::{Body, Part};
use wordcraft_doc::{Document, SectionProps};

/// Picture bytes one page may load, counting every `img` that names a part.
const PICTURE_BUDGET: usize = 1 << 30;

/// Does `bytes` look like a MIME message (an `.mht` file)?
pub fn is_mht(bytes: &[u8]) -> bool {
    let head = String::from_utf8_lossy(bytes.get(..bytes.len().min(4096)).unwrap_or(bytes)).to_ascii_lowercase();
    head.starts_with("mime-version:") || head.starts_with("content-type: multipart/") || head.contains("\ncontent-type: multipart/related")
}

/// Import an MHT file.
pub fn import(bytes: &[u8]) -> Result<Document, String> {
    import_on(bytes, &SectionProps::default())
}

fn collect_leaves<'a>(part: &'a Part, out: &mut Vec<&'a Part>) {
    match &part.body {
        Body::Data(_) => out.push(part),
        Body::Parts(parts) => {
            for p in parts {
                collect_leaves(p, out);
            }
        }
    }
}

fn part_bytes(part: &Part) -> &[u8] {
    match &part.body {
        Body::Data(b) => b,
        Body::Parts(_) => &[],
    }
}

// Read metadata through the start of the body, stopping at the first body content.
fn html_base_href(html: &str) -> Option<String> {
    let options = Options { drop: &["script", "style", "title", "noscript"], raw_text: &["textarea", "xmp"], ..Options::default() };
    let mut templates = 0;
    for token in Lexer::with(html.trim_start_matches('\u{feff}'), options) {
        match token {
            Token::Start(tag) if tag.name == "template" => templates += 1,
            Token::End(name) if templates > 0 && name == "template" => templates -= 1,
            _ if templates > 0 => (),
            Token::Start(tag) if tag.name == "base" => {
                if let Some(href) = tag.attr("href") {
                    return Some(href);
                }
            }
            Token::Start(tag) if matches!(tag.name.as_str(), "html" | "head" | "body" | "meta" | "link") => (),
            Token::End(name) if name == "head" => (),
            Token::Text(text) if text.trim().is_empty() => (),
            _ => break,
        }
    }
    None
}

fn html_base_location(html: &str, mime_location: &str) -> Option<String> {
    let href = html_base_href(html)?;
    // HTML URL preprocessing removes internal ASCII tabs and line endings.
    let href = href.trim().replace(['\t', '\n', '\r'], "");
    if href.is_empty() {
        return None;
    }
    let parsed = match url::Url::parse(&href) {
        Ok(absolute) => absolute,
        Err(url::ParseError::RelativeUrlWithoutBase) => {
            // Content-Location may itself be relative or absent. Use a placeholder only for validation.
            let base = url::Url::parse(mime_location).or_else(|_| url::Url::parse("https://mhtml.invalid/")).ok()?;
            base.join(&href).ok()?
        }
        Err(_) => return None,
    };
    if matches!(parsed.scheme(), "javascript" | "data") {
        return None;
    }
    // Resolve for MIME lookup without using the parser's canonical spelling as the archive key.
    Some(craft_mime::resolve_location(mime_location, &href))
}

/// [`import`] onto `page`.
pub fn import_on(bytes: &[u8], page: &SectionProps) -> Result<Document, String> {
    let msg = craft_mime::parse(bytes, &craft_mime::Limits::DEFAULT);
    let mut leaves = Vec::new();
    collect_leaves(&msg.root, &mut leaves);
    let root = craft_mime::start_part(&msg.root)
        .or_else(|| leaves.iter().copied().find(|p| matches!(p.declared_media_type(), Some("text/html" | "application/xhtml+xml"))));
    let Some(root) = root else {
        let text = leaves.iter().copied().find(|p| p.declared_media_type().unwrap_or("text/plain") == "text/plain").map(part_bytes).unwrap_or(&[]);
        return Ok(crate::txt::import_on(text, page));
    };
    let html = crate::html::decode_as(part_bytes(root), root.content_type.get("charset"));
    let mime_location = root.content_location().unwrap_or("");
    let html_base = html_base_location(&html, mime_location);
    let base = html_base.as_deref().unwrap_or(mime_location);
    let resources = craft_mime::Resources::of(&msg.root);
    let left = std::cell::Cell::new(PICTURE_BUDGET);
    let loader = |src: &str| -> Option<Arc<Vec<u8>>> {
        let part = resources.find(src.trim(), base)?;
        let data = part_bytes(part);
        left.set(left.get().checked_sub(data.len())?);
        Some(Arc::new(data.to_vec()))
    };
    crate::html::import_on(&html, &loader, page)
}
