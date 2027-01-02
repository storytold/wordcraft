use std::ops::Range;
use unicode_bidi::BidiClass;

use super::ParaLayout;
use super::model::{ClKind, Line, LineEnd, VisCl};

/// The bidi levels a piece of text is shaped by.
#[derive(Clone, Copy)]
pub(super) enum Dir<'l> {
    /// Paragraph text: the paragraph's levels at the piece's offset.
    Para,
    /// Text laid out on its own (a field result): these levels, by byte of the text.
    Own(&'l [u8]),
    /// Each strong run in its own direction (list labels, ruby, left-to-right results).
    Guess,
}

/// The direction of `c` if it is a strong letter (UAX #9 P2): `Some(true)` right to left.
pub(super) fn strong_rtl(c: char) -> Option<bool> {
    use unicode_bidi::BidiClass::{AL, L, R};
    // In ASCII only the letters are strong (L).
    if c.is_ascii() {
        return c.is_ascii_alphabetic().then_some(false);
    }
    match unicode_bidi::bidi_class(c) {
        R | AL => Some(true),
        L => Some(false),
        _ => None,
    }
}

/// Bidi embedding levels per byte of `text` (UAX #9 rules up to I2), or empty when the
/// paragraph is left to right and has no right-to-left characters.
pub fn bidi_levels(text: &str, rtl_para: bool) -> Vec<u8> {
    bidi_levels_in(text, rtl_para, &DirectionHints::default())
}

/// What a paragraph's runs and objects say about the direction of its text (see
/// [`bidi_levels_in`]).
#[derive(Clone, Debug, Default)]
pub struct DirectionHints {
    /// Every run (byte range) and whether it is marked right to left (`w:rtl`, ECMA-376 Part 1
    /// §17.3.2.30). The runs shouldn't overlap.
    pub runs: Vec<(Range<usize>, bool)>,
    /// Text that isn't shown, in any order: zero-width objects (bookmarks, comment anchors, field
    /// marks), hidden text while it isn't shown and deletions while they are hidden.
    pub unshown: Vec<Range<usize>>,
    /// Shown inline objects (pictures, note references…): their object characters, in any order.
    pub objects: Vec<Range<usize>>,
}

/// [`bidi_levels`] for a paragraph's text with what its runs and objects say about direction.
///
/// Text that isn't shown takes no part in the ordering, as boundary neutrals (UAX #9 rule X9): a
/// bookmark, a hidden letter or a hidden deletion inside "7,350,000" doesn't split the number,
/// and two Latin words around a hidden Hebrew one stay one run.
///
/// In a paragraph with runs marked right to left, characters without a direction of their own
/// take their run's, as in Word. A run here is all the shown text of one direction: Word doesn't
/// end one where the formatting changes ([`direction_runs`]).
/// - at the edges of a `w:rtl` run, before its first letter or digit or after its last, spaces,
///   punctuation and invisible characters are laid out right to left: a space or comma that is a
///   `w:rtl` run of its own between two Latin runs splits them, and they read in right-to-left
///   order (`Stone River`). Inside the run, between its letters and digits (`www.example.org` in
///   a Hebrew run), UAX #9 decides as usual. The separators and terminators of a number
///   (`1,000`, `5-10`, `50%`) stay with its digits, and after Arabic text its digits stay Arabic
///   numbers (rule W2);
/// - in the same way, at the edges of a Latin run without `w:rtl` (typed with a Latin keyboard)
///   its spaces and punctuation are laid out left to right: `apple /` before Hebrew keeps its
///   slash after `apple`, where UAX #9 by itself would send it to the Hebrew side;
/// - direction marks (LRM, RLM, ALM) and inline objects (pictures, note references) take the
///   direction of their run, right to left in a `w:rtl` run and left to right in another one, so
///   a picture or note reference in a Latin run after a Latin word or a number stays with it.
pub fn bidi_levels_in(text: &str, rtl_para: bool, hints: &DirectionHints) -> Vec<u8> {
    if !rtl_para && !text.chars().any(wordcraft_fonts::is_rtl) {
        return Vec::new();
    }
    let level = if rtl_para { unicode_bidi::Level::rtl() } else { unicode_bidi::Level::ltr() };
    let shadow = direction_shadow(text, hints);
    let source = shadow.as_deref().unwrap_or(text);
    let info = unicode_bidi::ParagraphBidiInfo::new(source, Some(level));
    let mut levels: Vec<u8> = info.levels.iter().map(|l| l.number()).collect();
    keep_latin_text_together(source, level.number(), &mut levels);
    let Some(shadow) = shadow else { return levels };
    // Each character takes the level of the character standing in for it.
    let mut out = vec![level.number(); text.len()];
    for ((i, c), (j, _)) in text.char_indices().zip(shadow.char_indices()) {
        if let (Some(o), Some(&l)) = (out.get_mut(i..i + c.len_utf8()), levels.get(j)) {
            o.fill(l);
        }
    }
    out
}

