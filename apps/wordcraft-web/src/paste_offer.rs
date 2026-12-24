//! What a browser's paste event offers the clipboard beside its text, free of browser types so that it is tested natively.

use craft::platform::clipboard::{Flavor, HTML, RTF, TEXT};
use wordcraft_engine::cmd::paste::MAX_PASTE_BYTES;

/// The formats of a paste with text: its HTML and RTF, and the text they belong to, by which Paste knows them for the
/// paste event's (#4537). `None` for text alone, which eframe's own event carries.
pub(crate) fn formats(text: String, html: String, rtf: String) -> Option<Vec<Flavor>> {
    let usable = |t: &String| !t.trim().is_empty() && t.len() <= MAX_PASTE_BYTES;
    let mut flavors: Vec<Flavor> =
        [(HTML, html), (RTF, rtf)].into_iter().filter(|(_, t)| usable(t)).map(|(mime, t)| Flavor::new(mime, t.into_bytes())).collect();
    if text.is_empty() || flavors.is_empty() {
        return None;
    }
    flavors.push(Flavor::new(TEXT, text.into_bytes()));
    Some(flavors)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_paste_offers_its_formats_with_its_text() {
        let mimes = |text: &str, html: &str, rtf: &str| {
            formats(text.into(), html.into(), rtf.into()).map(|f| f.iter().map(|f| f.mime.to_string()).collect::<Vec<_>>())
        };
        let (html, rtf) = ("<b>Bold</b>", r"{\rtf1 \b Bold}");
        assert_eq!(mimes("Bold", html, rtf), Some(vec![HTML.into(), RTF.into(), TEXT.into()]));
        assert_eq!(mimes("Bold", html, ""), Some(vec![HTML.into(), TEXT.into()]));
        assert_eq!(mimes("Bold", " \n", ""), None, "text alone is eframe's");
        assert_eq!(mimes("", html, ""), None, "a copied picture is the picture listener's");
        let big = "x".repeat(MAX_PASTE_BYTES + 1);
        assert_eq!(mimes("Bold", &big, rtf), Some(vec![RTF.into(), TEXT.into()]), "a format too large to paste is left out");
    }
}
