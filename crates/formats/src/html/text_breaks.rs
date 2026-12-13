//! Line breaks an HTML clipboard fragment lost with its page's style sheet, read back from the
//! plain text of the same copy.

use std::borrow::Cow;
use std::ops::Range;

use craft_html::{Lexer, Options, Token, reference};

/// Elements whose content is not text of the page.
const DROP: [&str; 4] = ["head", "script", "style", "title"];
/// Elements that go on with the line they are in; every other tag ends the run of text.
const INLINE: [&str; 32] = [
    "a", "abbr", "acronym", "b", "bdi", "bdo", "big", "cite", "code", "data", "del", "dfn", "em", "font", "i", "ins", "kbd", "label", "mark", "q",
    "s", "samp", "small", "span", "strike", "strong", "sub", "sup", "time", "tt", "u", "var",
];
/// Bytes of plain text searched or compared in vain before the rest of the HTML is left as it is,
/// so a hostile pair of payloads can't take quadratic time.
const MAX_MISSED: usize = 256 << 20;
/// What matching a piece of text costs besides its bytes, in the same unit as `MAX_MISSED`.
const PIECE_COST: usize = 32;

/// `html` with a `<br>` for each line feed in its text that is a line break in `text`, the plain
/// text of the same copy.
///
/// A line feed in HTML is a space unless CSS (`white-space: pre-wrap`) says otherwise, and a copied
/// fragment may come without that CSS: Firefox never writes it. The browser made the plain text with
/// the style sheet at hand, so there a kept line feed is a line break and one that only wraps the
/// page's source is a space. Text of the HTML that the plain text doesn't have stays as it is.
pub fn keep_text_breaks<'a>(html: &'a str, text: &str) -> Cow<'a, str> {
    if !text.contains('\n') {
        return Cow::Borrowed(html);
    }
    let text = Words::of_text(text);
    let mut breaks: Vec<Range<usize>> = Vec::new();
    let (mut from, mut missed) = (0, 0_usize);
    // Every run moves `from` on, also one with no line feed to keep: words that come again later
    // are then found in their own place.
    for run in runs(html) {
        let Some(rest) = text.words.get(from..).filter(|_| missed < MAX_MISSED) else { break };
        let Some(starts) = locate(rest, &run, &mut missed, MAX_MISSED) else {
            missed = missed.saturating_add(rest.len());
            continue;
        };
        let starts: Vec<usize> = starts.iter().map(|s| from + s).collect();
        // Where the character at `o` in the run's words is in the plain text's.
        let place = |o: usize| {
            let k = run.glued.partition_point(|g| g.0 <= o);
            starts.get(k).map_or(0, |s| s + o - run.base(k))
        };
        let mut mine: Vec<Range<usize>> = Vec::new();
        // At most as many line feeds as the plain text has in the gap: more are the page's source.
        // `feeds` is sorted by gap, so the plain text's feeds are counted once per gap.
        let mut kept = (usize::MAX, 0, 0); // (gap, feeds the plain text has there, kept so far)
        for &(gap, ref range) in &run.feeds {
            if kept.0 != gap {
                kept = (gap, text.feeds_at(place(gap)), 0);
            }
            if kept.2 < kept.1 {
                kept.2 += 1;
                mine.push(range.clone());
            }
        }
        // A tag with no line feed beside it, where the plain text has a line break: the page's style
        // sheet made a block of an inline element. One break, between the elements.
        let spaced = run.soft.iter().filter(|(gap, _)| text.feeds_at(place(*gap)) > 0);
        let glued = run.glued.iter().enumerate().filter(|(k, _)| {
            let (before, after) = (starts.get(*k), starts.get(k + 1));
            // The next piece of text starts one character later than the last one ended: a space.
            after.zip(before).is_some_and(|(a, b)| *a > b + run.base(k + 1) - run.base(*k)) && after.is_some_and(|a| text.feeds_at(a - 1) > 0)
        });
        // The spaces beside the tags go with the break: they would stay at the edge of a line.
        let edge = |at: usize| {
            let before = html.get(..at).unwrap_or_default().trim_end_matches([' ', '\t']).len();
            let after = html.get(at..).unwrap_or_default().trim_start_matches([' ', '\t']);
            before..html.len() - after.len()
        };
        mine.extend(spaced.map(|(_, at)| edge(*at)).chain(glued.map(|(_, (_, at))| edge(*at))));
        mine.sort_by_key(|r| r.start);
        breaks.extend(mine);
        // The space after the run's last word also starts the next run.
        from = place(run.words.len() - 1);
    }
    if breaks.is_empty() {
        return Cow::Borrowed(html);
    }
    let mut out = String::with_capacity(html.len() + breaks.len() * 4);
    let mut done = 0;
    for r in breaks {
        out.push_str(html.get(done..r.start).unwrap_or_default());
        out.push_str("<br>");
        done = r.end;
    }
    out.push_str(html.get(done..).unwrap_or_default());
    Cow::Owned(out)
}

