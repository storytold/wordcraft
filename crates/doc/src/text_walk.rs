use super::block::{Block, Blocks};
use super::parts::PartKind;
use super::position::Path;
use super::{InlineObject, Numbering, numbering, para, section, styles};

/// Words in `s`, as Word counts them: tokens separated by whitespace or an em or en dash
/// (U+2014, U+2013: "stopped—then" and "pages 10–12" are two and three words, #7223) that contain
/// at least one alphanumeric char (a hyphen-minus, non-breaking hyphen or apostrophe doesn't
/// separate), plus each Han ideograph and kana as a word of its own (Chinese and Japanese
/// are written without spaces, #4547; Korean is spaced, so Hangul counts by tokens).
pub fn count_words(s: &str) -> usize {
    // The half-width voiced sound marks belong to the kana before them, not a word of their own.
    let word_char = |c: char| c.is_alphanumeric() && !matches!(c, '\u{FF9E}' | '\u{FF9F}');
    let tokens = s
        // A column break (U+000E) separates like the other breaks, but isn't whitespace to Unicode.
        .split(|c: char| c.is_whitespace() || matches!(c, '\u{2014}' | '\u{2013}' | para::COLUMN_BREAK) || c == para::OBJ || is_cjk_word(c))
        .filter(|w| w.chars().any(word_char))
        .count();
    tokens.saturating_add(s.chars().filter(|c| is_cjk_word(*c)).count())
}

/// Words in a generated list label: whitespace- or em/en-dash-separated tokens holding a letter
/// or digit, so a CJK label such as 第十二章 stays one word (how Word counts those is unverified).
fn count_label_words(s: &str) -> usize {
    s.split(|c: char| c.is_whitespace() || matches!(c, '\u{2014}' | '\u{2013}')).filter(|w| w.chars().any(char::is_alphanumeric)).count()
}

/// A Han ideograph or kana letter (not CJK punctuation), which Word counts as one word.
fn is_cjk_word(c: char) -> bool {
    matches!(c,
        '\u{3005}'..='\u{3007}' // 々 〆 〇
        | '\u{3031}'..='\u{3035}' | '\u{303B}' // vertical kana repeat marks, 〻
        | '\u{3040}'..='\u{30FF}' // hiragana, katakana
        | '\u{31F0}'..='\u{31FF}' // katakana phonetic extensions
        | '\u{3400}'..='\u{4DBF}' // extension A
        | '\u{4E00}'..='\u{9FFF}' // unified ideographs
        | '\u{F900}'..='\u{FAFF}' // compatibility ideographs
        | '\u{FF66}'..='\u{FF9D}' // half-width katakana
        | '\u{1B000}'..='\u{1B16F}' // kana supplement and extended
        | '\u{20000}'..='\u{3FFFF}' // extensions B and later
    ) && c.is_alphanumeric()
}

/// Characters in `s`, as the Word Count dialog counts them ("Characters (with spaces)"):
/// paragraph breaks aren't characters (#2797).
pub fn count_chars(s: &str) -> usize {
    s.chars().filter(|c| *c != '\n' && *c != '\r').count()
}

/// Characters in `s` ignoring every whitespace character, as the Word Count dialog counts them
/// ("Characters (no spaces)"; #2797).
pub fn count_chars_no_spaces(s: &str) -> usize {
    s.chars().filter(|c| !c.is_whitespace()).count()
}

/// How deep in nested tables [`Document::para_paths`] goes: cells below this are skipped.
pub const PARA_WALK_DEPTH: usize = 16;

/// The note and text box stories an object shows, for `Document::reachable`.
pub(crate) fn notes_and_boxes(o: &InlineObject) -> Vec<(u32, &'static [PartKind])> {
    match o {
        InlineObject::NoteRef { id, .. } => vec![(*id, &[PartKind::Footnote, PartKind::Endnote][..])],
        o => o.text_boxes().into_iter().map(|id| (id, &[PartKind::TextBox][..])).collect(),
    }
}

pub(crate) fn walk(bl: &Blocks, prefix: &mut Vec<u32>, out: &mut Vec<Path>, depth: usize) {
    if depth > PARA_WALK_DEPTH {
        return;
    }
    for (i, b) in bl.iter().enumerate() {
        crate::work::steps(1);
        prefix.push(i as u32);
        match &**b {
            Block::Para(_) => out.push(Path(prefix.clone())),
            Block::Table(t) => {
                for (r, row) in t.rows.iter().enumerate() {
                    for (c, cell) in row.cells.iter().enumerate() {
                        prefix.push(r as u32);
                        prefix.push(c as u32);
                        walk(&cell.blocks, prefix, out, depth + 1);
                        prefix.pop();
                        prefix.pop();
                    }
                }
            }
        }
        prefix.pop();
    }
}

