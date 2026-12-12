//! Markdown import and export via `craft-markdown`.

use wordcraft_doc::{Block, Document, SectionProps};

pub use craft_markdown::{Refs, escape, parse, parse_inlines};

use crate::{from_shared, shared_section, to_shared};

/// A leading YAML front matter block and what follows it: `(front, rest)`, with `front` empty
/// when there is none, and `front + rest == text`. The block is a `---` line, then lines up to a
/// closing `---` or `...` line; `front` also takes a byte order mark before it and the blank
/// lines after it. It is metadata for other tools, not document text: the readers here leave it
/// out, and a save of the file puts it back as it was.
pub fn split_front_matter(text: &str) -> (&str, &str) {
    let start = if text.starts_with('\u{FEFF}') { '\u{FEFF}'.len_utf8() } else { 0 };
    let mut lines = text[start..].split_inclusive('\n');
    if lines.next().map(str::trim_end) != Some("---") {
        return ("", text);
    }
    let mut end = start + "---".len();
    end = text[end..].find('\n').map_or(text.len(), |i| end + i + 1);
    let mut closed = false;
    for (i, line) in lines.enumerate() {
        // A rule followed by a blank line is a rule, not the start of metadata.
        if i == 0 && line.trim().is_empty() {
            return ("", text);
        }
        end += line.len();
        if matches!(line.trim_end(), "---" | "...") {
            closed = true;
            break;
        }
    }
    if !closed {
        return ("", text);
    }
    for line in text[end..].split_inclusive('\n') {
        if !line.trim().is_empty() {
            break;
        }
        end += line.len();
    }
    text.split_at(end)
}

pub fn import(text: &str) -> Result<Document, String> {
    from_shared(craft_markdown::import(split_front_matter(text).1))
}

pub fn import_on(text: &str, page: &SectionProps) -> Result<Document, String> {
    from_shared(craft_markdown::import_on(split_front_matter(text).1, &shared_section(page)?))
}

/// [`import_on`] returning the document and the 0-based starting line of each top-level block.
pub fn import_on_with_lines(text: &str, page: &SectionProps) -> Result<(Document, Vec<usize>), String> {
    let doc = import_on(text, page)?;
    let front = split_front_matter(text).0;
    let src_lines: Vec<&str> = text.strip_prefix('\u{FEFF}').unwrap_or(text).lines().collect();
    let mut out = Vec::with_capacity(doc.body.len());
    // Blocks start after the front matter, which may hold the same words.
    let mut cursor = front.matches('\n').count().min(src_lines.len());
    for block in &doc.body {
        let needle = match block.as_ref() {
            Block::Para(p) => p.text.split_whitespace().next().unwrap_or(""),
            Block::Table(t) => t
                .rows
                .first()
                .and_then(|r| r.cells.first())
                .and_then(|c| c.blocks.first())
                .and_then(|b| match b.as_ref() {
                    Block::Para(p) => p.text.split_whitespace().next(),
                    _ => None,
                })
                .unwrap_or(""),
        };
        let mut found = cursor;
        if !needle.is_empty() {
            if let Some(rel) = src_lines[cursor..].iter().position(|l| l.contains(needle)) {
                found = cursor + rel;
                cursor = found + 1;
                if matches!(block.as_ref(), Block::Table(_)) {
                    while src_lines.get(cursor).is_some_and(|l| l.trim_start().starts_with('|')) {
                        cursor += 1;
                    }
                }
            }
        } else if cursor >= src_lines.len() {
            found = src_lines.len();
        } else if let Some(rel) = src_lines[cursor..].iter().position(|l| !l.trim().is_empty()) {
            found = cursor + rel;
            cursor = found + 1;
        }
        out.push(found.min(src_lines.len()));
    }
    Ok((doc, out))
}

pub fn export(doc: &Document) -> Result<String, String> {
    Ok(craft_markdown::export(&to_shared(doc)?))
}
