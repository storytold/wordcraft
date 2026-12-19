//! Nearby repeated words for an editing client: source positions, in document order.

use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;
use wordcraft_doc::{Document, Paragraph, Path, Pos, StoryRef};
use wordcraft_layout::para::{proof_runs, proof_text};
use wordcraft_proof::ProofLang;

use super::{CmdError, CmdResult, Session, Value, json, pos_json};

const MAX_DISTANCE: usize = 1_000;
const MAX_FINDINGS: usize = 500;
const MAX_PARAGRAPH_BYTES: usize = 100_000; // As in the spelling/grammar scan.
const MAX_SCAN_BYTES: usize = 8 * 1024 * 1024;
const MAX_WORD_BYTES: usize = 128;
const MAX_IGNORE_LANGUAGES: usize = 64;
const MAX_IGNORE_WORDS: usize = 256;

type IgnoreWords = BTreeMap<ProofLang, BTreeSet<String>>;

fn word_key(text: &str, lang: ProofLang) -> String {
    let tag = lang.tag();
    let lower = if crate::cmd::tools::is_turkic(Some(tag.as_ref())) {
        text.chars().map(|c| crate::cmd::tools::lower_char(c, true)).collect()
    } else {
        text.to_lowercase()
    };
    lower.replace('’', "'")
}

fn ignore_words(v: Option<&Value>) -> Result<IgnoreWords, CmdError> {
    let mut ignore = BTreeMap::new();
    for (lang, words) in [
        (
            ProofLang::En,
            "a an and are as at be been but by for from had has have he her him his i in is it its of on or our she that the their them they this to was we were will with you your",
        ),
        (ProofLang::It, "a al alla che con da dal della di e è gli ha i il in io la le lo ma mi nel non o per se si su un una"),
        (ProofLang::Pt, "a à ao as com da das de do dos e é ela ele em eu na nas no nos o os ou para pela pelo por que se sem um uma"),
    ] {
        let set: BTreeSet<String> = words.split_whitespace().map(str::to_string).collect();
        if lang == ProofLang::En {
            for other in [ProofLang::EnGb, ProofLang::EnAu, ProofLang::EnCa] {
                ignore.insert(other, set.clone());
            }
        }
        ignore.insert(lang, set);
    }
    let Some(v) = v else { return Ok(ignore) };
    let lists = v.as_object().ok_or_else(|| CmdError::Params("`ignore` must be an object of language tags and word lists".into()))?;
    if lists.len() > MAX_IGNORE_LANGUAGES {
        return Err(CmdError::Params(format!("`ignore` accepts at most {MAX_IGNORE_LANGUAGES} languages")));
    }
    let mut customized = BTreeSet::new();
    for (tag, words) in lists {
        let lang = ProofLang::from_tag(Some(tag));
        if tag.trim().is_empty() || tag.len() > 35 || lang == ProofLang::Other || !customized.insert(lang) {
            return Err(CmdError::Params(format!("invalid or repeated proofing language `{tag}`")));
        }
        let words = words.as_array().ok_or_else(|| CmdError::Params("each ignore list must be an array of words".into()))?;
        if words.len() > MAX_IGNORE_WORDS {
            return Err(CmdError::Params(format!("each ignore list accepts at most {MAX_IGNORE_WORDS} words")));
        }
        let mut set = BTreeSet::new();
        for value in words {
            let word = value
                .as_str()
                .filter(|w| !w.is_empty() && w.len() <= MAX_WORD_BYTES)
                .ok_or_else(|| CmdError::Params("each ignored word must be a nonempty string of at most 128 bytes".into()))?;
            if wordcraft_proof::words(word) != [(0, word.len())] || !word.chars().any(char::is_alphabetic) {
                return Err(CmdError::Params("each ignore entry must be one word".into()));
            }
            set.insert(word_key(word, lang));
        }
        ignore.insert(lang, set);
    }
    Ok(ignore)
}

struct Occurrence {
    index: usize,
    start: Pos,
    end: Pos,
}

struct Scan {
    distance: usize,
    ignore: IgnoreWords,
    last: BTreeMap<(ProofLang, String), Occurrence>,
    index: usize,
    bytes: usize,
    findings: Vec<Value>,
}

