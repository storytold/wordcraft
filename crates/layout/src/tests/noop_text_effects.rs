//! Text effects that change nothing (Word writes `w14:textOutline` with no line and a solid
//! `w14:textFill` on ordinary text) are drawn as ordinary glyphs, not as WordArt outlines (#7080);
//! effects that show keep the WordArt path.
use crate::display::{DisplayOptions, Draw, page_display};
use crate::*;
use wordcraft_doc::effects::Shadow;
use wordcraft_doc::props::{Rgb, TextColor};
use wordcraft_doc::wordart::{TextEffects, TextFill, TextOutline};
use wordcraft_doc::{Paragraph, para_block};

const RED: Rgb = Rgb(255, 0, 0);

/// (WordArt draws, the colours of the visible glyph runs showing "Header") for one paragraph
/// "Header text" with `fx`, its run coloured `run_color`.
fn drawn(fx: Option<TextEffects>, run_color: Rgb) -> (usize, Vec<Rgb>) {
    let mut d = Document::from_text("q");
    let props = CharProps { color: Some(TextColor::Rgb(run_color)), text_effects: fx.map(Box::new), ..CharProps::default() };
    d.body = vec![para_block(Paragraph::with_text("Header text", props))];
    let l = super::lay(&d);
    let draws = page_display(&d, &l.pages[0], &DisplayOptions::default());
    let art = draws.iter().filter(|x| matches!(x, Draw::Art { .. })).count();
    let colors = draws
        .iter()
        .filter_map(|x| match x {
            Draw::Glyphs { text, color, alpha, .. } if text.contains("Header") && *alpha > 0.0 => Some(*color),
            _ => None,
        })
        .collect();
    (art, colors)
}

fn no_line() -> Option<TextOutline> {
    Some(TextOutline { color: None, width: 0.0, transparency: 0.0 })
}

#[test]
fn no_effects_is_plain_text() {
    assert_eq!(drawn(None, Rgb::BLACK), (0, vec![Rgb::BLACK]));
}

#[test]
fn an_outline_without_a_line_and_a_solid_fill_of_the_text_colour_is_plain_text() {
    let fx = TextEffects { outline: no_line(), fill: Some(TextFill::Solid { color: Rgb::BLACK, transparency: 0.0 }), ..Default::default() };
    assert_eq!(drawn(Some(fx), Rgb::BLACK), (0, vec![Rgb::BLACK]));
}

#[test]
fn a_solid_fill_alone_is_plain_text_in_the_fill_colour() {
    let fx = TextEffects { fill: Some(TextFill::Solid { color: RED, transparency: 0.0 }), ..Default::default() };
    assert_eq!(drawn(Some(fx), Rgb::BLACK), (0, vec![RED]));
}

#[test]
fn an_outline_without_a_line_alone_is_plain_text() {
    let fx = TextEffects { outline: no_line(), ..Default::default() };
    assert_eq!(drawn(Some(fx), RED), (0, vec![RED]));
}

#[test]
fn visible_effects_keep_the_wordart_path() {
    let cases = [
        (
            "hollow",
            TextEffects {
                fill: Some(TextFill::None),
                outline: Some(TextOutline { color: Some(RED), width: 1.0, transparency: 0.0 }),
                ..Default::default()
            },
        ),
        ("outlined", TextEffects { outline: Some(TextOutline { color: Some(RED), width: 1.0, transparency: 0.0 }), ..Default::default() }),
        ("transparent fill", TextEffects { fill: Some(TextFill::Solid { color: RED, transparency: 50.0 }), ..Default::default() }),
        (
            "shadow",
            TextEffects { shadow: Some(Shadow { color: Rgb::BLACK, distance: 2.0, angle: 45.0, ..Default::default() }), ..Default::default() },
        ),
    ];
    for (name, fx) in cases {
        let (art, _) = drawn(Some(fx), Rgb::BLACK);
        assert!(art > 0, "{name}: still drawn as WordArt");
    }
}
