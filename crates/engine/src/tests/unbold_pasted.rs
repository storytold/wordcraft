//! #7724: text another app copied in a bold face (a font named "Inter-Bold", "Inter Bold Italic"; the bundled faces stand in for what PDF viewers name) looks
//! bold, so the Bold button must be able to make it regular.

use serde_json::json;
use wordcraft_doc::{Document, StoryRef};

use crate::Session;

/// The weight of the face the first pasted character is drawn in.
fn drawn_weight(s: &Session) -> f32 {
    let p = s.doc.body[0].as_para().expect("paragraph");
    let c = s.doc.styles.resolve_char(p.props.style.as_deref(), p.props_of_char(0));
    wordcraft_fonts::word::resolve(&c.font, c.bold, c.italic).face.weight
}

/// Whether the first pasted character is drawn in an italic face.
fn drawn_italic(s: &Session) -> bool {
    let p = s.doc.body[0].as_para().expect("paragraph");
    let c = s.doc.styles.resolve_char(p.props.style.as_deref(), p.props_of_char(0));
    wordcraft_fonts::word::resolve(&c.font, c.bold, c.italic).face.italic
}

fn pasted(html: Option<&str>, rtf: Option<&str>) -> Session {
    let mut s = Session::new(Document::new());
    s.run("edit.paste", &json!({"html": html, "rtf": rtf})).unwrap();
    assert!(s.doc.plain_text(StoryRef::Body).starts_with("Bold"));
    s.sel.anchor = s.doc.start_of(StoryRef::Body);
    s
}

#[test]
fn bold_button_makes_text_pasted_in_a_bold_face_regular() {
    for family in
        ["Inter-Bold", "Inter Bold", "SourceSans3-Bold", "Source Serif 4 Bold", "Inter-BoldItalic", "Inter Bold Italic", "SourceSerif4-BoldIt"]
    {
        let html = format!("<span style=\"font-family:'{family}'\">Bold words</span>");
        let rtf = format!("{{\\rtf1\\ansi{{\\fonttbl{{\\f0 {family};}}}}\\f0 Bold words\\par}}");
        for (html, rtf) in [(Some(html.as_str()), None), (None, Some(rtf.as_str()))] {
            let mut s = pasted(html, rtf);
            let drawn = drawn_weight(&s);
            let italic = drawn_italic(&s);
            assert!(drawn >= 600.0, "{family}: pasted text should look bold, weight {drawn}");
            s.run("format.bold", &json!({})).unwrap();
            let after = drawn_weight(&s);
            assert!(after < 600.0, "{family}: after the Bold button the text is drawn at weight {after}");
            assert_eq!(drawn_italic(&s), italic, "{family}: the Bold button leaves italic as it was");
        }
    }
}

/// Register a single-face font whose own family name ends in `" Bold"` and has no lighter regular face.
fn fake_bold_named_family() -> &'static str {
    const FAMILY: &str = "FakeFace Bold";
    let bold_face = wordcraft_fonts::word::resolve("Source Sans 3", true, false).face;
    let mut data = bold_face.data().to_vec();
    let u16_at = |d: &[u8], o: usize| u16::from_be_bytes([d[o], d[o + 1]]) as usize;
    let u32_at = |d: &[u8], o: usize| u32::from_be_bytes([d[o], d[o + 1], d[o + 2], d[o + 3]]) as usize;
    let (name, len) = (0..u16_at(&data, 4))
        .map(|i| 12 + 16 * i)
        .find(|&r| &data[r..r + 4] == b"name")
        .map(|r| (u32_at(&data, r + 8), u32_at(&data, r + 12)))
        .unwrap();
    let wide = |s: &str| s.encode_utf16().flat_map(u16::to_be_bytes).collect::<Vec<u8>>();
    for (from, to) in [(wide("Source Sans 3"), wide(FAMILY)), (b"Source Sans 3".to_vec(), FAMILY.as_bytes().to_vec())] {
        for i in name..name + len - from.len() {
            if data[i..i + from.len()] == from[..] {
                data[i..i + from.len()].copy_from_slice(&to);
            }
        }
    }
    wordcraft_fonts::FontDb::global().add_font(data);
    FAMILY
}

#[test]
fn family_named_bold_without_regular_face_does_not_set_bold_flag() {
    let family = fake_bold_named_family();
    let resolved = wordcraft_fonts::word::resolve(family, false, false);
    assert!(!resolved.substituted);
    assert!(resolved.face.weight >= 600.0);

    let html = format!("<span style=\"font-family:'{family}'\">Bold words</span>");
    let rtf = format!("{{\\rtf1\\ansi{{\\fonttbl{{\\f0 {family};}}}}\\f0 Bold words\\par}}");
    for (html, rtf) in [(Some(html.as_str()), None), (None, Some(rtf.as_str()))] {
        let s = pasted(html, rtf);
        let p = s.doc.body[0].as_para().expect("paragraph");
        let run_props = p.props_of_char(0);
        assert_ne!(run_props.bold, Some(true), "{family}: should not set bold flag when no lighter regular face exists");
        assert_ne!(run_props.bold_cs, Some(true), "{family}: should not set bold_cs flag when no lighter regular face exists");
    }
}