impl Scan {
    /// Return false when a scan limit is reached. The returned prefix is marked truncated.
    fn paragraph(&mut self, doc: &Document, para: &Paragraph, story: StoryRef, path: &Path, selected: Range<usize>) -> bool {
        if selected.is_empty() {
            return true;
        }
        self.bytes = self.bytes.saturating_add(para.len());
        if para.len() > MAX_PARAGRAPH_BYTES || self.bytes > MAX_SCAN_BYTES {
            return false;
        }
        let text = proof_text(para);
        let runs = proof_runs(doc, para, None);
        for (start, end) in wordcraft_proof::words(&text) {
            // A word partly selected at the boundary isn't a complete occurrence.
            if start < selected.start || end > selected.end {
                continue;
            }
            self.index += 1;
            // Discard old occurrences periodically. At most two windows of keys are stored,
            // even in a manuscript in which every word is different.
            if self.index.is_multiple_of(self.distance) {
                self.last.retain(|_, o| self.index - o.index <= self.distance);
            }
            let Some(word) = text.get(start..end).filter(|w| w.len() <= MAX_WORD_BYTES && w.chars().any(char::is_alphabetic)) else { continue };
            let first = runs.partition_point(|r| r.range.end <= start);
            let Some(run) = runs.get(first) else { continue };
            let lang = run.lang;
            if lang == ProofLang::Other || runs.iter().skip(first).take_while(|r| r.range.start < end).any(|r| r.skip || r.lang != lang) {
                continue;
            }
            let key = word_key(word, lang);
            if self.ignore.get(&lang).is_some_and(|set| set.contains(&key)) {
                continue;
            }
            let occurrence = Occurrence {
                index: self.index,
                start: Pos { story, path: path.clone(), off: start },
                end: Pos { story, path: path.clone(), off: end },
            };
            let key = (lang, key);
            if let Some(previous) = self.last.get(&key) {
                let distance = self.index - previous.index;
                if distance <= self.distance {
                    if self.findings.len() == MAX_FINDINGS {
                        return false;
                    }
                    self.findings.push(json!({
                        "text": word, "lang": lang.tag(), "distance": distance,
                        "start": pos_json(&occurrence.start), "end": pos_json(&occurrence.end),
                        "previousStart": pos_json(&previous.start), "previousEnd": pos_json(&previous.end),
                    }));
                }
            }
            self.last.insert(key, occurrence);
        }
        true
    }

    fn story(&mut self, doc: &Document, story: StoryRef, selection: Option<(&Pos, &Pos)>) -> bool {
        self.last.clear();
        self.index = 0;
        let paths = match selection {
            Some((a, b)) => doc.paths_between(a, b),
            None => doc.para_paths(story),
        };
        for path in paths {
            let Some(para) = doc.para(story, &path) else { continue };
            let start = selection.filter(|(a, _)| a.path == path).map_or(0, |(a, _)| a.off);
            let end = selection.filter(|(_, b)| b.path == path).map_or(para.len(), |(_, b)| b.off);
            if !self.paragraph(doc, para, story, &path, start..end) {
                return false;
            }
        }
        true
    }
}

