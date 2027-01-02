//! Right-to-left and bidirectional layout: Persian paragraphs, mixed Persian/Latin lines,
//! numbers and punctuation, caret and selection geometry.

use crate::para::{ClKind, DirectionHints, Line, bidi_levels, bidi_levels_in, visual_order};
#[allow(unused_imports)]
use crate::*;
use wordcraft_doc::props::{Align, ParaProps};
use wordcraft_doc::{Pos, StoryRef};

fn lay(doc: &Document) -> DocLayout {
    let mut c = LayoutCache::new();
    layout(doc, &mut c, &LayoutOptions::default())
}

/// A document of `paras`, each right to left when its flag is set.
fn doc_of(paras: &[(&str, bool)]) -> Document {
    let text: Vec<&str> = paras.iter().map(|p| p.0).collect();
    let mut d = Document::from_text(&text.join("\n"));
    for (i, (_, rtl)) in paras.iter().enumerate() {
        if *rtl {
            let at = Pos::body(i, 0);
            d.format_paragraphs(&at, &at, &|p: &mut ParaProps| p.bidi = Some(true)).unwrap();
        }
    }
    d
}

/// The first line of body paragraph `i` with its x offset on the page.
fn first_line(l: &DocLayout, i: u32) -> (&ParaLayout, f32) {
    for p in &l.pages {
        for it in &p.items {
            if let Placed::Lines { story: StoryRef::Body, path, para, x, .. } = it
                && path.0 == vec![i]
            {
                return (para, *x);
            }
        }
    }
    panic!("paragraph {i} not laid out");
}

/// Page x of the caret at `off` in paragraph `i`.
fn caret_x(l: &DocLayout, i: usize, off: usize) -> f32 {
    l.caret(&Pos::body(i, off)).unwrap().x
}

/// Left edge (page x) of the cluster starting at byte `off` of paragraph `i`'s first line.
fn cluster_x(l: &DocLayout, i: u32, off: usize) -> f32 {
    let (pl, x) = first_line(l, i);
    let line = &pl.lines[0];
    let k = (line.c0..line.c1).find(|&k| pl.clusters[k].start == off).unwrap_or_else(|| panic!("no cluster at {off}"));
    x + line.cl_left(k).unwrap()
}

/// Byte offset of the `n`th char of `s`.
fn at(s: &str, n: usize) -> usize {
    s.char_indices().nth(n).map(|(i, _)| i).unwrap_or(s.len())
}

#[test]
fn visual_order_follows_uax9_rule_l2() {
    crate::test_fonts();
    // The example from UAX #9 / unicode-bidi: levels 0 0 0 1 1 1 2 2.
    assert_eq!(visual_order(&[0, 0, 0, 1, 1, 1, 2, 2]), vec![0, 1, 2, 6, 7, 5, 4, 3]);
    assert_eq!(visual_order(&[1, 1, 1]), vec![2, 1, 0]);
    assert_eq!(visual_order(&[0, 0]), vec![0, 1]);
    assert_eq!(visual_order(&[]), Vec::<usize>::new());
    // Hostile levels never panic.
    assert_eq!(visual_order(&[125, 0, 125]).len(), 3);
}

#[test]
fn levels_for_persian_with_latin_and_numbers() {
    crate::test_fonts();
    assert!(bidi_levels("plain English", false).is_empty(), "pure LTR paragraphs skip the algorithm");
    let s = "سلام Word ۱۴۰۳";
    let lv = bidi_levels(s, true);
    assert_eq!(lv.len(), s.len());
    assert_eq!(lv[0] % 2, 1, "Persian letters are right to left");
    assert_eq!(lv[at(s, 5)], 2, "Latin inside a right-to-left paragraph is embedded at level 2");
    assert_eq!(lv[at(s, 10)], 2, "Persian digits are numbers: left to right inside right-to-left text");
    // In a left-to-right paragraph Persian is embedded at level 1.
    let lv = bidi_levels("Hello سلام", false);
    assert_eq!(lv[0], 0);
    assert_eq!(lv[at("Hello سلام", 6)], 1);
}

/// #2150: Latin text with digits, hyphens, spaces, full stops and commas after a Persian word
/// reads as typed, as in Word, in a right-to-left and in a left-to-right paragraph; UAX #9 alone
/// showed "naphthol-2" and "11 Windows" (the neutral went with the Persian text) and, in a
/// left-to-right paragraph, put a digit before the Persian word.
#[test]
fn latin_text_keeps_its_digits_spaces_and_punctuation_in_order() {
    let latin = [
        "2-naphthol",
        "naphthol-2",
        "(2-naphthol)",
        "1,2-dichloroethane",
        "naphthol 2",
        "Windows 11",
        "Fig. 3",
        "e.g. 2, 3 and 4",
        "version 2.0 of the paper",
    ];
    for w in latin {
        let s = format!("برای مثال {w}");
        for rtl in [true, false] {
            let lv = bidi_levels(&s, rtl);
            let word = at(&s, 10);
            assert!(lv[word..].iter().all(|&l| l == lv[word]), "{s:?} (rtl {rtl}) is one left-to-right run: {:?}", &lv[word..]);
            assert_eq!(lv[word] % 2, 0, "{s:?}");
            assert_eq!(lv[at(&s, 9)], u8::from(rtl), "{s:?}: the space before the Latin text takes the paragraph's level");
            let d = doc_of(&[(&s, rtl)]);
            let l = lay(&d);
            let xs: Vec<f32> = (10..s.chars().count()).map(|n| cluster_x(&l, 0, at(&s, n))).collect();
            assert!(xs.windows(2).all(|p| p[0] < p[1]), "{s:?} (rtl {rtl}) reads left to right: {xs:?}");
            let persian = cluster_x(&l, 0, 0);
            if rtl {
                assert!(xs.iter().all(|&x| x < persian), "{s:?}: the Latin text comes after the Persian words, on their left");
            } else {
                assert!(xs.iter().all(|&x| x > persian), "{s:?}: the Latin text comes after the Persian words, on their right");
            }
        }
    }
    // Sentence punctuation after the Latin text still ends the right-to-left sentence (far
    // left), and Persian words after it keep their place.
    let s = "برای مثال Windows 11. سلام";
    let lv = bidi_levels(s, true);
    assert_eq!(lv[at(s, 19)], 2, "the last 1 is the Latin text's");
    assert_eq!(lv[at(s, 20)], 1, "the full stop is the paragraph's");
    assert_eq!(lv[at(s, 21)], 1, "and so is the space after it");
    // Joined to a Persian word by a colon: the colon is the paragraph's, the Latin text one run.
    let s = "مثال:2-naphthol";
    let lv = bidi_levels(s, true);
    assert_eq!(lv[at(s, 4)], 1);
    assert!(lv[at(s, 5)..].iter().all(|&l| l == 2), "{lv:?}");
    // Inside an explicit isolate the Latin text is one run at the isolate's level.
    let s = "سلام \u{2067}2-x\u{2069}";
    assert_eq!(&bidi_levels(s, true)[at(s, 6)..at(s, 9)], &[4, 4, 4]);
    // Inside an explicit left-to-right embedding (LRE) one level above the paragraph's, the
    // space before the Latin text keeps the embedding's level, so it stays before "foo".
    let s = "سلام \u{202A} foo\u{202C}";
    let lv = bidi_levels(s, true);
    assert_eq!(&lv[at(s, 6)..at(s, 10)], &[2, 2, 2, 2], "{lv:?}");
    assert_eq!(lv, unicode_levels(s, true));
    // A combining mark ending the Persian word before the Latin text (ٔ, U+0654) keeps the
    // word's level, so the word is shaped in one run; only the space takes the paragraph's.
    let s = "نسخهٔ Windows";
    let lv = bidi_levels(s, false);
    assert_eq!(lv[at(s, 4)], 1, "{lv:?}");
    assert_eq!(lv[at(s, 5)], 0, "{lv:?}");
    // With no space between them the mark still keeps the Persian word's level, in either
    // paragraph direction; the Latin text after it is its own run.
    let s = "نسخهٔWindows";
    for rtl in [true, false] {
        let lv = bidi_levels(s, rtl);
        assert_eq!(lv[at(s, 4)], lv[at(s, 3)], "rtl {rtl}: {lv:?}");
        assert_eq!(lv[at(s, 5)] % 2, 0, "rtl {rtl}: {lv:?}");
    }
    // Numbers alone and text across a tab are left to UAX #9.
    for s in ["سال 5-10", "سال 2 و 3", "سلام 2\tx"] {
        assert_eq!(bidi_levels(s, true), unicode_levels(s, true), "{s:?}");
    }
}

const MIXED_HEBREW_AND_LATIN: &str = "אני חושב שה-timing לא טוב";
const MIXED_HEBREW_AND_LATIN_DIGIT: &str = "אני חושב שה-timing2 לא טוב";

#[test]
fn rtl_boundary_neutrals_keep_their_unicode_order_next_to_plain_latin() {
    crate::test_fonts();
    let s = MIXED_HEBREW_AND_LATIN;
    for text in [s, "שה(timing) לא", "שה high-speed לא", "שה\u{202a}-timing\u{202c} לא"] {
        assert_eq!(bidi_levels(text, true), unicode_levels(text, true), "{text:?}");
    }
    assert_eq!(bidi_levels(s, false), unicode_levels(s, false));

    let dash = s.find('-').unwrap();
    let latin_end = dash + "-timing".len();
    let preceding_hebrew = s[..dash].char_indices().next_back().unwrap().0;
    let rtl = lay(&doc_of(&[(s, true)]));
    let x = |off| cluster_x(&rtl, 0, off);
    assert!(x(latin_end - 1) < x(dash) && x(dash) < x(preceding_hebrew));

    let mut ltr_doc = doc_of(&[(s, false)]);
    let start = Pos::body(0, 0);
    ltr_doc.format_paragraphs(&start, &start, &|p| p.bidi = Some(false)).unwrap();
    let ltr = lay(&ltr_doc);
    assert!(cluster_x(&ltr, 0, dash) < cluster_x(&ltr, 0, dash + 1));
}