/// [`walk`] for the paragraphs from path `a` to `b` inclusive, skipping the blocks outside.
pub(crate) fn walk_between(bl: &Blocks, prefix: &mut Vec<u32>, out: &mut Vec<Path>, depth: usize, (a, b): (&[u32], &[u32])) {
    use std::cmp::Ordering::{Greater, Less};
    if depth > PARA_WALK_DEPTH {
        return;
    }
    // Where the paths starting with `q` lie against `x`: all before, all after, or either.
    let side = |q: &[u32], x: &[u32]| {
        let m = q.len().min(x.len());
        q[..m].cmp(&x[..m])
    };
    for (i, blk) in bl.iter().enumerate() {
        prefix.push(i as u32);
        if side(prefix, b) == Greater {
            prefix.pop();
            break;
        }
        if side(prefix, a) != Less {
            match &**blk {
                Block::Para(_) => {
                    if prefix.as_slice() >= a && prefix.as_slice() <= b {
                        out.push(Path(prefix.clone()));
                    }
                }
                Block::Table(t) => {
                    for (r, row) in t.rows.iter().enumerate() {
                        for (c, cell) in row.cells.iter().enumerate() {
                            prefix.push(r as u32);
                            prefix.push(c as u32);
                            if side(prefix, a) != Less && side(prefix, b) != Greater {
                                walk_between(&cell.blocks, prefix, out, depth + 1, (a, b));
                            }
                            prefix.pop();
                            prefix.pop();
                        }
                    }
                }
            }
        }
        prefix.pop();
    }
}

/// Which text of a paragraph [`text_of`] collects.
#[derive(Clone, Copy)]
pub(crate) enum TextMode {
    /// Every run, tracked deletions included ([`Paragraph::plain_text`]).
    Plain,
    /// As shown on screen ([`Paragraph::shown_text`]).
    Shown,
    /// Without tracked deletions ([`Paragraph::final_text`]).
    Final,
    /// Displayed characters without tracked deletions ([`Paragraph::shown_final_text`]).
    ShownFinal,
}

pub(crate) fn text_of(bl: &Blocks, out: &mut String, depth: usize, mode: TextMode) {
    if depth > 16 {
        return;
    }
    for b in bl {
        match &**b {
            Block::Para(p) => {
                out.push_str(&match mode {
                    TextMode::Plain => p.plain_text(),
                    TextMode::Shown => p.shown_text(),
                    TextMode::Final => p.final_text(),
                    TextMode::ShownFinal => p.shown_final_text(),
                });
                out.push('\n');
            }
            Block::Table(t) => {
                for row in &t.rows {
                    let mut cells = Vec::new();
                    for c in &row.cells {
                        let mut s = String::new();
                        text_of(&c.blocks, &mut s, depth + 1, mode);
                        cells.push(s.trim_end_matches('\n').replace('\n', " "));
                    }
                    out.push_str(&cells.join("\t"));
                    out.push('\n');
                }
            }
        }
    }
}

