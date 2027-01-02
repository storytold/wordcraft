//! What the paragraph closing a section does with a page break before it.

use crate::{DocLayout, Document, LayoutCache, LayoutOptions, Path, Placed, StoryRef, layout};
use wordcraft_doc::section::{SectionProps, SectionStart};

fn lay(doc: &Document) -> DocLayout {
    layout(doc, &mut LayoutCache::new(), &LayoutOptions::default())
}

/// `text`, its second paragraph, after a page break before, closing a section that one starting on
/// a new page follows.
fn doc(text: &str) -> Document {
    crate::test_fonts();
    let mut d = Document::from_text(text);
    let p = d.para_mut(StoryRef::Body, &Path::top(1)).unwrap();
    p.section = Some(Box::new(SectionProps::default()));
    p.props.page_break_before = Some(true);
    d.last_section.start = SectionStart::NextPage;
    d
}

/// The page body paragraph `block` starts on.
fn page(l: &DocLayout, block: u32) -> usize {
    let on = |p: &crate::Page| p.items.iter().any(|i| matches!(i, Placed::Lines { story: StoryRef::Body, path, l0: 0, .. } if path.0[..] == [block]));
    l.pages.iter().position(on).unwrap()
}

#[test]
fn an_empty_section_mark_with_a_page_break_before_makes_no_page() {
    let l = lay(&doc("One\n\nTwo"));
    assert_eq!((l.pages.len(), page(&l, 2)), (2, 1), "the next section starts on the second page");
    // With text it takes the page.
    assert_eq!(lay(&doc("One\nMore\nTwo")).pages.len(), 3);
}