impl Words {
    /// The number of lines the plain text has at offset `at`, a space.
    fn feeds_at(&self, at: usize) -> usize {
        let first = self.feeds.partition_point(|f| f.0 < at);
        self.feeds.get(first..).map_or(0, |r| r.iter().take_while(|f| f.0 == at).count())
    }

    /// Where piece `k` of the words starts: they are cut where tags meet with no space.
    fn base(&self, k: usize) -> usize {
        k.checked_sub(1).and_then(|k| self.glued.get(k)).map_or(0, |g| g.0)
    }

    /// The pieces the words are cut into where tags meet with no space.
    fn pieces(&self) -> impl Iterator<Item = &str> {
        let cuts = std::iter::once(0).chain(self.glued.iter().map(|g| g.0)).chain(std::iter::once(self.words.len()));
        let ends = cuts.clone().skip(1);
        cuts.zip(ends).filter_map(|(a, b)| self.words.get(a..b))
    }
}

/// Where the pieces of `run` start in `rest`, the plain text's words, or `None` if they aren't
/// there. A piece follows the one before it as it is (the tag is in the middle of a word) or after
/// a space: there the plain text may have a line break. `work` counts the bytes compared in vain
/// (every candidate's, matched pieces too, and each piece costs `PIECE_COST` more), and the search stops
/// once it reaches `limit`.
fn locate(rest: &str, run: &Words, work: &mut usize, limit: usize) -> Option<Vec<usize>> {
    let mut pieces = run.pieces();
    let first = pieces.next()?;
    let others: Vec<&str> = pieces.collect();
    let mut from = 0;
    while *work < limit {
        let start = from + rest.get(from..)?.find(first)?;
        let mut starts = vec![start];
        let mut end = start + first.len();
        let mut cost = 0;
        for piece in &others {
            let after = rest.get(end..).unwrap_or_default();
            let space = usize::from(!after.starts_with(piece) && after.starts_with(' '));
            if !after.get(space..).is_some_and(|a| a.starts_with(piece)) {
                cost = piece.len();
                break;
            }
            end += space;
            starts.push(end);
            end += piece.len();
        }
        if starts.len() == others.len() + 1 {
            return Some(starts);
        }
        *work = work.saturating_add(end - start + cost + starts.len() * PIECE_COST);
        from = start + 1;
    }
    None
}

/// Text with every run of white space as one space, and one at each end.
struct Words {
    words: String,
    /// The line feeds between two words, in order: the offset in `words` of the space that stands
    /// for them, and where they are in the source.
    feeds: Vec<(usize, Range<usize>)>,
    /// Line feeds since the last word.
    pending: Vec<Range<usize>>,
    /// The `\r` just before this character, to go with a `\n` that follows it.
    cr: Option<Range<usize>>,
    /// Where a tag ends one element and starts the next since the last word: the source offset a
    /// break between them goes at.
    joint: Option<usize>,
    /// Tags that meet with no space between two words: their offset in `words`, and the source
    /// offset of the break.
    glued: Vec<(usize, usize)>,
    /// Tags with a space, but no line feed, between two words: the offset of the space, and the
    /// source offset of the break.
    soft: Vec<(usize, usize)>,
}

impl Words {
    fn new() -> Words {
        Words { words: " ".into(), feeds: Vec::new(), pending: Vec::new(), cr: None, joint: None, glued: Vec::new(), soft: Vec::new() }
    }

    fn of_text(text: &str) -> Words {
        let mut w = Words::new();
        for (i, c) in text.char_indices() {
            w.push(c, i..i + c.len_utf8());
        }
        w.end()
    }

