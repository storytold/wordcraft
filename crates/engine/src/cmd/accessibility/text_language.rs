//! `textLanguage` tip: a paragraph whose words clearly don't match its proofing language, so a
//! screen reader would read it with the wrong voice and pronunciation (WCAG 3.1.2, Language of
//! Parts). Only whole paragraphs with one English, Spanish, French, German or Portuguese
//! proofing language are checked, by [`super::function_words`]. The tip names the paragraph's
//! proofing language, never a guess at the right one: related languages can look alike.
//!
//! Skipped, so the text checked is the text read and the language is the one set on it:
//! - a paragraph whose text runs have no language, a malformed or unsupported one, or more than
//!   one primary language (`en-US` and `en-GB` are both English);
//! - fields (their result is generated text), hyperlinks (addresses and link titles), hidden and
//!   no-proof text, tracked insertions and deletions (what is read depends on whether they're
//!   accepted), symbol fonts (their letters stand for other characters), right-to-left and
//!   complex-script runs (their language is the complex-script one), ruby and opaque objects
//!   (part of their text isn't in the paragraph);
//! - paragraphs in the Bibliography style or one based on it: entries keep titles in their own
//!   language;
//! - cells of a table whose table style sets a language (the conditional cell formatting isn't
//!   resolved here);
//! - paragraphs over [`MAX_TEXT_BYTES`] or [`MAX_RUNS`], and those with fewer letter runs than
//!   the check needs, before any formatting is resolved.
//!
//! Pictures, shapes, note references and bookmark, comment and content-control marks are read
//! as spaces. Headings and captions are checked like any paragraph; they are rarely long enough.

use std::borrow::Cow;

use serde_json::json;
use wordcraft_doc::para::{InlineObject, OBJ};
use wordcraft_doc::styles::TablePart;
use wordcraft_doc::{Paragraph, Path, Pos, StoryRef};

use super::Checker;
use super::function_words::{MIN_WORDS, other_language};

/// Longer paragraphs aren't checked (about 1,300 words), so one huge paragraph costs little.
const MAX_TEXT_BYTES: usize = 8 * 1024;
/// Paragraphs split into more formatting runs than this aren't checked.
const MAX_RUNS: usize = 256;
/// Most `textLanguage` tips in one report, so they can't crowd out the other findings.
pub(super) const MAX_TIPS: usize = 20;

/// The languages the check knows, by primary subtag.
fn language_name(primary: &str) -> Option<&'static str> {
    Some(match primary {
        "en" => "English",
        "es" => "Spanish",
        "fr" => "French",
        "de" => "German",
        "pt" => "Portuguese",
        _ => return None,
    })
}

/// The primary language subtag of a well-formed tag, lower case.
fn primary(tag: &str) -> Option<String> {
    let tag = wordcraft_proof::lang::normalize_tag(tag)?;
    let first = tag.split('-').next()?;
    first.chars().all(|c| c.is_ascii_alphabetic()).then(|| first.to_ascii_lowercase())
}

/// Letter runs in `text`, an upper bound on the words the detector counts; stops at `enough`.
fn letter_runs(text: &str, enough: usize) -> usize {
    let mut runs = 0;
    let mut in_word = false;
    for c in text.chars() {
        let letter = c.is_alphabetic();
        if letter && !in_word {
            runs += 1;
            if runs >= enough {
                return runs;
            }
        }
        in_word = letter;
    }
    runs
}

impl Checker<'_> {
    pub(super) fn text_language(&mut self, story: StoryRef, path: &Path, p: &Paragraph) {
        if self.language_tips >= MAX_TIPS || p.text.len() > MAX_TEXT_BYTES || p.runs.len() > MAX_RUNS {
            return;
        }
        if letter_runs(&p.text, MIN_WORDS) < MIN_WORDS {
            return;
        }
        let Some(primary) = self.paragraph_language(story, path, p) else { return };
        let Some(name) = language_name(&primary) else { return };
        let text = if p.text.contains(OBJ) { Cow::Owned(p.text.replace(OBJ, " ")) } else { Cow::Borrowed(p.text.as_str()) };
        if other_language(&text, &primary).is_none() {
            return;
        }
        self.language_tips += 1;
        let anchor = Pos::new(story, path.clone(), 0);
        let focus = Pos::new(story, path.clone(), p.text.len());
        self.push(json!({
            "kind": "tip", "rule": "textLanguage",
            "issue": format!("This paragraph may be in a different language from its proofing language ({name})"),
            "where": path.0, "pos": anchor, "select": {"anchor": anchor, "focus": focus},
            "fix": "Check the text, then set its language in Review › Language",
        }));
    }

    /// The one primary proofing language of every text run of `p`, or `None` when the paragraph
    /// isn't one the check reads (see the module docs).
    fn paragraph_language(&self, story: StoryRef, path: &Path, p: &Paragraph) -> Option<String> {
        let doc = self.doc;
        if p.objects.iter().any(|o| {
            matches!(
                o,
                InlineObject::Field { .. }
                    | InlineObject::FieldStart { .. }
                    | InlineObject::FieldEnd
                    | InlineObject::Ruby { .. }
                    | InlineObject::Opaque { .. }
            )
        }) {
            return None;
        }
        let style = p.props.style.as_deref();
        if style
            .is_some_and(|id| doc.styles.chain(id).into_iter().any(|s| s.id == "Bibliography" || s.name.trim().eq_ignore_ascii_case("Bibliography")))
        {
            return None;
        }
        if self.table_style_sets_language(story, path) {
            return None;
        }
        let mut language: Option<String> = None;
        for (range, props) in p.run_ranges() {
            let text = p.text.get(range)?;
            if text.chars().all(|c| c.is_whitespace() || c == OBJ) {
                continue;
            }
            if props.link.is_some() || props.ins.is_some() || props.del.is_some() || props.sym_font.is_some() {
                return None;
            }
            let rc = doc.styles.resolve_char(style, props);
            if rc.hidden || rc.no_proof || rc.rtl || rc.cs || wordcraft_doc::symbol_fonts::is_symbol_font(&rc.font) {
                return None;
            }
            let run = primary(rc.lang.as_deref()?)?;
            match &language {
                Some(l) if *l != run => return None,
                Some(_) => {}
                None => language = Some(run),
            }
        }
        language
    }

    /// Whether `path` is in a table (or a table in a table) whose style gives text a language.
    fn table_style_sets_language(&self, story: StoryRef, path: &Path) -> bool {
        let mut at = path.clone();
        while let Some((tp, _, _)) = at.cell() {
            let style = self.doc.table(story, &tp).and_then(|t| t.props.style.as_deref()).and_then(|id| self.doc.styles.table_style(id));
            if style.is_some_and(|st| {
                TablePart::ALL.iter().any(|&part| {
                    let chr = st.part(part).chr;
                    chr.lang.is_some() || chr.lang_bidi.is_some() || chr.lang_ea.is_some()
                })
            }) {
                return true;
            }
            at = tp;
        }
        false
    }
}

#[cfg(test)]
mod tests;
