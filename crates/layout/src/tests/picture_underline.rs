//! An underlined inline picture keeps the font's descent below it, where the underline is drawn
//! (docxide-pdf `underlined-inline-picture`).
use super::*;
use wordcraft_doc::props::Underline;

/// An 80 pt wide picture alone on its line in 24 pt text.
fn doc(underline: Underline) -> Document {
    doc_in(underline, None)
}

/// The same, in a run of the given vertical alignment.
fn doc_in(underline: Underline, vert_align: Option<wordcraft_doc::props::VertAlign>) -> Document {
    let mut d = Document::from_text("");
    let p = d.para_mut(StoryRef::Body, &Path::top(0)).unwrap();
    let chr = wordcraft_doc::CharProps { size: Some(24.0), underline: Some(underline), vert_align, ..Default::default() };
    p.mark = chr.clone();
    p.insert_object(0, picture(80.0, 40.0, Default::default()), &chr).unwrap();
    d
}

#[test]
fn an_underlined_picture_has_its_underline_in_room_below_it() {
    let line = |d: &Document, l: &DocLayout| {
        let lines = |i: &Placed| if let Placed::Lines { para, y, .. } = i { para.lines.first().map(|l| (y + l.baseline, l.height)) } else { None };
        (l.pages[0].items.iter().find_map(lines).unwrap(), border_lines_in(d, l))
    };
    let plain = doc(Underline::None);
    let ((_, plain_height), drawn) = line(&plain, &lay(&plain));
    assert!(drawn.is_empty(), "{drawn:?}");
    for u in Underline::ALL.into_iter().filter(|u| *u != Underline::None) {
        let d = doc(u);
        let l = lay(&d);
        let ((base, height), drawn) = line(&d, &l);
        assert!(height > plain_height + 2.0, "{u:?}: {height} over {plain_height}");
        let [(x0, y0, x1, y1)] = drawn[..] else { panic!("{u:?}: {drawn:?}") };
        assert!((x1 - x0 - 80.0).abs() < 0.01 && y0 == y1, "{u:?}: as wide as the picture: {drawn:?}");
        assert!(y0 > base && y0 < base + height - 40.0, "{u:?}: in the room below the picture: {y0} below {base}");
        // The whole stroke, not only its centre, stays in that room (as the renderer draws it).
        let strokes: Vec<(f32, display::Stroke)> = display::page_display(&d, &l.pages[0], &display::DisplayOptions::default())
            .into_iter()
            .filter_map(|i| if let display::Draw::Line { width, stroke, .. } = i { Some((width, stroke)) } else { None })
            .collect();
        let [(width, stroke)] = strokes[..] else { panic!("{u:?}: {strokes:?}") };
        let reach = match stroke {
            display::Stroke::Double => width * 1.2,
            display::Stroke::Wave => (width * 1.2).max(0.8) + width * 0.4,
            _ => width / 2.0,
        };
        assert!(y0 + reach <= base + height - 40.0, "{u:?}: the stroke ends within the line: {y0} + {reach} under {base} + {height} - 40");
    }
}

#[test]
fn a_superscript_picture_is_underlined_below_the_picture_not_raised_with_the_text() {
    use wordcraft_doc::props::VertAlign;
    let at = |va: Option<VertAlign>, u: Underline| {
        let d = doc_in(u, va);
        let l = lay(&d);
        let base = l.pages[0]
            .items
            .iter()
            .find_map(|i| if let Placed::Lines { para, y, .. } = i { para.lines.first().map(|l| y + l.baseline) } else { None })
            .unwrap();
        let drawn = border_lines_in(&d, &l);
        let [(_, y0, _, _)] = drawn[..] else { panic!("{u:?}: {drawn:?}") };
        y0 - base
    };
    for u in [Underline::Single, Underline::Words] {
        // The picture stays on the baseline, so its underline is below the baseline, not raised through the picture.
        let (raised, plain) = (at(Some(VertAlign::Superscript), u), at(None, u));
        assert!(raised > 0.0 && raised < plain + 0.01, "{u:?}: below the picture: {raised} under the baseline, {plain} without superscript");
    }
}
