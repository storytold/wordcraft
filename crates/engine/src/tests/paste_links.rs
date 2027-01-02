//! A link pasted from another program looks like one made here: HTML and RTF only carry its address.

use std::sync::Arc;

use serde_json::json;
use wordcraft_doc::props::{Rgb, TextColor, Underline};
use wordcraft_doc::resolve::ResolvedChar;
use wordcraft_doc::{Document, StoryRef};

use crate::Session;

const HTML: &str = r#"<p>Before <a href="https://example.org/a">the link</a> after</p>"#;
const RTF: &str = r#"{\rtf1\ansi Before {\field{\*\fldinst HYPERLINK "https://example.org/a"}{\fldrslt the link}} after\par}"#;

/// How the first `text` of the first paragraph is drawn.
fn drawn(s: &Session, text: &str) -> ResolvedChar {
    let p = s.doc.body[0].as_para().unwrap();
    let at = p.text.find(text).unwrap_or_else(|| panic!("no `{text}` in `{}`", p.text));
    s.doc.styles.resolve_char(p.props.style.as_deref(), p.props_of_char(at))
}

fn pasted_in(doc: Document, params: serde_json::Value) -> Session {
    let mut s = Session::new(doc);
    s.run("edit.paste", &params).unwrap();
    s
}

fn pasted(params: serde_json::Value) -> Session {
    pasted_in(Document::new(), params)
}

/// A link made with Insert › Link.
fn made_here() -> ResolvedChar {
    let mut s = Session::new(Document::new());
    s.run("insert.link", &json!({"url": "https://example.org/a", "text": "the link"})).unwrap();
    drawn(&s, "the link")
}

#[test]
fn a_pasted_link_looks_like_one_made_here() {
    let made = made_here();
    let mut bare = Document::new();
    Arc::make_mut(&mut bare.styles).styles.retain(|st| st.id != "Hyperlink");
    for params in [json!({"html": HTML}), json!({"rtf": RTF})] {
        for doc in [Document::new(), bare.clone()] {
            let s = pasted_in(doc, params.clone());
            let link = drawn(&s, "the link");
            assert_eq!(link.link.as_deref(), Some("https://example.org/a"));
            assert_eq!((link.color, link.underline), (made.color, made.underline), "{params}");
            for around in ["Before", "after"] {
                let text = drawn(&s, around);
                assert!(text.link.is_none() && text.underline == Underline::None && text.color != link.color, "{around}: {params}");
            }
        }
    }
    let mut special = Session::new(Document::new());
    special.run("edit.pasteSpecial", &json!({"html": HTML, "as": "html"})).unwrap();
    assert_eq!(drawn(&special, "the link").underline, made.underline);
}

#[test]
fn a_link_in_a_pasted_note_looks_like_one_too() {
    const NOTE: &str = r#"{\rtf1\ansi Text{\footnote See {\field{\*\fldinst HYPERLINK "https://example.org/a"}{\fldrslt the link}}}\par}"#;
    let s = pasted(json!({"rtf": NOTE}));
    let notes: Vec<_> = s.doc.parts.values().flat_map(|part| &part.blocks).filter_map(|b| b.as_para()).collect();
    let p = notes.iter().find(|p| p.text.contains("the link")).unwrap();
    let link = s.doc.styles.resolve_char(p.props.style.as_deref(), p.props_of_char(p.text.find("the link").unwrap()));
    let made = made_here();
    assert_eq!((link.color, link.underline), (made.color, made.underline));
}

#[test]
fn the_formatting_a_pasted_link_brings_still_wins() {
    let s = pasted(json!({"html": r#"<p><a href="https://example.org/a" style="color:#ff0000"><b>the link</b></a></p>"#}));
    let link = drawn(&s, "the link");
    assert_eq!(link.color, TextColor::Rgb(Rgb(255, 0, 0)));
    assert!(link.bold && link.underline == Underline::Single);
}

#[test]
fn text_typed_after_a_pasted_link_is_not_a_link() {
    let mut s = pasted(json!({"html": r#"<p><a href="https://example.org/a">the link</a></p>"#}));
    s.run("text.insert", &json!({"text": " typed"})).unwrap();
    let typed = drawn(&s, "typed");
    assert!(typed.link.is_none() && typed.underline == Underline::None, "{}", s.doc.plain_text(StoryRef::Body));
}
