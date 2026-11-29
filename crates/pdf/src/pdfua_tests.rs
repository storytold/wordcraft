//! PDF/UA export: what the file declares, and what it refuses.

use wordcraft_doc::para::InlineObject;
use wordcraft_doc::{CharProps, Document, Paragraph, para_block};

use crate::*;

fn titled(text: &str) -> Document {
    let mut d = Document::from_text(text);
    d.core.title = "Report".into();
    d
}

fn ua() -> PdfOptions {
    PdfOptions { pdfua: Some(PdfUa::Ua1), compress: false, ..Default::default() }
}

fn raw(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// A PDF/UA export says so where readers and checkers look: the XMP identification and the
/// window title taken from the document title. A plain export claims neither.
#[test]
fn pdfua_declares_itself_and_a_plain_pdf_does_not() {
    let d = titled("Body text.");
    let accessible = raw(&export(&d, &ua()).unwrap());
    assert!(accessible.contains("<pdfuaid:part>1</pdfuaid:part>"), "the XMP identifies PDF/UA-1");
    assert!(accessible.contains("/DisplayDocTitle true"), "the viewer shows the title, not the file name");
    let plain = raw(&export(&d, &PdfOptions { compress: false, ..Default::default() }).unwrap());
    assert!(!plain.contains("pdfuaid"), "a plain PDF claims no conformance");
}

/// PDF/UA needs a title: the caller's fallback (the file name) stands in for a document that has
/// none, and without either nothing is written.
#[test]
fn pdfua_without_a_title_uses_the_fallback_or_refuses() {
    let d = Document::from_text("Untitled body.");
    let refused = export(&d, &ua());
    assert!(matches!(&refused, Err(PdfError::Conformance(m)) if m.contains("title")), "{refused:?}");
    let named = export(&d, &PdfOptions { fallback_title: Some("minutes-2026".into()), ..ua() }).unwrap();
    assert!(raw(&named).contains("minutes-2026"));
    // The document's own title wins over the fallback.
    let own = raw(&export(&titled("Body."), &PdfOptions { fallback_title: Some("minutes-2026".into()), ..ua() }).unwrap());
    assert!(own.contains("Report") && !own.contains("minutes-2026"));
}

/// A picture with no alt text can't be in an accessible PDF: the export refuses and says why.
#[test]
fn pdfua_refuses_a_picture_without_alt_text() {
    let picture = |alt: &str, d: &mut Document| {
        let img = image::RgbaImage::from_pixel(4, 4, image::Rgba([10, 20, 30, 255]));
        let bytes = wordcraft_geom::picture::encode_format(&image::DynamicImage::from(img), image::ImageFormat::Png).unwrap_or_default();
        let media = d.add_media(bytes, "png");
        let mut p = Paragraph::with_text("Figure: ", CharProps::default());
        let object = InlineObject::Image {
            media,
            w: 40.0,
            h: 40.0,
            alt: alt.into(),
            float: Default::default(),
            crop: [0.0; 4],
            fx: Default::default(),
            ole: None,
        };
        p.insert_object(8, object, &CharProps::default()).unwrap();
        d.body.push(para_block(p));
    };
    let mut bare = titled("Before.");
    picture("", &mut bare);
    let refused = export(&bare, &ua());
    assert!(matches!(&refused, Err(PdfError::Conformance(m)) if m.contains("alt text")), "{refused:?}");
    let mut described = titled("Before.");
    picture("A blue square", &mut described);
    assert!(export(&described, &ua()).is_ok());
    assert!(export(&bare, &PdfOptions::default()).is_ok(), "a plain PDF keeps exporting it");
}

/// A document without headings has no outline to offer; PDF/UA asks for one, so it gets an empty
/// one instead of a refusal.
#[test]
fn pdfua_exports_a_document_without_headings() {
    assert!(export(&titled("Just one paragraph."), &ua()).is_ok());
}

/// Links aren't tagged as Link elements yet, which PDF/UA requires: a document with one is
/// refused rather than written with a claim it doesn't meet. Without links it exports.
#[test]
fn pdfua_refuses_a_document_with_links() {
    let mut d = titled("Intro.");
    let p = Paragraph::with_text("Visit the site", CharProps { link: Some("https://example.org/".into()), ..Default::default() });
    d.body.push(para_block(p));
    let refused = export(&d, &ua());
    assert!(matches!(&refused, Err(PdfError::Conformance(m)) if m.contains("links")), "{refused:?}");
    assert!(export(&d, &PdfOptions { links: false, ..ua() }).is_ok(), "without link annotations it conforms");
}