#[test]
fn rtl_prefix_hyphen_stays_at_boundary_before_latin_with_digits() {
    crate::test_fonts();
    for text in [MIXED_HEBREW_AND_LATIN_DIGIT, "שה-v2.0 לא", "שה\u{05BC}-timing2 לא", "שה\u{2013}timing2 לא", "שה/timing2 לא"] {
        assert_eq!(bidi_levels(text, true), unicode_levels(text, true), "{text:?}");
    }
    assert_eq!(bidi_levels(MIXED_HEBREW_AND_LATIN_DIGIT, false), unicode_levels(MIXED_HEBREW_AND_LATIN_DIGIT, false));

    // Reported pattern: hyphen stays between the Hebrew prefix and the English+digit word.
    let s = MIXED_HEBREW_AND_LATIN_DIGIT;
    let dash = s.find('-').unwrap();
    let latin_start = dash + 1;
    let latin_end = dash + "-timing2".len();
    let preceding_hebrew = s[..dash].char_indices().next_back().unwrap().0;
    let rtl = lay(&doc_of(&[(s, true)]));
    let x = |off| cluster_x(&rtl, 0, off);
    assert!(
        x(latin_start) < x(latin_end - 1) && x(latin_end - 1) < x(dash) && x(dash) < x(preceding_hebrew),
        "timing2 reads LTR to the left of the hyphen, which sits left of שה"
    );

    // Hebrew prefix hyphen before a digit-first compound or multi-word Latin+digit span:
    // the prefix hyphen stays at the RTL boundary while the Latin+digit span stays LTR.
    for phrase in ["שה-2-naphthol לא", "שה-Windows 11 לא"] {
        let lv = bidi_levels(phrase, true);
        let prefix_dash = phrase.find('-').unwrap();
        let word_start = prefix_dash + 1;
        let word_end = phrase.rfind(' ').unwrap();
        assert_eq!(lv[prefix_dash], 1, "{phrase:?}: prefix hyphen keeps RTL paragraph level");
        assert!(lv[word_start..word_end].iter().all(|&l| l == 2), "{phrase:?}: Latin+digit span stays one LTR run: {lv:?}");
        let laid = lay(&doc_of(&[(phrase, true)]));
        let px = |off| cluster_x(&laid, 0, off);
        let heb = phrase[..prefix_dash].char_indices().next_back().unwrap().0;
        let last_ch = phrase[..word_end].char_indices().next_back().unwrap().0;
        assert!(px(word_start) < px(last_ch) && px(last_ch) < px(prefix_dash) && px(prefix_dash) < px(heb), "{phrase:?}");
    }

    // Space before "-5C" is not a Hebrew prefix, so "-5C" stays together LTR.
    let spaced = "הטמפרטורה היא -5C לא";
    let minus = spaced.find('-').unwrap();
    let lv = bidi_levels(spaced, true);
    assert_eq!(&lv[minus..minus + 3], &[2, 2, 2], "{lv:?}");

    // Inside an explicit RTL embedding in an LTR paragraph, the prefix hyphen keeps the embedding level.
    let embedded = "Hello \u{202B}שה-2-naphthol\u{202C} end";
    let edash = embedded.find('-').unwrap();
    let elv = bidi_levels(embedded, false);
    assert_eq!(elv[edash], 1, "{elv:?}");
    assert!(elv[edash + 1..edash + 1 + "2-naphthol".len()].iter().all(|&l| l == 2), "{elv:?}");

    // Both combining-mark orders around the prefix hyphen in an LTR paragraph keep the hyphen
    // between Hebrew and the Latin+digit compound, while an initial mark stays with Hebrew.
    let after_sep = "שה-\u{05BC}2-naphthol לא";
    let dash_a = after_sep.find('-').unwrap();
    let mark_a = after_sep.find('\u{05BC}').unwrap();
    let compound_a = after_sep.find('2').unwrap();
    let lv_a = bidi_levels(after_sep, false);
    assert_eq!(lv_a[dash_a], 0, "{lv_a:?}");
    assert_eq!(lv_a[mark_a], 0, "{lv_a:?}");
    assert!(lv_a[compound_a..compound_a + "2-naphthol".len()].iter().all(|&l| l == 0), "{lv_a:?}");
    let laid_a = lay(&doc_of(&[(after_sep, false)]));
    let heb_a = after_sep[..dash_a].char_indices().next_back().unwrap().0;
    assert!(cluster_x(&laid_a, 0, heb_a) < cluster_x(&laid_a, 0, dash_a) && cluster_x(&laid_a, 0, dash_a) < cluster_x(&laid_a, 0, compound_a));

    let before_sep = "שה\u{05BC}-2-naphthol לא";
    let mark_b = before_sep.find('\u{05BC}').unwrap();
    let dash_b = before_sep.find('-').unwrap();
    let compound_b = before_sep.find('2').unwrap();
    let lv_b = bidi_levels(before_sep, false);
    assert_eq!(lv_b[mark_b], 1, "{lv_b:?}");
    assert_eq!(lv_b[dash_b], 0, "{lv_b:?}");
    assert!(lv_b[compound_b..compound_b + "2-naphthol".len()].iter().all(|&l| l == 0), "{lv_b:?}");
    let laid_b = lay(&doc_of(&[(before_sep, false)]));
    let heb_b = before_sep[..mark_b].char_indices().next_back().unwrap().0;
    assert!(cluster_x(&laid_b, 0, heb_b) < cluster_x(&laid_b, 0, dash_b) && cluster_x(&laid_b, 0, dash_b) < cluster_x(&laid_b, 0, compound_b));
}

/// UAX #9 levels with no adjustment.
fn unicode_levels(text: &str, rtl: bool) -> Vec<u8> {
    let level = if rtl { unicode_bidi::Level::rtl() } else { unicode_bidi::Level::ltr() };
    unicode_bidi::ParagraphBidiInfo::new(text, Some(level)).levels.iter().map(|l| l.number()).collect()
}

#[test]
fn rtl_paragraph_is_right_aligned_and_reads_right_to_left() {
    crate::test_fonts();
    let s = "سلام دنیا";
    let d = doc_of(&[(s, true)]);
    let l = lay(&d);
    let right = 612.0 - 72.0;
    // The caret at the start of a right-to-left paragraph is at the right margin.
    assert!((caret_x(&l, 0, 0) - right).abs() < 0.5, "start caret at {}", caret_x(&l, 0, 0));
    // Each next character sits further left.
    let xs: Vec<f32> = (0..s.chars().count()).map(|n| caret_x(&l, 0, at(s, n))).collect();
    assert!(xs.windows(2).all(|w| w[1] < w[0] + 0.01), "caret moves leftwards: {xs:?}");
    assert!(caret_x(&l, 0, s.len()) < xs[xs.len() - 1]);
    // Glyph boxes: the first letter is the rightmost.
    assert!(cluster_x(&l, 0, 0) > cluster_x(&l, 0, at(s, 5)));
}

#[test]
fn ltr_paragraph_with_embedded_persian_word() {
    crate::test_fonts();
    let s = "Hello سلام world";
    let d = doc_of(&[(s, false)]);
    let l = lay(&d);
    let (h, sin, mim, w) = (cluster_x(&l, 0, 0), cluster_x(&l, 0, at(s, 6)), cluster_x(&l, 0, at(s, 9)), cluster_x(&l, 0, at(s, 11)));
    assert!((h - 72.0).abs() < 0.5, "left-to-right paragraphs still start at the left margin");
    assert!(h < mim && mim < sin && sin < w, "the Persian word reads right to left between the English ones: {h} {mim} {sin} {w}");
}

#[test]
fn numbers_and_latin_inside_persian_keep_their_order() {
    crate::test_fonts();
    // "Price 250 toman" in Persian, with a Latin product name and Persian punctuation.
    let s = "قیمت 250 تومان برای Word، امسال ۱۴۰۳.";
    let d = doc_of(&[(s, true)]);
    let l = lay(&d);
    let x = |n: usize| cluster_x(&l, 0, at(s, n));
    // Digits run left to right.
    assert!(x(5) < x(6) && x(6) < x(7), "250 reads left to right: {} {} {}", x(5), x(6), x(7));
    assert!(x(32) < x(33) && x(33) < x(34) && x(34) < x(35), "۱۴۰۳ reads left to right");
    // "Word" reads left to right, and the words around it right to left.
    assert!(x(20) < x(21) && x(21) < x(22) && x(22) < x(23), "Word reads left to right");
    assert!(x(0) > x(9), "قیمت comes before تومان, so it is further right");
    assert!(x(9) > x(20), "تومان is right of Word");
    // The final full stop is at the paragraph's end: the far left.
    let dot = x(s.chars().count() - 1);
    for n in 0..s.chars().count() - 1 {
        assert!(dot <= x(n) + 0.01, "the full stop is leftmost (char {n})");
    }
}

#[test]
fn caret_and_hit_agree_in_bidi_text() {
    crate::test_fonts();
    for (s, rtl) in [
        ("سلام world ۱۲۳", true),
        ("Hello سلام دنیا end", false),
        ("کتاب «WordCraft» (نسخه ۲)", true),
        (MIXED_HEBREW_AND_LATIN, true),
        (MIXED_HEBREW_AND_LATIN, false),
        (MIXED_HEBREW_AND_LATIN_DIGIT, true),
        (MIXED_HEBREW_AND_LATIN_DIGIT, false),
    ] {
        let d = doc_of(&[(s, rtl)]);
        let l = lay(&d);
        let (pl, _) = first_line(&l, 0);
        let offs = pl.line_offsets(0);
        let mut seen: Vec<(usize, f32)> = Vec::new();
        for off in offs {
            let c = l.caret(&Pos::body(0, off)).unwrap();
            let back = l.hit(c.page, c.x, c.top + c.height / 2.0, StoryRef::Body).unwrap();
            // A click on a caret position finds an offset drawn at the same place.
            let bx = l.caret(&back).unwrap().x;
            assert!((bx - c.x).abs() < 0.01, "{s:?}: offset {off} at {} came back as {} at {bx}", c.x, back.off);
            seen.push((off, c.x));
        }
        assert!(seen.len() > 5);
    }
}

/// A right-to-left paragraph of `runs`, each run marked right to left (`w:rtl`) when its flag is set.
fn rtl_runs_doc(runs: &[(&str, bool)]) -> (String, Document) {
    let s: String = runs.iter().map(|r| r.0).collect();
    let mut d = doc_of(&[(&s, true)]);
    let mut off = 0;
    for (t, rtl) in runs {
        if *rtl {
            d.format_range(&Pos::body(0, off), &Pos::body(0, off + t.len()), &|c| c.rtl = Some(true)).unwrap();
        }
        off += t.len();
    }
    (s, d)
}

/// Word lays out a space, comma or full stop in a `w:rtl` run right to left (ECMA-376 Part 1
/// §17.3.2.30), so between two Latin runs it splits them and they read in right-to-left order;
/// digits still read left to right. In a run without `w:rtl` the same text stays one Latin run.
#[test]
fn neutrals_in_rtl_runs_split_the_latin_text_as_word_does() {
    crate::test_fonts();
    // (runs (text, w:rtl), the Latin piece Word shows on the left, the one on its right)
    let rows: [(&[(&str, bool)], &str, &str); 6] = [
        (&[("שורה עם מספר ", true), ("River", false), (" 123.", true)], "123", "River"),
        (&[("שורה עם מספר ", true), ("River 123", false), (".", true)], "River", "123"),
        (&[("שורה עם שתי מילים ", true), ("River", false), (" ", true), ("Stone", false), (".", true)], "Stone", "River"),
        (&[("שורה עם שתי מילים ", true), ("River ", false), ("Stone", false), (".", true)], "River", "Stone"),
        (&[("שורה עם שתי מילים ", true), ("River", false), (",", true), ("Stone", false), (".", true)], "Stone", "River"),
        (&[("שורה עם שתי מילים ", true), ("River,Stone", false), (".", true)], "River", "Stone"),
    ];
    for (runs, left, right) in rows {
        let (s, d) = rtl_runs_doc(runs);
        let l = lay(&d);
        let x = |o| cluster_x(&l, 0, o);
        let (a, b, dot) = (s.find(left).unwrap(), s.find(right).unwrap(), s.rfind('.').unwrap());
        assert!(x(a) < x(b), "{s:?}: {left} is left of {right}");
        assert!(x(a) < x(a + 1) && x(b) < x(b + 1), "{s:?}: each Latin piece reads left to right");
        assert!(x(dot) < x(a), "{s:?}: the full stop is at the far left");
        assert!(x(b) < x(0), "{s:?}: the Hebrew is on the right");
        // Clicks and the caret agree on the new order.
        let (pl, _) = first_line(&l, 0);
        for off in pl.line_offsets(0) {
            let c = l.caret(&Pos::body(0, off)).unwrap();
            let back = l.hit(c.page, c.x, c.top + c.height / 2.0, StoryRef::Body).unwrap();
            let bx = l.caret(&back).unwrap().x;
            assert!((bx - c.x).abs() < 0.01, "{s:?}: offset {off} at {} came back as {} at {bx}", c.x, back.off);
        }
    }
}

