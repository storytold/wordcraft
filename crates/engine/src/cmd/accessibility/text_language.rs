//! `textLanguage` tip: a paragraph whose words clearly don't match its proofing language, so a
//! screen reader that switches voices by language, and proofing, would treat it as the wrong
//! language (WCAG 3.1.2, Language of Parts). Only whole paragraphs with one English, Spanish,
//! French, German or Portuguese proofing language are checked, by [`super::function_words`]. The
//! tip names the paragraph's current proofing language and never suggests another: related
//! languages can look alike.
//!
//! Skipped, so the text checked is the text read and the language is the one set on it:
//! - a paragraph whose text runs (any run with something other than spaces and objects, so
//!   punctuation and digits too) have no language, a tag not shaped like a language tag
//!   ([`primary`]), one the check doesn't know, or more than one primary language (`en-US` and
//!   `en-GB` are both English);
//! - fields (their result is generated text), in the paragraph or around it (a range field's
//!   result can span paragraphs), hyperlinks (addresses and link titles), hidden and no-proof
//!   text, tracked insertions, deletions and formatting changes (what is read, and its language,
//!   depend on whether they're accepted), right-to-left and complex-script runs (their language
//!   is the complex-script one): on any run, spaces included, since a hidden or deleted space
//!   joins two words;
//! - tracked changes to the paragraph mark (accepting them joins or splits paragraphs), to the
//!   paragraph's formatting or to its table's (either may change the style, so the language);
//! - symbol fonts (their letters stand for other characters), on runs other than spaces and
//!   objects;
//! - ruby and opaque objects (part of their text isn't in the paragraph);
//! - paragraphs in the Bibliography style or one based on it, by id or name: entries keep titles
//!   in their own language;
//! - paragraphs over [`MAX_TEXT_BYTES`] or [`MAX_RUNS`], and those with fewer words than the
//!   check needs, before any formatting is resolved.
//!
//! In a table, the style of the innermost table counts, below the paragraph's styles and direct
//! formatting, as in layout and proofing; an enclosing table's style gives a nested table's text
//! nothing. Its conditional parts (first row, bands…) aren't matched to the cell, so each is
//! tried (see [`Checker::table_layers`]): the paragraph is checked only when, with every part,
//! its runs are readable and resolve to the same language. A part skips the paragraph only when
//! it changes that outcome: a part's French over Spanish text in direct formatting changes
//! nothing; a part's French under the paragraph's default does.
//!
//! The language of a run with only spaces and objects isn't read, so a missing, unsupported or
//! other language there doesn't make a paragraph mixed: no word has that language, and editing
//! often leaves stray tags on spaces. Hidden, no-proof, tracked or linked spaces still count. Pictures, shapes, note
//! references and bookmark, comment and content-control marks separate words like spaces.
//! Headings and captions are checked like any paragraph; they are rarely long enough.
//!
//! Tips are added after every other finding, so they only fill room the report has left.

use serde_json::json;
use std::rc::Rc;

use wordcraft_doc::para::{InlineObject, OBJ};
use wordcraft_doc::styles::TablePart;
use wordcraft_doc::{CharProps, Paragraph, Path, Pos, StoryRef};

use super::function_words::{MIN_WORDS, in_word, other_language};
use super::{Checker, MAX_ISSUES};

/// Longer paragraphs (in stored UTF-8 bytes, about 1,300 words) aren't checked, so one huge
/// paragraph costs little.
const MAX_TEXT_BYTES: usize = 8 * 1024;
/// Paragraphs split into more formatting runs than this aren't checked.
const MAX_RUNS: usize = 256;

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

