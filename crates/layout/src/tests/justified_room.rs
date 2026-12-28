//! How far a word may overrun a justified line whose spaces shrink to take it.

use crate::Placed;
use wordcraft_doc::props::{Align, CharProps, ParaProps};
use wordcraft_doc::{Document, Paragraph};

/// The first line of `text` in a paragraph `width` wide, and where that line's text ends.
fn first_line(text: &str, align: Align, width: f32) -> (String, f32) {
    crate::test_fonts();
    let mut d = Document::new();
    d.settings.compat_mode = Some(15);
    let full = d.last_section.text_width();
    let mut p = Paragraph::with_text(text, CharProps { font: Some("Source Sans 3".into()), size: Some(12.0), ..Default::default() });
    p.props = ParaProps { align: Some(align), indent_right: Some(full - width), ..Default::default() };
    d.body = vec![wordcraft_doc::para_block(p)];
    let l = super::lay(&d);
    let para = l.pages[0].items.iter().find_map(|i| if let Placed::Lines { para, .. } = i { Some(para.clone()) } else { None }).unwrap();
    let line = &para.lines[0];
    (text[line.start..line.stop].to_string(), para.x_of(0, line.stop).unwrap())
}

/// Word (docxide-pdf `squeeze-threshold-after-hyphen`): the part of a word after a hyphen may
/// overrun a justified line by a third of its width, less than a word after a space may, since
/// ending the line at the hyphen keeps all of the line's spaces to stretch.
#[test]
fn a_word_part_after_a_hyphen_overruns_a_justified_line_by_a_third() {
    let before = format!("{}nn-", "a ".repeat(12));
    let whole = format!("{before}nnn");
    let end = |t: &str| first_line(t, Align::Left, 400.0).1;
    let (natural, part) = (end(&whole), end(&whole) - end(&before));
    let text = format!("{whole} {}", "tail ".repeat(30));
    for (overrun, fits) in [(part / 3.0 - 0.005, true), (part / 3.0 + 0.005, false)] {
        let line = first_line(&text, Align::Justify, natural - overrun).0;
        assert_eq!(line.trim_end(), if fits { &whole } else { &before }, "overrun {overrun:.3} of {part:.2}");
    }
}

/// The part of a word before an optional hyphen has the same exact limit, its hyphen included.
#[test]
fn a_hyphenated_part_overruns_a_justified_line_by_no_more_than_a_word() {
    let before = "a ".repeat(12);
    let end = |t: &str| first_line(t, Align::Left, 400.0).1;
    let natural = end(&format!("{before}nnnnnn-"));
    // Its spaces shrink by a quarter at most, which is less than the word's share here.
    let room = (end(&format!("{before}n")) - end(&format!("{}n", "a".repeat(12)))) / 4.0;
    let part = format!("{before}nnnnnn\u{ad}");
    let text = format!("{part}nnnnnn {}", "tail ".repeat(30));
    for (overrun, fits) in [(room - 0.005, true), (room + 0.005, false)] {
        let line = first_line(&text, Align::Justify, natural - overrun).0;
        assert_eq!(line, if fits { &*part } else { &*before }, "overrun {overrun:.3}");
    }
}

/// A space inside the last word's unbreakable text ("n \u{a0}n") goes to the next line with it like
/// the one before it, so neither is left to stretch when the line ends before them.
#[test]
fn a_space_held_by_a_no_break_space_leaves_the_line_with_its_word() {
    let before = format!("{}a", "a ".repeat(11));
    let whole = format!("{before} n \u{a0}n");
    let end = |t: &str| first_line(t, Align::Left, 400.0).1;
    let (natural, part) = (end(&whole), end(&whole) - end(&before));
    // 13 spaces on the line, 11 of them before the word.
    let room = part * 13.0 / (13.0 + 2.0 * 11.0);
    let text = format!("{whole} {}", "tail ".repeat(30));
    for (overrun, fits) in [(room - 0.1, true), (room + 0.1, false)] {
        let line = first_line(&text, Align::Justify, natural - overrun).0;
        assert_eq!(line.trim_end(), if fits { &whole } else { &before }, "overrun {overrun:.2} of {part:.2}");
    }
}
