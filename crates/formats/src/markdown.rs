//! Markdown import and export via `craft-markdown`, plus Mermaid diagram blocks.
//!
//! Before parsing, each top-level fenced `mermaid` block is swapped for a unique placeholder
//! heading (keeping every other line at its original line number). After import the placeholder
//! paragraph is replaced by a rendered diagram picture, or by one grouped, non-proofed code
//! paragraph when the diagram cannot be rendered. Any other fenced code block is left to
//! `craft-markdown` unchanged.

use std::sync::Arc;

use wordcraft_doc::para::{Float, InlineObject, cap_alt};
use wordcraft_doc::{Align, Block, CharProps, Document, Paragraph, SectionProps, para_block};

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
    if let Some(mut prepared) = prepare(text) {
        let doc = from_shared(import_shared(&prepared.text, page))?;
        let lines = if want_lines { block_lines(&doc, &prepared.text) } else { Vec::new() };
        let mut doc = doc;
        replace_blocks(&mut doc, &mut prepared.blocks)?;
        Ok((doc, lines))
    } else {
        let doc = from_shared(import_shared(text, page))?;
        let lines = if want_lines { block_lines(&doc, text) } else { Vec::new() };
        Ok((doc, lines))
    }
}

pub fn export(doc: &Document) -> Result<String, String> {
    let shared = to_shared(doc)?;
    let mut out = craft_markdown::export(&shared);
    restore_mermaid_fences(doc, &mut out);
    Ok(out)
}

/// Put each imported Mermaid diagram back as a fenced `mermaid` block instead of the picture
/// placeholder `craft-markdown` writes. The source comes from the picture's PNG text metadata
/// ([`mermaid::MERMAID_PNG_KEY`]), so it survives edits and a DOCX save/reopen.
fn restore_mermaid_fences(doc: &Document, out: &mut String) {
    let mut diagrams = Vec::new();
    collect_diagrams(&doc.body, doc, &mut diagrams);
    for (alt, source) in diagrams {
        let needle = format!("![{}](image.png)", escape(&alt));
        let Some(pos) = out.find(&needle) else { continue };
        let longest = source.lines().map(|l| l.chars().filter(|c| *c == '`').count()).max().unwrap_or(0);
        let fence = "`".repeat(3.max(longest + 1));
        let block = format!("{fence}mermaid\n{}\n{fence}", source.trim_end_matches('\n'));
        out.replace_range(pos..pos + needle.len(), &block);
    }
}

fn collect_diagrams(blocks: &[Arc<Block>], doc: &Document, out: &mut Vec<(String, String)>) {
    for block in blocks {
        match block.as_ref() {
            Block::Para(p) => collect_para_diagrams(p, doc, out),
            Block::Table(t) => {
                for row in &t.rows {
                    for cell in &row.cells {
                        collect_diagrams(&cell.blocks, doc, out);
                    }
                }
            }
        }
    }
}

fn collect_para_diagrams(p: &Paragraph, doc: &Document, out: &mut Vec<(String, String)>) {
    for obj in &p.objects {
        let InlineObject::Image { media, alt, .. } = obj else { continue };
        if !alt.starts_with("Mermaid diagram") {
            continue;
        }
        let Some(bytes) = doc.media.get(media) else { continue };
        let Ok(image) = craft_image_codecs::decode(bytes) else { continue };
        if let Some((_, source)) = image.meta.text.into_iter().find(|(k, _)| k == mermaid::MERMAID_PNG_KEY) {
            out.push((alt.clone(), source));
        }
    }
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
    let mut lines: Vec<String> = text.split('\n').map(str::to_string).collect();
    let mut blocks = Vec::with_capacity(scanned.len());
    for (i, block) in scanned.into_iter().enumerate() {
        let token = placeholder_token(text, i);
        let placeholder = format!("{}# {token}", " ".repeat(block.indent));
        lines[block.start] = placeholder;
        for line in &mut lines[block.start + 1..=block.end] {
            line.clear();
        }
        blocks.push(BlockPlan { placeholder: token, source: block.source, line: block.start + 1 });
    }
    Some(Prepared { text: lines.join("\n"), blocks })
}

/// A heading token absent from the source, so it can only be the placeholder we inserted.
fn placeholder_token(text: &str, index: usize) -> String {
    let mut nonce = 0usize;
    loop {
        let token = format!("\u{E000}wordcraft-mermaid-{index}-{nonce}\u{E001}");
        if !text.contains(&token) {
            return token;
        }
        nonce += 1;
    }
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
    let mut i = 0usize;
    while i < lines.len() {
        let trimmed = lines[i].trim_start_matches(' ');
        if lines[i].len() - trimmed.len() <= 3 && trimmed.starts_with("<!--") {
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
        let Some((ch, len, indent, info)) = fence_open(lines[i]) else {
            i += 1;
            continue;
        };
        let start = i;
        i += 1;
        while i < lines.len() && !fence_close(lines[i], ch, len) {
            i += 1;
        }
        let closed = i < lines.len();
        let content_end = i;
        let end = if closed { i } else { lines.len().saturating_sub(1) };
        if is_mermaid(info) {
            let source = lines[start + 1..content_end].iter().map(|l| strip_up_to(l, indent)).collect::<Vec<_>>().join("\n");
            out.push(Scanned { start, end, indent, source });
        }
        i = if closed { i + 1 } else { i };
    }
    out
}

/// Replace each placeholder heading with its rendered diagram picture, or with one grouped code
/// paragraph holding the original Mermaid source when rendering fails.
fn replace_blocks(doc: &mut Document, blocks: &mut [BlockPlan]) -> Result<(), String> {
    for (index, block) in blocks.iter().enumerate() {
        let Some(pos) = doc.body.iter().position(|b| b.as_para().is_some_and(|p| p.plain_text() == block.placeholder)) else {
            log::warn!("markdown: line {}: the Mermaid placeholder was not found; the block was left out", block.line);
            continue;
        };
        let paragraph = if index >= mermaid::MAX_BLOCKS {
            log::warn!(
                "markdown: line {}: the document has more than {} Mermaid diagrams; this one is shown as code",
                block.line,
                mermaid::MAX_BLOCKS
            );
            fallback_paragraph(&block.source)?
        } else {
            match mermaid::render(&block.source) {
                Ok(rendered) => diagram_paragraph(doc, rendered, &block.source)?,
                Err(err) => {
                    log::warn!("markdown: line {}: the Mermaid diagram could not be rendered ({err}); its source is shown as code", block.line);
                    fallback_paragraph(&block.source)?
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

/// The source of a diagram that could not be rendered, as one code paragraph that does not
/// split across pages and is skipped by spelling and grammar checking.
fn fallback_paragraph(source: &str) -> Result<Paragraph, String> {
    let mut p = Paragraph::new();
    p.props.keep_lines = Some(true);
    p.props.space_before = Some(0.0);
    p.props.space_after = Some(0.0);
    let props = CharProps { font: Some(craft_flow::MONO_FONT.to_string()), size: Some(10.0), no_proof: Some(true), ..Default::default() };
    p.insert_text(0, source, &props).map_err(|e| format!("the diagram source could not be placed: {e}"))?;
    Ok(p)
}
