//! What a browser's paste event offers the clipboard beside its text, free of browser types so that it is tested natively.

use std::cell::RefCell;
use std::rc::Rc;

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

/// The formats of the latest text paste the page has seen, until the next frame takes them. A frame delivers every text
/// event that arrived before it and the last one wins, while the clipboard takes one queued offer per frame: offers
/// queued for each event would outlive their events and meet a later paste (#4537). So the listener only replaces
/// this, and the frame offers it once, for the event it belongs to.
#[derive(Clone, Default)]
pub(crate) struct Pending(Rc<RefCell<Option<Vec<Flavor>>>>);

impl Pending {
    /// A text paste arrived: its formats, or none for text alone, replace those of an earlier paste not yet taken.
    pub(crate) fn pasted(&self, formats: Option<Vec<Flavor>>) {
        *self.0.borrow_mut() = formats;
    }

    /// The formats to offer for this frame's `events`: the latest paste's when the frame has a paste event, else none.
    /// What is not offered is dropped, so no offer waits for a later frame.
    pub(crate) fn take_for(&self, events: &[egui::Event]) -> Option<Vec<Flavor>> {
        let formats = self.0.borrow_mut().take();
        formats.filter(|_| events.iter().any(|e| matches!(e, egui::Event::Paste(_))))
    }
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

    #[test]
    fn pastes_of_one_frame_leave_one_offer_for_the_last() {
        let rich = |word: &str| formats(word.into(), format!("<b>{word}</b>"), String::new());
        let pending = Pending::default();
        let paste = [egui::Event::Paste("two".into())];
        let mimes = |f: Option<Vec<Flavor>>| f.map(|f| f.iter().map(|f| f.mime.to_string()).collect::<Vec<_>>());
        // Held Ctrl+V: two rich pastes before one frame offer once, for the last, and nothing is left for a later frame.
        pending.pasted(rich("one"));
        pending.pasted(rich("two"));
        let taken = pending.take_for(&paste).expect("the frame offers the last paste's formats");
        assert_eq!(taken.iter().find(|f| f.mime == TEXT).map(|f| f.data.clone()), Some(b"two".to_vec()));
        assert_eq!(mimes(pending.take_for(&paste)), None, "taken once");
        // A plain paste after a rich one replaces its offer.
        pending.pasted(rich("one"));
        pending.pasted(None);
        assert_eq!(mimes(pending.take_for(&paste)), None);
        // Formats whose paste event never reached the frame are dropped, not kept for the next paste.
        pending.pasted(rich("one"));
        assert_eq!(mimes(pending.take_for(&[egui::Event::Text("a".into())])), None);
        assert_eq!(mimes(pending.take_for(&paste)), None);
    }
}