/// Numbers in a `w:rtl` run keep their separators and terminators (UAX #9 rules W4 and W5), and
/// a run marked right to left changes nothing where UAX #9 already reads its neutrals that way.
#[test]
fn numbers_in_rtl_runs_keep_their_separators() {
    for s in ["מחיר 1,000 ש\"ח", "גרסה 3.14 חדשה", "טווח 5-10 ימים", "הנחה 50% היום", "(שלום) עולם."] {
        assert_eq!(bidi_levels_in(s, true, &one_rtl_run(s)), unicode_levels(s, true), "{s:?}");
    }
    // Also when the number is split over runs (a part in another format): a separator or
    // terminator at a run's edge still joins the digits around it.
    for runs in [&[("מחיר ", true), ("1", true), (",000", true), (" ש\"ח", true)][..], &[("הנחה ", true), ("50", true), ("%", true), (" היום", true)]]
    {
        let (s, hints) = run_hints(runs);
        assert_eq!(bidi_levels_in(&s, true, &hints), unicode_levels(&s, true), "{s:?}");
    }
    // A digit with a combining mark still joins the separator after it (rule W1), and a hidden
    // letter between two terminators leaves them one run joining the number.
    let (s, hints) = run_hints(&[("מחיר 1\u{0301}", true), (",000", true), (" ש\"ח", true)]);
    assert_eq!(bidi_levels_in(&s, true, &hints), unicode_levels(&s, true), "{s:?}");
    let s = "הנחה 5%ב%";
    let mut hints = one_rtl_run(s);
    let hidden = s.find('ב').unwrap();
    hints.unshown.push(hidden..hidden + 'ב'.len_utf8());
    let lv = bidi_levels_in(s, true, &hints);
    let (digit, last) = (s.find('5').unwrap(), s.rfind('%').unwrap());
    assert_eq!(lv[last], lv[digit], "{s:?}: both terminators join the number: {lv:?}");
    // A left-to-right paragraph without right-to-left letters isn't reordered.
    let runs = vec![(0..5, false), (5..6, true), (6..11, false)];
    assert!(bidi_levels_in("River Stone", false, &DirectionHints { runs, ..Default::default() }).is_empty());
}

/// Inside a `w:rtl` run, between its letters and digits, UAX #9 decides as usual: a Latin address in
/// a Hebrew run reads as typed ("www.example.org", not "org.example.www"), and a paragraph that is one
/// `w:rtl` run lays out as if no run said its direction.
#[test]
fn latin_inside_one_rtl_run_keeps_its_punctuation() {
    crate::test_fonts();
    let s = "הכניסה דרך (www.example.org או mail.example.org), בדיקה ואישור;";
    for text in [s, "גרסה v2.0-beta, (River Stone) סוף.", "מחיר 1,000 ש\"ח: 50% הנחה!"] {
        assert_eq!(bidi_levels_in(text, true, &one_rtl_run(text)), bidi_levels(text, true), "{text:?}");
    }
    let (s, d) = rtl_runs_doc(&[(s, true)]);
    let l = lay(&d);
    let at = s.find("www").unwrap();
    let xs: Vec<f32> = (at..at + "www.example.org".len()).map(|o| cluster_x(&l, 0, o)).collect();
    assert!(xs.windows(2).all(|p| p[0] < p[1]), "www.example.org reads left to right: {xs:?}");
}

/// A zero-width object (here the `_GoBack` bookmark Word leaves where it last edited) takes no
/// part in the ordering: inside a number in a right-to-left paragraph it doesn't split it into
/// "50,0007,3".
#[test]
fn a_bookmark_inside_a_number_does_not_split_it() {
    crate::test_fonts();
    let s = "המחיר הוא 7,350,000 ₪ לשנה";
    let (_, mut d) = rtl_runs_doc(&[(s, true)]);
    let cut = s.find("7,3").unwrap() + "7,3".len();
    let p = d.para_mut(StoryRef::Body, &wordcraft_doc::Path::top(0)).unwrap();
    p.insert_object(cut, wordcraft_doc::para::InlineObject::BookmarkEnd { name: "_GoBack".into() }, &Default::default()).unwrap();
    p.insert_object(cut, wordcraft_doc::para::InlineObject::BookmarkStart { name: "_GoBack".into() }, &Default::default()).unwrap();
    let text = p.text.clone();
    let l = lay(&d);
    let start = text.find('7').unwrap();
    let end = text.find(" ₪").unwrap();
    let xs: Vec<f32> =
        text[start..end].char_indices().filter(|(_, c)| *c != wordcraft_doc::para::OBJ).map(|(i, _)| cluster_x(&l, 0, start + i)).collect();
    assert!(xs.windows(2).all(|p| p[0] < p[1]), "7,350,000 reads left to right: {xs:?}");
}

/// Word orders by runs of one direction: a change of formatting (every other word bold) doesn't
/// end a `w:rtl` run, and neither does text that isn't shown (a floating picture's anchor without
/// `w:rtl`), so `Lua / Perl / Ruby` typed with a Hebrew keyboard keeps its slashes between the
/// words instead of reading in reverse.
#[test]
fn a_change_of_formatting_or_hidden_text_does_not_end_a_run() {
    let words = ["כלים ", "Lua / ", "Perl / ", "Ruby / ", "Go"];
    let (s, hints) = run_hints(&words.map(|w| (w, true)));
    assert_eq!(bidi_levels_in(&s, true, &hints), bidi_levels_in(&s, true, &one_rtl_run(&s)), "{s:?}: formatted word by word");
    let obj = wordcraft_doc::para::OBJ.to_string();
    let runs: Vec<(&str, bool)> = words.iter().flat_map(|w| [(*w, true), (obj.as_str(), false)]).collect();
    let (with_anchors, mut hints) = run_hints(&runs);
    hints.unshown = with_anchors.match_indices(wordcraft_doc::para::OBJ).map(|(at, o)| at..at + o.len()).collect();
    let lv = bidi_levels_in(&with_anchors, true, &hints);
    let shown: Vec<u8> =
        with_anchors.char_indices().filter(|(_, c)| *c != wordcraft_doc::para::OBJ).flat_map(|(i, c)| lv[i..i + c.len_utf8()].to_vec()).collect();
    assert_eq!(shown, bidi_levels_in(&s, true, &one_rtl_run(&s)), "{with_anchors:?}: anchors between the runs");
}

/// `text` as one run marked right to left.
fn one_rtl_run(text: &str) -> DirectionHints {
    DirectionHints { runs: vec![(0..text.len(), true)], ..Default::default() }
}

/// Runs of `(text, w:rtl)` as direction hints, with the text they make.
fn run_hints(runs: &[(&str, bool)]) -> (String, DirectionHints) {
    let mut s = String::new();
    let mut hints = DirectionHints::default();
    for (t, rtl) in runs {
        hints.runs.push((s.len()..s.len() + t.len(), *rtl));
        s.push_str(t);
    }
    (s, hints)
}

/// A picture: floating (wrapped square, so only its anchor is in the line) or inline and hidden.
fn picture(float: wordcraft_doc::para::Float) -> wordcraft_doc::InlineObject {
    wordcraft_doc::InlineObject::Image {
        media: "m".into(),
        w: 30.0,
        h: 20.0,
        alt: String::new(),
        float,
        crop: [0.0; 4],
        fx: Default::default(),
        ole: None,
    }
}

fn floating_picture() -> wordcraft_doc::InlineObject {
    picture(wordcraft_doc::para::Float { wrap: wordcraft_doc::para::Wrap::Square, x: 20.0, y: 300.0, ..Default::default() })
}

/// Direction marks, invisible characters and inline pictures take their run's direction, as in
/// Word: a zero-width space that is a `w:rtl` run of its own splits two Latin words like a space, an RLM
/// inside a Latin run doesn't, an LRM in a `w:rtl` run does, and a picture in a Latin run stays
/// with the number or the words around it.
#[test]
fn marks_invisible_characters_and_pictures_take_their_runs_direction() {
    crate::test_fonts();
    // (runs, the Latin piece Word shows on the left, the one on its right)
    let rows: [(&[(&str, bool)], &str, &str); 3] = [
        (&[("מילים עם רווח סמוי ", true), ("River", false), ("\u{200B}", true), ("Stone", false), (".", true)], "Stone", "River"),
        (&[("מילים עם סימן ימין ", true), ("River\u{200F} Stone", false), (".", true)], "River", "Stone"),
        (&[("מילים עם סימן שמאל ", true), ("River", false), ("\u{200E} ", true), ("Stone", false), (".", true)], "Stone", "River"),
    ];
    for (runs, left, right) in rows {
        let (s, d) = rtl_runs_doc(runs);
        let l = lay(&d);
        let x = |o| cluster_x(&l, 0, o);
        assert!(x(s.find(left).unwrap()) < x(s.find(right).unwrap()), "{s:?}: {left} is left of {right}");
    }
    // A picture (U+FFFC) in a Latin run inside a number, and after Latin words before the stop.
    let obj = wordcraft_doc::para::OBJ.to_string();
    for runs in [
        [("מספר עם איור ", true), ("7,3", false), (obj.as_str(), false), ("50,000", false), (" ₪.", true)],
        [("איור אחרי מילים ", true), ("River Stone", false), (obj.as_str(), false), (".", false), (".", true)],
    ] {
        let (s, mut hints) = run_hints(&runs);
        let pic = s.find(wordcraft_doc::para::OBJ).unwrap();
        hints.objects.push(pic..pic + obj.len());
        let lv = bidi_levels_in(&s, true, &hints);
        let latin = s.find(|c: char| c.is_ascii_alphanumeric()).unwrap();
        assert!(lv[latin..pic + obj.len()].iter().all(|&l| l == lv[latin] && l % 2 == 0), "{s:?}: one left-to-right run with the picture: {lv:?}");
    }
    // A note reference takes its run's direction too: typed with a Latin keyboard after "Smith"
    // it reads with it ("Smith¹"), in a `w:rtl` run it reads right to left, as in Word.
    for rtl in [false, true] {
        let (s, mut hints) = run_hints(&[("ראו את המאמר של ", true), ("Smith", false), (obj.as_str(), rtl), (" בעמוד 12.", true)]);
        let note = s.find(wordcraft_doc::para::OBJ).unwrap();
        hints.objects.push(note..note + obj.len());
        let lv = bidi_levels_in(&s, true, &hints);
        let smith = lv[s.find("Smith").unwrap()];
        assert_eq!(lv[note] == smith, !rtl, "{s:?}: the note reference reads with Smith only without w:rtl: {lv:?}");
    }
    // In a run with Hebrew letters but no `w:rtl` (typed in WordCraft) it keeps its UAX #9 order,
    // next to the Hebrew word before it.
    let (s, mut hints) = run_hints(&[("מילה", true), (obj.as_str(), false), (" 5 תפוחים.", false)]);
    let note = s.find(wordcraft_doc::para::OBJ).unwrap();
    hints.objects.push(note..note + obj.len());
    assert_eq!(bidi_levels_in(&s, true, &hints), unicode_levels(&s, true), "{s:?}: typed text keeps its order");
    // A floating picture's anchor takes no part in the order: the line is the same without it.
    let (s, mut hints) = run_hints(&[("מילה", true), (obj.as_str(), false), (" 5 ב", false)]);
    let at = s.find(wordcraft_doc::para::OBJ).unwrap();
    hints.unshown.push(at..at + obj.len());
    let lv = bidi_levels_in(&s, true, &hints);
    let (without, hints) = run_hints(&[("מילה", true), (" 5 ב", false)]);
    let shown: Vec<u8> = lv[..at].iter().chain(&lv[at + obj.len()..]).copied().collect();
    assert_eq!(shown, bidi_levels_in(&without, true, &hints), "{s:?}: a floating picture's anchor takes no part in the order");
    let word = "מילה";
    let xs = |anchored: bool| {
        let mut d = marked_rtl(doc_of(&[(&format!("{word} 5 ב"), true)]), 0, word.len());
        if anchored {
            d.para_mut(StoryRef::Body, &wordcraft_doc::Path::top(0))
                .unwrap()
                .insert_object(word.len(), floating_picture(), &Default::default())
                .unwrap();
        }
        let shift = if anchored { obj.len() } else { 0 };
        let l = lay(&d);
        [0, word.len(), word.len() + 1, word.len() + 3].map(|o| cluster_x(&l, 0, if o < word.len() { o } else { o + shift }))
    };
    assert_eq!(xs(true), xs(false), "a floating picture's anchor leaves the line as it is");
    // A hidden inline picture is ordered as a shown one (Word still shows it): in a `w:rtl` run
    // between two Latin words it splits them, and Ruby comes first.
    let s = "מילה Lua Ruby.";
    let ruby = s.find("Ruby").unwrap();
    let mut d = marked_rtl(doc_of(&[(s, true)]), 0, "מילה ".len());
    let hidden = picture(wordcraft_doc::para::Float { hidden: true, ..Default::default() });
    let props = wordcraft_doc::props::CharProps { rtl: Some(true), ..Default::default() };
    d.para_mut(StoryRef::Body, &wordcraft_doc::Path::top(0)).unwrap().insert_object(ruby, hidden, &props).unwrap();
    let l = lay(&d);
    assert!(cluster_x(&l, 0, ruby + obj.len()) < cluster_x(&l, 0, s.find("Lua").unwrap()), "{s:?}: Ruby is left of Lua, as in Word");
}

