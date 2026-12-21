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

/// The bytes of a bundled face with each `(from, to)` name (same length) swapped in its `name` table.
fn renamed_face(family: &str, bold: bool, italic: bool, names: &[(&str, &str)]) -> Vec<u8> {
    let face = wordcraft_fonts::word::resolve(family, bold, italic).face;
    let mut data = face.data().to_vec();
    let u16_at = |d: &[u8], o: usize| u16::from_be_bytes([d[o], d[o + 1]]) as usize;
    let u32_at = |d: &[u8], o: usize| u32::from_be_bytes([d[o], d[o + 1], d[o + 2], d[o + 3]]) as usize;
    let (name, len) = (0..u16_at(&data, 4))
        .map(|i| 12 + 16 * i)
        .find(|&r| &data[r..r + 4] == b"name")
        .map(|r| (u32_at(&data, r + 8), u32_at(&data, r + 12)))
        .unwrap();
    let wide = |s: &str| s.encode_utf16().flat_map(u16::to_be_bytes).collect::<Vec<u8>>();
    for &(from_name, to_name) in names {
        assert_eq!(from_name.len(), to_name.len());
        for (from, to) in [(wide(from_name), wide(to_name)), (from_name.as_bytes().to_vec(), to_name.as_bytes().to_vec())] {
            for i in name..name + len - from.len() {
                if data[i..i + from.len()] == from[..] {
                    data[i..i + from.len()].copy_from_slice(&to);
                }
            }
        }
    }
    data
}

/// Register a single-face font whose own family name ends in `" Bold"` and has no lighter regular face.
fn fake_bold_named_family() -> &'static str {
    const FAMILY: &str = "FakeFace Bold";
    let data = renamed_face("Source Sans 3", true, false, &[("Source Sans 3", FAMILY)]);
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

/// #11449: a family with a regular face and a bold italic one but no lighter italic face. Turning
/// Bold off on its bold italic face would draw the same face, so pasting it must not set Bold.
#[test]
fn bold_italic_face_without_lighter_italic_does_not_set_bold_flag() {
    const FAMILY: &str = "NoItalic Serif";
    let names = [("Source Serif 4", FAMILY), ("SourceSerif4", "NoItalicSerf")];
    let regular = renamed_face("Source Serif 4", false, false, &names);
    let bold_italic = renamed_face("Source Serif 4", true, true, &names);
    wordcraft_fonts::FontDb::global().add_font(regular);
    wordcraft_fonts::FontDb::global().add_font(bold_italic);
    assert!(wordcraft_fonts::word::resolve(FAMILY, false, false).face.weight < 600.0);
    let unbolded = wordcraft_fonts::word::resolve(FAMILY, false, true).face;
    assert!(unbolded.italic && unbolded.weight >= 600.0, "the family's only italic face is bold");

    for named in ["NoItalicSerf-BoldIt", "NoItalic Serif Bold Italic"] {
        let html = format!("<span style=\"font-family:'{named}'\">Bold words</span>");
        let rtf = format!("{{\\rtf1\\ansi{{\\fonttbl{{\\f0 {named};}}}}\\f0 Bold words\\par}}");
        for (html, rtf) in [(Some(html.as_str()), None), (None, Some(rtf.as_str()))] {
            let s = pasted(html, rtf);
            assert!(drawn_weight(&s) >= 600.0 && drawn_italic(&s), "{named}: pasted text should look bold italic");
            let run_props = s.doc.body[0].as_para().expect("paragraph").props_of_char(0);
            assert_ne!(run_props.bold, Some(true), "{named}: Bold off would draw the same bold italic face");
            assert_ne!(run_props.bold_cs, Some(true), "{named}: Bold off would draw the same bold italic face");
        }
    }
}
