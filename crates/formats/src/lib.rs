//! WordCraft import/export for the "other" text formats: plain text, Markdown (CommonMark subset
//! plus GFM tables and strikethrough), HTML (and MHT web archives, read-only), RTF, OpenDocument
//! Text and LaTeX; EPUB, export only ([`epub`]) — and, read-only, spreadsheet cells for mail-merge recipient lists ([`sheet`]:
//! .xlsx/.xlsm/.xls/.ods).
//!
//! Every format maps to a small flow model ([`model::Flow`]: paragraphs with a kind, list
//! membership, alignment and formatted spans; tables of cells), which [`model::to_doc`] and
//! [`model::from_doc`] convert to and from the full [`Document`]. All parsers are written from
//! the public specifications, are lenient by design and never panic on hostile input: nesting is
//! depth-limited and sizes are capped.
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

pub mod comments;
pub mod epub;
pub mod html;
pub mod latex;
pub mod markdown;
pub mod mathml;
pub mod mht;
pub mod model;
pub mod odt;
pub mod rtf;
pub mod sheet;
pub mod txt;

use std::sync::Arc;

use wordcraft_doc::Document;

/// Most entries an ODT or spreadsheet package may declare, as many as a Word package
/// (`wordcraft_docx::package::MAX_ENTRIES`); checked before `zip` parses them (#3660).
pub const MAX_ZIP_ENTRIES: u64 = 20_000;