/// A right-to-left letter standing in for a character laid out right to left.
const RTL_STAND_IN: char = '\u{05D0}';
/// An Arabic letter standing in for a character laid out right to left after Arabic text (see
/// [`direction_shadow`]).
const ARABIC_STAND_IN: char = '\u{0627}';
/// A left-to-right mark standing in for a character laid out left to right.
const LTR_STAND_IN: char = '\u{200E}';
/// A boundary neutral (WORD JOINER) standing in for text that isn't shown.
const UNSHOWN_STAND_IN: char = '\u{2060}';

/// A direction mark: LRM, RLM or ALM.
fn is_direction_mark(c: char) -> bool {
    matches!(c, '\u{200E}' | '\u{200F}' | '\u{061C}')
}

/// A character of a paragraph's text: its byte offset, its bidi class and whether it is shown.
#[derive(Clone, Copy)]
struct Ch {
    at: usize,
    c: char,
    class: BidiClass,
    shown: bool,
}

/// The characters of `text`, each shown when `shown` is set.
fn chars_of(text: &str, shown: bool) -> Vec<Ch> {
    text.char_indices().map(|(at, c)| Ch { at, c, class: unicode_bidi::bidi_class(c), shown }).collect()
}

/// The character index range of the byte range `r` in `chars`; empty when `r` is outside the
/// text or inside out.
fn char_span(chars: &[Ch], r: &Range<usize>) -> Range<usize> {
    chars.partition_point(|ch| ch.at < r.start)..chars.partition_point(|ch| ch.at < r.end)
}

/// The class of the nearest shown character before and after each of `chars`.
fn shown_neighbours(chars: &[Ch]) -> (Vec<Option<BidiClass>>, Vec<Option<BidiClass>>) {
    use unicode_bidi::BidiClass::{FSI, LRI, NSM, ON, PDI, RLI};
    let mut prev = None;
    let before = chars
        .iter()
        .map(|ch| {
            let b = prev;
            if ch.shown {
                // A combining mark takes the class of the character before it (UAX #9 rule W1), so
                // a digit with a mark still ends a number.
                prev = match (ch.class, prev) {
                    (NSM, Some(LRI | RLI | FSI | PDI)) => Some(ON),
                    (NSM, p) => p,
                    (c, _) => Some(c),
                };
            }
            b
        })
        .collect();
    let mut next = None;
    let mut after: Vec<Option<BidiClass>> = chars
        .iter()
        .rev()
        .map(|ch| {
            let a = next;
            if ch.shown {
                next = Some(ch.class);
            }
            a
        })
        .collect();
    after.reverse();
    (before, after)
}

/// Whether each of `chars` is a terminator (`%`, `$`, `#`…) in a run of shown terminators that
/// touches a European number, which it joins (UAX #9 rule W5). Text that isn't shown doesn't
/// split a run. Linear, however long the runs are.
fn terminators_by_number(chars: &[Ch], before: &[Option<BidiClass>], after: &[Option<BidiClass>]) -> Vec<bool> {
    let terminator = |ch: &Ch| ch.shown && ch.class == BidiClass::ET;
    let mut out = vec![false; chars.len()];
    let mut k = 0;
    while k < chars.len() {
        if !chars.get(k).is_some_and(terminator) {
            k += 1;
            continue;
        }
        // The run ends after its last terminator, past text that isn't shown.
        let mut end = k + 1;
        for (j, ch) in chars.iter().enumerate().skip(k + 1) {
            if terminator(ch) {
                end = j + 1;
            } else if ch.shown {
                break;
            }
        }
        let joins = before.get(k) == Some(&Some(BidiClass::EN)) || after.get(end - 1) == Some(&Some(BidiClass::EN));
        if let Some(run) = out.get_mut(k..end) {
            run.fill(joins);
        }
        k = end;
    }
    out
}

