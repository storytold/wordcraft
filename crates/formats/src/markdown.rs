//! Markdown import and export via `craft-markdown`, plus Mermaid diagram blocks.
//!
//! Before parsing, each top-level fenced `mermaid` block is swapped for a unique placeholder
//! heading (keeping every other line at its original line number). After import the placeholder
//! paragraph is replaced by a rendered diagram picture, or by one grouped, non-proofed code
//! paragraph when the diagram cannot be rendered. Any other fenced code block is left to
//! `craft-markdown` unchanged.

use std::collections::HashMap;
use std::sync::Arc;

use wordcraft_doc::para::{Float, InlineObject, cap_alt};
use wordcraft_doc::{Align, Block, CharProps, Document, Paragraph, SectionProps, Style, StyleKind, Table, para_block};

pub use craft_markdown::{Refs, escape, parse, parse_inlines};

use crate::{from_shared, mermaid, shared_section, to_shared};

pub fn import(text: &str) -> Result<Document, String> {
    import_doc(text, None, false).map(|(doc, _)| doc)
}

pub fn import_on(text: &str, page: &SectionProps) -> Result<Document, String> {
    let page = shared_section(page)?;
    import_doc(text, Some(&page), false).map(|(doc, _)| doc)
}

/// [`import_on`] returning the document and the 0-based starting line of each top-level block.
pub fn import_on_with_lines(text: &str, page: &SectionProps) -> Result<(Document, Vec<usize>), String> {
    let page = shared_section(page)?;
    import_doc(text, Some(&page), true)
}

fn import_shared(text: &str, page: Option<&craft_wordmodel::SectionProps>) -> craft_wordmodel::Document {
    match page {
        Some(page) => craft_markdown::import_on(text, page),
        None => craft_markdown::import(text),
    }
}

fn import_doc(text: &str, page: Option<&craft_wordmodel::SectionProps>, want_lines: bool) -> Result<(Document, Vec<usize>), String> {
    let text = text.strip_prefix('\u{FEFF}').unwrap_or(text);
    if let Some(prepared) = prepare(text) {
        let mut doc = from_shared(import_shared(&prepared.text, page))?;
        let lines = if want_lines { block_lines(&doc, &prepared.text) } else { Vec::new() };
        replace_blocks(&mut doc, &prepared.blocks)?;
        Ok((doc, lines))
    } else {
        let doc = from_shared(import_shared(text, page))?;
        let lines = if want_lines { block_lines(&doc, text) } else { Vec::new() };
        Ok((doc, lines))
    }
}

pub fn export(doc: &Document) -> Result<String, String> {
    let sources = diagram_media_sources(doc);
    if sources.is_empty() {
        return Ok(craft_markdown::export(&to_shared(doc)?));
    }
    // Give every diagram picture a unique temporary alt token; retry only if serialized
    // document text already contains that token. Diagram sources are never searched: spans are
    // collected before any source is inserted, so a source that looks like a token cannot
    // interfere. If every attempt collides, report an error instead of writing Markdown without
    // the diagram source.
    for attempt in 0..64usize {
        let prefix = format!("WCMERMAIDEXPORT{attempt}TOKEN");
        let mut stamped = doc.clone();
        let mut replacements = Vec::new();
        stamp_diagram_images(&mut stamped.body, &sources, &prefix, &mut replacements)?;
        if replacements.is_empty() {
            return Ok(craft_markdown::export(&to_shared(&stamped)?));
        }
        let out = craft_markdown::export(&to_shared(&stamped)?);
        if let Some(restored) = replace_diagram_tokens(&out, &replacements) {
            return Ok(restored);
        }
    }
    Err("the Markdown could not be written: every Mermaid diagram export token collides with document text".into())
}