/// The primary language subtag, lower case, of a well-formed BCP 47 language tag (RFC 5646
/// §2.1: language, then optional extended language, script, region, variants, extensions and
/// private use, each in its place). Not checked against the subtag registry. `_` separates like
/// `-`.
fn primary(tag: &str) -> Option<String> {
    let tag = wordcraft_proof::lang::normalize_tag(tag)?;
    let mut parts = tag.split('-').peekable();
    let language = parts.next()?;
    if !(2..=8).contains(&language.len()) || !language.bytes().all(|b| b.is_ascii_alphabetic()) {
        return None;
    }
    let alpha = |p: &str| p.bytes().all(|b| b.is_ascii_alphabetic());
    let digits = |p: &str| p.bytes().all(|b| b.is_ascii_digit());
    // Extended languages, then script, region and variants, in that order.
    let mut extlangs = 0;
    while language.len() <= 3 && extlangs < 3 && parts.peek().is_some_and(|p| p.len() == 3 && alpha(p)) {
        parts.next();
        extlangs += 1;
    }
    if parts.peek().is_some_and(|p| p.len() == 4 && alpha(p)) {
        parts.next();
    }
    if parts.peek().is_some_and(|p| (p.len() == 2 && alpha(p)) || (p.len() == 3 && digits(p))) {
        parts.next();
    }
    while parts.peek().is_some_and(|p| p.len() >= 5 || (p.len() == 4 && p.as_bytes()[0].is_ascii_digit())) {
        parts.next();
    }
    // Extensions and private use: a singleton, then at least one subtag (2–8 characters after
    // an extension's singleton, 1–8 after `x`).
    while let Some(singleton) = parts.next() {
        if singleton.len() != 1 {
            return None;
        }
        let min = if singleton == "x" { 1 } else { 2 };
        let mut any = false;
        while parts.peek().is_some_and(|p| p.len() >= min && (singleton == "x" || p.len() > 1)) {
            parts.next();
            any = true;
        }
        if !any {
            return None;
        }
    }
    Some(language.to_ascii_lowercase())
}

/// Words in `text` (letters, with any combining accents), an upper bound on the words the
/// detector counts; stops at `enough`.
fn letter_runs(text: &str, enough: usize) -> usize {
    let mut runs = 0;
    let mut in_run = false;
    for c in text.chars() {
        let starts = c.is_alphabetic() && !in_run;
        in_run = if in_run { in_word(c) } else { c.is_alphabetic() };
        if starts {
            runs += 1;
            if runs >= enough {
                return runs;
            }
        }
    }
    runs
}

/// Of character formatting `c`, only what decides whether the check reads a run: its language,
/// the [`unreadable`] flags and its font (a symbol font). Colours and the like are dropped, so
/// table style parts that differ only in those count once.
fn eligibility(c: &CharProps) -> CharProps {
    CharProps { lang: c.lang.clone(), hidden: c.hidden, no_proof: c.no_proof, rtl: c.rtl, cs: c.cs, font: c.font.clone(), ..CharProps::default() }
}

/// The range fields across paragraphs of one story ([`Checker::in_field_result`]): their start and
/// end paragraphs in document order of starts, the next one not yet passed, and the furthest end
/// of those passed.
pub(super) struct FieldCover {
    story: StoryRef,
    ranges: Vec<(Path, Path)>,
    next: usize,
    end: Option<Path>,
}

/// Character formatting that makes a run's text not the text read, or not proofed as tagged.
fn unreadable(c: &wordcraft_doc::resolve::ResolvedChar) -> bool {
    c.hidden || c.no_proof || c.rtl || c.cs
}