/// Whether a character of class `class` has no direction of its own, so the text around it orders
/// it: whitespace, other neutrals and boundary neutrals, and a separator or terminator that isn't
/// part of a number. `before` and `after` are the classes of the shown characters around it (a
/// separator between two digits joins them, UAX #9 rule W4); `by_number` says whether it is a
/// terminator joining a number ([`terminators_by_number`]).
fn orders_by_context(class: BidiClass, before: Option<BidiClass>, after: Option<BidiClass>, by_number: bool) -> bool {
    use unicode_bidi::BidiClass::{AN, BN, CS, EN, ES, ET, ON, WS};
    let digit = |c: Option<BidiClass>| matches!(c, Some(EN | AN));
    match class {
        WS | ON | BN => true,
        CS | ES => !(digit(before) && digit(after)),
        ET => !by_number,
        _ => false,
    }
}

/// The characters of `text`, with the text `hints` says isn't shown marked.
fn shown_chars(text: &str, hints: &DirectionHints) -> Vec<Ch> {
    let mut chars = chars_of(text, true);
    for r in &hints.unshown {
        let span = char_span(&chars, r);
        for ch in chars.get_mut(span).unwrap_or_default() {
            ch.shown = false;
        }
    }
    chars
}

/// How a shown character is ordered by its run (see [`bidi_levels_in`]).
#[derive(Clone, Copy, Default)]
struct RunOrder {
    /// The direction of its run (`true`: right to left) if the character takes it where the run
    /// ends: it is a space or punctuation in a `w:rtl` or Latin run, a direction mark or a picture.
    dir: Option<bool>,
    /// Whether it takes that direction where it is: at an edge of its run, or anywhere for a mark
    /// or picture.
    here: bool,
}

/// The runs Word orders by: each stretch of shown text whose runs in `hints` are all marked
/// right to left, or all not, as character index ranges with their direction. A change of
/// formatting doesn't end one, and neither does text that isn't shown (a hidden word, a floating
/// picture's anchor): `Lua / Perl / Ruby` typed with a Hebrew keyboard, with every other word
/// bold, is one right-to-left run, so its slashes stay between the words. Linear in the text's
/// length.
fn direction_runs(chars: &[Ch], hints: &DirectionHints) -> Vec<(Range<usize>, bool)> {
    let mut dir: Vec<Option<bool>> = vec![None; chars.len()];
    for (run, rtl) in &hints.runs {
        dir.get_mut(char_span(chars, run)).unwrap_or_default().fill(Some(*rtl));
    }
    let mut out = Vec::new();
    let mut k = 0;
    while k < chars.len() {
        let Some(rtl) = chars.get(k).filter(|ch| ch.shown).and(dir.get(k).copied().flatten()) else {
            k += 1;
            continue;
        };
        // The run ends after its last shown character of this direction.
        let mut end = k + 1;
        for (j, (ch, d)) in chars.iter().zip(&dir).enumerate().skip(k + 1) {
            if !ch.shown {
                continue;
            }
            if *d != Some(rtl) {
                break;
            }
            end = j + 1;
        }
        out.push((k..end, rtl));
        k = end;
    }
    out
}