#[cfg(any(test, feature = "test-support"))]
thread_local! {
    /// `(skip, repeat, message)`: when `Some`, lets `skip` calls to `to_shared` / `from_shared`
    /// run normally, then fails the next call with `message` (and every subsequent call when
    /// `repeat` is `true`).
    static SHARED_ERROR: std::cell::Cell<Option<(usize, bool, &'static str)>> = const { std::cell::Cell::new(None) };
}

#[cfg(any(test, feature = "test-support"))]
fn take_shared_error() -> Option<String> {
    SHARED_ERROR.with(|slot| {
        let (skip, repeat, msg) = slot.get()?;
        if skip > 0 {
            slot.set(Some((skip - 1, repeat, msg)));
            None
        } else {
            if !repeat {
                slot.set(None);
            }
            Some(msg.to_string())
        }
    })
}

#[cfg(any(test, feature = "test-support"))]
fn with_shared_error_state<T>(state: Option<(usize, bool, &'static str)>, f: impl FnOnce() -> T) -> T {
    struct Reset(Option<(usize, bool, &'static str)>);
    impl Drop for Reset {
        fn drop(&mut self) {
            SHARED_ERROR.with(|slot| slot.set(self.0));
        }
    }
    let prev = SHARED_ERROR.with(|slot| slot.replace(state));
    let _reset = Reset(prev);
    f()
}

/// Simulates a `to_shared` / `from_shared` conversion failure for every call inside `f`.
#[cfg(any(test, feature = "test-support"))]
#[doc(hidden)]
pub fn with_shared_conversion_error<T>(msg: &'static str, f: impl FnOnce() -> T) -> T {
    with_shared_error_state(Some((0, true, msg)), f)
}

/// Lets `skip` `to_shared` / `from_shared` conversions run normally, then fails the next one once.
#[cfg(any(test, feature = "test-support"))]
#[doc(hidden)]
pub fn with_shared_conversion_error_after<T>(skip: usize, msg: &'static str, f: impl FnOnce() -> T) -> T {
    with_shared_error_state(Some((skip, false, msg)), f)
}

/// The document as the shared model the format crates read and write.
///
/// A conversion that fails is an error, never an empty document or an empty file: the caller
/// says so instead of writing a file with nothing in it.
pub(crate) fn to_shared(doc: &Document) -> Result<craft_wordmodel::Document, String> {
    #[cfg(any(test, feature = "test-support"))]
    if let Some(err) = take_shared_error() {
        return Err(err);
    }
    let mut shared = wordcraft_docx::to_shared_model(doc).map_err(|e| e.to_string())?;
    // A document that names no default font resolves to UNNAMED_FONT (Times New Roman) in
    // WordCraft (#10367); fill it before the shared writers fall back to craft_wordmodel's
    // BODY_FONT (Aptos) (#10452).
    if shared.styles.default_chr.font.is_none() {
        Arc::make_mut(&mut shared.styles).default_chr.font = Some(wordcraft_doc::styles::UNNAMED_FONT.to_string());
    }
    Ok(shared)
}

/// The shared model as the app's document model. A conversion that fails is an error, never
/// an empty document.
pub(crate) fn from_shared(shared: craft_wordmodel::Document) -> Result<Document, String> {
    #[cfg(any(test, feature = "test-support"))]
    if let Some(err) = take_shared_error() {
        return Err(err);
    }
    wordcraft_docx::from_shared_model(shared).map_err(|e| e.to_string())
}

/// The page a file that gives no page size starts on, as the shared model.
pub(crate) fn shared_section(page: &wordcraft_doc::SectionProps) -> Result<craft_wordmodel::SectionProps, String> {
    let mut d = Document::new();
    d.last_section = page.clone();
    Ok(to_shared(&d)?.last_section)
}

/// Extensions this crate handles.
pub const EXTENSIONS: &[&str] =
    &["txt", "text", "md", "markdown", "html", "htm", "xhtml", "mht", "mhtml", "rtf", "odt", "ott", "fodt", "tex", "latex", "ltx"];

/// Import `bytes` in the format named by `ext` (no dot, any case). `None` = not our format.
pub fn import(ext: &str, bytes: &[u8]) -> Option<Result<Document, String>> {
    let ext = ext.trim_start_matches('.').to_ascii_lowercase();
    let r: Result<Document, String> = match ext.as_str() {
        "txt" | "text" => Ok(txt::import(bytes)),
        "md" | "markdown" => markdown::import(&txt::decode(bytes)),
        "html" | "htm" | "xhtml" => html::import_page(&html::decode(bytes), &|_| None),
        "mht" | "mhtml" => mht::import(bytes),
        "rtf" => rtf::import(bytes),
        "odt" | "ott" => odt::import(bytes),
        "fodt" => odt::import_flat(bytes),
        "tex" | "latex" | "ltx" => latex::import(bytes),
        _ => return None,
    };
    Some(r.map(|mut d| {
        d.ensure_nonempty();
        d
    }))
}

/// [`import`] onto `page` (its size and margins) for the formats whose files give no page size:
/// plain text, Markdown, HTML and MHT start on it, and their tables size to it (#1381). The other
/// formats keep the page their file gives.
pub fn import_on(ext: &str, bytes: &[u8], page: &wordcraft_doc::SectionProps) -> Option<Result<Document, String>> {
    let ext = ext.trim_start_matches('.').to_ascii_lowercase();
    let mut doc: Result<Document, String> = match ext.as_str() {
        "odt" | "ott" => return Some(odt::import_on(bytes, page)),
        "fodt" => return Some(odt::import_flat_on(bytes, page)),
        "txt" | "text" => Ok(txt::import_on(bytes, page)),
        "md" | "markdown" => markdown::import_on(&txt::decode(bytes), page),
        "html" | "htm" | "xhtml" => html::import_on(&html::decode(bytes), &|_| None, page),
        "mht" | "mhtml" => mht::import_on(bytes, page),
        _ => return import(&ext, bytes),
    };
    if let Ok(d) = doc.as_mut() {
        d.ensure_nonempty();
    }
    Some(doc)
}

/// Export `doc` in the format named by `ext`. `None` = not our format.
pub fn export(ext: &str, doc: &Document) -> Option<Result<Vec<u8>, String>> {
    let ext = ext.trim_start_matches('.').to_ascii_lowercase();
    let out: Result<Vec<u8>, String> = match ext.as_str() {
        "txt" | "text" => Ok(txt::export(doc)),
        "md" | "markdown" => markdown::export(doc).map(String::into_bytes),
        "html" | "htm" | "xhtml" => html::export(doc).map(String::into_bytes),
        "rtf" => rtf::export(doc).map(String::into_bytes),
        "odt" => odt::export(doc),
        "ott" => odt::export_template(doc),
        "fodt" => odt::export_flat(doc),
        "epub" => epub::export(doc),
        "tex" | "latex" | "ltx" => latex::export(doc).map(String::into_bytes),
        _ => return None,
    };
    Some(out)
}

/// How [`export_with`] writes a copy.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ExportOptions {
    /// Print Markup: HTML, Markdown and plain text end with the document's comments (who wrote
    /// each, the text it comments on, what it says, its replies). Other formats keep comments
    /// their own way or not at all.
    pub comments: bool,
}

/// [`export`] with options.
pub fn export_with(ext: &str, doc: &Document, opts: &ExportOptions) -> Option<Result<Vec<u8>, String>> {
    let out = export(ext, doc)?;
    if !opts.comments {
        return Some(out);
    }
    let ext = ext.trim_start_matches('.').to_ascii_lowercase();
    Some(out.map(|bytes| comments::append(&ext, doc, bytes)))
}

#[cfg(test)]
mod test_log;
#[cfg(test)]
mod tests;
