//! What a copy puts on the browser's clipboard, free of browser types so that it is tested natively.

use craft::platform::clipboard::{ClipboardError, Flavor, HTML, TEXT};

/// A copy as the browser takes it: its text, and its HTML when it has formatting to carry (#4536).
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Copy {
    /// The place of the text among the copied flavours: the one the clipboard later knows the copy by.
    pub index: usize,
    pub text: String,
    pub html: Option<String>,
}

/// The text and HTML of `flavors`. Browsers take no RTF or MathML from a page, so those are left out.
pub(crate) fn browser_copy(flavors: &[Flavor]) -> Result<Copy, ClipboardError> {
    let string = |f: &Flavor| String::from_utf8_lossy(&f.data).into_owned();
    let (index, text) = flavors.iter().enumerate().find(|(_, f)| f.mime == TEXT).ok_or(ClipboardError::NoFormat)?;
    let html = flavors.iter().find(|f| f.mime == HTML).map(string).filter(|html| !html.trim().is_empty());
    Ok(Copy { index, text: string(text), html })
}

/// The copies on their way to the browser's clipboard. Its writes end later and share one buffer, so two at a time lose
/// formats: a Cut, which the app puts on the clipboard twice, left only its HTML there.
#[derive(Default)]
pub(crate) struct Writes {
    current: Option<Copy>,
    next: Option<Copy>,
}

impl Writes {
    /// Whether to write `copy` now. If not, a write is under way: `copy` is what it writes, or waits for its end in
    /// place of an older one.
    pub(crate) fn start(&mut self, copy: &Copy) -> bool {
        if let Some(current) = &self.current {
            self.next = (current != copy).then(|| copy.clone());
            return false;
        }
        self.current = Some(copy.clone());
        true
    }

    /// The write under way has ended: the copy to write now, if one waits.
    pub(crate) fn ended(&mut self) -> Option<Copy> {
        self.current = self.next.take();
        self.current.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use craft::platform::clipboard::RTF;

    fn flavor(mime: &str, data: &str) -> Flavor {
        Flavor::new(mime.to_owned(), data.as_bytes().to_vec())
    }

    #[test]
    fn a_copy_keeps_its_html_beside_the_text() {
        let (text, html, rtf) = (flavor(TEXT, "Bold"), flavor(HTML, "<b>Bold</b>"), flavor(RTF, r"{\rtf1 \b Bold}"));
        let copy = |index, html: Option<&str>| Ok(Copy { index, text: "Bold".into(), html: html.map(Into::into) });
        assert_eq!(browser_copy(&[text.clone(), html.clone(), rtf.clone()]), copy(0, Some("<b>Bold</b>")));
        assert_eq!(browser_copy(&[html.clone(), text.clone()]), copy(1, Some("<b>Bold</b>")), "the index is the text's");
        assert_eq!(browser_copy(&[text.clone(), rtf]), copy(0, None));
        assert_eq!(browser_copy(&[text, flavor(HTML, " \n")]), copy(0, None), "blank HTML is no formatting");
        assert_eq!(browser_copy(&[html]), Err(ClipboardError::NoFormat), "a copy without text is refused, as before");
    }

    #[test]
    fn one_write_at_a_time_and_the_latest_copy_last() {
        let copy = |text: &str| Copy { index: 0, text: text.into(), html: None };
        let mut writes = Writes::default();
        assert!(writes.start(&copy("a")));
        assert!(!writes.start(&copy("a")), "a Cut's second write is the one under way");
        assert_eq!(writes.ended(), None);
        assert!(writes.start(&copy("a")), "the same copy again, later");
        assert!(!writes.start(&copy("b")));
        assert!(!writes.start(&copy("c")));
        assert!(!writes.start(&copy("c")));
        assert_eq!(writes.ended(), Some(copy("c")), "only the latest waits");
        assert!(!writes.start(&copy("b")));
        assert!(!writes.start(&copy("c")), "copied again while it is written");
        assert_eq!(writes.ended(), None);
    }
}