/// Sources of media that are generated Mermaid pictures, keyed by media key. Alt text is not
/// consulted, so a user-edited label does not hide the diagram source.
fn diagram_media_sources(doc: &Document) -> HashMap<String, String> {
    let mut sources = HashMap::new();
    for (key, bytes) in &doc.media {
        if let Some(source) = mermaid::source_from_png(bytes) {
            sources.insert(key.clone(), source);
        }
    }
    sources
}

fn stamp_diagram_images(
    blocks: &mut [Arc<Block>],
    sources: &HashMap<String, String>,
    prefix: &str,
    out: &mut Vec<(String, String)>,
) -> Result<(), String> {
    for slot in blocks {
        let needs_stamp = match slot.as_ref() {
            Block::Para(p) => para_has_diagram(p, sources),
            Block::Table(t) => table_has_diagram(t, sources),
        };
        if !needs_stamp {
            continue;
        }
        match Arc::make_mut(slot) {
            Block::Para(p) => {
                for obj in &mut p.objects {
                    let InlineObject::Image { media, alt, .. } = obj else { continue };
                    let Some(source) = sources.get(media) else { continue };
                    let token = format!("{prefix}{}END", out.len());
                    *alt = token.clone();
                    out.push((token, source.clone()));
                }
            }
            Block::Table(_) => {
                return Err(
                    "the Markdown cannot be written: a Mermaid diagram inside a table has no Markdown representation; move it out of the table"
                        .into(),
                );
            }
        }
    }
    Ok(())
}

fn blocks_have_diagram(blocks: &[Arc<Block>], sources: &HashMap<String, String>) -> bool {
    blocks.iter().any(|block| match block.as_ref() {
        Block::Para(p) => para_has_diagram(p, sources),
        Block::Table(t) => table_has_diagram(t, sources),
    })
}

fn table_has_diagram(table: &Table, sources: &HashMap<String, String>) -> bool {
    table.rows.iter().any(|row| row.cells.iter().any(|cell| blocks_have_diagram(&cell.blocks, sources)))
}

fn para_has_diagram(paragraph: &Paragraph, sources: &HashMap<String, String>) -> bool {
    paragraph.objects.iter().any(|object| matches!(object, InlineObject::Image { media, .. } if sources.contains_key(media)))
}

fn replace_diagram_tokens(out: &str, replacements: &[(String, String)]) -> Option<String> {
    let mut hits: Vec<(usize, usize, usize)> = Vec::new();
    for (index, (token, _)) in replacements.iter().enumerate() {
        let needle = format!("![{}](image.png)", escape(token));
        let mut count = 0usize;
        let mut from = 0usize;
        while let Some(relative) = out[from..].find(&needle) {
            let start = from + relative;
            hits.push((start, start + needle.len(), index));
            count += 1;
            from = start + needle.len();
            if count > 1 {
                return None;
            }
        }
    }
    hits.sort_by_key(|hit| hit.0);
    let mut result = String::with_capacity(out.len());
    let mut at = 0usize;
    for (start, end, index) in hits {
        if start < at {
            return None;
        }
        result.push_str(&out[at..start]);
        result.push_str(&mermaid_fence(&replacements[index].1));
        at = end;
    }
    result.push_str(&out[at..]);
    Some(result)
}

fn mermaid_fence(source: &str) -> String {
    let longest = source.lines().map(|line| line.chars().filter(|c| *c == '`').count()).max().unwrap_or(0);
    let fence = "`".repeat(3.max(longest + 1));
    format!("{fence}mermaid\n{}\n{fence}", source.trim_end_matches('\n'))
}

/// The 0-based starting line of each top-level block of `doc`, read against `text`.
fn block_lines(doc: &Document, text: &str) -> Vec<usize> {
    let src_lines: Vec<&str> = text.strip_prefix('\u{FEFF}').unwrap_or(text).lines().collect();
    let mut out = Vec::with_capacity(doc.body.len());
    let mut cursor = 0usize;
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
    out
}

