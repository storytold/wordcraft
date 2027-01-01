//! The extra spacing of a multiple-spaced line of only pictures, by layout version (docxide-pdf
//! `picture-mark-leading-*`).
use super::*;
use wordcraft_doc::props::{LineSpacing, NumRef};

/// The heights of the lines of three pictures too wide to share one, in a list item when `listed`.
fn heights(mode: u32, breaks: bool, listed: bool) -> Vec<f32> {
    heights_of(mode, breaks, listed, None)
}

/// The same, the pictures underlined when `underline` is set.
fn heights_of(mode: u32, breaks: bool, listed: bool, underline: Option<wordcraft_doc::props::Underline>) -> Vec<f32> {
    let mut d = Document::from_text("");
    d.settings.compat_mode = Some(mode);
    let w = d.last_section.text_width() * 0.8;
    let num = listed.then(|| Arc::make_mut(&mut d.numbering).add_list(wordcraft_doc::ListKind::Numbered));
    let p = d.para_mut(StoryRef::Body, &Path::top(0)).unwrap();
    p.props.line_spacing = Some(LineSpacing::Multiple(2.0));
    p.props.numbering = num.map(|num| NumRef { num, level: 0 });
    let chr = wordcraft_doc::CharProps { underline, ..Default::default() };
    for i in 0..3 {
        if breaks && i > 0 {
            p.insert_text(p.len(), &wordcraft_doc::para::LINE_BREAK.to_string(), &Default::default()).unwrap();
        }
        p.insert_object(p.len(), picture(w, 80.0, Default::default()), &chr).unwrap();
    }
    let l = lay(&d);
    let para = l.pages[0].items.iter().find_map(|i| if let Placed::Lines { para, .. } = i { Some(para.clone()) } else { None });
    para.unwrap().lines.iter().map(|l| l.height).collect()
}

#[test]
fn before_word_2013_a_wrapped_line_of_pictures_takes_no_extra_spacing() {
    let old = heights(14, false, false);
    assert_eq!(old.len(), 3);
    assert!(old[..2].iter().all(|h| (h - 80.0).abs() < 0.01), "wrapped lines are as tall as the pictures: {old:?}");
    assert!(old[2] > 85.0, "the line with the paragraph mark takes the spacing: {old:?}");
    // From Word 2013 on every line takes it, and so does one ending in a line break.
    for h in [heights(15, false, false), heights(14, true, false)] {
        assert!(h.len() == 3 && h.iter().all(|h| *h > 85.0), "{h:?}");
    }
    // A list item's label is text on the first line.
    let listed = heights(14, false, true);
    assert!(listed[0] > 85.0 && (listed[1] - 80.0).abs() < 0.01, "{listed:?}");
}

#[test]
fn an_underlined_wrapped_line_of_pictures_takes_no_extra_spacing_either() {
    let plain = heights(14, false, false);
    let under = heights_of(14, false, false, Some(wordcraft_doc::props::Underline::Single));
    assert_eq!(under.len(), 3);
    // The underline's room below each picture stays, the spacing share does not come on top.
    assert!(under[..2].iter().all(|h| *h > 80.0 + 2.0 && *h < 80.0 + 14.0), "{under:?}");
    assert!(under[2] > under[0] + 2.0 && plain[2] > 85.0, "the last line takes the spacing: {under:?}");
    let modern = heights_of(15, false, false, Some(wordcraft_doc::props::Underline::Single));
    assert!(modern[0] > under[0] + 2.0, "from Word 2013 on it does: {modern:?} against {under:?}");
}