/// Text that isn't shown (bookmarks, hidden text, deletions that are hidden) takes no part in the
/// ordering, as in Word: a hidden Hebrew word between two Latin words leaves them one run, and a
/// hidden letter or space inside a number or between two Latin words doesn't split them.
#[test]
fn text_that_is_not_shown_takes_no_part_in_the_order() {
    crate::test_fonts();
    for (runs, hidden) in [
        (&[("שורה עם מילה נסתרת ", true), ("River ", false), ("ירח ", true), ("Stone", false), (".", true)][..], 2),
        (&[("שורה עם רווח נסתר ", true), ("River", false), (" ", true), ("Stone", false), (".", true)][..], 2),
        (&[("מספר עם אות נסתרת ", true), ("7,3", false), ("ב", true), ("50,000", false), (" ₪.", true)][..], 2),
    ] {
        let (s, mut hints) = run_hints(runs);
        hints.unshown.push(hints.runs[hidden].0.clone());
        let lv = bidi_levels_in(&s, true, &hints);
        let (a, b) = (hints.runs[1].0.start, hints.runs[3].0.end);
        let shown: Vec<u8> = (a..b).filter(|i| !hints.unshown[0].contains(i)).map(|i| lv[i]).collect();
        assert!(shown.iter().all(|&l| l == shown[0] && l % 2 == 0), "{s:?}: the shown text is one left-to-right run: {lv:?}");
    }
    // Laid out: the Latin words around a hidden Hebrew word read in typed order.
    let (s, mut d) = rtl_runs_doc(&[("שורה עם מילה נסתרת ", true), ("River ", false), ("ירח ", true), ("Stone", false), (".", true)]);
    let word = s.find("ירח").unwrap();
    d.format_range(&Pos::body(0, word), &Pos::body(0, word + "ירח ".len()), &|c| c.hidden = Some(true)).unwrap();
    let l = lay(&d);
    assert!(cluster_x(&l, 0, s.find("River").unwrap()) < cluster_x(&l, 0, s.find("Stone").unwrap()), "{s:?}: River is left of Stone");
}

/// A paragraph of `before`, a line break and `after`, right to left when `rtl` is set, with the
/// text it holds.
fn broken_line_doc(before: &str, after: &str, rtl: bool) -> (String, Document) {
    let mut d = doc_of(&[(&format!("{before}{after}"), rtl)]);
    let p = d.para_mut(StoryRef::Body, &wordcraft_doc::Path::top(0)).unwrap();
    p.insert_text(before.len(), &wordcraft_doc::para::LINE_BREAK.to_string(), &Default::default()).unwrap();
    (p.text.clone(), d)
}

/// A paragraph of `start` and `unit` over and over, long enough to wrap over several lines, right
/// to left when `rtl` is set, with its text.
fn wrapped_doc(start: &str, unit: &str, rtl: bool) -> (String, Document) {
    let s = format!("{start}{}", unit.repeat(40));
    let d = doc_of(&[(&s, rtl)]);
    (s, d)
}

/// The text cluster drawn at the left end of `line`.
fn leftmost_text(pl: &ParaLayout, line: &Line) -> usize {
    (line.c0..line.c1)
        .filter(|&k| pl.clusters[k].kind == ClKind::Text)
        .min_by(|a, b| line.cl_left(*a).unwrap().total_cmp(&line.cl_left(*b).unwrap()))
        .unwrap()
}

/// `d` in the layout of Word 2007 (no `compatibilityMode`), which a document from an older Word
/// or without settings gets.
fn legacy(mut d: Document) -> Document {
    d.settings.compat_mode = None;
    d
}

/// `d` with its first paragraph's text from byte `from` to `to` marked right to left (`w:rtl`).
fn marked_rtl(mut d: Document, from: usize, to: usize) -> Document {
    d.format_range(&Pos::body(0, from), &Pos::body(0, to), &|c| c.rtl = Some(true)).unwrap();
    d
}

/// A line that wraps or ends in a manual line break keeps the order of the whole paragraph in
/// text typed without `w:rtl` and, for `w:rtl` runs, in the layout of Word 2007 (no
/// `compatibilityMode`), as in Word: the text after the wrap or break still counts, so
/// "apple / banana /", a break and "cherry" keeps the slash after "banana", in Hebrew, Arabic and
/// left-to-right paragraphs. A slash at the end of a `w:rtl` run before the break goes to the
/// line's left end, as any character at a `w:rtl` run's edge does.
#[test]
fn lines_that_wrap_or_break_keep_the_paragraphs_order() {
    crate::test_fonts();
    let mut docs: Vec<(String, Document)> = [
        ("בסל יש apple / banana /", "cherry ועוד פירות.", true),
        ("في السلة apple / banana /", "cherry وفواكه أخرى.", true),
        ("בסל יש apple / banana /", "ועוד פירות.", true),
        ("River ירח /", "שמש", false),
    ]
    .into_iter()
    .map(|(before, after, rtl)| broken_line_doc(before, after, rtl))
    .collect();
    for (start, unit, rtl) in
        [("כלים ", "Lua / Ruby / Go / Perl / ", true), ("أدوات ", "Lua / Ruby / Go / Perl / ", true), ("River ", "ירח / שמש / ים / ", false)]
    {
        let (s, d) = wrapped_doc(start, unit, rtl);
        // Typed text, and the same text all in `w:rtl` runs in Word 2007 layout.
        docs.push((s.clone(), legacy(marked_rtl(d.clone(), 0, s.len()))));
        docs.push((s, d));
    }
    for (s, d) in &docs {
        let l = lay(d);
        let (pl, _) = first_line(&l, 0);
        assert!(pl.lines.len() > 1, "{s:?} has more than one line");
        for line in &pl.lines {
            for k in line.c0..line.c1 {
                let c = &pl.clusters[k];
                if c.kind == ClKind::Text {
                    assert_eq!(line.vis[k - line.c0].level, pl.bidi_levels[c.start], "{s:?}: the cluster at {} keeps its level", c.start);
                }
            }
        }
    }
    // The same text typed with a Hebrew keyboard: a slash ending the `w:rtl` run before the break
    // reads right to left, at the line's left end.
    let (s, d) = broken_line_doc("בסל יש apple / banana /", "cherry ועוד פירות.", true);
    let brk = s.find(wordcraft_doc::para::LINE_BREAK).unwrap();
    let d = marked_rtl(marked_rtl(d, 0, brk), brk + 1, s.len());
    let l = lay(&d);
    let (pl, _) = first_line(&l, 0);
    assert_eq!(pl.clusters[leftmost_text(pl, &pl.lines[0])].start, brk - 1, "{s:?}: the slash ending the w:rtl run is at the line's left end");
}

/// In Word 2013 layout (`compatibilityMode` 15) a line that wraps ends as a run does: the spaces
/// and punctuation ending it take their run's direction. In a `w:rtl` run a slash ending the line
/// goes to its left end, where the line's right-to-left order puts it ("/ Lua / Ruby"), in Hebrew
/// and Arabic; in a Latin run it stays after the word before it. Word 2007 layout keeps the
/// paragraph's order ([`lines_that_wrap_or_break_keep_the_paragraphs_order`]).
#[test]
fn in_word_2013_layout_a_wrapped_line_ends_as_its_run_does() {
    crate::test_fonts();
    // No-break spaces before the slashes, so every line ends in "/ ".
    let unit = "Lua\u{a0}/ Ruby\u{a0}/ Go\u{a0}/ Perl\u{a0}/ ";
    // (start, the Latin text is in a `w:rtl` run, so the slash ending each line is at its left end)
    // The last start has a hidden embedding mark, which takes no part in the order.
    for (start, at_left) in [("כלים ", true), ("أدوات ", true), ("כלים ", false), ("أدوات ", false), ("כלים \u{202A}", true)] {
        let (s, d) = wrapped_doc(start, unit, true);
        let mut d = marked_rtl(d, 0, if at_left { s.len() } else { start.len() });
        if let Some(mark) = s.find('\u{202A}') {
            d.format_range(&Pos::body(0, mark), &Pos::body(0, mark + 3), &|c| c.hidden = Some(true)).unwrap();
        }
        let l = lay(&d);
        let (pl, _) = first_line(&l, 0);
        assert!(pl.lines.len() > 2, "{s:?} wraps");
        for line in &pl.lines[..pl.lines.len() - 1] {
            let text: Vec<usize> = (line.c0..line.c1).filter(|&k| pl.clusters[k].kind == ClKind::Text).collect();
            let slash = *text.last().unwrap();
            assert_eq!(&s[pl.clusters[slash].start..pl.clusters[slash].end], "/", "{s:?}: the line ends in a slash");
            let word = *text.iter().rev().find(|&&k| s[pl.clusters[k].start..].starts_with(|c: char| c.is_ascii_alphabetic())).unwrap();
            let (sx, wx) = (line.cl_left(slash).unwrap(), line.cl_left(word).unwrap());
            if at_left {
                assert_eq!(leftmost_text(pl, line), slash, "{s:?}: the slash ending a line is at its left end");
            } else {
                assert!(sx > wx, "{s:?}: the slash ending a line stays right after its word");
            }
        }
    }
    // A floating picture anchored after the slash ending the first line isn't shown, so the slash
    // still ends the line.
    let (s, d) = wrapped_doc("כלים ", unit, true);
    let mut d = marked_rtl(d, 0, s.len());
    let l = lay(&d);
    let (pl, _) = first_line(&l, 0);
    let line = &pl.lines[0];
    let slash = (line.c0..line.c1).rev().find(|&k| pl.clusters[k].kind == ClKind::Text).unwrap();
    let at = pl.clusters[slash].end;
    let props = wordcraft_doc::props::CharProps { rtl: Some(true), ..Default::default() };
    d.para_mut(StoryRef::Body, &wordcraft_doc::Path::top(0)).unwrap().insert_object(at, floating_picture(), &props).unwrap();
    let l = lay(&d);
    let (pl, _) = first_line(&l, 0);
    let line = &pl.lines[0];
    assert_eq!(pl.clusters[leftmost_text(pl, line)].start, at - 1, "{s:?}: with a floating picture after it, the slash is at the line's left end");
    // Spaces typed with a Latin keyboard after "Lua" before a manual line break stay between it
    // and the Hebrew word before it, as in Word, and a floating picture anchored after them
    // changes nothing. In text typed in WordCraft (no `w:rtl`) they take the paragraph's level at
    // the line's end (rule L1), the anchor or not.
    let (word, before) = ("מילה ", "מילה Lua        ");
    let xs = |anchored: bool, marked: bool| {
        let (s, d) = broken_line_doc(before, "Next שורה", true);
        let mut d = if marked { marked_rtl(marked_rtl(d, 0, word.len()), before.len(), s.len()) } else { d };
        if anchored {
            d.para_mut(StoryRef::Body, &wordcraft_doc::Path::top(0))
                .unwrap()
                .insert_object(before.len(), floating_picture(), &Default::default())
                .unwrap();
        }
        let l = lay(&d);
        [0, word.len() - 1, word.len(), before.len() - 1].map(|o| cluster_x(&l, 0, o))
    };
    for marked in [true, false] {
        let x = xs(false, marked);
        assert_eq!(xs(true, marked), x, "{before:?}: a floating picture's anchor before the break leaves the line as it is");
        assert_eq!(x[2] < x[3] && x[3] < x[0], marked, "{before:?}: the spaces are between Lua and the Hebrew word only in w:rtl text: {x:?}");
    }
}

