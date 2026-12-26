//! An underlined inline picture keeps the font's descent below it, where the underline is drawn
//! (docxide-pdf `underlined-inline-picture`).
use super::*;
use wordcraft_doc::props::Underline;

/// An 80 pt wide picture alone on its line in 24 pt text.
fn doc(underline: Underline) -> Document {
    let mut d = Document::from_text("");
    let p = d.para_mut(StoryRef::Body, &Path::top(0)).unwrap();
    let chr = wordcraft_doc::CharProps { size: Some(24.0), underline: Some(underline), ..Default::default() };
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
    for u in [Underline::Single, Underline::Words] {
        let d = doc(u);
        let ((base, height), drawn) = line(&d, &lay(&d));
        assert!(height > plain_height + 2.0, "{u:?}: {height} over {plain_height}");
        let [(x0, y0, x1, y1)] = drawn[..] else { panic!("{u:?}: {drawn:?}") };
        assert!((x1 - x0 - 80.0).abs() < 0.01 && y0 == y1, "{u:?}: as wide as the picture: {drawn:?}");
        assert!(y0 > base && y0 < base + height - 40.0, "{u:?}: in the room below the picture: {y0} below {base}");
    }
}
