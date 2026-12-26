//! How tall a line without ordinary text is.

use crate::Placed;
use crate::para::Line;
use wordcraft_doc::props::{CharProps, LineSpacing, ParaProps};
use wordcraft_doc::{Document, Paragraph};

fn lines(text: &[(&str, &CharProps)], props: ParaProps) -> Vec<Line> {
    crate::test_fonts();
    let mut p = Paragraph::with_text("", CharProps::default());
    for (t, c) in text {
        let n = p.len();
        p.insert_text(n, t, c).unwrap();
    }
    p.props = ParaProps { space_before: Some(0.0), space_after: Some(0.0), line_spacing: Some(LineSpacing::Multiple(1.0)), ..props };
    let mut d = Document::new();
    d.body = vec![wordcraft_doc::para_block(p)];
    let l = super::lay(&d);
    let para = l.pages[0].items.iter().find_map(|i| if let Placed::Lines { para, .. } = i { Some(para.clone()) } else { None });
    para.unwrap().lines.clone()
}

/// Word (docxide-pdf `leading-tab-*-first`, `leading-picture-image-overflow`): a tab or spaces alone
/// on a line that doesn't end the paragraph make it as tall as their own font, whether that is
/// smaller or larger than the text's.
#[test]
fn a_wrapped_line_of_only_a_tab_or_spaces_is_as_tall_as_they_are() {
    let sized = |size: f32| CharProps { size: Some(size), ..Default::default() };
    let tab = |pos: f32, align| wordcraft_doc::props::TabStop { pos, align, leader: Default::default() };
    use wordcraft_doc::props::TabAlign::{Center, Left};
    let wide = "n".repeat(100);
    for (blank, text) in [("\t", "\tText too long for the end"), ("  ", wide.as_str())] {
        let first = |size: f32| {
            let props = ParaProps { tabs: Some(vec![tab(200.0, Center), tab(440.0, Left)]), ..Default::default() };
            let l = lines(&[(blank, &sized(size)), (text, &sized(14.0))], props);
            assert_eq!(l[0].c1, blank.len(), "the text goes on to the next line");
            (l[0].height, l[1].height)
        };
        let ((small, text), (big, text2)) = (first(10.0), first(20.0));
        assert!(small < text - 1.0, "10 pt {blank:?}: {small}, 14 pt text: {text}");
        assert!(big > text2 + 1.0, "20 pt {blank:?}: {big}, 14 pt text: {text2}");
    }
}