/// Final text for counts. Keep the row and cell separators of `text_of`, but use an
/// explicit stack: an imported table can be deeper than that general text walk goes.
/// Only the word count of a selection joins adjacent paragraphs across deleted marks.
pub(crate) fn counted_text_of(bl: &Blocks, join_marks: bool) -> String {
    enum Part<'a> {
        Blocks(&'a [std::sync::Arc<Block>]),
        Rows(&'a [crate::Row]),
        Cells(&'a [crate::Cell]),
        EndCell { start: usize, last: bool },
    }
    let mut out = String::new();
    let mut pending = Vec::new();
    let mut part = Part::Blocks(bl);
    loop {
        match part {
            Part::Blocks(mut blocks) => {
                while let Some((block, rest)) = blocks.split_first() {
                    blocks = rest;
                    match &**block {
                        Block::Para(p) => {
                            out.push_str(&p.final_text());
                            let join = join_marks && p.mark.del.is_some() && rest.first().is_some_and(|b| b.as_para().is_some());
                            if !join {
                                out.push('\n');
                            }
                        }
                        Block::Table(t) => {
                            pending.push(Part::Blocks(rest));
                            pending.push(Part::Rows(&t.rows));
                            break;
                        }
                    }
                }
            }
            Part::Rows(rows) => {
                if let Some((row, rest)) = rows.split_first() {
                    pending.push(Part::Rows(rest));
                    pending.push(Part::Cells(&row.cells));
                }
            }
            Part::Cells(cells) => {
                if let Some((cell, rest)) = cells.split_first() {
                    pending.push(Part::Cells(rest));
                    pending.push(Part::EndCell { start: out.len(), last: rest.is_empty() });
                    pending.push(Part::Blocks(&cell.blocks));
                } else {
                    out.push('\n');
                }
            }
            Part::EndCell { start, last } => {
                let cell = out.split_off(start);
                out.push_str(&cell.trim_end_matches('\n').replace('\n', " "));
                if !last {
                    out.push('\t');
                }
            }
        }
        let Some(next) = pending.pop() else { break };
        part = next;
    }
    if out.ends_with('\n') {
        out.pop();
    }
    out
}

fn empty_on_accept(p: &para::Paragraph) -> bool {
    p.runs.iter().all(|r| r.len == 0 || r.props.del.is_some())
}

/// The blocks to count, and whether removing the last paragraph after a table leaves a
/// new, default paragraph (`Document::remove_block`). Its style can supply a number too.
fn on_accept(bl: &Blocks) -> (&[std::sync::Arc<Block>], bool) {
    // Accept All works backwards. Trailing deletions stop at a section break or the
    // only paragraph left in this story or cell, which keeps its list properties.
    let first_para = bl.iter().position(|b| b.as_para().is_some()).unwrap_or(bl.len());
    let mut blocks = bl.as_slice();
    while let Some((last, rest)) = blocks.split_last()
        && rest.len() > first_para
        && last.as_para().is_some_and(|p| p.mark.del.is_some() && p.section.is_none() && empty_on_accept(p))
    {
        blocks = rest;
    }
    (blocks, blocks.len() < bl.len() && blocks.last().is_some_and(|b| b.as_table().is_some()))
}

pub(crate) fn story_word_count_of(bl: &Blocks, numbering: &Numbering, styles: &styles::StyleSheet, counters: &mut numbering::Counters) -> usize {
    let label_words = |props: &crate::ParaProps, counters: &mut numbering::Counters| {
        let n = props.numbering.or_else(|| styles.resolve_para(props).numbering).filter(|n| n.num != 0);
        if let Some(n) = n
            && let Some((label, def)) = counters.next_label(numbering, n.num, n.level)
            && !matches!(def.format, section::NumFormat::Bullet | section::NumFormat::None)
        {
            count_label_words(&label)
        } else {
            0
        }
    };
    let mut total = 0usize;
    let mut prefix = None::<String>;
    // Tables can nest deeper than the paragraph walk. Keep one iterator per open table
    // so that the next label after a table follows all its cells, in reading order.
    let mut tables = Vec::new();
    let (mut blocks, mut default_after) = on_accept(bl);
    loop {
        if let Some((block, rest)) = blocks.split_first() {
            blocks = rest;
            match &**block {
                Block::Para(p) => {
                    // A deleted mark joins only to a following paragraph, never across a table.
                    // The first paragraph supplies the number unless it disappears altogether.
                    let join_next = p.mark.del.is_some() && rest.first().is_some_and(|b| b.as_para().is_some());
                    if join_next && empty_on_accept(p) {
                        continue;
                    }
                    let mut text = p.final_text();
                    if let Some(mut start) = prefix.take() {
                        start.push_str(&text);
                        text = start;
                    } else {
                        total = total.saturating_add(label_words(&p.props, counters));
                    }
                    if join_next {
                        prefix = Some(text);
                        continue;
                    }
                    total = total.saturating_add(count_words(&text));
                    if p.section.is_some() {
                        counters.section_break(numbering);
                    }
                    continue;
                }
                Block::Table(t) => tables.push((rest, default_after, t.rows.iter().flat_map(|r| &r.cells))),
            }
        } else if default_after {
            total = total.saturating_add(label_words(&crate::ParaProps::default(), counters));
        }
        let Some((rest, after, cells)) = tables.last_mut() else { break };
        if let Some(cell) = cells.next() {
            (blocks, default_after) = on_accept(&cell.blocks);
        } else {
            (blocks, default_after) = (*rest, *after);
            tables.pop();
        }
    }
    total
}
