//! Markdown import and export via `craft-markdown`.

use std::collections::HashMap;

use craft_flow::CODE_STYLE;
use wordcraft_doc::{Block, Document, SectionProps};

pub use craft_markdown::{Refs, escape, parse, parse_inlines};

use crate::{from_shared, shared_section, to_shared};

pub fn import(text: &str) -> Result<Document, String> {
    from_shared(craft_markdown::import(text))
}

pub fn import_on(text: &str, page: &SectionProps) -> Result<Document, String> {
    from_shared(craft_markdown::import_on(text, &shared_section(page)?))
}

/// Bytes of source that the searches for blocks' first words may read in all, as a multiple of the
/// text's length, plus [`SEARCH_BUDGET_MIN`]. Once they have read that much, each search reads at
/// most [`NEAR_LINES`] lines.
const SEARCH_BUDGET: usize = 64;
const SEARCH_BUDGET_MIN: usize = 1 << 20;
/// Lines one search reads once [`SEARCH_BUDGET`] is spent. Every block moves the next search
/// down at least one line, so each line is read by at most this many searches.
const NEAR_LINES: usize = 64;

/// [`import_on`] returning the document and the 0-based starting line of each top-level block.
pub fn import_on_with_lines(text: &str, page: &SectionProps) -> Result<(Document, Vec<usize>), String> {
    let doc = import_on(text, page)?;
    let src_lines: Vec<&str> = text.strip_prefix('\u{FEFF}').unwrap_or(text).lines().collect();
    let mut out = Vec::with_capacity(doc.body.len());
    let mut cursor = 0usize;
    let mut budget = text.len().saturating_mul(SEARCH_BUDGET).saturating_add(SEARCH_BUDGET_MIN);
    // A word a search read to the end without finding, by the line that search started on.
    let mut absent: HashMap<&str, usize> = HashMap::new();
    // The first line from which no line has text outside a code fence and an HTML comment.
    let mut no_text_from = usize::MAX;
    let (code_blank, comment) = code_blanks(&src_lines);
    // Built on the first lookup of a blank code line.
    let mut code_stops: Option<Vec<usize>> = None;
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
        let hit = if needle.is_empty() || absent.get(needle).is_some_and(|&from| from <= cursor) {
            None
        } else {
            let end = if budget > 0 { src_lines.len() } else { cursor.saturating_add(NEAR_LINES).min(src_lines.len()) };
            let hit = src_lines.get(cursor..end).unwrap_or_default().iter().position(|l| {
                budget = budget.saturating_sub(l.len() + 1);
                l.contains(needle)
            });
            if hit.is_none() && end == src_lines.len() {
                absent.insert(needle, cursor);
            }
            hit
        };
        if let Some(rel) = hit {
            found = cursor + rel;
            cursor = found + 1;
            if matches!(block.as_ref(), Block::Table(_)) {
                while src_lines.get(cursor).is_some_and(|l| l.trim_start().starts_with('|')) {
                    cursor += 1;
                }
            }
        } else if cursor >= src_lines.len() {
            found = src_lines.len();
        } else if let Some(at) = blank_code_line(block, needle, &src_lines, &code_blank, &comment, &mut code_stops, cursor) {
            found = at;
            cursor = (at + 1).min(src_lines.len());
        } else if cursor < no_text_from {
            // A block whose first word is not in the source as written (an entity, an escape)
            // starts at the next line with text that is neither a code fence nor part of an HTML
            // comment, and the next search starts after it.
            let comment_from = comment.get(cursor..).unwrap_or_default();
            match src_lines[cursor..].iter().zip(comment_from).position(|(l, &in_comment)| !in_comment && !l.trim().is_empty() && !is_fence(l)) {
                Some(rel) => {
                    found = cursor + rel;
                    cursor = found + 1;
                }
                None => no_text_from = cursor,
            }
        }
        out.push(found.min(src_lines.len()));
    }
    Ok((doc, out))
}

/// The line of a blank code line: the first blank line of a code block (see [`code_blanks`]) at
/// or after `cursor`, when only blank lines, fences and HTML comment lines come before it.
/// `src_lines.len()` when the text ends first, and `None` when a line with other text comes first.
/// `stops` comes from [`code_line_stops`], so each call reads one line.
fn blank_code_line(
    block: &Block,
    needle: &str,
    src_lines: &[&str],
    code_blank: &[bool],
    comment: &[bool],
    stops: &mut Option<Vec<usize>>,
    cursor: usize,
) -> Option<usize> {
    let Block::Para(p) = block else { return None };
    if !needle.is_empty() || p.props.style.as_deref() != Some(CODE_STYLE) {
        return None;
    }
    #[cfg(test)]
    LINES_READ.with(|n| n.set(n.get() + 1));
    let stops = stops.get_or_insert_with(|| code_line_stops(src_lines, code_blank, comment));
    let at = stops.get(cursor).copied().unwrap_or(src_lines.len());
    if at >= src_lines.len() {
        Some(src_lines.len())
    } else if code_blank.get(at).copied().unwrap_or(false) {
        Some(at)
    } else {
        None
    }
}

