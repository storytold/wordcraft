//! HTML import and export via `craft-html`.

use std::borrow::Cow;

use wordcraft_doc::{Document, SectionProps};

pub use craft_html::doc::{ImageLoader, PAGE_FONT, css_len_pt, decode, decode_as, decode_entity, esc, export_flow, parse, parse_with, unescape};

use crate::{from_shared, shared_section, to_shared};

mod text_breaks;
pub use text_breaks::keep_text_breaks;

pub fn import(html: &str) -> Result<Document, String> {
    from_shared(craft_html::doc::import(&wrap_bare_rows(html)))
}

pub fn import_page(html: &str, images: ImageLoader<'_>) -> Result<Document, String> {
    from_shared(craft_html::doc::import_page(&wrap_bare_rows(html), images))
}

pub fn import_with(html: &str, images: ImageLoader<'_>) -> Result<Document, String> {
    from_shared(craft_html::doc::import_with(&wrap_bare_rows(html), images))
}

pub fn import_on(html: &str, images: ImageLoader<'_>, page: &SectionProps) -> Result<Document, String> {
    from_shared(craft_html::doc::import_on(&wrap_bare_rows(html), images, &shared_section(page)?))
}

/// Rows copied out of a table come without it (a browser's or Excel's partial copy, the CF_HTML
/// "fragment of a table" case): `<tr>` rows, maybe in a `<tbody>`, and no `<table>`. The reader
/// would drop each cell into its own paragraph, so a `<table>` opens at the first row and closes
/// after the last (at the end of the input when the last row is left open). HTML that has any
/// `<table>` of its own, or no row, is returned as it is, and a cell without a row stays text.
fn wrap_bare_rows(html: &str) -> Cow<'_, str> {
    let lower = html.to_ascii_lowercase();
    let tag = |name: &str, from: usize| {
        let mut at = from;
        while let Some(i) = lower.get(at..).and_then(|r| r.find(name)) {
            let end = at + i + name.len();
            if lower.as_bytes().get(end).is_none_or(|c| c.is_ascii_whitespace() || matches!(c, b'>' | b'/')) {
                return Some(at + i);
            }
            at = end;
        }
        None
    };
    if tag("<table", 0).is_some() {
        return Cow::Borrowed(html);
    }
    let Some(first) = tag("<tr", 0) else { return Cow::Borrowed(html) };
    let start = ["<tbody", "<thead", "<tfoot"].iter().filter_map(|g| tag(g, 0)).filter(|&g| g < first).min().unwrap_or(first);
    let last_close = std::iter::successors(tag("</tr", first), |&i| tag("</tr", i + 1)).last();
    let unclosed = tag("<tr", last_close.unwrap_or(first) + 1).is_some();
    let end = last_close.filter(|_| !unclosed).and_then(|i| lower.get(i..).and_then(|r| r.find('>')).map(|j| i + j + 1)).unwrap_or(html.len());
    let (head, rest) = html.split_at(start);
    let (rows, tail) = rest.split_at(end.saturating_sub(start).min(rest.len()));
    Cow::Owned(format!("{head}<table>{rows}</table>{tail}"))
}

pub fn export(doc: &Document) -> Result<String, String> {
    Ok(craft_html::doc::export(&to_shared(doc)?))
}

pub fn export_fragment(doc: &Document) -> Result<String, String> {
    Ok(craft_html::doc::export_fragment(&to_shared(doc)?))
}