/// Return the closest previous occurrence of each repeated word within the word window.
/// Stories are independent, and only complete words within a requested text selection count.
pub(super) fn find(s: &mut Session, v: &Value) -> CmdResult {
    if v.as_object().is_none_or(|o| o.keys().any(|k| !matches!(k.as_str(), "distance" | "selectionOnly" | "ignore"))) {
        return Err(CmdError::Params("expected repetition options: distance, selectionOnly, ignore".into()));
    }
    let distance = match v.get("distance") {
        None => 50,
        Some(v) => v
            .as_u64()
            .filter(|n| (1..=MAX_DISTANCE as u64).contains(n))
            .ok_or_else(|| CmdError::Params(format!("`distance` must be an integer from 1 to {MAX_DISTANCE}")))? as usize,
    };
    let selection_only = match v.get("selectionOnly") {
        None => false,
        Some(v) => v.as_bool().ok_or_else(|| CmdError::Params("`selectionOnly` must be a boolean".into()))?,
    };
    if selection_only && (s.column_segments().is_some() || crate::cmd::objects::object_selection(s).is_some()) {
        return Err(CmdError::Params("repetitions need a continuous text selection".into()));
    }
    let mut scan = Scan { distance, ignore: ignore_words(v.get("ignore"))?, last: BTreeMap::new(), index: 0, bytes: 0, findings: Vec::new() };
    let complete = if selection_only {
        let (a, b) = s.sel.ordered();
        scan.story(&s.doc, a.story, Some((&a, &b)))
    } else {
        s.doc.shown_stories().into_iter().all(|story| scan.story(&s.doc, story, None))
    };
    Ok(json!({"findings": scan.findings, "truncated": !complete}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn proximity_repetitions_report_exact_utf8_ranges_and_distance() {
        let mut s = Session::new(Document::from_text("Écho the grove\nécho THE grove echo"));
        let original = s.doc.clone();
        let original_selection = s.sel.clone();
        let depth = s.undo_depth();
        let report = s.run("review.repetitions", &json!({"distance": 3})).unwrap();
        assert_eq!(report["truncated"], false);
        let findings = report["findings"].as_array().unwrap();
        assert_eq!(findings.len(), 2);
        for (index, (word, start, end)) in [("écho", 0, 5), ("grove", 10, 15)].into_iter().enumerate() {
            assert_eq!(findings[index]["text"], word);
            assert_eq!(findings[index]["distance"], 3);
            assert_eq!(findings[index]["start"], pos_json(&Pos::body(1, start)));
            assert_eq!(findings[index]["end"], pos_json(&Pos::body(1, end)));
            assert_eq!(findings[index]["previousStart"], pos_json(&Pos::body(0, start)));
            assert_eq!(findings[index]["previousEnd"], pos_json(&Pos::body(0, end)));
        }
        assert_eq!(s.doc, original);
        assert_eq!(s.sel, original_selection);
        assert_eq!(s.undo_depth(), depth);
        assert_eq!(s.run("review.repetitions", &json!({"distance": 2})).unwrap()["findings"], json!([]));

        // A reversed selection excludes the first accented word and includes both groves.
        s.run("select.range", &json!({"anchor": pos_json(&Pos::body(1, 15)), "focus": pos_json(&Pos::body(0, 5))})).unwrap();
        let selected = s.run("review.repetitions", &json!({"selectionOnly": true})).unwrap();
        assert_eq!(selected["findings"].as_array().unwrap().len(), 1);
        assert_eq!(selected["findings"][0]["text"], "grove");
        // The default stop list is editable for the selected proofing language.
        let overridden = s.run("review.repetitions", &json!({"ignore": {"en-US": ["grove"]}})).unwrap();
        assert_eq!(overridden["findings"][0]["text"], "écho");
        assert_eq!(overridden["findings"][1]["text"], "THE");
        assert_eq!(overridden["findings"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn proximity_repetitions_respect_run_language_and_unchecked_or_deleted_text() {
        let mut s = Session::new(Document::from_text("looked looked looked looked looked"));
        let range = |a, b| json!({"anchor": pos_json(&Pos::body(0, a)), "focus": pos_json(&Pos::body(0, b))});
        s.run("select.range", &range(7, 13)).unwrap();
        s.run("review.language", &json!({"lang": "it-IT"})).unwrap();
        s.run("select.range", &range(14, 20)).unwrap();
        s.run("format.set", &json!({"props": {"noProof": true}})).unwrap();
        s.run("review.trackChanges", &json!({"value": true})).unwrap();
        s.run("select.range", &range(21, 27)).unwrap();
        s.run("text.delete", &json!({})).unwrap();
        let report = s.run("review.repetitions", &json!({})).unwrap();
        let findings = report["findings"].as_array().unwrap();
        assert_eq!(findings.len(), 1, "{report}");
        assert_eq!(findings[0]["start"], pos_json(&Pos::body(0, 28)));
        assert_eq!(findings[0]["previousStart"], pos_json(&Pos::body(0, 0)));
        assert_eq!(findings[0]["distance"], 3);
        assert_eq!(word_key("IŞIK", ProofLang::Tr), word_key("ışık", ProofLang::Tr));
    }

    #[test]
    fn proximity_repetitions_bound_results_and_reject_invalid_options() {
        let mut s = Session::new(Document::from_text(&"zebra ".repeat(MAX_FINDINGS + 2)));
        let report = s.run("review.repetitions", &json!({"distance": 1})).unwrap();
        assert_eq!(report["findings"].as_array().unwrap().len(), MAX_FINDINGS);
        assert_eq!(report["truncated"], true);
        let mut s = Session::new(Document::from_text(&"zebra ".repeat(MAX_FINDINGS + 1)));
        let report = s.run("review.repetitions", &json!({"distance": 1})).unwrap();
        assert_eq!(report["findings"].as_array().unwrap().len(), MAX_FINDINGS);
        assert_eq!(report["truncated"], false);
        let before = s.doc.clone();
        for options in [
            json!({"distance": 0}),
            json!({"distance": 1001}),
            json!({"distance": 1.5}),
            json!({"selectionOnly": "yes"}),
            json!({"ignore": {"en": ["two words"]}}),
            json!({"ignore": {"und": ["one"]}}),
            json!({"unknown": true}),
        ] {
            assert!(s.run("review.repetitions", &options).is_err(), "{options}");
            assert_eq!(s.doc, before);
        }
    }
}
