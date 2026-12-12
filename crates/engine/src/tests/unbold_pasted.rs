//! #7724: text another app copied in a bold face (a font named "Arial-BoldMT", "Arial Bold") looks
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

fn pasted(html: Option<&str>, rtf: Option<&str>) -> Session {
    let mut s = Session::new(Document::new());
    s.run("edit.paste", &json!({"html": html, "rtf": rtf})).unwrap();
    assert!(s.doc.plain_text(StoryRef::Body).starts_with("Bold"));
    s.sel.anchor = s.doc.start_of(StoryRef::Body);
    s
}

#[test]
fn bold_button_makes_text_pasted_in_a_bold_face_regular() {
    for family in ["Arial-BoldMT", "Arial Bold", "LiberationSans-Bold", "DejaVuSans-Bold"] {
        let html = format!("<span style=\"font-family:'{family}'\">Bold words</span>");
        let rtf = format!("{{\\rtf1\\ansi{{\\fonttbl{{\\f0 {family};}}}}\\f0 Bold words\\par}}");
        for (html, rtf) in [(Some(html.as_str()), None), (None, Some(rtf.as_str()))] {
            let mut s = pasted(html, rtf);
            let drawn = drawn_weight(&s);
            assert!(drawn >= 600.0, "{family}: pasted text should look bold, weight {drawn}");
            s.run("format.bold", &json!({})).unwrap();
            let after = drawn_weight(&s);
            assert!(after < 600.0, "{family}: after the Bold button the text is drawn at weight {after}");
        }
    }
}
