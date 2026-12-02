//! Original synthetic WMF records, constructed from the public MS-WMF record layout.

use wordcraft_doc::Document;
use wordcraft_doc::para::InlineObject;
use wordcraft_fonts::{FontDb, shape};
use wordcraft_layout::display::DisplayOptions;
use wordcraft_layout::{LayoutCache, LayoutOptions, layout, layout_metafile_text, metafile_text_run};

fn fixed_fonts() {
    assert!(FontDb::init_test_fonts(), "this integration process must initialize the pinned fonts first");
}

fn record(function: u16, data: &[u8]) -> Vec<u8> {
    let mut data = data.to_vec();
    if data.len() % 2 != 0 {
        data.push(0);
    }
    let mut out = ((data.len() as u32 + 6) / 2).to_le_bytes().to_vec();
    out.extend(function.to_le_bytes());
    out.extend(data);
    out
}

fn words(values: &[i16]) -> Vec<u8> {
    values.iter().flat_map(|v| v.to_le_bytes()).collect()
}

fn wmf(family: &str, charset: u8, text: &[u8], dx: &[i16]) -> Vec<u8> {
    let mut font = words(&[-20, 0, 0, 0, 400]);
    font.extend([0, 0, 0, charset, 0, 0, 0, 0]);
    font.extend(family.bytes());
    font.push(0);
    let mut run = words(&[20, 10, text.len() as i16, 0]);
    run.extend(text);
    if text.len() % 2 != 0 {
        run.push(0);
    }
    run.extend(words(dx));
    let body = [
        record(0x0103, &words(&[8])),        // MM_ANISOTROPIC
        record(0x020C, &words(&[100, 300])), // SETWINDOWEXT
        record(0x02FB, &font),               // CREATEFONTINDIRECT
        record(0x012D, &words(&[0])),        // SELECTOBJECT
        record(0x0A32, &run),                // EXTTEXTOUT
        record(0, &[]),
    ]
    .concat();
    let mut out = words(&[1, 9, 0x300]);
    out.extend(((18 + body.len()) as u32 / 2).to_le_bytes());
    out.extend(words(&[1]));
    out.extend(0u32.to_le_bytes());
    out.extend(words(&[0]));
    out.extend(body);
    out
}

fn text(bytes: &[u8]) -> craft_metafile::Text {
    craft_metafile::parse(bytes)
        .expect("synthetic WMF parses")
        .items
        .into_iter()
        .find_map(|item| match item {
            craft_metafile::Item::Text(text) => Some(*text),
            _ => None,
        })
        .expect("WMF has a text record")
}

#[test]
fn symbol_codes_shape_as_their_unicode_equivalents_without_symbol_installed() {
    fixed_fonts();
    assert!(wordcraft_fonts::word::resolve("Symbol", false, false).substituted);
    let t = text(&wmf("Symbol", 2, &[0xE5, 0xB4, 0x3D, 0x74], &[30, 20, 15, 25]));
    assert_eq!(t.text, "\u{F0E5}\u{F0B4}\u{F03D}\u{F074}");
    let (face, actual) = metafile_text_run(&t);
    let expected = shape(&face, &t.text, &[], |c| wordcraft_doc::symbol_fonts::symbol_char("Symbol", c).unwrap_or(c));
    assert!(expected.iter().all(|g| g.gid != 0), "the chosen fallback must cover the equation symbols");
    assert_eq!(actual, expected, "WMF output must shape the Symbol encoding, not unrelated private-use characters");
    assert_eq!(actual.iter().map(|g| g.cluster).collect::<Vec<_>>(), t.text.char_indices().map(|(i, _)| i).collect::<Vec<_>>());
    let glyphs: Vec<_> = actual.iter().map(|g| (g.cluster, f64::from(g.x_advance), f64::from(g.x_offset), f64::from(g.y_offset))).collect();
    let placed = layout_metafile_text(&t, face.upem, face.ascent, face.descent, &glyphs).unwrap();
    assert_eq!(
        placed.glyphs.iter().map(|p| p.0).collect::<Vec<_>>(),
        vec![0.0, 30.0, 50.0, 65.0],
        "WMF per-character advances use original clusters"
    );
}

#[test]
fn symbol_parenthesis_pieces_have_standard_unicode_equivalents() {
    for (code, unicode) in [(0xE6, '\u{239B}'), (0xE7, '\u{239C}'), (0xE8, '\u{239D}'), (0xF6, '\u{239E}'), (0xF7, '\u{239F}'), (0xF8, '\u{23A0}')] {
        let private = char::from_u32(0xF000 + code).unwrap();
        assert_eq!(wordcraft_doc::symbol_fonts::symbol_char("Symbol", private), Some(unicode));
    }
}

