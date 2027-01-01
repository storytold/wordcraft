//! What a typed letter changes: results worked out from the whole document (its word count, its
//! headings) are kept with the text they came from, and only the paragraphs typed in are looked at
//! again. Anything but typing in top-level paragraphs works the result out from the start.

use std::collections::BTreeMap;
use std::sync::Arc;

use super::block::{Block, Blocks};
use super::parts::PartKind;
use super::text_walk::{count_words, notes_and_boxes};
use super::{Document, Numbering, Paragraph, styles::StyleSheet};

/// The text and the styles and lists of a document as they were. The blocks are shared, so taking
/// one copies pointers only, and a block that is the same pointer later is unchanged.
#[derive(Clone)]
pub struct Shown {
    body: Blocks,
    parts: BTreeMap<u32, (PartKind, Blocks)>,
    styles: Arc<StyleSheet>,
    numbering: Arc<Numbering>,
}

impl Shown {
    pub fn of(doc: &Document) -> Self {
        Self {
            body: doc.body.clone(),
            parts: doc.parts.iter().map(|(id, p)| (*id, (p.kind, p.blocks.clone()))).collect(),
            styles: Arc::clone(&doc.styles),
            numbering: Arc::clone(&doc.numbering),
        }
    }

    /// The paragraphs of `doc` whose text was edited since, as (before, now), when nothing else
    /// was: the same blocks, styles, lists, notes and text boxes, and in each edited paragraph the
    /// same paragraph formatting. `None` when something else may have changed.
    pub fn retyped<'a>(&'a self, doc: &'a Document) -> Option<Vec<(&'a Paragraph, &'a Paragraph)>> {
        let same = |a: &Blocks, b: &Blocks| a.len() == b.len() && a.iter().zip(b).all(|(x, y)| Arc::ptr_eq(x, y));
        if self.body.len() != doc.body.len()
            || !Arc::ptr_eq(&self.styles, &doc.styles)
            || !Arc::ptr_eq(&self.numbering, &doc.numbering)
            || self.parts.len() != doc.parts.len()
            || !self.parts.iter().zip(&doc.parts).all(|((i, (kind, blocks)), (j, p))| i == j && *kind == p.kind && same(blocks, &p.blocks))
        {
            return None;
        }
        let stories = |p: &Paragraph| p.objects.iter().flat_map(notes_and_boxes).collect::<Vec<_>>();
        let mut edited = Vec::new();
        for (a, b) in self.body.iter().zip(&doc.body).filter(|(a, b)| !Arc::ptr_eq(a, b)) {
            match (&**a, &**b) {
                (Block::Para(a), Block::Para(b)) if a.props == b.props && a.section == b.section && stories(a) == stories(b) => edited.push((a, b)),
                _ => return None,
            }
        }
        Some(edited)
    }
}

/// [`Document::word_count`] (or [`Document::word_count_including_notes`]) of a document being
/// typed in, counting again only the paragraphs edited since the last count.
#[derive(Clone, Default)]
pub struct WordCounter(Option<(Shown, bool, usize)>);

impl WordCounter {
    pub fn count(&mut self, doc: &Document, notes: bool) -> usize {
        let typed = self.0.as_ref().filter(|(_, n, _)| *n == notes).and_then(|(shown, _, words)| {
            // A paragraph's list label is counted too, but follows from its formatting: unchanged.
            shown.retyped(doc)?.into_iter().try_fold(*words, |words, (before, now)| {
                words.checked_sub(count_words(&before.plain_text()))?.checked_add(count_words(&now.plain_text()))
            })
        });
        let words = typed.unwrap_or_else(|| if notes { doc.word_count_including_notes() } else { doc.word_count() });
        self.0 = Some((Shown::of(doc), notes, words));
        words
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{CharProps, InlineObject, ListKind, para_block, props::NumRef};

    fn para(text: &str) -> Paragraph {
        Paragraph::with_text(text, CharProps::default())
    }

    fn sample() -> Document {
        let mut doc = Document::new();
        let num = Arc::make_mut(&mut doc.numbering).add_list(ListKind::Legal);
        doc.body = (0..40)
            .map(|i| {
                let mut p = para("one two\u{2014}three 4 cuv\u{e2}nt");
                if i % 3 == 0 {
                    p.props.numbering = Some(NumRef { num, level: 0 });
                }
                para_block(p)
            })
            .collect();
        doc
    }

    fn edit(doc: &mut Document, i: usize, f: impl FnOnce(&mut Paragraph)) {
        let Block::Para(p) = Arc::make_mut(&mut doc.body[i]) else { panic!("a paragraph") };
        f(p);
    }

    #[test]
    fn typing_counts_only_the_edited_paragraphs_and_agrees_with_a_full_count() {
        let mut doc = sample();
        let mut counter = WordCounter::default();
        assert_eq!(counter.count(&doc, true), doc.word_count_including_notes());
        for (i, text) in [(0, "a"), (3, ""), (3, "many more words here"), (39, "\u{4e00}\u{4e01} x"), (7, "  ")] {
            let before = Shown::of(&doc);
            edit(&mut doc, i, |p| p.text = para(text).text);
            edit(&mut doc, i, |p| p.runs = para(text).runs);
            assert_eq!(before.retyped(&doc).map(|v| v.len()), Some(1));
            assert_eq!(counter.count(&doc, true), doc.word_count_including_notes(), "{text:?} in {i}");
        }
        assert_eq!(counter.count(&doc, false), doc.word_count());
    }

    #[test]
    fn any_other_change_is_counted_from_the_start() {
        let base = sample();
        let changes: [fn(&mut Document); 6] = [
            |d| edit(d, 0, |p| p.props.numbering = None),
            |d| edit(d, 1, |p| p.props.style = Some("Heading1".into())),
            |d| d.body.insert(2, para_block(para("a new paragraph"))),
            |d| drop(d.body.remove(0)),
            |d| Arc::make_mut(&mut d.numbering).abstracts.clear(),
            |d| {
                let id = d.add_part(PartKind::Footnote, vec![para_block(para("words in a note"))]);
                edit(d, 4, |p| {
                    p.insert_object(
                        0,
                        InlineObject::NoteRef { kind: crate::para::NoteKind::Footnote, id, custom: String::new() },
                        &CharProps::default(),
                    )
                    .unwrap()
                });
            },
        ];
        for (n, change) in changes.into_iter().enumerate() {
            let (mut doc, mut counter) = (base.clone(), WordCounter::default());
            counter.count(&doc, true);
            let before = Shown::of(&doc);
            change(&mut doc);
            assert!(before.retyped(&doc).is_none(), "change {n}");
            assert_eq!(counter.count(&doc, true), doc.word_count_including_notes(), "change {n}");
        }
    }
}