    /// Add a character found at `at` in the source.
    fn push(&mut self, c: char, at: Range<usize>) {
        // A `\r\n` is one line feed: its range takes in the `\r`, or the importer would make a
        // second break of it.
        let cr = self.cr.take();
        if c.is_whitespace() {
            let at = match cr {
                Some(r) if c == '\n' && r.end == at.start => r.start..at.end,
                _ => at,
            };
            if c == '\r' {
                self.cr = Some(at.clone());
            }
            if c == '\n' && !self.is_empty() {
                self.pending.push(at);
            }
            if !self.words.ends_with(' ') {
                self.words.push(' ');
            }
            return;
        }
        let gap = self.words.len() - 1;
        if let Some(at) = self.joint.take() {
            if !self.words.ends_with(' ') {
                self.glued.push((self.words.len(), at));
            } else if self.pending.is_empty() && !self.is_empty() {
                self.soft.push((gap, at));
            }
        }
        self.feeds.extend(self.pending.drain(..).map(|r| (gap, r)));
        self.words.push(c);
    }

    /// A start tag of an inline element at `at`: a break goes before it, unless an end tag came first.
    fn open(&mut self, at: usize) {
        self.joint.get_or_insert(at);
    }

    /// An end tag of an inline element, which ends at `at`: a break goes after it.
    fn close(&mut self, at: usize) {
        self.joint = Some(at);
    }

    /// Whether there is no word yet, only the space at the start.
    fn is_empty(&self) -> bool {
        self.words.len() == 1
    }

    fn end(mut self) -> Words {
        if !self.words.ends_with(' ') {
            self.words.push(' ');
        }
        self
    }
}

/// The runs of text of `html` that no block or line break interrupts, in order, those with a word
/// only. Text in a `<pre>` keeps its line feeds already, so its runs have no `feeds`.
fn runs(html: &str) -> impl Iterator<Item = Words> {
    let mut lexer = Lexer::with(html, Options { drop: &DROP, ..Options::default() });
    let mut pre = 0_usize;
    std::iter::from_fn(move || {
        let mut run = Words::new();
        loop {
            let before = lexer.pos();
            let Some(token) = lexer.next() else { break };
            match token {
                Token::Text(t) => {
                    let start = lexer.pos() - t.len();
                    let mut i = 0;
                    while let Some(c) = t.get(i..).and_then(|r| r.chars().next()) {
                        let after = i + c.len_utf8();
                        let decoded = if c == '&' { t.get(after..).and_then(|r| reference(r, false)) } else { None };
                        let (c, end) = decoded.map_or((c, after), |(c, len)| (c, after + len));
                        let c = if pre > 0 && c == '\n' { ' ' } else { c };
                        run.push(c, start + i..start + end);
                        i = end;
                    }
                    continue;
                }
                Token::Start(tag) if INLINE.contains(&tag.name.as_str()) => {
                    if pre == 0 {
                        run.open(before);
                    }
                    continue;
                }
                Token::End(name) if INLINE.contains(&name.as_str()) => {
                    if pre == 0 {
                        run.close(lexer.pos());
                    }
                    continue;
                }
                Token::Start(tag) if tag.name == "pre" => pre += 1,
                Token::End(name) if name == "pre" => pre = pre.saturating_sub(1),
                _ => {}
            }
            if !run.is_empty() {
                return Some(run.end());
            }
        }
        (!run.is_empty()).then(|| run.end())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn work_on_many_glued_pieces_that_never_match_is_bounded_by_the_limit() {
        // Every candidate matches all the pieces before failing at the end: quadratic unless charged.
        let n = 4000;
        let html = format!("<p>{}b</p>", "a<i>".repeat(n));
        let text = Words::of_text(&format!("{}\nz", " a".repeat(n)));
        let run = runs(&html).next().unwrap();
        assert_eq!(run.glued.len(), n);
        let limit = 1 << 20;
        let mut work = 0;
        assert!(locate(&text.words, &run, &mut work, limit).is_none());
        // It stopped after the candidate that reached the limit, which costs at most the run and its pieces.
        assert!(work >= limit && work < limit + run.words.len() + (n + 1) * PIECE_COST, "{work}");
    }
}
