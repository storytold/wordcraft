//! MHT / MHTML (Single File Web Page) import via `craft-mime` and `craft-html`.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::sync::{Arc, Weak};

use craft_mime::{Body, Part};
use wordcraft_doc::{Document, SectionProps};

/// Picture bytes one page may load, counting every `img` that names a part.
const PICTURE_BUDGET: usize = 1 << 30;

/// Does `bytes` look like a MIME message (an `.mht` file)?
pub fn is_mht(bytes: &[u8]) -> bool {
    let head = bytes.get(..bytes.len().min(16_384)).unwrap_or(bytes);
    let (headers, _) = craft_mime::split_headers(head, false, &craft_mime::Limits::DEFAULT);
    headers.get("mime-version").is_some()
        || headers.get("content-type").is_some_and(|v| v.get(..10).is_some_and(|p| p.eq_ignore_ascii_case("multipart/")))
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

/// [`import`] onto `page`.
pub fn import_on(bytes: &[u8], page: &SectionProps) -> Result<Document, String> {
    let msg = craft_mime::parse(bytes, &craft_mime::Limits::DEFAULT);
    let mut leaves = Vec::new();
    collect_leaves(&msg.root, &mut leaves);
    let is_html = |p: &Part| matches!(p.declared_media_type(), Some("text/html" | "application/xhtml+xml"));
    let root = if let Some(start) = craft_mime::start_part(&msg.root) {
        match start.declared_media_type() {
            Some("text/html" | "application/xhtml+xml") => start,
            Some("text/plain") | None => {
                if let Some(cs) = start.content_type.get("charset")
                    && let Some(decoded) = crate::txt::decode_as(part_bytes(start), cs)
                {
                    return Ok(crate::txt::import_on(decoded.as_bytes(), page));
                }
                return Ok(crate::txt::import_on(part_bytes(start), page));
            }
            Some(other) => return Err(format!("MHT start part has unsupported media type `{other}`")),
        }
    } else if let Some(html) = leaves.iter().copied().find(|p| is_html(p)) {
        html
    } else {
        let text = leaves.iter().copied().find(|p| p.declared_media_type().unwrap_or("text/plain") == "text/plain").map(part_bytes).unwrap_or(&[]);
        return Ok(crate::txt::import_on(text, page));
    };
    let html = crate::html::decode_as(part_bytes(root), root.content_type.get("charset"));
    let pictures = Pictures::new(&msg.root, root.content_location().unwrap_or(""), PICTURE_BUDGET);
    let loader = |src: &str| pictures.load(src);
    crate::html::import_on(&html, &loader, page)
}

/// The picture parts a page names. While the document keeps a part's copy, every `img` that names
/// the part shares it; a copy the document does not keep (not a picture) is freed. `loaded` keeps
/// a `Weak` for each part loaded, also after its copy is freed, so it holds at most one entry per
/// part, and `craft_mime::Limits::max_parts` bounds the number of parts.
struct Pictures<'a> {
    resources: craft_mime::Resources<'a>,
    base: &'a str,
    loaded: RefCell<HashMap<*const Part, Weak<Vec<u8>>>>,
    left: Cell<usize>,
}

impl<'a> Pictures<'a> {
    fn new(root: &'a Part, base: &'a str, budget: usize) -> Self {
        Pictures { resources: craft_mime::Resources::of(root), base, loaded: RefCell::new(HashMap::new()), left: Cell::new(budget) }
    }

    /// The bytes of the part `src` names, charged to the budget for every `img`.
    fn load(&self, src: &str) -> Option<Arc<Vec<u8>>> {
        let part = self.resources.find(src.trim(), self.base)?;
        let data = part_bytes(part);
        self.left.set(self.left.get().checked_sub(data.len())?);
        let key: *const Part = part;
        let mut loaded = self.loaded.borrow_mut();
        if let Some(kept) = loaded.get(&key).and_then(Weak::upgrade) {
            return Some(kept);
        }
        let copy = Arc::new(data.to_vec());
        loaded.insert(key, Arc::downgrade(&copy));
        Some(copy)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PAGE: &[u8] = b"MIME-Version: 1.0\r\nContent-Type: multipart/related; boundary=\"b\"\r\n\r\n--b\r\nContent-Type: text/html\r\nContent-Location: file:///c:/page.htm\r\n\r\n<p><img src=\"a.png\"><img src=\"a.png\"></p>\r\n--b\r\nContent-Type: image/png\r\nContent-Location: file:///c:/a.png\r\n\r\nabcdef\r\n--b--\r\n";

    #[test]
    fn a_part_named_twice_is_copied_once() {
        let msg = craft_mime::parse(PAGE, &craft_mime::Limits::DEFAULT);
        let pictures = Pictures::new(&msg.root, "file:///c:/page.htm", PICTURE_BUDGET);
        let (Some(a), Some(b)) = (pictures.load("a.png"), pictures.load(" a.png ")) else {
            panic!("the picture part was not found");
        };
        assert_eq!(a.as_slice(), b"abcdef");
        assert!(Arc::ptr_eq(&a, &b), "each reference made its own copy of the part");
        // A copy nobody keeps is not held for later references.
        drop((a, b));
        assert!(pictures.loaded.borrow().values().all(|w| w.strong_count() == 0));
        assert!(pictures.load("a.png").is_some());
    }

    #[test]
    fn every_reference_is_charged_to_the_budget() {
        let msg = craft_mime::parse(PAGE, &craft_mime::Limits::DEFAULT);
        let pictures = Pictures::new(&msg.root, "file:///c:/page.htm", 10);
        // The first copy stays alive, so the second load is a reference to it.
        let first = pictures.load("a.png");
        assert!(first.is_some());
        assert!(pictures.load("a.png").is_none(), "6 more bytes do not fit in the 4 left");
        drop(first);
    }

    #[test]
    fn is_mht_recognizes_mime_headers_across_lines_and_folded_content_type() {
        assert!(is_mht(b"From: sender@example.com\r\nMIME-Version: 1.0\r\nContent-Type: text/plain\r\n\r\nhi"));
        assert!(is_mht(b"Subject: Archive\r\nContent-Type:\r\n\tmultipart/mixed; boundary=\"b\"\r\n\r\n--b--"));
        assert!(is_mht(b"Content-Type:\t  multipart/alternative; boundary=\"b\"\r\n\r\n--b--"));
        assert!(!is_mht(b"Plain text\r\n\r\nMIME-Version: 1.0\r\n"));
    }

    #[test]
    fn import_on_respects_non_html_start_part_media_type() {
        let plain_start = b"MIME-Version: 1.0\r\nContent-Type: multipart/related; boundary=\"b\"; start=\"<txt>\"\r\n\r\n--b\r\nContent-Type: text/plain\r\nContent-ID: <txt>\r\n\r\nPlain <b>literal</b>\r\n--b\r\nContent-Type: text/html\r\nContent-ID: <doc>\r\n\r\n<p>Other HTML</p>\r\n--b--\r\n";
        let doc = import(plain_start).unwrap();
        let text: String = doc.body.iter().filter_map(|b| b.as_para().map(|p| p.plain_text())).collect::<Vec<_>>().join("\n");
        assert_eq!(text, "Plain <b>literal</b>");

        let bin_start = b"MIME-Version: 1.0\r\nContent-Type: multipart/related; boundary=\"b\"; start=\"<pic>\"\r\n\r\n--b\r\nContent-Type: image/png\r\nContent-ID: <pic>\r\n\r\nPNGDATA\r\n--b--\r\n";
        assert!(import(bin_start).is_err(), "binary start part must not parse as HTML");
    }
}