/// A bracket ending a wrapped line keeps the level its pair gives it (UAX #9 rule N0), as in
/// Word: in "Go (Lua) " over and over in one `w:rtl` run, with no-break spaces so each line ends
/// after a ")", every line starts at its left end with "Go" and ends with "(Lua)", where the
/// line-end rule alone would send the ")" to the left end.
#[test]
fn a_bracket_ending_a_line_stays_with_its_pair() {
    crate::test_fonts();
    let (s, d) = wrapped_doc("מילה ", "Go\u{a0}(Lua) ", true);
    let d = marked_rtl(d, 0, s.len());
    let l = lay(&d);
    let (pl, _) = first_line(&l, 0);
    assert!(pl.lines.len() > 2);
    for line in &pl.lines[..pl.lines.len() - 1] {
        let c = &pl.clusters[leftmost_text(pl, line)];
        assert!(s[c.start..].starts_with("Go"), "{s:?}: a line starts at its left end with Go, not {:?}", &s[c.start..c.end]);
    }
}

/// The spaces and punctuation at the edges of a Latin run without `w:rtl` (typed with a Latin
/// keyboard) are laid out left to right, as in Word: "apple /" before Hebrew keeps its slash after
/// "apple", where UAX #9 by itself sends it to the Hebrew side; " /" in a `w:rtl` run after "apple"
/// reads right to left. A run without `w:rtl` that has Hebrew letters or no Latin letter (text
/// typed in WordCraft, which has no `w:rtl` either) keeps the order UAX #9 gives it.
#[test]
fn neutrals_at_the_edges_of_a_latin_run_read_left_to_right() {
    crate::test_fonts();
    // (runs, the slash is right of "apple")
    let rows: [(&[(&str, bool)], bool); 4] = [
        (&[("בסל יש ", true), ("apple /", false), (" ועוד פירות.", true)], true),
        (&[("בסל יש ", true), ("apple / ", false), ("ועוד פירות.", true)], true),
        (&[("في السلة ", true), ("apple /", false), (" وفواكه أخرى.", true)], true),
        (&[("בסל יש ", true), ("apple", false), (" / ועוד פירות.", true)], false),
    ];
    for (runs, right) in rows {
        let (s, d) = rtl_runs_doc(runs);
        let l = lay(&d);
        let (apple, slash) = (cluster_x(&l, 0, s.find("apple").unwrap()), cluster_x(&l, 0, s.find('/').unwrap()));
        assert_eq!(slash > apple, right, "{s:?}: the slash is {} apple", if right { "right of" } else { "left of" });
    }
    for runs in [
        &[("בסל יש ", true), ("ועוד פירות.", false)][..],
        &[("בסל יש ", true), (".", false)],
        &[("في السلة ", true), (" 50%", false)],
        &[("בסל יש ", true), ("apple ועוד /", false)],
    ] {
        let (s, hints) = run_hints(runs);
        assert_eq!(bidi_levels_in(&s, true, &hints), unicode_levels(&s, true), "{s:?}: typed text keeps its order");
    }
}

/// " 50%" in a `w:rtl` run reads as UAX #9 reads it after the explicit controls before it: the
/// Arabic letter before an isolate its PDI has closed still makes the digits Arabic, whatever the
/// isolate holds (an embedding left open, a stray PDF), a PDF or PDI with nothing to close changes
/// nothing, and an embedding that has ended hides what came before it (rule W2), unless nothing
/// in it is left once rule X9 removes the controls.
#[test]
fn explicit_controls_keep_the_arabic_context_as_uax9_does() {
    let tails = |before: &str| {
        let (s, hints) = run_hints(&[(before, false), (" 50%", true)]);
        // The number, after the space the run's edge lays out right to left.
        let n = before.len() + 1;
        (bidi_levels_in(&s, true, &hints)[n..].to_vec(), unicode_levels(&s, true)[n..].to_vec())
    };
    assert_ne!(tails("ب").0, tails("א").0, "the Arabic letter changes the number's order");
    for before in [
        "ب",
        "ب\u{2067}\u{2069}",
        "ب\u{2067}א\u{202A}a\u{2069}",
        "ب\u{2067}א\u{202C}\u{2069}",
        "ب\u{202C}",
        "ب\u{2069}",
        "ب\u{202A}a\u{202C}",
        "ب\u{202A}\u{202C}",
        "ب\u{202A}\u{202B}\u{202C}\u{202C}",
        "ب\u{202A}\u{202B}a\u{202C}\u{202C}",
        "ب\u{202A}\u{202B}\u{202C}a\u{202C}",
        "ب\u{202A}\u{2067}\u{2069}\u{202C}",
        "ب\u{202A}\u{200D}\u{202C}",
    ] {
        let (ours, uax) = tails(before);
        assert_eq!(ours, uax, "{before:?}: the number reads as UAX #9 reads it");
    }
}

/// Arabic text in `w:rtl` runs is ordered as Hebrew is: a space, comma (also the Arabic comma)
/// or full stop in a `w:rtl` run between two Latin runs splits them. Its numbers keep what UAX #9 gives them: after an Arabic
/// letter a European number counts as an Arabic one (rule W2), so a `%` after it reads on its left
/// ("%50"), also when the number is a run of its own (in another format) after a `w:rtl` run that
/// ends in a space, and after an Arabic letter mark (ALM).
#[test]
fn arabic_in_rtl_runs_orders_like_hebrew_and_keeps_its_numbers() {
    crate::test_fonts();
    // (runs, the Latin piece on the left, the one on its right)
    let rows: [(&[(&str, bool)], &str, &str); 5] = [
        (&[("سطر فيه رقم ", true), ("River", false), (" 123.", true)], "123", "River"),
        (&[("سطر فيه كلمتان ", true), ("River", false), (" ", true), ("Stone", false), (".", true)], "Stone", "River"),
        (&[("سطر فيه كلمتان ", true), ("River", false), (",", true), ("Stone", false), (".", true)], "Stone", "River"),
        (&[("سطر فيه كلمتان ", true), ("River", false), ("\u{060C}", true), ("Stone", false), (".", true)], "Stone", "River"),
        (&[("سطر فيه كلمتان ", true), ("River Stone", false), (".", true)], "River", "Stone"),
    ];
    for (runs, left, right) in rows {
        let (s, d) = rtl_runs_doc(runs);
        let l = lay(&d);
        let x = |o| cluster_x(&l, 0, o);
        let (a, b) = (s.find(left).unwrap(), s.find(right).unwrap());
        assert!(x(a) < x(b), "{s:?}: {left} is left of {right}");
        assert!(x(a) < x(a + 1) && x(b) < x(b + 1), "{s:?}: each Latin piece reads left to right");
        assert!(x(b) < x(0), "{s:?}: the Arabic is on the right");
    }
    for runs in [
        &[("نسبة ", true), ("50%", false)][..],
        &[("نسبة ", true), ("50%", true)],
        &[("نسبة\u{061C}", true), ("50%", false)],
        &[("المبلغ ", true), ("1,250", true), (" دينار", true)],
        &[("العدد ", true), ("\u{0661}\u{066C}\u{0662}\u{0663}\u{0664}", true), ("\u{066A}", true)],
    ] {
        let (s, hints) = run_hints(runs);
        assert_eq!(bidi_levels_in(&s, true, &hints), unicode_levels(&s, true), "{s:?}: the numbers read as UAX #9 reads them");
    }
    // Laid out: the `%` of a number in a run of its own reads on its left.
    let (s, d) = rtl_runs_doc(&[("نسبة ", true), ("50%", true), (" فقط", true)]);
    let mut d = d;
    let at = s.find('5').unwrap();
    d.format_range(&Pos::body(0, at), &Pos::body(0, at + "50%".len()), &|c| c.bold = Some(true)).unwrap();
    let l = lay(&d);
    assert!(cluster_x(&l, 0, s.find('%').unwrap()) < cluster_x(&l, 0, at), "{s:?}: the % is on the number's left");
}

#[test]
fn visual_steps_cover_the_line_in_order() {
    crate::test_fonts();
    let s = "سلام world";
    let d = doc_of(&[(s, true)]);
    let l = lay(&d);
    // From the logical start (right edge), stepping left visits every position once.
    let mut pos = Pos::body(0, 0);
    let mut xs = vec![l.caret(&pos).unwrap().x];
    for _ in 0..40 {
        match l.visual_step(&pos, true, 0).unwrap() {
            hit::VisualStep::Moved(p) => {
                pos = p;
                xs.push(l.caret(&pos).unwrap().x);
            }
            hit::VisualStep::Edge { rtl, .. } => {
                assert!(rtl);
                break;
            }
        }
    }
    assert!(xs.windows(2).all(|w| w[1] < w[0]), "each step moves left: {xs:?}");
    // Every distinct caret position is visited (a lam-alef ligature, لا in سلام, puts two
    // offsets at one spot).
    let (pl, _) = first_line(&l, 0);
    let mut distinct: Vec<f32> = pl.line_offsets(0).iter().filter_map(|o| pl.x_of(0, *o)).collect();
    distinct.sort_by(f32::total_cmp);
    distinct.dedup_by(|a, b| (*a - *b).abs() < 0.01);
    assert_eq!(xs.len(), distinct.len(), "every caret position on the line is visited");
}

#[test]
fn selection_of_mixed_text_can_be_two_pieces() {
    crate::test_fonts();
    // Logical range "lo wo" of "Hello سلام world"? Select across the Persian word's start:
    // "lo سل" is two visual pieces (the end of Hello, and the right part of سلام).
    let s = "Hello سلام world";
    let d = doc_of(&[(s, false)]);
    let l = lay(&d);
    let rects = l.selection_rects(&d, &Pos::body(0, at(s, 3)), &Pos::body(0, at(s, 8)), 0);
    assert_eq!(rects.len(), 2, "{rects:?}");
    // A whole right-to-left word is one piece.
    let rects = l.selection_rects(&d, &Pos::body(0, at(s, 6)), &Pos::body(0, at(s, 10)), 0);
    assert_eq!(rects.len(), 1, "{rects:?}");
}

#[test]
fn rtl_indents_and_alignment_are_measured_from_the_right() {
    crate::test_fonts();
    let s = "متن فارسی";
    let mut d = doc_of(&[(s, true), (s, true), (s, true)]);
    let p0 = Pos::body(0, 0);
    d.format_paragraphs(&p0, &p0, &|p: &mut ParaProps| p.indent_left = Some(36.0)).unwrap();
    let p1 = Pos::body(1, 0);
    // `Align::Right` is the end edge: the left in a right-to-left paragraph.
    d.format_paragraphs(&p1, &p1, &|p: &mut ParaProps| p.align = Some(Align::Right)).unwrap();
    let p2 = Pos::body(2, 0);
    d.format_paragraphs(&p2, &p2, &|p: &mut ParaProps| p.align = Some(Align::Center)).unwrap();
    let l = lay(&d);
    assert!((caret_x(&l, 0, 0) - (540.0 - 36.0)).abs() < 0.5, "start indent on the right: {}", caret_x(&l, 0, 0));
    assert!((caret_x(&l, 1, s.len()) - 72.0).abs() < 0.5, "end-aligned text ends at the left margin: {}", caret_x(&l, 1, s.len()));
    let mid = (caret_x(&l, 2, 0) + caret_x(&l, 2, s.len())) / 2.0;
    assert!((mid - 306.0).abs() < 1.0, "centred: {mid}");
}

#[test]
fn rtl_list_label_sits_on_the_right() {
    crate::test_fonts();
    let mut d = doc_of(&[("مورد اول", true), ("مورد دوم", true)]);
    let id = Arc::make_mut(&mut d.numbering).add_list(wordcraft_doc::ListKind::Numbered);
    d.format_paragraphs(&Pos::body(0, 0), &Pos::body(1, 0), &|p: &mut ParaProps| {
        p.numbering = Some(wordcraft_doc::props::NumRef { num: id, level: 0 })
    })
    .unwrap();
    let l = lay(&d);
    let (pl, x) = first_line(&l, 0);
    let lab = pl.label.as_ref().expect("numbered");
    let text_right = caret_x(&l, 0, 0);
    assert!(x + lab.x >= text_right - 0.5, "label {} is right of the text start {text_right}", x + lab.x);
    assert!(x + lab.x + lab.width <= 540.5);
    // "1." reads right to left: the full stop is drawn left of the number.
    let st = &pl.styles[lab.style as usize];
    let (one, dot) = (st.face.glyph_for('1'), st.face.glyph_for('.'));
    let gx = |gid: u32| lab.glyphs.iter().find(|g| g.gid == gid).map(|g| g.dx).unwrap();
    assert!(gx(dot) < gx(one), "label shows .1");
}