/// A fenced `mermaid` block found in the Markdown source.
struct Scanned {
    /// Line index of the opening fence.
    start: usize,
    /// Line index of the closing fence, or the last line when the fence is unclosed.
    end: usize,
    /// Opening fence indentation (0..=3 spaces).
    indent: usize,
    /// Diagram source, with up to `indent` spaces stripped from each line.
    source: String,
}

/// A scanned block with the unique placeholder that replaces it before Markdown parsing.
struct BlockPlan {
    placeholder: String,
    source: String,
    line: usize,
}

struct Prepared {
    text: String,
    blocks: Vec<BlockPlan>,
}

fn prepare(text: &str) -> Option<Prepared> {
    let scanned = scan_fences(text);
    if scanned.is_empty() {
        return None;
    }
    let Some(tokens) = placeholder_tokens(text, scanned.len()) else {
        log::warn!("markdown: the document text conflicts with Mermaid placeholder names; Mermaid diagrams are kept as code");
        return None;
    };
    let mut lines: Vec<String> = text.split('\n').map(str::to_string).collect();
    let mut blocks = Vec::with_capacity(scanned.len());
    for (block, token) in scanned.into_iter().zip(tokens) {
        let placeholder = format!("{}# {token}", " ".repeat(block.indent));
        lines[block.start] = placeholder;
        for line in &mut lines[block.start + 1..=block.end] {
            line.clear();
        }
        blocks.push(BlockPlan { placeholder: token, source: block.source, line: block.start + 1 });
    }
    Some(Prepared { text: lines.join("\n"), blocks })
}

/// How many placeholder prefixes to try before keeping every Mermaid block as code.
const PLACEHOLDER_ATTEMPTS: usize = 8;

/// Placeholder heading tokens absent from the source both raw and after HTML entity decoding, so
/// only the headings we inserted can match them. One nonce is chosen for all blocks, after one
/// scan of the source. Tokens contain no ASCII punctuation, so Markdown backslash escapes cannot
/// spell one without its literal characters appearing in the raw or decoded text. The attempt
/// count is capped so conflicting source text cannot make import do unbounded rescans.
fn placeholder_tokens(text: &str, count: usize) -> Option<Vec<String>> {
    let decoded = crate::html::unescape(text);
    for nonce in 0..PLACEHOLDER_ATTEMPTS {
        let prefix = format!("\u{E000}wordcraftmermaid{nonce}x");
        if !text.contains(&prefix) && !decoded.contains(&prefix) {
            return Some((0..count).map(|index| format!("{prefix}{index}\u{E001}")).collect());
        }
    }
    None
}

/// The indentation of the content of a CommonMark list item starting on `line`, if one does.
fn list_marker_content_indent(line: &str) -> Option<usize> {
    let trimmed = line.trim_start_matches(' ');
    let indent = line.len() - trimmed.len();
    if indent > 3 {
        return None;
    }
    let first = trimmed.chars().next()?;
    let marker_len = if matches!(first, '-' | '+' | '*') {
        let symbols: String = trimmed.chars().filter(|c| !c.is_whitespace()).collect();
        if symbols.len() >= 3 && symbols.chars().all(|c| c == first) {
            return None;
        }
        1
    } else if first.is_ascii_digit() {
        let digits = trimmed.chars().take_while(char::is_ascii_digit).count();
        if !(1..=9).contains(&digits) {
            return None;
        }
        let rest = trimmed.get(digits..)?;
        let delimiter = rest.chars().next().filter(|c| *c == '.' || *c == ')')?;
        digits + delimiter.len_utf8()
    } else {
        return None;
    };
    let rest = trimmed.get(marker_len..)?;
    if !rest.is_empty() && !rest.starts_with([' ', '\t']) {
        return None;
    }
    let padding = rest.chars().take_while(|c| *c == ' ' || *c == '\t').count().max(1);
    Some(indent + marker_len + padding)
}

