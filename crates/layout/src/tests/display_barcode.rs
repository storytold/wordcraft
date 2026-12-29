use super::*;
use display::Draw;
use wordcraft_doc::props::Rgb;

fn show(instr: &str, code: bool, locked: bool) -> (Vec<Draw>, f32) {
    crate::test_fonts();
    let mut doc = Document::from_text("ab");
    let field = InlineObject::Field { instr: instr.into(), result: "saved".into(), locked, dirty: false, code, form: String::new() };
    doc.insert_object(&Pos::body(0, 1), field, &Default::default()).unwrap();
    let layout = lay(&doc);
    if instr == QR && !locked && !code {
        assert!(layout.pages[0].items.iter().any(|item| matches!(
            item, Placed::Lines { para, .. } if para.shown.iter().any(|(i, text, _)|
                text == "https://example.com" && para.clusters.get(*i).is_some_and(|c| c.start == 1))
        )));
    }
    let x = |off| layout.caret(&Pos::body(0, off)).unwrap().x;
    (display::page_display(&doc, &layout.pages[0], &Default::default()), x(1 + wordcraft_doc::para::OBJ.len_utf8()) - x(1))
}

const QR: &str = r#"DISPLAYBARCODE "https://example.com" QR \q 3"#;

#[test]
fn qr_field_reserves_its_square_with_a_quiet_zone_and_honours_correction() {
    let (page, room) = show(QR, false, false);
    let draws = page
        .iter()
        .find_map(|d| match d {
            Draw::Figure { alt, draws, .. } if alt == "https://example.com" => Some(draws),
            _ => None,
        })
        .expect("inline QR figure with accessible payload");
    let Draw::Fill { rect, color: Rgb::WHITE, .. } = &draws[0] else { panic!("missing white background") };
    assert!((rect.w - rect.h).abs() < 0.01 && (rect.w - room).abs() < 0.01);
    let Draw::Fill { rect: first, color: Rgb::BLACK, .. } = &draws[1] else { panic!("missing finder pattern") };
    // Top row of the first finder spans seven modules, inset by four clear modules on each axis.
    assert!((first.w - first.h * 7.0).abs() < 0.01);
    assert!((first.x - rect.x - first.h * 4.0).abs() < 0.01 && (first.y - rect.y - first.h * 4.0).abs() < 0.01);
    let (low_page, low) = show(r#"displaybarcode "https://example.com" qr \Q L \* MERGEFORMAT"#, false, false);
    assert!(low_page.iter().any(|d| matches!(d, Draw::Figure { .. })));
    assert!(low < room, "this payload needs more modules at high correction");
}

#[test]
fn code_view_and_unsupported_or_locked_barcodes_stay_text() {
    let text = |(page, _): (Vec<Draw>, f32)| {
        assert!(!page.iter().any(|d| matches!(d, Draw::Figure { .. })));
        page.into_iter().filter_map(|d| if let Draw::Glyphs { text, .. } = d { Some(text) } else { None }).collect::<String>()
    };
    assert!(text(show(QR, true, false)).contains("DISPLAYBARCODE"));
    assert!(text(show(QR, false, true)).contains("saved"));
    for instr in [QR.replace("QR", "CODE128"), QR.replace('3', "7"), QR.replace("com", &"x".repeat(4096)), QR.replace("com\"", "com")] {
        assert!(text(show(&instr, false, false)).contains("saved"));
    }
}
