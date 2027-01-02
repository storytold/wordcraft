//! Chapters for Navigation and automation. Inferred titles never change document styles.

use std::collections::{BTreeMap, HashMap};
use wordcraft_doc::{Document, Path, StoryRef, count_words};

/// A chapter, or a part above chapters (no word count). Levels are zero-based.
#[derive(serde::Serialize)]
pub struct Chapter {
    pub path: Path,
    pub title: String,
    pub level: u8,
    pub words: Option<usize>,
    pub inferred: bool,
}

struct Title {
    path: Path,
    text: String,
    before: usize,
    after: usize,
    size: u32,
    style: String,
    direct: bool,
}

/// Explicit top-level headings take priority. For a manuscript with no such
/// headings, require a repeated paragraph style used only for short titles.
pub fn chapter_outline(doc: &Document) -> Vec<Chapter> {
    let mut total = 0usize;
    let mut explicit = Vec::new();
    let mut candidates = Vec::new();
    let mut sizes = BTreeMap::<u32, usize>::new();
    let mut styles = HashMap::<String, Option<(u32, usize)>>::new();
    for path in doc.para_paths(StoryRef::Body) {
        let Some(p) = doc.para(StoryRef::Body, &path) else { continue };
        let text = p.final_text();
        let text = text.trim();
        let words = count_words(text);
        let before = total;
        total = total.saturating_add(words);
        if text.is_empty() || path.0.len() != 1 {
            continue;
        }
        let props = doc.styles.resolve_para(&p.props);
        if props.style.starts_with("TOC") {
            continue;
        }
        let title = |size, direct| Title { path, text: text.to_string(), before, after: total, size, style: props.style.clone(), direct };
        if props.outline_level == Some(0) {
            explicit.push(title(0, false));
            continue;
        }
        if !explicit.is_empty() || props.outline_level.is_some() {
            continue;
        }
        // Group sizes at the half-point precision used by the document format.
        let first = p.props_of_char(p.text.len() - p.text.trim_start().len());
        let size = (doc.styles.resolve_char(p.props.style.as_deref(), first).size * 2.0).round() as u32;
        let frequency = sizes.entry(size).or_default();
        *frequency = frequency.saturating_add(words);
        let short = (1..=16).contains(&words) && text.chars().take(101).count() <= 100 && !text.contains(['\n', '\r', '\u{b}']);
        if doc.styles.get(&props.style).is_some_and(|style| !style.builtin && !style.default) {
            let style = styles.entry(props.style.clone()).or_insert(Some((size, 0)));
            if let Some((old, n)) = style
                && short
                && *old == size
            {
                *n += 1;
            } else {
                *style = None;
            }
        }
        if short {
            candidates.push(title(size, first.size.is_some()));
        }
    }
    if !explicit.is_empty() {
        return rows(explicit, total, false, None);
    }
    // The size carrying the most words is a better body baseline than Normal
    // in manuscripts where the author has also styled the body.
    let Some((&body, _)) = sizes.iter().max_by_key(|(_, n)| *n) else { return Vec::new() };
    let mut recurring = BTreeMap::<u32, usize>::new();
    for (size, n) in styles.values().flatten() {
        if *size > body && *n >= 2 {
            *recurring.entry(*size).or_default() += n;
        }
    }
    let mut largest = recurring.iter().rev();
    let Some((&big, &n)) = largest.next() else { return Vec::new() };
    // Two tiers when the largest titles are less frequent than the next
    // tier. Smaller recurring lines such as scene locations stay in the text.
    let chapter = largest.next().filter(|(_, count)| **count > n).map_or(big, |(&size, _)| size);
    candidates.retain(|t| (t.size == chapter || t.size == big) && (t.direct || matches!(styles.get(&t.style), Some(Some((_, n))) if *n >= 2)));
    rows(candidates, total, true, (big > chapter).then_some(big))
}