fn fence_open(line: &str) -> Option<(char, usize, usize, &str)> {
    let trimmed = line.trim_start_matches(' ');
    let indent = line.len() - trimmed.len();
    if indent > 3 {
        return None;
    }
    let ch = trimmed.chars().next().filter(|c| *c == '`' || *c == '~')?;
    let len = trimmed.chars().take_while(|c| *c == ch).count();
    if len < 3 {
        return None;
    }
    let rest = trimmed.get(len..)?;
    // A backtick fence's info string may not contain a backtick (CommonMark §4.5).
    if ch == '`' && rest.contains('`') {
        return None;
    }
    Some((ch, len, indent, rest.trim()))
}

fn fence_close(line: &str, ch: char, len: usize) -> bool {
    let trimmed = line.trim_start_matches(' ');
    if line.len() - trimmed.len() > 3 {
        return false;
    }
    let n = trimmed.chars().take_while(|c| *c == ch).count();
    n >= len && trimmed[n..].trim().is_empty()
}

fn is_mermaid(info: &str) -> bool {
    let first = info.split(|c: char| c.is_whitespace() || c == '{').next().unwrap_or("");
    first.eq_ignore_ascii_case("mermaid")
}

fn strip_up_to(line: &str, n: usize) -> &str {
    let bytes = line.as_bytes();
    let mut i = 0;
    while i < n && bytes.get(i) == Some(&b' ') {
        i += 1;
    }
    &line[i..]
}

/// Top-level fenced code blocks marked `mermaid`. Fences of every other language are skipped
/// (so a `mermaid` example inside a `markdown` fence stays code), and an unclosed fence runs to
/// the end of the document, as in CommonMark.
fn scan_fences(text: &str) -> Vec<Scanned> {
    let lines: Vec<&str> = text.split('\n').map(|l| l.trim_end_matches('\r')).collect();
    let mut out = Vec::new();
    // Content indentation of the open list item whose continuation block we are in, if any.
    let mut list_content_indent: Option<usize> = None;
    let mut i = 0usize;
    while i < lines.len() {
        let trimmed = lines[i].trim_start_matches(' ');
        let indent = lines[i].len() - trimmed.len();
        if trimmed.trim().is_empty() {
            i += 1;
            continue;
        }
        if indent <= 3 && trimmed.starts_with("<!--") {
            // An HTML comment block: a `mermaid` fence inside it is commented-out example text.
            if !trimmed.contains("-->") {
                i += 1;
                while i < lines.len() {
                    let closed = lines[i].contains("-->");
                    i += 1;
                    if closed {
                        break;
                    }
                }
            } else {
                i += 1;
            }
            continue;
        }
        if let Some(content_indent) = list_marker_content_indent(lines[i]) {
            list_content_indent = Some(content_indent);
            i += 1;
            continue;
        }
        let in_list = list_content_indent.is_some_and(|content_indent| indent >= content_indent);
        let Some((ch, len, indent, info)) = fence_open(lines[i]) else {
            if list_content_indent.is_some_and(|content_indent| indent < content_indent) {
                list_content_indent = None;
            }
            i += 1;
            continue;
        };
        if !in_list && list_content_indent.is_some_and(|content_indent| indent < content_indent) {
            list_content_indent = None;
        }
        let start = i;
        i += 1;
        while i < lines.len() && !fence_close(lines[i], ch, len) {
            i += 1;
        }
        let closed = i < lines.len();
        let content_end = i;
        let end = if closed { i } else { lines.len().saturating_sub(1) };
        if !in_list && is_mermaid(info) {
            let source = lines[start + 1..content_end].iter().map(|l| strip_up_to(l, indent)).collect::<Vec<_>>().join("\n");
            out.push(Scanned { start, end, indent, source });
        }
        i = if closed { i + 1 } else { i };
    }
    out
}