/// How each of `chars` is ordered by the run that holds it ([`direction_runs`]). Linear in the text's
/// length for runs that don't overlap (plus a binary search per run); ranges outside the text,
/// inside out or overlapping give some order, never a panic.
fn run_orders(chars: &[Ch], hints: &DirectionHints) -> Vec<RunOrder> {
    use unicode_bidi::BidiClass::{AL, AN, EN, L, R};
    let mut out = vec![RunOrder::default(); chars.len()];
    let (before, after) = shown_neighbours(chars);
    let by_number = terminators_by_number(chars, &before, &after);
    // The letters and digits that bound a run's edges; marks don't, though their class is L, R
    // or AL.
    let anchor = |ch: &Ch| ch.shown && !is_direction_mark(ch.c) && matches!(ch.class, L | R | AL | EN | AN);
    let mut object = vec![false; chars.len()];
    for r in &hints.objects {
        object.get_mut(char_span(chars, r)).unwrap_or_default().fill(true);
    }
    for (span, rtl) in direction_runs(chars, hints) {
        let Some(run_chars) = chars.get(span.clone()) else { continue };
        // The run's edges: the characters before its first letter or digit and after its last
        // (all of it when it has none).
        let first = run_chars.iter().position(anchor).map_or(span.end, |n| span.start + n);
        let last = run_chars.iter().rposition(anchor).map_or(span.end, |n| span.start + n + 1);
        // The edges of a run without `w:rtl` are laid out left to right when it is Latin text: a
        // Latin letter and no right-to-left one. Text typed in WordCraft has no `w:rtl` either,
        // whatever its letters, so a Hebrew word or a lone full stop typed into the paragraph
        // keeps the order UAX #9 gives it, and in a run with right-to-left letters but no `w:rtl`
        // so do its marks and objects.
        let rtl_letters = run_chars.iter().any(|ch| ch.shown && matches!(ch.class, R | AL) && !is_direction_mark(ch.c));
        let latin = !rtl && !rtl_letters && run_chars.iter().any(|ch| ch.shown && ch.class == L && !is_direction_mark(ch.c));
        let typed = !rtl && rtl_letters;
        for ((k, ch), o) in (span.start..).zip(run_chars).zip(out.get_mut(span.clone()).unwrap_or_default()) {
            if !ch.shown {
                continue;
            }
            let always = !typed && (is_direction_mark(ch.c) || object.get(k).copied().unwrap_or(false));
            let neutral = (rtl || latin)
                && orders_by_context(
                    ch.class,
                    before.get(k).copied().flatten(),
                    after.get(k).copied().flatten(),
                    by_number.get(k).copied().unwrap_or(false),
                );
            if always || neutral {
                *o = RunOrder { dir: Some(rtl), here: always || k < first || k >= last };
            }
        }
    }
    out
}

/// `text` with the characters [`bidi_levels_in`] describes replaced by stand-ins of the
/// direction they take: [`UNSHOWN_STAND_IN`] for text that isn't shown, [`RTL_STAND_IN`] (or
/// [`ARABIC_STAND_IN`]) or [`LTR_STAND_IN`] for the characters that take their run's direction. `None` when nothing is
/// replaced. Each character gets one stand-in, so the shadow has as many characters as `text`.
/// Linear in the text's length (see [`run_orders`]).
fn direction_shadow(text: &str, hints: &DirectionHints) -> Option<String> {
    use unicode_bidi::BidiClass::{AL, B, BN, FSI, L, LRE, LRI, LRO, PDF, PDI, R, RLE, RLI, RLO};
    let directed = hints.runs.iter().any(|(_, rtl)| *rtl);
    if !directed && hints.unshown.is_empty() {
        return None;
    }
    let chars = shown_chars(text, hints);
    let mut stand_in: Vec<Option<char>> = chars.iter().map(|ch| (!ch.shown).then_some(UNSHOWN_STAND_IN)).collect();
    if directed {
        for (s, o) in stand_in.iter_mut().zip(run_orders(&chars, hints)) {
            if let (true, Some(rtl)) = (o.here, o.dir) {
                *s = Some(if rtl { RTL_STAND_IN } else { LTR_STAND_IN });
            }
        }
    }
    let replaced = stand_in.iter().flatten().count();
    if replaced == 0 {
        return None;
    }
    // A stand-in is at most two bytes longer than the character it replaces.
    let mut shadow = String::with_capacity(text.len().saturating_add(replaced.saturating_mul(2)));
    // Rule W2 makes a European digit after an Arabic letter an Arabic one, which changes how `%`
    // and separators join it. So a right-to-left stand-in after Arabic text (or for an ALM) is an
    // Arabic letter, and the digits after it keep the type they had; elsewhere it is a Hebrew
    // letter, which keeps them European. W2 looks back no further than the start of an embedding
    // or isolate, nor past the end of an embedding that held anything rule X9 leaves (the text
    // after it is a new level run), but it does look past an empty one and past an isolate its PDI
    // has closed (rules X6a, X7, X9, BD13). `open` holds an entry per open embedding or isolate;
    // a PDF or PDI with nothing to close is ignored. `isolates` counts the open isolates, so a
    // stray PDI doesn't search the stack: each entry is searched at most once, when a PDI closes
    // it.
    let mut after_arabic = false;
    let mut open: Vec<Opened> = Vec::new();
    let mut isolates = 0usize;
    for (ch, s) in chars.iter().zip(&stand_in) {
        let c = match *s {
            Some(RTL_STAND_IN) if after_arabic || ch.class == AL => ARABIC_STAND_IN,
            Some(s) => s,
            None => ch.c,
        };
        let class = if s.is_some() { unicode_bidi::bidi_class(c) } else { ch.class };
        // What rule X9 leaves is content of the innermost open embedding or isolate; an isolate's
        // initiator and its PDI are at the level around it.
        let kept = !matches!(class, BN | LRE | RLE | LRO | RLO | PDF | PDI);
        if kept && let Some(top) = open.last_mut() {
            top.content = true;
        }
        match class {
            AL => after_arabic = true,
            L | R => after_arabic = false,
            B => {
                open.clear();
                isolates = 0;
                after_arabic = false;
            }
            LRE | RLE | LRO | RLO => {
                open.push(Opened { isolate: false, before: after_arabic, content: false });
                after_arabic = false;
            }
            LRI | RLI | FSI => {
                open.push(Opened { isolate: true, before: after_arabic, content: false });
                isolates += 1;
                after_arabic = false;
            }
            PDF => {
                if let Some(e) = open.pop_if(|e| !e.isolate) {
                    after_arabic = !e.content && e.before;
                    if let Some(top) = open.last_mut() {
                        top.content |= e.content;
                    }
                }
            }
            PDI => {
                if isolates > 0
                    && let Some(n) = open.iter().rposition(|e| e.isolate)
                    && let Some(e) = open.get(n).copied()
                {
                    after_arabic = e.before;
                    open.truncate(n);
                    isolates -= 1;
                }
                // The PDI itself is at the level around the isolate (or a stray one, where it is).
                if let Some(top) = open.last_mut() {
                    top.content = true;
                }
            }
            _ => {}
        }
        shadow.push(c);
    }
    Some(shadow)
}