#[test]
fn rtl_empty_and_trailing_lines_mirror() {
    crate::test_fonts();
    let d = doc_of(&[("", true)]);
    let l = lay(&d);
    assert!((caret_x(&l, 0, 0) - 540.0).abs() < 0.5, "empty right-to-left paragraph: caret at the right margin");
    // A paragraph ending in a line break gets an empty last line, also on the right.
    let mut d = doc_of(&[("سطر", true)]);
    let end = "سطر".len();
    d.para_mut(StoryRef::Body, &wordcraft_doc::Path::top(0)).unwrap().insert_text(end, "\n", &Default::default()).unwrap();
    let l = lay(&d);
    assert!((caret_x(&l, 0, end + 1) - 540.0).abs() < 0.5, "{}", caret_x(&l, 0, end + 1));
}

#[test]
fn bidi_display_draws_every_glyph_inside_the_line() {
    crate::test_fonts();
    let s = "این یک متن آزمایشی با English و عدد ۱۲۳ است. ".repeat(12);
    let d = doc_of(&[(&s, true)]);
    let l = lay(&d);
    let items = display::page_display(&d, &l.pages[0], &Default::default());
    let mut n = 0;
    for it in &items {
        if let display::Draw::Glyphs { glyphs, text, ranges, .. } = it {
            for (k, (_, x, _)) in glyphs.iter().enumerate() {
                // A wrapped line's trailing spaces hang past its end edge: the left margin here.
                if ranges.get(k).and_then(|r| text.get(r.clone())).is_some_and(|t| t.trim().is_empty()) {
                    continue;
                }
                assert!(*x >= 72.0 - 1.0 && *x <= 540.0 + 1.0, "glyph at {x} outside the text column");
                n += 1;
            }
        }
    }
    assert!(n > 100);
    // Lines wrap and every line but the last is filled to the right margin.
    let (pl, x) = first_line(&l, 0);
    assert!(pl.lines.len() > 3);
    assert!((x + pl.lines[0].vis.iter().map(|v| v.x + v.w).fold(0.0f32, f32::max) - 540.0).abs() < 1.0);
}

#[test]
fn hostile_bidi_text_never_panics() {
    crate::test_fonts();
    // Explicit embeddings, isolates, unmatched pops, marks with no base, lone surrogates' stand-ins.
    let junk = [
        "\u{202B}\u{202B}\u{202C}\u{202C}\u{202C}abc\u{2067}سلام\u{2069}\u{2069}",
        "\u{064E}\u{064E}\u{200C}\u{200D}",
        "\u{200F}\u{200E}\t\u{200F}\n\u{200E}",
        "(((((((((سلام]]]]]]]",
        &"\u{202E}".repeat(200),
    ];
    for s in junk {
        for rtl in [false, true] {
            let d = doc_of(&[(s, rtl)]);
            let l = lay(&d);
            let _ = display::page_display(&d, &l.pages[0], &Default::default());
            for off in 0..=s.len() {
                if s.is_char_boundary(off) {
                    let _ = l.caret(&Pos::body(0, off));
                    let _ = l.visual_step(&Pos::body(0, off), true, 0);
                    let _ = l.visual_step(&Pos::body(0, off), false, 0);
                }
            }
            let _ = l.selection_rects(&d, &Pos::body(0, 0), &Pos::body(0, s.len()), 0);
        }
    }
}

/// What runs and hidden text say about direction can't break the ordering: hints anywhere in
/// hostile text, ranges outside it, inside out, overlapping or off a character boundary, and long
/// runs of terminators (which must stay one pass, not one per character).
#[test]
fn hostile_direction_hints_never_panic() {
    crate::test_fonts();
    let percents = format!("א{}1", "%".repeat(50_000));
    let junk = ["\u{FFFC}\u{200F}\u{FFFC},", "א\u{202E}b\u{2069}(1,)/", "1,\u{200E}2%\u{2066}$", "ש\u{0301}\u{0301} \u{2060}", &percents];
    for s in junk {
        let n = s.len();
        let inside_out = std::ops::Range { start: n, end: 1 };
        let hints = DirectionHints {
            runs: vec![(0..n, true), (1..n + 5, false), (inside_out.clone(), true), (usize::MAX - 1..usize::MAX, true), (0..0, true)],
            unshown: vec![1..2, inside_out.clone(), 0..usize::MAX, n..n + 9],
            objects: vec![0..3, inside_out, n..usize::MAX],
        };
        for rtl in [false, true] {
            let lv = bidi_levels_in(s, rtl, &hints);
            assert!(lv.is_empty() || lv.len() == n, "{s:?}: a level per byte");
        }
    }
    // Explicit controls, nested deep, closed by the wrong kind or not at all (one pass, not one
    // per stray PDI), in a right-to-left run whose first space takes its direction.
    let deep = format!(" ب{}{} 5%", "\u{202A}".repeat(25_000), "\u{2069}".repeat(25_000));
    let nested = format!(" {}ب{}", "\u{2067}\u{202B}".repeat(10_000), "\u{202C}\u{2069}\u{2069}".repeat(10_000));
    for s in [deep.as_str(), &nested] {
        let hints = DirectionHints { runs: vec![(0..s.len(), true)], ..Default::default() };
        for rtl in [false, true] {
            assert_eq!(bidi_levels_in(s, rtl, &hints).len(), s.len(), "a level per byte");
        }
    }
    // In documents: every run right to left, hidden runs, and lines ending in neutrals.
    for (before, after) in [("א /", "%%%"), ("\u{202B}(", ")\u{202C} ב"), ("1,", ",2 ג"), ("ד\u{FFFC}", "\u{200F},")] {
        for rtl in [false, true] {
            let (s, mut d) = broken_line_doc(before, after, rtl);
            let end = Pos::body(0, s.len());
            d.format_range(&Pos::body(0, 0), &end, &|c| c.rtl = Some(true)).unwrap();
            let split = s.char_indices().nth(1).map_or(0, |(i, _)| i);
            d.format_range(&Pos::body(0, split), &Pos::body(0, before.len()), &|c| c.hidden = Some(true)).unwrap();
            let l = lay(&d);
            for off in (0..=s.len()).filter(|&o| s.is_char_boundary(o)) {
                let _ = l.caret(&Pos::body(0, off));
                let _ = l.visual_step(&Pos::body(0, off), true, 0);
                let _ = l.visual_step(&Pos::body(0, off), false, 0);
            }
            let _ = l.selection_rects(&d, &Pos::body(0, 0), &end, 0);
        }
    }
}

/// A face that has Arabic letters (installed system fonts), or `None` to skip.
fn arabic_face() -> Option<wordcraft_fonts::FaceRef> {
    crate::test_fonts();
    wordcraft_fonts::FontDb::global().fallback_for('ب', 0).map(|f| wordcraft_fonts::FaceRef::of(&f)).filter(|f| f.covers('پ'))
}

/// The glyph ids of each cluster, in order. A font may draw a letter as several glyphs (Noto
/// Naskh Arabic draws ب as its dotless form plus the dot), so letters are compared by cluster.
fn cluster_glyphs(glyphs: &[wordcraft_fonts::ShapedGlyph]) -> Vec<Vec<u32>> {
    let mut out: Vec<(usize, Vec<u32>)> = Vec::new();
    for g in glyphs {
        match out.last_mut() {
            Some((c, ids)) if *c == g.cluster => ids.push(g.gid),
            _ => out.push((g.cluster, vec![g.gid])),
        }
    }
    out.into_iter().map(|(_, ids)| ids).collect()
}

#[test]
fn persian_letters_join_and_brackets_mirror() {
    crate::test_fonts();
    let Some(face) = arabic_face() else {
        eprintln!("skipped: no font with Persian letters installed");
        return;
    };
    let isolated = cluster_glyphs(&wordcraft_fonts::shape_run(&face, "ب", &[], |c| c, true));
    assert_eq!(isolated.len(), 1, "{isolated:?}");
    let shaped = wordcraft_fonts::shape_run(&face, "ببب", &[], |c| c, true);
    let joined = cluster_glyphs(&shaped);
    assert_eq!(joined.len(), 3, "one cluster per letter: {joined:?}");
    assert!(shaped.iter().all(|g| g.gid != 0), "the font has the letters");
    // Initial, medial and final forms differ from the isolated letter.
    assert!(joined.iter().any(|g| *g != isolated[0]), "cursive joining picks contextual forms: {joined:?} {isolated:?}");
    // Clusters come back in logical order.
    assert!(shaped.windows(2).all(|w| w[0].cluster <= w[1].cluster));
    // ZWNJ (نیم‌فاصله) breaks the join: "می‌خواهم" keeps می separate.
    let with_zwnj = cluster_glyphs(&wordcraft_fonts::shape_run(&face, "ب\u{200C}ب", &[], |c| c, true));
    assert_eq!(with_zwnj.first(), isolated.first(), "a letter before ZWNJ takes its isolated form");
    // Farsi Yeh (ی, U+06CC) joins like any letter (#824).
    let mi = wordcraft_fonts::shape_run(&face, "می", &[], |c| c, true);
    let mi_cl = cluster_glyphs(&mi);
    assert_eq!(mi_cl.len(), 2, "meem + Farsi Yeh: {mi_cl:?}");
    assert!(mi.iter().all(|g| g.gid != 0), "the font has Farsi Yeh");
    let meem_alone = cluster_glyphs(&wordcraft_fonts::shape_run(&face, "م", &[], |c| c, true));
    assert_ne!(mi_cl[0], meem_alone[0], "meem takes its initial form before Yeh: {mi_cl:?} vs {meem_alone:?}");
    // In right-to-left text, "(" is drawn with the mirrored glyph.
    let open = wordcraft_fonts::shape_run(&face, "(", &[], |c| c, true);
    let close = wordcraft_fonts::shape_run(&face, ")", &[], |c| c, false);
    if let (Some(o), Some(c)) = (open.first(), close.first())
        && c.gid != 0
    {
        assert_eq!(o.gid, c.gid, "bidi mirroring");
    }
}

#[test]
fn persian_text_in_a_latin_font_stays_in_one_fallback_face() {
    crate::test_fonts();
    if arabic_face().is_none() {
        eprintln!("skipped: no font with Persian letters installed");
        return;
    }
    // Calibri (substituted) has no Persian: the whole word must come from one fallback face so
    // its letters join, including the Persian-only letters and a diacritic.
    let s = "پژوهشگرِ گرامی";
    let d = doc_of(&[(s, true)]);
    let l = lay(&d);
    let (pl, _) = first_line(&l, 0);
    let word: Vec<u32> = pl.clusters.iter().filter(|c| c.end <= at(s, 8)).map(|c| pl.styles[c.style as usize].face.id()).collect();
    assert!(word.windows(2).all(|w| w[0] == w[1]), "one face for the word: {word:?}");
    // No .notdef glyphs.
    assert!(pl.glyphs.iter().all(|g| g.gid != 0));
}

#[test]
fn glyph_runs_carry_their_text_for_pdf_export() {
    crate::test_fonts();
    let s = "سلام WordCraft می‌خواهم";
    let d = doc_of(&[(s, true)]);
    let l = lay(&d);
    let lam_alef_ligature = arabic_face().is_some_and(|f| {
        let g = wordcraft_fonts::shape_run(&f, "لا", &[], |c| c, true);
        !g.is_empty() && g.iter().all(|g| g.cluster == 0)
    });
    let mut all = String::new();
    for it in display::page_display(&d, &l.pages[0], &Default::default()) {
        if let display::Draw::Glyphs { glyphs, text, ranges, .. } = it {
            assert_eq!(ranges.len(), glyphs.len(), "one text range per glyph");
            for r in &ranges {
                assert!(text.get(r.clone()).is_some_and(|t| !t.is_empty()), "{r:?} in {text:?}");
            }
            // A ligature glyph (لا) shows both its letters (when the Persian font draws one: some,
            // such as Noto Naskh Arabic, draw the lam and the alef as glyphs of their own).
            for r in ranges.iter().filter(|_| lam_alef_ligature) {
                if text.get(r.clone()) == Some("ل") {
                    panic!("the lam of لا is drawn as one glyph with the alef: {text:?} {ranges:?}");
                }
            }
            all.push_str(&text);
        }
    }
    assert_eq!(all.replace(' ', ""), s.replace(' ', ""), "every character is accounted for, in logical order");
}

