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
    count_words_split(s).words()
}

/// Word's split of the word count for its Word Count dialog: "Non-Asian Words" and "Asian
/// Characters and Korean Words". The two always add up to [`count_words`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WordCountSplit {
    /// Tokens without Han, kana or Hangul, as [`count_words`] counts tokens.
    pub non_asian: usize,
    /// Each Han ideograph and kana as one, plus each token holding Hangul (Korean words are
    /// spaced) as one.
    pub asian_korean: usize,
}

impl WordCountSplit {
    /// The two counts added: [`count_words`].
    pub fn words(&self) -> usize {
        self.non_asian.saturating_add(self.asian_korean)
    }
}

impl std::ops::Add for WordCountSplit {
    type Output = Self;
    fn add(self, o: Self) -> Self {
        Self { non_asian: self.non_asian.saturating_add(o.non_asian), asian_korean: self.asian_korean.saturating_add(o.asian_korean) }
    }
}

impl std::ops::AddAssign for WordCountSplit {
    fn add_assign(&mut self, o: Self) {
        *self = *self + o;
    }
}

/// [`count_words`] split as Word's Word Count dialog reports it (#11672).
pub fn count_words_split(s: &str) -> WordCountSplit {
    // The half-width voiced sound marks belong to the kana before them, not a word of their own.
    let word_char = |c: char| c.is_alphanumeric() && !matches!(c, '\u{FF9E}' | '\u{FF9F}');
    let mut split = WordCountSplit::default();
    for w in s
        .split(|c: char| c.is_whitespace() || matches!(c, '\u{2014}' | '\u{2013}') || c == para::OBJ || is_cjk_word(c))
        .filter(|w| w.chars().any(word_char))
    {
        if w.chars().any(is_hangul) {
            split.asian_korean = split.asian_korean.saturating_add(1);
        } else {
            split.non_asian = split.non_asian.saturating_add(1);
        }
    }
    split.asian_korean = split.asian_korean.saturating_add(s.chars().filter(|c| is_cjk_word(*c)).count());
    split
}

/// Words in a generated list label split like [`count_words_split`]: whitespace- or em/en-dash-
/// separated tokens holding a letter or digit, so a CJK label such as 第十二章 is one Asian word
/// (how Word counts those is unverified); a token with a CJK or Hangul character is Asian.
fn count_label_words_split(s: &str) -> WordCountSplit {
    let mut split = WordCountSplit::default();
    for w in s.split(|c: char| c.is_whitespace() || matches!(c, '\u{2014}' | '\u{2013}')).filter(|w| w.chars().any(char::is_alphanumeric)) {
        if w.chars().any(|c| is_cjk_word(c) || is_hangul(c)) {
            split.asian_korean = split.asian_korean.saturating_add(1);
        } else {
            split.non_asian = split.non_asian.saturating_add(1);
        }
    }
    split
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

/// A Hangul letter or syllable (Korean), which Word counts as a Korean word by token. The
/// alphanumeric guard leaves out the unassigned code points inside the block ranges.
fn is_hangul(c: char) -> bool {
    matches!(c,
        '\u{1100}'..='\u{11FF}' // Jamo
        | '\u{3130}'..='\u{318F}' // compatibility Jamo
        | '\u{A960}'..='\u{A97F}' // Jamo extended-A
        | '\u{AC00}'..='\u{D7FF}' // syllables and Jamo extended-B
        | '\u{FFA0}'..='\u{FFDC}' // halfwidth Jamo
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

pub(crate) fn story_word_count_of(
    bl: &Blocks,
    numbering: &Numbering,
    styles: &styles::StyleSheet,
    counters: &mut numbering::Counters,
    depth: usize,
) -> WordCountSplit {
    if depth > 16 {
        return WordCountSplit::default();
    }
    let mut total = WordCountSplit::default();
    for b in bl {
        match &**b {
            Block::Para(p) => {
                let n = p.props.numbering.or_else(|| styles.resolve_para(&p.props).numbering).filter(|n| n.num != 0);
                if let Some(n) = n
                    && let Some((label, def)) = counters.next_label(numbering, n.num, n.level)
                    && !matches!(def.format, section::NumFormat::Bullet | section::NumFormat::None)
                {
                    total += count_label_words_split(&label);
                }
                total += count_words_split(&p.plain_text());
                if p.section.is_some() {
                    counters.section_break(numbering);
                }
            }
            Block::Table(t) => {
                for row in &t.rows {
                    for c in &row.cells {
                        total += story_word_count_of(&c.blocks, numbering, styles, counters, depth + 1);
                    }
                }
            }
        }
    }
    total
}