/// An embedding or isolate open in [`direction_shadow`]: whether it is an isolate, whether the
/// text before it ended in Arabic, and whether it holds anything rule X9 leaves.
#[derive(Clone, Copy)]
struct Opened {
    isolate: bool,
    before: bool,
    content: bool,
}

/// The level each of `clusters` takes when it ends a line that wraps or breaks in Word 2013
/// layout (compatibility mode 15), or `None` when it keeps its paragraph level.
///
/// There, Word ends a line as it ends a run ([`bidi_levels_in`]): spaces and punctuation at the
/// end of the line take their run's direction. `Lua / Perl / Ruby /` in a `w:rtl` run, wrapping
/// after its last slash, ends its line with the slash at the left, where the line's right-to-left
/// order puts it; in a Latin run the slash stays after `Ruby`. Older layout keeps the paragraph's
/// order at a line end.
///
/// Empty when no cluster takes a level, or when the text shows explicit embeddings or isolates,
/// whose levels this doesn't track, so those lines keep their order.
pub(super) fn line_end_levels(text: &str, rtl_para: bool, hints: &DirectionHints, clusters: &[super::Cluster]) -> Vec<AtLineEnd> {
    use unicode_bidi::BidiClass::{FSI, LRE, LRI, LRO, ON, PDF, PDI, RLE, RLI, RLO};
    if !hints.runs.iter().any(|(_, rtl)| *rtl) {
        return Vec::new();
    }
    let chars = shown_chars(text, hints);
    if chars.iter().any(|ch| ch.shown && matches!(ch.class, LRE | RLE | LRO | RLO | PDF | LRI | RLI | FSI | PDI)) {
        return Vec::new();
    }
    let orders = run_orders(&chars, hints);
    // A bracket keeps the level its pair gives it (UAX #9 rule N0, which pairs brackets of class
    // ON only): Word ends "Scala (Lisp)" with ")" after "Lisp" where the line wraps after it.
    let bracket = |ch: &Ch| {
        use unicode_bidi::BidiDataSource;
        ch.shown && ch.class == ON && unicode_bidi::HardcodedBidiData.bidi_matched_opening_bracket(ch.c).is_some()
    };
    // Outside embeddings a character laid out right to left is at level 1, and one laid out left
    // to right at the paragraph's level, or the next even one above it (UAX #9 rules I1 and I2).
    let level = |rtl: bool| if rtl { 1 } else { 2 * u8::from(rtl_para) };
    let out: Vec<AtLineEnd> = clusters
        .iter()
        .map(|cl| {
            let span = char_span(&chars, &(cl.start..cl.end));
            if chars.get(span.clone()).unwrap_or_default().iter().any(bracket) {
                return AtLineEnd::Stops;
            }
            let mut dirs = chars
                .get(span.clone())
                .unwrap_or_default()
                .iter()
                .zip(orders.get(span).unwrap_or_default())
                .filter(|(ch, _)| ch.shown)
                .map(|(_, o)| o.dir);
            match dirs.next() {
                None => AtLineEnd::Passes,
                Some(Some(rtl)) if dirs.all(|d| d == Some(rtl)) => AtLineEnd::Takes(level(rtl)),
                Some(_) => AtLineEnd::Stops,
            }
        })
        .collect();
    if out.iter().any(|e| matches!(e, AtLineEnd::Takes(_))) { out } else { Vec::new() }
}

