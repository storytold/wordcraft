use super::ParaLayout;
use super::model::{ClKind, Line, VisCl};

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

/// How a field result's characters are drawn, one `(reads right to left, place)` per character in
/// logical order; the place counts the characters from the left edge of the result. The result is
/// laid out on its own, as `shape_atomic` does: its base direction is its first strong letter's,
/// else that of the text `around` it (`true`: right to left), and each character takes its bidi
/// level within it. So digits read left to right even in a right-to-left paragraph, a bracketed
/// number keeps its digits in order between the brackets, and Hebrew inside a left-to-right result
/// reads right to left while the text around it does not.
pub fn result_places(text: &str, around: bool) -> Vec<(bool, usize)> {
    let base = text.chars().find_map(strong_rtl).unwrap_or(around);
    let levels = bidi_levels(text, base);
    let per_char: Vec<u8> = text.char_indices().map(|(i, _)| levels.get(i).copied().unwrap_or(u8::from(base))).collect();
    let mut places = vec![0usize; per_char.len()];
    for (slot, logical) in visual_order(&per_char).into_iter().enumerate() {
        if let Some(p) = places.get_mut(logical) {
            *p = slot;
        }
    }
    per_char.iter().zip(places).map(|(l, slot)| (l % 2 == 1, slot)).collect()
}

/// Bidi embedding levels per byte of `text` (UAX #9 rules up to I2), or empty when the
/// paragraph is left to right and has no right-to-left characters.
pub fn bidi_levels(text: &str, rtl_para: bool) -> Vec<u8> {
    if !rtl_para && !text.chars().any(wordcraft_fonts::is_rtl) {
        return Vec::new();
    }
    let level = if rtl_para { unicode_bidi::Level::rtl() } else { unicode_bidi::Level::ltr() };
    let info = unicode_bidi::ParagraphBidiInfo::new(text, Some(level));
    let mut levels: Vec<u8> = info.levels.iter().map(|l| l.number()).collect();
    keep_latin_text_together(text, level.number(), &mut levels);
    levels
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
    // L1: tabs and breaks, and the whitespace before them or at the end of the line, take the
    // paragraph level (so trailing spaces stay at the line's end edge).
    let mut trailing = true;
    for (i, k) in (c0..c1).enumerate().rev() {
        let kind = pl.clusters.get(k).map(|c| c.kind);
        let reset = match kind {
            Some(ClKind::Tab | ClKind::LineBreak) => {
                trailing = true;
                true
            }
            Some(ClKind::Space | ClKind::PageBreak | ClKind::ColumnBreak | ClKind::Marker) => trailing,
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