#[test]
fn character_border_boxes_a_whole_rtl_word() {
    crate::test_fonts();
    let s = "کتاب خوب";
    let mut d = doc_of(&[(s, true)]);
    let b = wordcraft_doc::props::Border { space: 0.0, ..wordcraft_doc::props::Border::single(0.5) };
    d.format_range(&Pos::body(0, 0), &Pos::body(0, at(s, 4)), &|c| c.border = Some(b)).unwrap();
    let l = lay(&d);
    let (pl, x) = first_line(&l, 0);
    let line = &pl.lines[0];
    let word: Vec<usize> = (line.c0..line.c1).filter(|&k| pl.clusters[k].end <= at(s, 4)).collect();
    let lo = word.iter().filter_map(|&k| line.cl_left(k)).fold(f32::MAX, f32::min) + x;
    let hi = word.iter().filter_map(|&k| line.cl_right(k)).fold(f32::MIN, f32::max) + x;
    // The box's top edge spans the whole word, which reads right to left.
    let top = display::page_display(&d, &l.pages[0], &Default::default())
        .into_iter()
        .filter_map(|it| match it {
            display::Draw::Line { x0, y0, x1, y1, .. } if (y0 - y1).abs() < 0.01 && (x1 - x0).abs() > 1.0 => Some((x0.min(x1), x0.max(x1))),
            _ => None,
        })
        .next()
        .expect("a border");
    assert!((top.0 - lo).abs() < 0.5 && (top.1 - hi).abs() < 0.5, "box {top:?} vs word {lo}..{hi}");
}

#[test]
fn inline_picture_in_rtl_text_sits_in_its_place() {
    crate::test_fonts();
    // "متن [picture] بیشتر": in a right-to-left paragraph the picture is drawn where its cluster
    // is on the line (left of the first word), not at its logical x.
    let s = "متن  بیشتر";
    let mut d = doc_of(&[(s, true)]);
    let off = at(s, 4);
    let pic = wordcraft_doc::InlineObject::Image {
        media: "m".into(),
        w: 30.0,
        h: 20.0,
        alt: String::new(),
        float: Default::default(),
        crop: [0.0; 4],
        fx: Default::default(),
        ole: None,
    };
    d.para_mut(StoryRef::Body, &wordcraft_doc::Path::top(0)).unwrap().insert_object(off, pic, &Default::default()).unwrap();
    let l = lay(&d);
    let (pl, x) = first_line(&l, 0);
    let line = &pl.lines[0];
    let k = (line.c0..line.c1).find(|&k| matches!(pl.clusters[k].kind, para::ClKind::Object(_))).unwrap();
    let (a, b) = (x + line.cl_left(k).unwrap(), x + line.cl_right(k).unwrap());
    let drawn: Vec<Rect> = display::page_display(&d, &l.pages[0], &Default::default())
        .into_iter()
        .filter_map(|it| if let display::Draw::Image { rect, .. } = it { Some(rect) } else { None })
        .collect();
    assert_eq!(drawn.len(), 1);
    assert!((drawn[0].x - a).abs() < 0.5 && (drawn[0].x + drawn[0].w - b).abs() < 0.5, "picture {:?} vs its slot {a}..{b}", drawn[0]);
    // The object placed for selection and dragging is at the same spot.
    let placed: Vec<Rect> = l.pages[0].items.iter().filter_map(|it| if let Placed::Object { rect, .. } = it { Some(*rect) } else { None }).collect();
    assert!(placed.iter().any(|r| (r.x - a).abs() < 0.5), "placed {placed:?} vs {a}");
    assert!(a < 540.0 - 20.0, "after the first word, so left of the right margin");
}

/// A right-to-left table (`w:bidiVisual`, #362): the first logical column stands at the right
/// edge, the table is start-aligned against the right margin, and each cell's start (left)
/// border is drawn on its right. Its left margin stays on its left, as Word for Windows lays it
/// out (`w:left` and `w:start` alike). Clicks find cells by where they are drawn.
#[test]
fn rtl_table_lays_its_columns_out_right_to_left() {
    crate::test_fonts();
    use wordcraft_doc::props::{Border, Borders};
    use wordcraft_doc::{Path, Table};
    let mut d = Document::from_text("before\nafter");
    let mut t = Table::new(1, 3, 300.0);
    t.props.bidi_visual = true;
    // Left margin 10pt, right margin 2pt.
    t.props.cell_margins = Some([0.0, 10.0, 0.0, 2.0]);
    for (i, c) in t.rows[0].cells.iter_mut().enumerate() {
        c.blocks = vec![wordcraft_doc::para_block(wordcraft_doc::Paragraph::with_text(&format!("c{i}"), Default::default()))];
    }
    // A thick start border on the first cell.
    t.rows[0].cells[0].props.borders = Some(Borders { left: Some(Border::single(3.0)), ..Default::default() });
    d.insert_block(StoryRef::Body, &Path::top(1), Block::Table(t)).unwrap();
    let l = lay(&d);
    let items = &l.pages[0].items;
    let cell =
        |k: usize| items.iter().find_map(|i| if let Placed::Cell { rect, cell, .. } = i { (*cell == k).then_some(*rect) } else { None }).unwrap();
    let (c0, c1, c2) = (cell(0), cell(1), cell(2));
    // Start-aligned against the right margin (72 + 468), first column rightmost.
    let right = 72.0 + 468.0;
    assert!((c0.right() - right).abs() < 2.0, "{c0:?}");
    assert!(c0.x > c1.x && c1.x > c2.x, "{c0:?} {c1:?} {c2:?}");
    assert!((c1.right() - c0.x).abs() < 0.01 && (c2.right() - c1.x).abs() < 0.01);
    assert!((c2.x - (right - 300.0)).abs() < 2.0, "{c2:?}");
    // The first cell's text sits its left margin (10pt) in from the cell's left edge, not its
    // right margin (2pt): Word doesn't mirror the margins (measured in Word for Windows).
    let text_x =
        items.iter().find_map(|i| if let Placed::Lines { path, x, .. } = i { (path.0 == [1, 0, 0, 0]).then_some(*x) } else { None }).unwrap();
    assert!((text_x - (c0.x + 10.0)).abs() < 0.5, "text at {text_x}, cell {c0:?}");
    // The thick start border is drawn on the cell's right edge.
    let thick: Vec<f32> = items
        .iter()
        .filter_map(|i| match i {
            Placed::Rule { x0, x1, border, .. } if (x0 - x1).abs() < 0.01 && (border.width - 3.0).abs() < 0.01 => Some(*x0),
            _ => None,
        })
        .collect();
    assert_eq!(thick.len(), 1, "{thick:?}");
    assert!((thick[0] - c0.right()).abs() < 0.01, "{thick:?} vs {c0:?}");
    // A click in the rightmost cell lands in the first logical cell.
    let hit = l.cell_at(0, c0.x + c0.w / 2.0, c0.y + 2.0).unwrap();
    assert_eq!((hit.2, hit.3), (0, 0), "{hit:?}");
}

/// A right-to-left section (`w:sectPr/w:bidi`, #362): newspaper columns run right to left, the
/// first column at the right, and the line between them stays midway.
#[test]
fn rtl_section_puts_its_first_column_on_the_right() {
    crate::test_fonts();
    use wordcraft_doc::section::Columns;
    let text = "Columns flow from the right edge in a right-to-left section. ".repeat(150);
    let mut d = Document::from_text(&text);
    d.last_section.rtl = true;
    d.last_section.columns = Columns { count: 2, space: 36.0, separator: true, widths: Vec::new() };
    let l = lay(&d);
    let page = &l.pages[0];
    let xs: Vec<f32> = page.items.iter().filter_map(|i| if let Placed::Lines { x, .. } = i { Some(*x) } else { None }).collect();
    // Columns are 216pt wide: the first at 72 + 252, the second at the left margin.
    assert!((xs[0] - (72.0 + 252.0)).abs() < 1.0, "first column on the right: {xs:?}");
    assert!(xs.iter().any(|x| (x - 72.0).abs() < 1.0), "second column on the left: {xs:?}");
    let caret = l.caret(&Pos::body(0, 0)).unwrap();
    assert!(caret.x > 72.0 + 252.0 - 1.0, "{caret:?}");
    let sep: Vec<f32> =
        page.items.iter().filter_map(|i| if let Placed::Rule { x0, x1, .. } = i { ((x0 - x1).abs() < 0.01).then_some(*x0) } else { None }).collect();
    assert_eq!(sep, vec![72.0 + 234.0], "line between the columns");
}

#[test]
fn list_label_moves_with_its_text_when_the_paragraph_is_aligned() {
    crate::test_fonts();
    // Issue #1159: centring or end-aligning a list item moved the text and left the bullet at the
    // margin. In Word the label stays attached to the start of the text, in both directions.
    for (rtl, text) in [(false, "alpha beta"), (true, "مورد اول")] {
        let mut d = doc_of(&[(text, rtl), (text, rtl), (text, rtl), (text, rtl)]);
        let id = Arc::make_mut(&mut d.numbering).add_list(wordcraft_doc::ListKind::Bullet);
        d.format_paragraphs(&Pos::body(0, 0), &Pos::body(3, 1), &|p: &mut ParaProps| {
            p.numbering = Some(wordcraft_doc::props::NumRef { num: id, level: 0 })
        })
        .unwrap();
        // Start edge (the default), centre, end edge, and a justified one.
        for (i, a) in [(1, Align::Center), (2, Align::Right), (3, Align::Justify)] {
            let at = Pos::body(i, 0);
            d.format_paragraphs(&at, &at, &|p: &mut ParaProps| p.align = Some(a)).unwrap();
        }
        let l = lay(&d);
        // How far the label's near edge is from where the text starts.
        let gap = |i: u32| {
            let (pl, x) = first_line(&l, i);
            let lab = pl.label.as_ref().unwrap_or_else(|| panic!("no label: rtl={rtl} i={i} lines={}", pl.lines.len()));
            let text_start = caret_x(&l, i as usize, 0);
            if rtl { x + lab.x - text_start } else { text_start - (x + lab.x + lab.width) }
        };
        let g0 = gap(0);
        assert!(g0 > 0.0 && g0 < 40.0, "rtl={rtl}: label then a tab, then text: {g0}");
        for i in 1..4 {
            assert!((gap(i) - g0).abs() < 0.5, "rtl={rtl}: paragraph {i}: label stays {g0} from the text, not {}", gap(i));
        }
        // The text really moved: further from the start edge when centred, furthest at the end.
        let from_start = |i: u32| if rtl { 540.0 - caret_x(&l, i as usize, 0) } else { caret_x(&l, i as usize, 0) - 72.0 };
        assert!(from_start(1) > from_start(0) + 5.0 && from_start(2) > from_start(1) + 5.0, "rtl={rtl}");
        assert!((from_start(3) - from_start(0)).abs() < 0.5, "rtl={rtl}: justified text starts where the left-aligned one does");
        // The label is inside the text area.
        for i in 0..4 {
            let (pl, x) = first_line(&l, i);
            let lab = pl.label.as_ref().unwrap();
            assert!(x + lab.x >= 71.5 && x + lab.x + lab.width <= 540.5, "rtl={rtl}: paragraph {i}");
        }
    }
}