/// What a cluster does at the end of a line in Word 2013 layout ([`line_end_levels`]).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum AtLineEnd {
    /// It keeps its level, and so does the text before it.
    Stops,
    /// Nothing of it is shown (a floating picture's anchor, a bookmark), so the text before it
    /// still ends the line.
    Passes,
    /// It takes this level.
    Takes(u8),
}

/// Latin text keeps the digits, spaces and punctuation inside it: "2-naphthol" or "Windows 11"
/// after a Persian word reads as typed, as in Word, instead of "naphthol-2" or "11 Windows"
/// (UAX #9 alone sends a neutral between a Latin letter and a digit to the paragraph's direction,
/// and a digit after Arabic letters becomes an Arabic number) (#2150). The Latin text runs from
/// the word with the first left-to-right letter to the word with the last letter or digit after
/// it, without crossing a right-to-left letter, a tab or an explicit embedding mark; it all takes its
/// letters' level, except sentence punctuation at either end, which stays the paragraph's. The
/// spaces and punctuation between it and the right-to-left text around it then sit between
/// opposite directions and take the paragraph's level (rule N2), so a space after a Persian word
/// stays between the two.
fn keep_latin_text_together(text: &str, base: u8, levels: &mut [u8]) {
    use unicode_bidi::BidiClass::{AL, AN, B, BN, CS, EN, ES, ET, FSI, L, LRE, LRI, LRO, NSM, ON, PDF, PDI, R, RLE, RLI, RLO, S, WS};
    let chars: Vec<(usize, char, unicode_bidi::BidiClass)> = text.char_indices().map(|(i, c)| (i, c, unicode_bidi::bidi_class(c))).collect();
    let stop = |c: &unicode_bidi::BidiClass| matches!(c, R | AL | B | S | LRE | RLE | LRO | RLO | PDF | LRI | RLI | FSI | PDI);
    let sentence_end = |c: char| matches!(c, '.' | ',' | ';' | ':' | '!' | '?' | '…' | '،' | '؛' | '؟');
    let prefix_sep = |c: char| matches!(c, '-' | '/' | '\u{2010}' | '\u{2011}' | '\u{2012}' | '\u{2013}' | '\u{2014}' | '\u{2212}');
    // Whether each byte is inside an explicit embedding, override or isolate: the paragraph's
    // level isn't the neutrals' one there. The marks split the segments, so a segment is all in
    // or all out.
    let mut embedded = vec![false; text.len()];
    let mut depth = 0u32;
    for &(i, c, class) in &chars {
        match class {
            LRE | RLE | LRO | RLO | LRI | RLI | FSI => depth = depth.saturating_add(1),
            PDF | PDI => depth = depth.saturating_sub(1),
            B => depth = 0,
            _ => {}
        }
        if let Some(e) = embedded.get_mut(i..i + c.len_utf8()) {
            e.fill(depth > 0);
        }
    }
    let mut seg_start = 0usize;
    while let Some(rest) = chars.get(seg_start..) {
        let seg_len = rest.iter().position(|(_, _, c)| stop(c)).unwrap_or(rest.len());
        let seg = rest.get(..seg_len).unwrap_or_default();
        let after_rtl = seg_start.checked_sub(1).and_then(|i| chars.get(i)).is_some_and(|(_, _, c)| matches!(c, R | AL));
        seg_start += seg_len + 1;
        let Some(first) = seg.iter().position(|(_, _, c)| *c == L) else { continue };
        let Some(last) = seg.iter().rposition(|(_, _, c)| matches!(c, L | EN | AN)) else { continue };
        let word_start = seg.get(..first).and_then(|s| s.iter().rposition(|(_, _, c)| *c == WS)).map_or(0, |k| k + 1);
        // A hyphen or dash directly after a right-to-left letter (such as a Hebrew prefix
        // "שה-timing2" or "שה-2-naphthol") belongs to the boundary, not the Latin word.
        let skip_leading = |&(_, c, class): &(usize, char, unicode_bidi::BidiClass)| {
            sentence_end(c) || (after_rtl && word_start == 0 && (matches!(class, NSM | BN) || prefix_sep(c)))
        };
        let start = seg.get(word_start..first).and_then(|s| s.iter().position(|ch| !skip_leading(ch))).map_or(first, |k| word_start + k);
        let word_end = seg.get(last..).and_then(|s| s.iter().position(|(_, _, c)| *c == WS)).map_or(seg.len(), |k| last + k);
        let end = seg.get(..word_end).and_then(|s| s.iter().rposition(|&(_, c, _)| !sentence_end(c))).map_or(0, |k| k + 1).max(last + 1);
        let Some(span) = seg.get(start..end) else { continue };
        // Keep the Unicode-resolved neutrals around plain Latin text in an RTL paragraph.
        // Only the mixed letter/number case needs the Word-compatible adjustment there.
        if base == 1 && !span.iter().any(|(_, _, class)| matches!(class, EN | AN)) {
            continue;
        }
        let mut letter_levels = span.iter().filter(|(_, _, c)| *c == L).filter_map(|&(i, _, _)| levels.get(i).copied());
        let Some(lv) = letter_levels.next() else { continue };
        if !letter_levels.all(|l| l == lv) {
            continue;
        }
        let mut set = |&(i, c, _): &(usize, char, unicode_bidi::BidiClass), to: u8| {
            if let Some(l) = levels.get_mut(i..i + c.len_utf8()) {
                l.fill(to);
            }
        };
        // Combining marks the span starts with belong to the right-to-left letter just before the
        // segment (rule W1): they keep its level, so that letter is shaped with them.
        span.iter().skip_while(|(_, _, c)| *c == NSM).for_each(|ch| set(ch, lv));
        // Inside an explicit embedding the paragraph's level isn't the neutrals' one: leave them.
        if lv > base.saturating_add(1) || seg.first().is_some_and(|&(i, _, _)| embedded.get(i).copied().unwrap_or(false)) {
            continue;
        }
        // A combining mark at the edge belongs to the right-to-left letter before it (rule W1):
        // it keeps that letter's level, so the word is shaped as one run. Any skipped separators
        // and combining marks after them reset to the paragraph's level together.
        let neutral = |ch: &&(usize, char, unicode_bidi::BidiClass)| matches!(ch.2, WS | ON | CS | ES | ET | BN);
        let leading_marks = if after_rtl { seg.get(..start).unwrap_or_default().iter().take_while(|ch| ch.2 == NSM).count() } else { 0 };
        let before = seg.get(leading_marks..start).unwrap_or_default().iter().rev().take_while(|ch| neutral(ch) || (word_start == 0 && ch.2 == NSM));
        let after = seg.get(end..).unwrap_or_default().iter().take_while(neutral);
        before.chain(after).for_each(|ch| set(ch, base));
    }
}

