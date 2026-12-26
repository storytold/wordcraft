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
/// would drop each cell into its own paragraph, so each run of bare rows (outside any real
/// `<table>`) gets a `<table>` of its own. A run starts at a `<tr>` whose next tag is a `<td>` or
/// `<th>`, or at a row group whose next tag is such a `<tr>` (a row tag named in prose is not a
/// table), and ends at the first thing that is not a row, a row group, a comment or whitespace; a
/// row left open ends at the next row or row-group tag, or the end of the input. Tags inside comments,
/// elements the reader skips (`<script>`, `<textarea>`, ...) and quoted attribute values are not
/// tags, and a cell without a row stays text.
fn wrap_bare_rows(html: &str) -> Cow<'_, str> {
    let (mut out, mut copied, mut at, mut depth) = (String::new(), 0, 0, 0usize);
    while let Some((end, tok)) = lex(html, at) {
        match &tok {
            Tok::Open(n) if n == "table" => depth += 1,
            Tok::Close(n) if n == "table" => depth = depth.saturating_sub(1),
            Tok::Open(n)
                if depth == 0 && (n == "tr" && next_open(html, end).is_some_and(|(n, _)| is_cell(&n)) || is_group(n) && starts_row(html, end)) =>
            {
                let stop = run_end(html, at);
                out.extend([&html[copied..at], "<table>", &html[at..stop], "</table>"]);
                (copied, at) = (stop, stop);
                continue;
            }
            _ => {}
        }
        at = end;
    }
    if copied == 0 {
        return Cow::Borrowed(html);
    }
    out.push_str(&html[copied..]);
    Cow::Owned(out)
}

enum Tok {
    Ws,
    Text,
    Comment,
    Open(String),
    Close(String),
}

fn is_group(name: &str) -> bool {
    matches!(name, "tbody" | "thead" | "tfoot")
}

/// The token at `at` and where it ends, as `craft-html`'s lexer reads it. Elements the reader skips
/// whole (`<script>`, `<style>`, `<noscript>`, `<template>`, `<textarea>`) run to their close tag,
/// unless self-closing (`<textarea/>`). What the reader drops (comments, declarations, `</>`) is a
/// [`Tok::Comment`].
fn lex(h: &str, at: usize) -> Option<(usize, Tok)> {
    let b = h.as_bytes();
    let first = *b.get(at)?;
    let text = |end: usize| (end, if b[at..end].iter().all(u8::is_ascii_whitespace) { Tok::Ws } else { Tok::Text });
    if first != b'<' {
        return Some(text(h[at..].find('<').map_or(h.len(), |i| at + i)));
    }
    if let Some(body) = h[at..].strip_prefix("<!--") {
        // `<!-->` and `<!--->` are whole comments.
        let len = if body.starts_with('>') {
            1
        } else if body.starts_with("->") {
            2
        } else {
            body.find("-->").map_or(body.len(), |i| i + 3)
        };
        return Some((at + 4 + len, Tok::Comment));
    }
    // Only a start tag has attributes, whose quoted values can hold a `>`; the rest ends at the first.
    let past_gt = |from: usize| h[from..].find('>').map_or(h.len(), |i| from + i + 1);
    let close = b.get(at + 1) == Some(&b'/');
    let start = at + 1 + usize::from(close);
    match b.get(start) {
        Some(b'!' | b'?') if !close => return Some((past_gt(start), Tok::Comment)),
        Some(b'>') if close => return Some((start + 1, Tok::Comment)),
        Some(c) if c.is_ascii_alphabetic() => {}
        _ => return Some(text(at + 1)),
    }
    let len = b[start..].iter().take_while(|c| !c.is_ascii_whitespace() && !matches!(c, b'>' | b'/')).count();
    let name = h[start..start + len].to_ascii_lowercase();
    if close {
        return Some((past_gt(start + len), Tok::Close(name)));
    }
    let (mut end, self_close) = scan_tag(b, start + len);
    if !self_close && matches!(name.as_str(), "script" | "style" | "noscript" | "template" | "textarea") {
        let pat = format!("</{name}");
        let named = |i: usize| {
            b[i..].get(..pat.len()).is_some_and(|w| w.eq_ignore_ascii_case(pat.as_bytes()))
                && b.get(i + pat.len()).is_none_or(|c| c.is_ascii_whitespace() || matches!(c, b'/' | b'>'))
        };
        end = (end..b.len()).find(|&i| named(i)).map_or(b.len(), past_gt);
    }
    Some((end, Tok::Open(name)))
}

