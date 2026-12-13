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
/// Bytes of plain text searched in vain before the rest of the HTML is left as it is, so a
/// hostile pair of payloads can't take quadratic time.
const MAX_MISSED: usize = 256 << 20;

/// `html` with a `<br>` for each line feed in its text that is a line break in `text`, the plain
/// text of the same copy.
///
/// A line feed in HTML is a space unless CSS (`white-space: pre-wrap`) says otherwise, and a copied
/// fragment may come without that CSS: Firefox never writes it. The browser made the plain text with
/// the style sheet at hand, so there a kept line feed is a line break and one that only wraps the
/// page's source is a space. Text of the HTML that the plain text doesn't have stays as it is.
pub fn keep_text_breaks<'a>(html: &'a str, text: &str) -> Cow<'a, str> {
    if !text.contains('\n') || !html.contains('\n') {
        return Cow::Borrowed(html);
    }
    let text = Words::of_text(text);
    let mut breaks: Vec<Range<usize>> = Vec::new();
    let (mut from, mut missed) = (0, 0_usize);
    // Every run moves `from` on, also one with no line feed to keep: words that come again later
    // are then found in their own place.
    for run in runs(html) {
        let Some(rest) = text.words.get(from..).filter(|_| missed < MAX_MISSED) else { break };
        let Some(at) = rest.find(&run.words) else {
            missed = missed.saturating_add(rest.len());
            continue;
        };
        let at = from + at;
        // At most as many line feeds as the plain text has in the gap: more are the page's source.
        // `feeds` is sorted by gap, so the plain text's feeds are counted once per gap.
        let mut kept = (usize::MAX, 0, 0); // (gap, feeds the plain text has there, kept so far)
        for (gap, range) in run.feeds {
            if kept.0 != gap {
                let first = text.feeds.partition_point(|f| f.0 < at + gap);
                let have = text.feeds.get(first..).map_or(0, |r| r.iter().take_while(|f| f.0 == at + gap).count());
                kept = (gap, have, 0);
            }
            if kept.2 < kept.1 {
                kept.2 += 1;
                breaks.push(range);
            }
        }
        // The space after the run's last word also starts the next run.
        from = at + run.words.len() - 1;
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
}

impl Words {
    fn new() -> Words {
        Words { words: " ".into(), feeds: Vec::new(), pending: Vec::new(), cr: None }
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
        self.feeds.extend(self.pending.drain(..).map(|r| (gap, r)));
        self.words.push(c);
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
        while let Some(token) = lexer.next() {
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
                Token::Start(tag) if INLINE.contains(&tag.name.as_str()) => continue,
                Token::End(name) if INLINE.contains(&name.as_str()) => continue,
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