/// Rule L2 of UAX #9: the visual order (left to right) of items with these levels: from the
/// highest level down to the lowest odd one, reverse every run at that level or above.
pub fn visual_order(levels: &[u8]) -> Vec<usize> {
    let mut order: Vec<usize> = (0..levels.len()).collect();
    let Some(min_odd) = levels.iter().copied().filter(|l| l % 2 == 1).min() else { return order };
    let max = levels.iter().copied().max().unwrap_or(0);
    let level_at = |order: &[usize], i: usize| order.get(i).and_then(|&o| levels.get(o)).copied().unwrap_or(0);
    let mut lvl = max;
    while lvl >= min_odd {
        let mut i = 0;
        while i < order.len() {
            if level_at(&order, i) >= lvl {
                let mut j = i;
                while j < order.len() && level_at(&order, j) >= lvl {
                    j += 1;
                }
                if let Some(run) = order.get_mut(i..j) {
                    run.reverse();
                }
                i = j;
            } else {
                i += 1;
            }
        }
        if lvl == 0 {
            break;
        }
        lvl -= 1;
    }
    order
}

/// Make a row's lines as tall as its tallest, and return that height.
pub(super) fn even_row(row: &mut [Line]) -> f32 {
    let h = row.iter().map(|l| l.height).fold(0.0f32, f32::max);
    for l in row {
        l.baseline += h - l.height;
        l.height = h;
    }
    h
}

