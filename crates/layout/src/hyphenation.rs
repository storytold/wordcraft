//! Document-level letter counts. DOCX has no native settings for them, so non-default
//! counts travel as custom document properties. Read them once per layout pass.

use wordcraft_doc::Document;
use wordcraft_proof::hyphen::Limits;

pub const MIN_WORD: &str = "WordCraft.Hyphenation.MinWordLength";
pub const MIN_BEFORE: &str = "WordCraft.Hyphenation.MinBefore";
pub const MIN_AFTER: &str = "WordCraft.Hyphenation.MinAfter";

pub fn limits(doc: &Document) -> Limits {
    let count = |key, min, fallback| doc.custom_prop(key).and_then(|v| v.parse().ok()).filter(|n| (min..=99).contains(n)).unwrap_or(fallback);
    let base = Limits::default();
    Limits {
        min_word: count(MIN_WORD, 2, base.min_word),
        after_first: count(MIN_BEFORE, 1, base.after_first),
        before_last: count(MIN_AFTER, 1, base.before_last),
        ..base
    }
}