/// For each line, the first line at or after it that is a blank code line or a line with text that
/// is neither a fence nor part of an HTML comment; the line count when there is none.
fn code_line_stops(src_lines: &[&str], code_blank: &[bool], comment: &[bool]) -> Vec<usize> {
    let mut stops = vec![src_lines.len(); src_lines.len()];
    let mut next = src_lines.len();
    for (i, l) in src_lines.iter().enumerate().rev() {
        #[cfg(test)]
        LINES_READ.with(|n| n.set(n.get() + 1));
        let stop =
            if l.trim().is_empty() { code_blank.get(i).copied().unwrap_or(false) } else { !is_fence(l) && !comment.get(i).copied().unwrap_or(false) };
        if stop {
            next = i;
        }
        stops[i] = next;
    }
    stops
}

#[cfg(test)]
thread_local! {
    /// Lines read while looking for blank code lines, for tests that bound that work.
    pub(crate) static LINES_READ: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// The run of a code fence, as `craft-markdown` reads one: its character and length.
fn fence_run(line: &str) -> Option<(char, usize)> {
    if is_indented_code(line) {
        return None;
    }
    let t = line.trim_start_matches([' ', '\t']);
    let c = t.chars().next().filter(|&c| c == '`' || c == '~')?;
    let n = t.chars().take_while(|&x| x == c).count();
    if n < 3 || (c == '`' && t.get(n..).is_some_and(|info| info.contains('`'))) {
        return None;
    }
    Some((c, n))
}

fn is_fence(line: &str) -> bool {
    fence_run(line).is_some()
}

/// Whether a line starts a list item: a bullet (`-`, `+`, `*`) or one to nine digits and `.` or `)`,
/// then a space or the end of the line.
fn starts_list_item(line: &str) -> bool {
    let t = line.trim_start_matches(' ');
    let len = if t.starts_with(['-', '+', '*']) {
        1
    } else {
        let digits = t.bytes().take_while(u8::is_ascii_digit).count();
        if !(1..=9).contains(&digits) || !t.get(digits..).unwrap_or("").starts_with(['.', ')']) {
            return false;
        }
        digits + 1
    };
    let rest = t.get(len..).unwrap_or("");
    rest.is_empty() || rest.starts_with([' ', '\t'])
}

/// Whether `craft-markdown` reads a line with text as indented code: four columns or more of
/// leading spaces and tabs, with tab stops of 4.
fn is_indented_code(line: &str) -> bool {
    let mut col = 0;
    for c in line.chars() {
        match c {
            ' ' => col += 1,
            '\t' => col += 4 - col % 4,
            _ => break,
        }
        if col >= 4 {
            return true;
        }
    }
    false
}

/// For each line, whether it is a blank line of a code block: inside a fenced block, or between
/// two indented code lines with only blank lines between them. The second list holds, for each
/// line, whether it is part of an HTML comment that starts at the left margin.
fn code_blanks(src_lines: &[&str]) -> (Vec<bool>, Vec<bool>) {
    // Forward: whether a blank line is inside a fence, or follows an indented code line.
    let mut open: Option<(char, usize)> = None;
    let mut after_indented = false;
    // Inside an HTML comment, which runs to the first line that contains `-->`. Only a comment that
    // starts outside a list counts, indented by at most three spaces: one in a list item ends with
    // the item.
    let mut in_comment = false;
    // Whether the lines are in a list: from a list item's line to the next line with text at the
    // left margin that does not start an item.
    let mut in_list = false;
    let forward: Vec<(bool, bool, bool)> = src_lines
        .iter()
        .map(|l| {
            let blank = l.trim().is_empty();
            if in_comment {
                in_comment = !l.contains("-->");
                return (false, false, true);
            }
            if open.is_none() && !blank && !is_indented_code(l) {
                if starts_list_item(l) {
                    in_list = true;
                } else if !l.starts_with([' ', '\t']) {
                    in_list = false;
                }
            }
            if open.is_none() && !in_list && !is_indented_code(l) && l.trim_start_matches(' ').starts_with("<!--") {
                in_comment = !l.contains("-->");
                after_indented = false;
                return (false, false, true);
            }
            match (open, fence_run(l)) {
                (None, Some(run)) => {
                    open = Some(run);
                    after_indented = false;
                    (false, false, false)
                }
                (Some((c, n)), Some((c2, n2))) if c2 == c && n2 >= n && l.trim_start_matches([' ', '\t']).trim_start_matches(c).trim().is_empty() => {
                    open = None;
                    (false, false, false)
                }
                (Some(_), _) => (blank, false, false),
                (None, None) => {
                    if !blank {
                        after_indented = is_indented_code(l);
                    }
                    (false, blank && after_indented, false)
                }
            }
        })
        .collect();
    // Backward: a blank line after an indented code line is a code line only when another
    // indented code line follows it.
    let mut out = vec![false; src_lines.len()];
    let mut comment = vec![false; src_lines.len()];
    let mut before_indented = false;
    for (i, l) in src_lines.iter().enumerate().rev() {
        let (fenced, after, in_comment) = forward[i];
        if !l.trim().is_empty() {
            before_indented = is_indented_code(l) && fence_run(l).is_none();
        }
        out[i] = fenced || (after && before_indented);
        comment[i] = in_comment;
    }
    (out, comment)
}

pub fn export(doc: &Document) -> Result<String, String> {
    Ok(craft_markdown::export(&to_shared(doc)?))
}