/// A numbered label's brackets are mirrored in a right-to-left paragraph (UAX #9 L4), so a
/// `(%1)` label reads `(1)` and not `)1(`.
#[test]
fn rtl_list_label_mirrors_its_brackets() {
    let mut d = doc_of(&[("סעיף", true)]);
    let lvl = wordcraft_doc::numbering::Level { text: "(%1)".into(), ..Default::default() };
    let num = Arc::make_mut(&mut d.numbering).try_add_levels(None, vec![lvl]).unwrap();
    d.format_paragraphs(&Pos::body(0, 0), &Pos::body(0, 0), &|p: &mut ParaProps| p.numbering = Some(wordcraft_doc::props::NumRef { num, level: 0 }))
        .unwrap();
    let l = lay(&d);
    let (pl, _) = first_line(&l, 0);
    let lab = pl.label.as_ref().expect("numbered");
    assert_eq!(lab.text, "(1)");
    let st = &pl.styles[lab.style as usize];
    let (open, digit, close) = (st.face.glyph_for('('), st.face.glyph_for('1'), st.face.glyph_for(')'));
    let mut drawn: Vec<(f32, u32)> = lab.glyphs.iter().map(|g| (g.dx, g.gid)).collect();
    drawn.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap());
    let gids: Vec<u32> = drawn.iter().map(|(_, gid)| *gid).collect();
    assert_eq!(gids, vec![open, digit, close], "left to right, the label reads (1)");
}

#[test]
fn list_label_after_leading_page_break_uses_its_text_lines_alignment() {
    // #2964: the number moved to page 2, but kept the centring of the empty break line.
    // Adding the break must leave both the label and text at the same horizontal positions.
    for (rtl, heading) in [(false, "SUBJECT OF THE AGREEMENT"), (true, "عنوان القسم")] {
        for kind in [wordcraft_doc::ListKind::Numbered, wordcraft_doc::ListKind::Bullet] {
            for align in [Align::Left, Align::Center, Align::Right, Align::Justify] {
                for tab in [false, true] {
                    let text = if tab { format!("{heading}\tTail") } else { heading.into() };
                    let make = |page_break: bool| {
                        let contents = if page_break { format!("\u{000C}{text}") } else { text.clone() };
                        let mut d = doc_of(&[("Before", false), (&contents, rtl)]);
                        let id = Arc::make_mut(&mut d.numbering).add_list(kind);
                        for a in &mut Arc::make_mut(&mut d.numbering).abstracts {
                            let level = a.levels.first_mut().unwrap();
                            level.start = 2;
                            level.indent = 14.2;
                            level.hanging = 14.2;
                        }
                        let at = Pos::body(1, 0);
                        d.format_paragraphs(&at, &at, &|p| {
                            p.numbering = Some(wordcraft_doc::props::NumRef { num: id, level: 0 });
                            p.align = Some(align);
                        })
                        .unwrap();
                        lay(&d)
                    };
                    let without = make(false);
                    let with = make(true);
                    let (plain, plain_x) = first_line(&without, 1);
                    let (broken, broken_x) = first_line(&with, 1);
                    let plain_label = plain.label.as_ref().unwrap();
                    let broken_label = broken.label.as_ref().unwrap();
                    assert_eq!(broken.label_line(), 1);
                    assert_eq!(with.pages.len(), 2);
                    assert!(with.pages[1].items.iter().any(|item| matches!(item,
                        Placed::Lines { path, l0, l1, .. } if path.0 == vec![1] && *l0 <= 1 && *l1 > 1
                    )));
                    let label_delta = broken_x + broken_label.x - plain_x - plain_label.x;
                    assert!(label_delta.abs() < 0.01, "rtl={rtl}, kind={kind:?}, align={align:?}, tab={tab}: label moved {label_delta}");
                    let text_delta = caret_x(&with, 1, 1) - caret_x(&without, 1, 0);
                    assert!(text_delta.abs() < 0.01, "rtl={rtl}, kind={kind:?}, align={align:?}, tab={tab}: text moved {text_delta}");
                }
            }
        }
    }
}

/// The glyph ids of each letter of paragraph 0 as laid out (marks of runs left out have none).
fn letters(l: &DocLayout) -> Vec<Vec<u32>> {
    let (pl, _) = first_line(l, 0);
    pl.clusters.iter().filter(|c| c.g1 > c.g0).map(|c| pl.glyphs[c.g0 as usize..c.g1 as usize].iter().map(|g| g.gid).collect()).collect()
}

/// `text` as one right-to-left paragraph with `format` applied to each `(start, end)` byte range.
fn formatted(text: &str, splits: &[(usize, usize)], format: &dyn Fn(&mut wordcraft_doc::props::CharProps)) -> Document {
    let mut d = doc_of(&[(text, true)]);
    for &(start, end) in splits {
        d.format_range(&Pos::body(0, start), &Pos::body(0, end), format).unwrap();
    }
    d
}

const BEH: usize = 'ب'.len_utf8();

fn red(c: &mut wordcraft_doc::props::CharProps) {
    c.color = Some(wordcraft_doc::props::TextColor::Rgb(wordcraft_doc::props::Rgb(0xC0, 0, 0)));
}

/// The reporter's symptom: after a change of formatting inside a word, the letters on either side
/// took the forms of the end and the start of a word, which reads as a space in it (#4093).
#[test]
fn letters_join_across_a_change_of_formatting() {
    if arabic_face().is_none() {
        eprintln!("skipped: no font with Persian letters installed");
        return;
    }
    let word = "بببب";
    let whole = letters(&lay(&doc_of(&[(word, true)])));
    assert_eq!(whole.len(), 4, "one cluster per letter: {whole:?}");
    assert!(whole.first() != whole.get(1) && whole.get(1) != whole.last(), "initial, medial and final forms: {whole:?}");
    // A letter of its own at each place, then the two middle letters, then every other letter.
    let pieces: [&[(usize, usize)]; 6] =
        [&[(0, BEH)], &[(BEH, 2 * BEH)], &[(2 * BEH, 3 * BEH)], &[(3 * BEH, 4 * BEH)], &[(BEH, 3 * BEH)], &[(0, BEH), (2 * BEH, 3 * BEH)]];
    for runs in pieces {
        let d = formatted(word, runs, &red);
        assert!(d.para_at(&Pos::body(0, 0)).unwrap().runs.len() > 1, "{runs:?} split the run");
        assert_eq!(letters(&lay(&d)), whole, "split at {runs:?}");
    }
}

/// A letter joins what is on the page: with a tracked deletion shown, the deleted letter; with it
/// left out, the letter past it. The same goes for hidden text.
#[test]
fn letters_join_past_text_left_out_of_the_layout() {
    if arabic_face().is_none() {
        eprintln!("skipped: no font with Persian letters installed");
        return;
    }
    let (three, two) = (letters(&lay(&doc_of(&[("ببب", true)]))), letters(&lay(&doc_of(&[("بب", true)]))));
    assert_eq!((three.len(), two.len()), (3, 2));
    let middle = [(BEH, 2 * BEH)];

    let deleted = formatted("ببب", &middle, &|c| c.del = Some(0));
    assert_eq!(letters(&lay(&deleted)), three, "deletion shown: it joins both neighbours");
    let mut c = LayoutCache::new();
    let final_text = layout(&deleted, &mut c, &LayoutOptions { hide_deleted: true, ..LayoutOptions::default() });
    assert_eq!(letters(&final_text), two, "deletion left out: its neighbours join each other");

    let hidden = formatted("ببب", &middle, &|c| c.hidden = Some(true));
    assert_eq!(letters(&lay(&hidden)), two, "hidden text left out: its neighbours join each other");
    let mut c = LayoutCache::new();
    let shown = layout(&hidden, &mut c, &LayoutOptions { show_hidden: true, ..LayoutOptions::default() });
    assert_eq!(letters(&shown), three, "hidden text shown: it joins both neighbours");
}

/// A mark in a run of its own (a coloured vowel sign) doesn't stop the letters around it joining.
#[test]
fn letters_join_past_a_mark_in_a_run_of_its_own() {
    if arabic_face().is_none() {
        eprintln!("skipped: no font with Persian letters installed");
        return;
    }
    let word = "بَب";
    let whole = letters(&lay(&doc_of(&[(word, true)])));
    let split = letters(&lay(&formatted(word, &[(BEH, BEH + 'َ'.len_utf8())], &red)));
    assert_eq!(split.last(), whole.last(), "the letter after the mark stays joined");
    // Together with the mark, the letter before it has more glyphs, in the shaper's order.
    let (before, with_mark) = (split.first().unwrap(), whole.first().unwrap());
    assert!(before.iter().all(|g| with_mark.contains(g)), "and the letter before it: {before:?} {with_mark:?}");
}

/// What can't join still doesn't: a tab between the letters, in one run or at the edge of a run, a
/// Latin neighbour, and a letter beside a drop cap, which is drawn apart from the word.
#[test]
fn letters_stay_apart_where_nothing_joins_them() {
    if arabic_face().is_none() {
        eprintln!("skipped: no font with Persian letters installed");
        return;
    }
    let alone = letters(&lay(&doc_of(&[("ب", true)])));
    assert_eq!(alone.len(), 1);
    let beh = alone.first();
    let tabbed = "ب\tب";
    for d in [doc_of(&[(tabbed, true)]), formatted(tabbed, &[(0, BEH)], &red), formatted(tabbed, &[(BEH + 1, tabbed.len())], &red)] {
        let got = letters(&lay(&d));
        assert_eq!((got.first(), got.last()), (beh, beh), "across a tab: {got:?}");
    }
    let got = letters(&lay(&formatted("xب", &[(0, 1)], &red)));
    assert_eq!(got.last(), beh, "after a Latin letter: {got:?}");

    // The drop cap in the word's run, and formatted on its own (a run of its own).
    let two = letters(&lay(&doc_of(&[("بب", true)])));
    for mut d in [doc_of(&[("ببب", true)]), formatted("ببب", &[(0, BEH)], &red)] {
        let at = Pos::body(0, 0);
        d.format_paragraphs(&at, &at, &|p: &mut ParaProps| p.drop_cap = Some(2)).unwrap();
        let runs = d.para_at(&at).unwrap().runs.len();
        let got = letters(&lay(&d));
        assert_eq!(got.get(got.len().saturating_sub(2)..), two.get(..), "{runs} run(s): the letters after a drop cap start a word: {got:?} {two:?}");
    }
}

#[test]
fn the_shaper_takes_a_letters_form_from_the_text_around_it() {
    use wordcraft_fonts::{ShapeContext, shape_run_in};
    let Some(face) = arabic_face() else {
        eprintln!("skipped: no font with Persian letters installed");
        return;
    };
    let form = |around| cluster_glyphs(&shape_run_in(&face, "ب", &[], |c| c, true, around));
    let isolated = form(ShapeContext::default());
    let joined = cluster_glyphs(&wordcraft_fonts::shape_run(&face, "ببب", &[], |c| c, true));
    assert_eq!(form(ShapeContext { before: "", after: "ب" }).first(), joined.first(), "initial");
    assert_eq!(form(ShapeContext { before: "ب", after: "ب" }).first(), joined.get(1), "medial");
    assert_eq!(form(ShapeContext { before: "ب", after: "" }).first(), joined.get(2), "final");
    // A vowel sign is transparent, and ZWNJ and a Latin letter stop the join.
    assert_eq!(form(ShapeContext { before: "بَ", after: "" }).first(), joined.get(2), "past a mark");
    assert_eq!(form(ShapeContext { before: "ب\u{200C}", after: "" }), isolated, "after ZWNJ");
    assert_eq!(form(ShapeContext { before: "a", after: "b" }), isolated, "between Latin letters");
    // Only the letter's form depends on the context: nothing of it is drawn.
    assert_eq!(form(ShapeContext { before: "ببب", after: "ببب" }).len(), 1);
}

#[test]
fn scripts_that_join_their_letters_are_told_apart() {
    use wordcraft_fonts::joins_cursively;
    for c in ['ب', 'پ', 'ܐ', 'ᠠ', 'ߊ', '𞤀'] {
        assert!(joins_cursively(c), "{c}");
    }
    for c in ['a', 'é', '’', 'я', 'א', '中', ' ', '\t', '\u{FFFC}', '\u{200C}', 'َ'] {
        assert!(!joins_cursively(c), "{c:?}");
    }
}
