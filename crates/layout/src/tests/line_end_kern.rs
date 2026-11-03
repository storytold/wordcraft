//! A long word broken by letters: the letter ending the line is measured without its kerning
//! pair with the letter that goes on to the next line (Word, a line's width swept a twip at a
//! time: the letters before a broken kerning pair fit only where they fit on their own).

use super::*;

#[test]
fn a_word_broken_by_letters_ends_without_its_kerning_pair() {
    let text = "AVAVAVAVAVAVAVAVAVAV";
    let doc = |indent_right: f32| {
        let mut d = Document::from_text(text);
        Arc::make_mut(&mut d.styles).default_chr.kern = Some(1.0);
        d.format_paragraphs(&Pos::body(0, 0), &Pos::body(0, 0), &|p| p.indent_right = Some(indent_right)).unwrap();
        d
    };
    // The word on one line: the first five letters' width with the "AV" pair after the fifth
    // and without it.
    let l = lay(&doc(0.0));
    let para = l.pages[0].items.iter().find_map(|it| if let Placed::Lines { para, .. } = it { Some(para.clone()) } else { None }).unwrap();
    let paired: f32 = para.clusters[..5].iter().map(|c| c.adv).sum();
    let alone = paired - para.clusters[4].kern;
    assert!(alone - paired > 0.1, "the test font kerns \"AV\": {paired} vs {alone}");
    // A line between the two takes four letters, as in Word; with the pair it took five.
    let got = body_lines(&lay(&doc(468.0 - (paired + alone) / 2.0)), text);
    assert_eq!(got.first().map(String::as_str), Some("AVAV"), "{got:?}");
    // A line as wide as the five letters alone takes them.
    let got = body_lines(&lay(&doc(468.0 - alone - 0.004)), text);
    assert_eq!(got.first().map(String::as_str), Some("AVAVA"), "{got:?}");
}