impl Checker<'_> {
    pub(super) fn text_language(&mut self, story: StoryRef, path: &Path, p: &Paragraph) {
        // More tips than the report can hold are never shown.
        if self.language.len() >= MAX_ISSUES || p.text.len() > MAX_TEXT_BYTES || p.runs.len() > MAX_RUNS {
            return;
        }
        if letter_runs(&p.text, MIN_WORDS) < MIN_WORDS || self.in_field_result(story, path) {
            return;
        }
        let layers = self.cell_layers(story, path);
        let Some(primary) = self.paragraph_language(&layers, p) else { return };
        let Some(name) = language_name(&primary) else { return };
        if other_language(&p.text, &primary).is_none() {
            return;
        }
        let anchor = Pos::new(story, path.clone(), 0);
        let focus = Pos::new(story, path.clone(), p.text.len());
        self.language.push(json!({
            "kind": "tip", "rule": "textLanguage",
            "issue": format!("This paragraph may be in a different language from its proofing language ({name})"),
            "where": path.0, "pos": anchor, "select": {"anchor": anchor, "focus": focus},
            "fix": "Check this text in Review › Language and change its proofing language if needed",
        }));
    }

    /// Add the `textLanguage` tips after every other finding.
    pub(super) fn language_tips(&mut self) {
        for tip in std::mem::take(&mut self.language) {
            self.push(tip);
        }
    }

    /// The one primary proofing language of every text run of `p`, or `None` when the paragraph
    /// isn't one the check reads (see the module docs).
    fn paragraph_language(&self, layers: &[Option<CharProps>], p: &Paragraph) -> Option<String> {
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
        if layers.is_empty() || p.mark.ins.is_some() || p.mark.del.is_some() || p.props.fmt_change.is_some() {
            return None;
        }
        let style = p.props.style.as_deref();
        if style
            .is_some_and(|id| doc.styles.chain(id).into_iter().any(|s| s.id == "Bibliography" || s.name.trim().eq_ignore_ascii_case("Bibliography")))
        {
            return None;
        }
        let mut language: Option<String> = None;
        for (range, props) in p.run_ranges() {
            let text = p.text.get(range)?;
            if props.link.is_some() || props.ins.is_some() || props.del.is_some() || props.fmt_change.is_some() {
                return None;
            }
            let words = !text.chars().all(|c| c.is_whitespace() || c == OBJ);
            if words && props.sym_font.is_some() {
                return None;
            }
            for layer in layers {
                let rc = doc.styles.resolve_char_in(style, layer.as_ref(), props);
                if unreadable(&rc) {
                    return None;
                }
                if !words {
                    continue;
                }
                if wordcraft_doc::symbol_fonts::is_symbol_font(&rc.font) {
                    return None;
                }
                let run = primary(rc.lang.as_deref()?)?;
                match &language {
                    Some(l) if *l != run => return None,
                    Some(_) => {}
                    None => language = Some(run),
                }
            }
        }
        language
    }

    /// Whether the paragraph at `path` is inside the result of a range field that starts and ends
    /// in other paragraphs. Paragraphs of a story come in document order, which is the order of
    /// their paths, so one pass over the story's fields serves all of them.
    fn in_field_result(&mut self, story: StoryRef, path: &Path) -> bool {
        if self.field_cover.as_ref().is_none_or(|c| c.story != story) {
            let ranges =
                self.doc.field_ranges(story).into_iter().filter(|f| f.start.path != f.end.path).map(|f| (f.start.path, f.end.path)).collect();
            self.field_cover = Some(FieldCover { story, ranges, next: 0, end: None });
        }
        let Some(c) = self.field_cover.as_mut() else { return false };
        while let Some((start, end)) = c.ranges.get(c.next)
            && start < path
        {
            if c.end.as_ref().is_none_or(|e| e < end) {
                c.end = Some(end.clone());
            }
            c.next += 1;
        }
        c.end.as_ref().is_some_and(|e| path < e)
    }

    /// [`Self::table_layers`] for the paragraph at `path`, kept for the rest of its table.
    fn cell_layers(&mut self, story: StoryRef, path: &Path) -> Rc<[Option<CharProps>]> {
        let table = path.cell().map(|(tp, _, _)| tp);
        if let Some((s, t, layers)) = &self.layer_cache
            && *s == story
            && *t == table
        {
            return Rc::clone(layers);
        }
        let layers: Rc<[Option<CharProps>]> = self.table_layers(story, table.as_ref()).into();
        self.layer_cache = Some((story, table, Rc::clone(&layers)));
        layers
    }

    /// The table style text formatting the paragraphs of `table` (its innermost table, if any)
    /// may have, as far as the check reads it ([`eligibility`]): `[None]` outside a styled table;
    /// in one, the whole table's formatting and that with each conditional part over it, without
    /// repeats. None at all when a tracked change to the table's properties leaves its style
    /// unknown.
    fn table_layers(&self, story: StoryRef, table: Option<&Path>) -> Vec<Option<CharProps>> {
        let table = table.and_then(|tp| self.doc.table(story, tp));
        if table.is_some_and(|t| t.props.fmt_change.is_some()) {
            return Vec::new();
        }
        let style = table.and_then(|t| t.props.style.as_deref()).and_then(|id| self.doc.styles.table_style(id));
        let Some(st) = style else { return vec![None] };
        let whole = eligibility(&st.part(TablePart::WholeTable).chr);
        let mut layers = vec![Some(whole.clone())];
        for part in TablePart::ALL.into_iter().filter(|&p| p != TablePart::WholeTable) {
            let own = eligibility(&st.part(part).chr);
            if own == CharProps::default() {
                continue;
            }
            let mut chr = whole.clone();
            chr.overlay(&own);
            let layer = Some(chr);
            if !layers.contains(&layer) {
                layers.push(layer);
            }
        }
        layers
    }
}

#[cfg(test)]
mod tests;