/// Finish a broken line of a bidirectional paragraph: resolve each cluster's level for the line
/// (UAX #9 rule L1), order the clusters visually (rule L2) and give each its box. `line.xs`
/// arrive in logical order measured from the paragraph's start edge (mirrored for a
/// right-to-left paragraph); afterwards `line.vis` holds the boxes and `xs` their left edges.
pub(super) fn reorder_line(pl: &ParaLayout, line: &mut Line, width: f32) {
    let rtl_para = line.rtl;
    if rtl_para {
        let (l, r) = (line.left, line.right);
        line.left = width - r;
        line.right = width - l;
    }
    let (c0, c1) = (line.c0, line.c1);
    let n = c1.saturating_sub(c0);
    if n == 0 {
        if rtl_para {
            line.xs = line.xs.iter().map(|x| width - x).collect();
        }
        return;
    }
    let para_level = u8::from(rtl_para);
    let mut levels: Vec<u8> = (c0..c1).map(|k| pl.clusters.get(k).and_then(|c| pl.bidi_levels.get(c.start)).copied().unwrap_or(para_level)).collect();
    // In Word 2013 layout, the spaces and punctuation ending a line that wraps or breaks take
    // their run's direction ([`line_end_levels`]); the break itself and the paragraph's last line
    // keep theirs. Before a manual line break, rule L1 leaves those spaces at that level, as Word
    // does: spaces typed after "Lua" stay between it and the Hebrew word before it.
    let mut kept = Vec::new();
    if line.end != LineEnd::Para && !pl.line_end_levels.is_empty() {
        if line.end == LineEnd::LineBreak {
            kept.resize(n, false);
        }
        for (i, k) in (c0..c1).enumerate().rev() {
            match pl.line_end_levels.get(k).copied().unwrap_or(AtLineEnd::Stops) {
                AtLineEnd::Takes(l) => {
                    if let Some(v) = levels.get_mut(i) {
                        *v = l;
                    }
                    if let Some(kp) = kept.get_mut(i) {
                        *kp = true;
                    }
                }
                AtLineEnd::Passes => {}
                AtLineEnd::Stops
                    if matches!(
                        pl.clusters.get(k).map(|c| c.kind),
                        Some(ClKind::Space | ClKind::LineBreak | ClKind::PageBreak | ClKind::ColumnBreak | ClKind::Marker)
                    ) => {}
                AtLineEnd::Stops => break,
            }
        }
    }
    // L1: tabs and breaks, and the whitespace before them or at the end of the line, take the
    // paragraph level (so trailing spaces stay at the line's end edge). What takes no room (a
    // marker, a floating picture's anchor, a hidden picture) is passed over, like the characters
    // rule X9 removes.
    let mut trailing = true;
    for (i, k) in (c0..c1).enumerate().rev() {
        let cluster = pl.clusters.get(k);
        let reset = match cluster.map(|c| c.kind) {
            Some(ClKind::Tab | ClKind::LineBreak) => {
                trailing = true;
                true
            }
            Some(ClKind::Space) => trailing && !kept.get(i).copied().unwrap_or(false),
            Some(ClKind::PageBreak | ClKind::ColumnBreak | ClKind::Marker) => trailing,
            Some(ClKind::Object(_)) if cluster.is_some_and(|c| !super::takes_room(c)) => trailing,
            _ => {
                trailing = false;
                false
            }
        };
        if reset && let Some(v) = levels.get_mut(i) {
            *v = para_level;
        }
    }
    if !rtl_para && levels.iter().all(|l| *l == 0) {
        return; // A left-to-right line of a paragraph with right-to-left text elsewhere.
    }
    let order = visual_order(&levels);
    let hyph = line.hyphen.map_or(0.0, |h| h.2);
    let mut w: Vec<f32> = (0..n).map(|i| line.xs.get(i + 1).zip(line.xs.get(i)).map_or(0.0, |(b, a)| b - a)).collect();
    if let Some(last) = w.last_mut() {
        *last -= hyph;
    }
    let total: f32 = w.iter().sum();
    let x0 = line.xs.first().copied().unwrap_or(0.0);
    let mut x = if rtl_para { width - x0 - total } else { x0 };
    let mut vis = vec![VisCl { x: 0.0, w: 0.0, level: para_level }; n];
    for &i in &order {
        if let (Some(v), Some(wi), Some(l)) = (vis.get_mut(i), w.get(i), levels.get(i)) {
            *v = VisCl { x, w: *wi, level: *l };
            x += *wi;
        }
    }
    line.vis = vis;
    let end = line.end_x();
    line.xs = line.vis.iter().map(|v| v.x).chain(std::iter::once(end)).collect();
}
