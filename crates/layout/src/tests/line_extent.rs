//! How tall a line without ordinary text, or with lowered text, is.

use crate::Placed;
use crate::para::Line;
use wordcraft_doc::props::{CharProps, LineSpacing, ParaProps, TextAlignment};
use wordcraft_doc::{Document, Paragraph};

fn lines(text: &[(&str, &CharProps)], props: ParaProps) -> Vec<Line> {
    crate::test_fonts();
    let mut p = Paragraph::with_text("", CharProps::default());
    for (t, c) in text {
        let n = p.len();
        p.insert_text(n, t, c).unwrap();
        p.mark = (*c).clone();
    }
    p.props =
        ParaProps { space_before: Some(0.0), space_after: Some(0.0), line_spacing: props.line_spacing.or(Some(LineSpacing::Multiple(1.0))), ..props };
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

/// Double spacing adds the height of the tallest run to a line of only spaces, as to a line of
/// text, not that of the ascent and descent its fonts reach together.
#[test]
fn double_spacing_adds_the_tallest_run_to_a_line_of_only_spaces() {
    let font = |f: &str, size: f32| CharProps { font: Some(f.into()), size: Some(size), ..Default::default() };
    let (sans, serif, wide) = (font("Inter", 12.0), font("Source Serif 4", 10.5), "n".repeat(100));
    let height = |blanks: &[&CharProps], m: f32| {
        let mut text: Vec<_> = blanks.iter().map(|c| (" ", *c)).collect();
        text.push((&wide, &sans));
        lines(&text, ParaProps { line_spacing: Some(LineSpacing::Multiple(m)), ..Default::default() })[0].height
    };
    let tallest = height(&[&sans], 1.0).max(height(&[&serif], 1.0));
    let mixed = height(&[&sans, &serif], 1.0);
    assert!(mixed > tallest + 0.1, "the fonts don't make a taller line together: {mixed} vs {tallest}");
    let double = height(&[&sans, &serif], 2.0);
    assert!((double - mixed - tallest).abs() < 0.01, "double {double}, single {mixed}, tallest run {tallest}");
}

/// Word (docxide-pdf `top-aligned-lowered-run`): lowered text makes a line with
/// `w:textAlignment="top"` taller by the drop less the font's external leading, and an empty
/// line with a lowered mark too; any other line keeps its height.
#[test]
fn lowered_text_makes_a_top_aligned_line_taller() {
    // A line of text, an empty paragraph, and the empty last line after a line break.
    for text in ["Text", "", "Text\n"] {
        let height = |position: f32, alignment: Option<TextAlignment>| {
            let c = CharProps { size: Some(12.0), position: Some(position), ..Default::default() };
            let l = lines(&[(text, &c)], ParaProps { text_alignment: alignment, ..Default::default() });
            l.last().unwrap().height
        };
        let plain = height(0.0, Some(TextAlignment::Top));
        let grown = height(-3.0, Some(TextAlignment::Top));
        assert!(grown > plain + 1.0 && grown < plain + 3.01, "{text:?}: {plain} to {grown}");
        for other in [None, Some(TextAlignment::Baseline)] {
            assert!((height(-3.0, other) - plain).abs() < 0.01, "{text:?} {other:?}");
        }
        assert!((height(3.0, Some(TextAlignment::Top)) - height(3.0, None)).abs() < 0.01, "{text:?}: raised text");
        // Lowered past its own height, the line still grows by the drop alone.
        let [low, lower] = [-14.0, -24.0].map(|p| height(p, Some(TextAlignment::Top)));
        assert!((lower - low - 10.0).abs() < 0.01, "{text:?}: {low} to {lower} for 10 pt more");
    }
}

/// A field whose result takes a second font is one cluster: a top-aligned line of it is as tall as
/// the same lowered text outside a field, whatever the spacing.
#[test]
fn a_lowered_field_makes_a_top_aligned_line_as_tall_as_its_text() {
    use wordcraft_doc::para::InlineObject;
    // The font lacks the second letter.
    let result = "A\u{180}";
    for (position, spacing) in [(-3.0, 1.0), (-3.0, 2.0), (-24.0, 1.0), (-24.0, 2.0)] {
        let c = CharProps { font: Some("JetBrains Mono".into()), size: Some(12.0), position: Some(position), ..Default::default() };
        let height = |field: bool| {
            let mut p = Paragraph::with_text(if field { "" } else { result }, c.clone());
            if field {
                let field = InlineObject::Field {
                    instr: "MERGEFIELD v".into(),
                    result: result.into(),
                    locked: false,
                    dirty: false,
                    code: false,
                    form: String::new(),
                };
                p.insert_object(0, field, &c).unwrap();
            }
            p.props.text_alignment = Some(TextAlignment::Top);
            p.props.line_spacing = Some(LineSpacing::Multiple(spacing));
            let mut d = Document::new();
            d.body = vec![wordcraft_doc::para_block(p)];
            let l = super::lay(&d);
            l.pages[0].items.iter().find_map(|i| if let Placed::Lines { para, .. } = i { Some(para.lines[0].height) } else { None }).unwrap()
        };
        let (text, field) = (height(false), height(true));
        assert!((field - text).abs() < 0.01, "{position} pt at {spacing}: field {field}, text {text}");
    }
}
