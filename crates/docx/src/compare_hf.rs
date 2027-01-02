//! The Compare header/footer flag record ([`CompareHfFlags`]) in a DOCX custom XML part, so
//! Reject All can still restore the flags after a save and reopen. Like the Fit One Page budget
//! (`fit.rs`), it is not a document property.

use craft_docx::DocxError;
use wordcraft_doc::CompareHfFlags;

/// The part this crate writes and reads back.
pub(crate) const PART: &str = "customxml/wordcraftcomparehf.xml";
/// Root element of the store.
const ROOT: &str = "wordcraftCompareHf";
/// Namespace of the store.
const NS: &str = "urn:wordcraft:compare-hf";
/// Marker attribute the parser keeps (namespace declarations are stripped from `El`).
const KIND: &str = "wordcraft-compare-hf-v1";

/// Serialize `flags` as the custom XML store.
pub(crate) fn write(flags: &CompareHfFlags) -> Result<Vec<u8>, DocxError> {
    let json = serde_json::to_string(flags).map_err(|e| DocxError::Xml(e.to_string()))?;
    let esc_json = craft_xml::esc(&json);
    Ok(format!(r#"<?xml version="1.0" encoding="UTF-8"?><{ROOT} xmlns="{NS}" kind="{KIND}"><compareHf>{}</compareHf></{ROOT}>"#, esc_json)
        .into_bytes())
}

/// Read the flags from a custom XML part's bytes, if it is ours.
pub(crate) fn read_from_bytes(bytes: &[u8]) -> Option<CompareHfFlags> {
    let root = craft_xml::parse(bytes).ok()?;
    if root.local() != ROOT || root.attr("kind") != Some(KIND) {
        return None;
    }
    let text = root.child_text("compareHf")?;
    serde_json::from_str(text.as_ref()).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use wordcraft_doc::{Block, Document, SectionProps};

    /// `title_page` of every section, in order.
    fn title_pages(d: &Document) -> Vec<bool> {
        d.sections().iter().map(|(_, s)| s.title_page).collect()
    }

    /// Three sections, all with a different first page.
    fn three_sections() -> Document {
        let mut d = Document::from_text("a\nb\nc");
        for b in d.body.iter_mut().take(2) {
            if let Block::Para(p) = std::sync::Arc::make_mut(b) {
                p.section = Some(Box::new(SectionProps { title_page: true, ..Default::default() }));
            }
        }
        d.last_section.title_page = true;
        d
    }

    #[test]
    fn reject_after_reopen_restores_the_flags() {
        let mut d = three_sections();
        d.section_mut(1).compare_title_page.0 = Some(false);
        d.last_section.compare_title_page.0 = Some(false);
        d.settings.even_odd_headers = true;
        // The stored list is stale on purpose: the section tags are what gets saved.
        d.compare_hf = Some(CompareHfFlags { even_odd: Some(false), ..Default::default() });
        let mut back = crate::read(&crate::write(&d).expect("write docx")).expect("read docx");
        assert_eq!(title_pages(&back), [true, true, true]);
        back.restore_compare_hf();
        assert_eq!(title_pages(&back), [true, false, false]);
        assert!(!back.settings.even_odd_headers);
        assert!(!crate::to_shared_model(&back).expect("convert").passthrough.contains_key(PART));
    }

    #[test]
    fn hostile_entries_are_dropped() {
        let mut d = three_sections();
        let title_page = vec![(Some(usize::MAX), false), (Some(2), false), (Some(0), false), (Some(0), true)];
        d.hydrate_compare_hf(CompareHfFlags { title_page, even_odd: None });
        assert_eq!(d.compare_hf.as_ref().map(|f| f.title_page.clone()), Some(vec![(Some(0), false)]));
        d.restore_compare_hf();
        assert_eq!(title_pages(&d), [false, true, true]);
    }
}