/// Replace each placeholder heading with its rendered diagram picture, or with one grouped code
/// paragraph holding the original Mermaid source when rendering fails.
fn replace_blocks(doc: &mut Document, blocks: &[BlockPlan]) -> Result<(), String> {
    // One pass over the body finds every placeholder heading, so work stays linear in the
    // document and fence count even with many blocks.
    let wanted: HashMap<&str, usize> = blocks.iter().enumerate().map(|(index, block)| (block.placeholder.as_str(), index)).collect();
    let mut positions = vec![None; blocks.len()];
    for (pos, block) in doc.body.iter().enumerate() {
        let Some(paragraph) = block.as_para() else { continue };
        if paragraph.props.style.as_deref() != Some("Heading1") {
            continue;
        }
        if let Some(&index) = wanted.get(paragraph.text.as_str()) {
            positions[index] = Some(pos);
        }
    }
    for (index, block) in blocks.iter().enumerate() {
        let Some(pos) = positions[index] else {
            // Keep the source rather than dropping it if a placeholder could not be placed.
            log::warn!("markdown: line {}: the Mermaid placeholder was not found; its source is kept as code", block.line);
            let paragraph = fallback_paragraph(doc, &block.source)?;
            doc.body.push(para_block(paragraph));
            continue;
        };
        let paragraph = if index >= mermaid::MAX_BLOCKS {
            log::warn!(
                "markdown: line {}: the document has more than {} Mermaid diagrams; this one is shown as code",
                block.line,
                mermaid::MAX_BLOCKS
            );
            fallback_paragraph(doc, &block.source)?
        } else {
            match mermaid::render(&block.source) {
                Ok(rendered) => diagram_paragraph(doc, rendered, &block.source)?,
                Err(err) => {
                    log::warn!("markdown: line {}: the Mermaid diagram could not be rendered ({err}); its source is shown as code", block.line);
                    fallback_paragraph(doc, &block.source)?
                }
            }
        };
        doc.body[pos] = para_block(paragraph);
    }
    Ok(())
}

fn diagram_paragraph(doc: &mut Document, rendered: mermaid::Rendered, source: &str) -> Result<Paragraph, String> {
    let media = doc.add_media(rendered.png, "png");
    let mut p = Paragraph::new();
    p.props.align = Some(Align::Center);
    let image = InlineObject::Image {
        media,
        w: rendered.width_pt,
        h: rendered.height_pt,
        alt: cap_alt(&mermaid::alt_text(source)),
        float: Float::default(),
        crop: [0.0; 4],
        fx: Default::default(),
        ole: None,
    };
    p.insert_object(0, image, &CharProps::default()).map_err(|e| format!("the diagram picture could not be placed: {e}"))?;
    Ok(p)
}

/// The source of a diagram that could not be rendered, as one Code paragraph that does not
/// split across pages and is skipped by spelling and grammar checking. Its Code style keeps the
/// source in a fenced block when Markdown is written again.
fn fallback_paragraph(doc: &mut Document, source: &str) -> Result<Paragraph, String> {
    ensure_code_style(doc);
    let mut p = Paragraph::new();
    p.props.style = Some("Code".into());
    p.props.keep_lines = Some(true);
    let props = CharProps { no_proof: Some(true), ..Default::default() };
    p.insert_text(0, source, &props).map_err(|e| format!("the diagram source could not be placed: {e}"))?;
    Ok(p)
}

fn ensure_code_style(doc: &mut Document) {
    if doc.styles.get("Code").is_some() {
        return;
    }
    let style = Style {
        id: "Code".into(),
        name: "Code".into(),
        kind: StyleKind::Paragraph,
        based_on: Some("Normal".into()),
        para: wordcraft_doc::props::ParaProps {
            space_after: Some(0.0),
            space_before: Some(0.0),
            line_spacing: Some(Default::default()),
            ..Default::default()
        },
        chr: CharProps { font: Some(craft_flow::MONO_FONT.to_string()), size: Some(10.0), ..Default::default() },
        ..Default::default()
    };
    Arc::make_mut(&mut doc.styles).upsert(style);
}