#[test]
fn symbol_parenthesis_pieces_choose_a_covering_fallback_face() {
    fixed_fonts();
    let pieces = ['\u{239B}', '\u{239C}', '\u{239D}', '\u{239E}', '\u{239F}', '\u{23A0}'];
    let requested = wordcraft_fonts::word::resolve("Symbol", false, false).face;
    assert!(pieces.iter().any(|c| !requested.covers(*c)), "the pinned fixture must exercise missing coverage in the initial substitute");
    let t = text(&wmf("Symbol", 2, &[0xE6, 0xE7, 0xE8, 0xF6, 0xF7, 0xF8], &[14; 6]));
    let (face, actual) = metafile_text_run(&t);
    assert!(pieces.iter().all(|c| face.covers(*c)), "one fallback face must draw all parenthesis pieces");
    assert!(actual.iter().all(|g| g.gid != 0), "parenthesis pieces must draw actual glyphs");
    let expected = shape(&face, &t.text, &[], |c| wordcraft_doc::symbol_fonts::symbol_char("Symbol", c).unwrap_or(c));
    assert_eq!(actual, expected);
    assert_eq!(actual.iter().map(|g| g.cluster).collect::<Vec<_>>(), t.text.char_indices().map(|(i, _)| i).collect::<Vec<_>>());
}

#[test]
fn an_unmapped_symbol_code_does_not_hide_supported_parenthesis_pieces() {
    fixed_fonts();
    let bytes = wmf("Symbol", 2, &[0xE6, 0xE7, 0xE8, 0x80, 0xF6, 0xF7, 0xF8], &[11, 13, 17, 19, 23, 29, 31]);
    let t = text(&bytes);
    let (face, shaped) = metafile_text_run(&t);
    let mut doc = Document::new();
    let media = doc.add_media(bytes, "wmf");
    let mut paragraph = wordcraft_doc::Paragraph::new();
    paragraph
        .insert_object(
            0,
            InlineObject::Image {
                media,
                w: 150.0,
                h: 50.0,
                alt: String::new(),
                float: Default::default(),
                crop: [0.0; 4],
                fx: Default::default(),
                ole: None,
            },
            &Default::default(),
        )
        .unwrap();
    doc.body = vec![wordcraft_doc::para_block(paragraph)];
    let laid = layout(&doc, &mut LayoutCache::new(), &LayoutOptions::default());
    let missing = laid.missing_glyphs(&doc, &DisplayOptions::default(), None);
    assert_eq!(missing.chars, vec![('\u{F080}', 1)], "only the unmapped code may be missing");
    assert_eq!(shaped.iter().filter(|g| g.gid == 0).map(|g| g.cluster).collect::<Vec<_>>(), vec![9]);
    assert_eq!(shaped.iter().map(|g| g.cluster).collect::<Vec<_>>(), t.text.char_indices().map(|(i, _)| i).collect::<Vec<_>>());
    let glyphs: Vec<_> = shaped.iter().map(|g| (g.cluster, f64::from(g.x_advance), f64::from(g.x_offset), f64::from(g.y_offset))).collect();
    let placed = layout_metafile_text(&t, face.upem, face.ascent, face.descent, &glyphs).unwrap();
    assert_eq!(placed.glyphs.iter().map(|p| p.0).collect::<Vec<_>>(), vec![0.0, 11.0, 24.0, 41.0, 60.0, 83.0, 112.0]);
}

#[test]
fn ordinary_wmf_text_keeps_its_decoded_characters_and_shaping() {
    fixed_fonts();
    let t = text(&wmf("Source Sans 3", 0, &[b'A', 0xE9], &[]));
    assert_eq!(t.text, "Aé");
    let (face, actual) = metafile_text_run(&t);
    assert_eq!(actual, shape(&face, &t.text, &[], |c| c));
    assert!(actual.iter().all(|g| g.gid != 0));
}

#[test]
fn unknown_symbol_families_do_not_borrow_another_fonts_private_glyphs() {
    fixed_fonts();
    let t = text(&wmf("Unknown symbol family", 2, &[0xE5], &[]));
    let (face, actual) = metafile_text_run(&t);
    assert_eq!(t.text, "\u{F0E5}");
    assert_eq!(actual, shape(&face, &t.text, &[], |c| c));
    assert!(actual.iter().all(|g| g.gid == 0));
}

#[test]
fn strict_missing_glyph_detection_checks_wmf_text_that_is_actually_drawn() {
    fixed_fonts();
    let mut doc = Document::new();
    let media = doc.add_media(wmf("Symbol", 2, &[0x80], &[]), "wmf");
    let mut paragraph = wordcraft_doc::Paragraph::new();
    paragraph
        .insert_object(
            0,
            InlineObject::Image {
                media,
                w: 150.0,
                h: 50.0,
                alt: String::new(),
                float: Default::default(),
                crop: [0.0; 4],
                fx: Default::default(),
                ole: None,
            },
            &Default::default(),
        )
        .unwrap();
    doc.body = vec![wordcraft_doc::para_block(paragraph)];
    let laid = layout(&doc, &mut LayoutCache::new(), &LayoutOptions::default());
    let missing = laid.missing_glyphs(&doc, &DisplayOptions::default(), None);
    assert_eq!(missing.chars, vec![('\u{F080}', 1)], "an unmapped Symbol code must not silently pass strict export");
}