/// The end just after the `>` that closes a start tag, and whether it is self-closing (`/>` outside an
/// attribute value). Mirrors `craft-html`'s attribute scanner so `>` inside quoted values and `/`
/// inside unquoted values (e.g. `<textarea data=x/>`) are not mistaken for tag delimiters.
fn scan_tag(b: &[u8], mut i: usize) -> (usize, bool) {
    let mut self_close = false;
    loop {
        while matches!(b.get(i), Some(c) if c.is_ascii_whitespace() || *c == b'/') {
            self_close = b.get(i) == Some(&b'/') && b.get(i + 1) == Some(&b'>');
            i += 1;
        }
        match b.get(i) {
            None => return (b.len(), self_close),
            Some(b'>') => return (i + 1, self_close),
            Some(_) => {}
        }
        // An attribute name runs to whitespace, `/`, `>` or `=`; a leading `=` is part of it.
        i += 1;
        while matches!(b.get(i), Some(c) if !c.is_ascii_whitespace() && !matches!(*c, b'/' | b'>' | b'=')) {
            i += 1;
        }
        while matches!(b.get(i), Some(c) if c.is_ascii_whitespace()) {
            i += 1;
        }
        if b.get(i) == Some(&b'=') {
            i += 1;
            while matches!(b.get(i), Some(c) if c.is_ascii_whitespace()) {
                i += 1;
            }
            match b.get(i) {
                Some(&q) if q == b'"' || q == b'\'' => {
                    i = b[i + 1..].iter().position(|&c| c == q).map_or(b.len(), |off| i + 1 + off + 1);
                }
                _ => {
                    while matches!(b.get(i), Some(c) if !c.is_ascii_whitespace() && *c != b'>') {
                        i += 1;
                    }
                }
            }
        }
    }
}

fn is_cell(name: &str) -> bool {
    matches!(name, "td" | "th")
}

/// The name and end of the next token that is not whitespace or a comment, if it is an open tag.
fn next_open(h: &str, mut at: usize) -> Option<(String, usize)> {
    while let Some((end, tok)) = lex(h, at) {
        match tok {
            Tok::Ws | Tok::Comment => at = end,
            Tok::Open(n) => return Some((n, end)),
            _ => return None,
        }
    }
    None
}

/// Whether a `<tr>` follows (skipping whitespace and comments) that is itself followed by a
/// `<td>` or `<th>`.
fn starts_row(h: &str, at: usize) -> bool {
    next_open(h, at).is_some_and(|(n, end)| n == "tr" && next_open(h, end).is_some_and(|(c, _)| is_cell(&c)))
}

/// Where the run of bare rows that starts at `start` ends.
fn run_end(h: &str, start: usize) -> usize {
    let (mut at, mut stop, mut open, mut nest) = (start, start, false, 0usize);
    while let Some((end, tok)) = lex(h, at) {
        let row_tag = matches!(&tok, Tok::Open(n) | Tok::Close(n) if n == "tr" || is_group(n));
        if open && (nest > 0 || !row_tag) {
            match &tok {
                Tok::Open(n) if n == "table" => nest += 1,
                Tok::Close(n) if n == "table" => nest = nest.saturating_sub(1),
                _ => {}
            }
        } else if row_tag {
            open = matches!(&tok, Tok::Open(n) if n == "tr");
        } else if !matches!(tok, Tok::Ws | Tok::Comment) {
            break;
        }
        if open || row_tag {
            stop = end;
        }
        at = end;
    }
    stop
}

pub fn export(doc: &Document) -> Result<String, String> {
    Ok(craft_html::doc::export(&to_shared(doc)?))
}

pub fn export_fragment(doc: &Document) -> Result<String, String> {
    Ok(craft_html::doc::export_fragment(&to_shared(doc)?))
}