/// Prefix counts include table text, omit tracked deletions and exclude the
/// title itself. A part ends the preceding chapter just as another chapter does.
fn rows(titles: Vec<Title>, total: usize, inferred: bool, part_size: Option<u32>) -> Vec<Chapter> {
    let mut end = total;
    let mut result = Vec::with_capacity(titles.len());
    for t in titles.into_iter().rev() {
        let part = part_size == Some(t.size);
        result.push(Chapter {
            title: t.text,
            path: t.path,
            level: u8::from(!part && part_size.is_some()),
            words: (!part).then_some(end.saturating_sub(t.after)),
            inferred,
        });
        end = t.before;
    }
    result.reverse();
    result
}

#[cfg(test)]
mod tests {
    use crate::Session;
    use serde_json::json;
    use std::sync::Arc;
    use wordcraft_doc::{CharProps, Document, Paragraph, Path, StoryRef, para_block, styles::Style};

    fn manuscript() -> Session {
        let mut doc = Document::new();
        for (id, size) in [("Part", 24.0), ("Chapter", 18.0), ("Scene", 14.0)] {
            let chr = CharProps { size: Some(size), ..Default::default() };
            Arc::make_mut(&mut doc.styles).upsert(Style { id: id.into(), name: id.into(), chr, ..Default::default() });
        }
        let line = |text, style| para_block(Paragraph::with_text(text, CharProps::default()).styled(style));
        doc.body = vec![
            para_block(Paragraph::with_text("Prologue", CharProps { size: Some(18.0), ..Default::default() })),
            line("First words", "Normal"),
            line("Summer", "Part"),
            line("Dawn", "Chapter"),
            line("At sea", "Scene"),
            line("The tide came in.", "Normal"),
            line("Noon", "Chapter"),
            line("In town", "Scene"),
            line("We walked back together.", "Normal"),
            line("Winter", "Part"),
            line("Dusk", "Chapter"),
            line("We reached the shore at last.", "Normal"),
        ];
        Session::new(doc)
    }

    #[test]
    fn chapter_outline_groups_recurring_titles_and_counts_up_to_the_next_title() {
        let mut s = manuscript();
        let before = s.sel.clone();
        let rows = s.run("document.chapters", &json!({})).unwrap();
        let rows = rows["chapters"].as_array().unwrap();
        let titles: Vec<_> = rows.iter().map(|r| r["title"].as_str().unwrap()).collect();
        assert_eq!(titles, ["Prologue", "Summer", "Dawn", "Noon", "Winter", "Dusk"]);
        assert_eq!(rows[0]["words"], wordcraft_doc::count_words("First words"));
        assert!(rows[1]["words"].is_null());
        assert!(rows[1]["level"].as_u64().unwrap() < rows[2]["level"].as_u64().unwrap());
        assert_eq!(rows[2]["words"], wordcraft_doc::count_words("At sea The tide came in."));
        assert_eq!(rows[5]["words"], wordcraft_doc::count_words("We reached the shore at last."));
        assert_eq!(s.sel, before);
        assert!(!s.can_undo());
    }

    #[test]
    fn chapter_outline_preserves_explicit_headings_and_ignores_styles_also_used_for_prose() {
        let mut s = manuscript();
        s.doc.para_mut(StoryRef::Body, &Path::top(3)).unwrap().props.style = Some("Heading1".into());
        let reply = s.run("document.chapters", &json!({})).unwrap();
        let rows = reply["chapters"].as_array().unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["title"], "Dawn");
        assert_eq!(rows[0]["inferred"], false);

        let mut s = manuscript();
        s.doc.body.truncate(1);
        let prose = "A paragraph of ordinary prose in the same style that goes on for much longer than a title.";
        for text in ["One", "Two", prose] {
            s.doc.body.push(para_block(Paragraph::with_text(text, CharProps::default()).styled("Chapter")));
        }
        s.doc.body.extend(Document::from_text(&prose.repeat(3)).body);
        assert_eq!(s.run("document.chapters", &json!({})).unwrap()["chapters"], json!([]));
    }
}
