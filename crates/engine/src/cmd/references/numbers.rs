//! Numbered REF results, adapted from @Alyosha-dot-shop's patch in #4533.

use super::{Counters, NumFormat, Path, StoryRef};

/// What a numbered body paragraph shows: the counter value of each level down to its own, the
/// label each of those levels shows at that point (`["14.", "(a)"]` for 14(a)), and the levels
/// each label's template shows (`"%1.%2"` shows levels 0 and 1).
#[derive(Clone, Debug, Default)]
pub(super) struct ParaNumber {
    /// Relative context is shared only within the same numbering instance.
    list: u32,
    values: Vec<u32>,
    /// Whether each level has counted a paragraph yet: a level the list never used (an `(a)` item
    /// with no clause above it in its list) shows no number in a reference.
    started: Vec<bool>,
    labels: Vec<Option<String>>,
    shows: Vec<Vec<usize>>,
    /// For the label at the same index, the formatted value of each level that label's template
    /// shows, as that label renders it (legal numbering follows that level's own definition):
    /// what `\t` suppression searches the label for.
    label_numbers: Vec<Vec<(usize, String)>>,
    /// Whether the level at the same index has a number of its own: not a `"none"` or bullet
    /// level, and defined. A label part with none that shows no number suppresses to nothing.
    has_number: Vec<bool>,
}

/// Whether the body paragraph at `path` sits in a table cell merged into the one above
/// (`w:vMerge` continue), at any nesting depth. The layout shows nothing of such a cell, so its
/// paragraphs take no list number.
fn in_merged_cell(doc: &wordcraft_doc::Document, path: &Path) -> bool {
    let p = &path.0;
    let mut j = 0usize;
    // [table, row, cell, block, row, cell, block, …]: a table at p[..=j], its row and cell next.
    while j.saturating_add(3) < p.len() {
        let (Some(tp), Some(&r), Some(&c)) = (p.get(..=j), p.get(j + 1), p.get(j + 2)) else { return false };
        let merged = doc
            .table(StoryRef::Body, &Path(tp.to_vec()))
            .and_then(|t| t.rows.get(r as usize))
            .and_then(|row| row.cells.get(c as usize))
            .is_some_and(|cell| cell.props.vmerge == wordcraft_doc::props::VMerge::Continue);
        if merged {
            return true;
        }
        j = j.saturating_add(3);
    }
    false
}

/// Every numbered body paragraph's number, by path, walking the lists in document order as the
/// layout does (cells merged into the one above count nothing). Bullets have no number.
pub(super) fn para_numbers(doc: &wordcraft_doc::Document) -> std::collections::HashMap<Path, ParaNumber> {
    let indexing = wordcraft_doc::numbering::NumberingIndex::new(&doc.numbering);
    let mut counters = Counters::default();
    let mut out = std::collections::HashMap::new();
    // The paragraph before ended a section: the lists that start over there do (#7382).
    let mut section_ended = false;
    for path in doc.para_paths(StoryRef::Body) {
        if std::mem::take(&mut section_ended) {
            counters.section_break(&doc.numbering);
        }
        let Some(p) = doc.para(StoryRef::Body, &path) else { continue };
        section_ended = p.section.is_some();
        if in_merged_cell(doc, &path) {
            continue;
        }
        let Some(n) = p.props.numbering.or_else(|| doc.styles.resolve_para(&p.props).numbering).filter(|n| n.num != 0) else { continue };
        let Some((_, def)) = counters.next_label(&doc.numbering, n.num, n.level) else { continue };
        if def.format == NumFormat::Bullet {
            continue;
        }
        let level = usize::from(n.level.min(8));
        let values = counters.values(&doc.numbering, n.num).unwrap_or_default();
        let started = counters.started(&doc.numbering, n.num).unwrap_or_default();
        let counted = counters.counted_values_indexed(&indexing, n.num);
        let mut num = ParaNumber { list: n.num, ..Default::default() };
        for k in 0..=level {
            num.values.push(values.get(k).copied().unwrap_or(0));
            num.started.push(started.get(k).copied().unwrap_or(false));
            let def = doc.numbering.level(n.num, k as u8);
            num.has_number.push(def.is_some_and(|d| !matches!(d.format, NumFormat::None | NumFormat::Bullet)));
            let label = counters.current_label(&doc.numbering, n.num, k as u8);
            let shows = counters.current_template_levels(&doc.numbering, n.num, k as u8);
            // The formatted value of each level this label shows, as this label renders it: legal
            // numbering (`2.1` for a letter level) follows this level's definition, as in the doc
            // counter's label rendering and layout's STYLEREF index. The effective format is
            // computed exactly as that rendering does — `none` and `decimalZero` keep their
            // format, any other level (a bullet level included) shows decimal under a legal
            // label — and only a `none`/bullet result is excluded, so a bullet placeholder a
            // legal label renders as a digit stays searchable.
            let legal = def.is_some_and(|d| d.legal);
            let label_numbers = shows
                .iter()
                .filter_map(|&j| {
                    let lv = doc.numbering.level(n.num, j as u8)?;
                    let fmt = match lv.format {
                        f @ (NumFormat::DecimalZero | NumFormat::None) => f,
                        _ if legal => NumFormat::Decimal,
                        f => f,
                    };
                    if matches!(fmt, NumFormat::None | NumFormat::Bullet) {
                        return None;
                    }
                    let value = counted.get(j).copied().flatten().unwrap_or(lv.start);
                    Some((j, fmt.format(value)))
                })
                .collect();
            num.labels.push(label);
            num.shows.push(shows);
            num.label_numbers.push(label_numbers);
        }
        out.insert(path, num);
    }
    out
}

/// A paragraph number as a cross-reference shows it: without the trailing period ("14." → "14"),
/// keeping a closing bracket ("(a)").
fn ref_part(label: &str) -> &str {
    label.trim().trim_end_matches('.').trim_end()
}

/// `\t` on one label part: the label without the text around its numbers, with the semantics of
/// layout's STYLEREF suppression (`wordcraft_layout::styleref::suppress`): each part keeps the
/// spans holding a shown level's formatted value, with the delimiters around them (`Chapter 2.`
/// → `2`, `(iv)` stays). A complete formatted value is matched against the whole label first
/// ([`whole_spans`]), because a value can itself hold spaces (`one hundred one` in cardinal
/// text), which per-word matching could never find; the per-word matching is the fallback when
/// no complete value matches. A part whose level has no number of its own (`none`) and shows
/// none is left with nothing; any other part that shows none recognisably keeps its whole label.
/// The span logic is replicated here, against the per-part formatted values captured in
/// [`para_numbers`], because a REF suppresses several label parts, each in its own template and
/// legal context, where STYLEREF suppresses one paragraph's label in its own.
fn suppressed_part(t: &ParaNumber, k: usize, label: &str) -> String {
    let numbers = t.label_numbers.get(k).map(Vec::as_slice).unwrap_or(&[]);
    let whole: Vec<&str> = whole_spans(label, numbers).into_iter().filter_map(|(a, b)| label.get(a..b)).collect();
    let kept: Vec<&str> = if whole.is_empty() { label.split_whitespace().filter_map(|w| number_span(w, numbers)).collect() } else { whole };
    let none = !t.has_number.get(k).copied().unwrap_or(false);
    let s = match kept.is_empty() {
        true if none => String::new(),
        true => label.trim().to_string(),
        false => kept.join(" "),
    };
    s.trim_end_matches('.').trim_end().to_string()
}

/// The spans of `label` holding a complete formatted value, delimiters around each included
/// (`(3)`, `1.1`, `2.`, `(one hundred one)`): values are tried longest first, so a shorter
/// value inside a longer one's span does not also count, and an occurrence is rejected at an
/// edge where the value starts (or ends) with a letter touching another letter, as in
/// [`number_span`]. Delimiter expansion stops at whitespace, so a span never swallows the
/// separator before the next word. Adjacent or overlapping spans merge (`1` and `2` in `1.2`
/// → `1.2`).
fn whole_spans(label: &str, numbers: &[(usize, String)]) -> Vec<(usize, usize)> {
    let alpha = |c: Option<char>| c.is_some_and(char::is_alphabetic);
    let delimiter = |c: char| !c.is_alphanumeric() && !c.is_whitespace();
    let mut values: Vec<&str> = numbers.iter().map(|(_, v)| v.as_str()).filter(|v| !v.is_empty()).collect();
    values.sort_by_key(|a| std::cmp::Reverse(a.len()));
    let mut spans: Vec<(usize, usize)> = Vec::new();
    for v in values {
        let starts_letter = v.chars().next().is_some_and(char::is_alphabetic);
        let ends_letter = v.chars().next_back().is_some_and(char::is_alphabetic);
        for (i, _) in label.match_indices(v) {
            let end = i.saturating_add(v.len());
            let before = label.get(..i).and_then(|s| s.chars().next_back());
            let after = label.get(end..).and_then(|s| s.chars().next());
            if (starts_letter && alpha(before)) || (ends_letter && alpha(after)) {
                continue;
            }
            if spans.iter().any(|&(a, b)| i < b && a < end) {
                continue;
            }
            spans.push((i, end));
        }
    }
    spans.sort_unstable();
    let expanded = spans.into_iter().map(|(a, b)| {
        let lead = label.get(..a).map_or(0, |s| s.chars().rev().take_while(|&c| delimiter(c)).map(char::len_utf8).sum());
        let trail = label.get(b..).map_or(0, |s| s.chars().take_while(|&c| delimiter(c)).map(char::len_utf8).sum());
        (a.saturating_sub(lead), b.saturating_add(trail))
    });
    let mut merged: Vec<(usize, usize)> = Vec::new();
    for (a, b) in expanded {
        match merged.last_mut() {
            Some(last) if a <= last.1 => last.1 = last.1.max(b),
            _ => merged.push((a, b)),
        }
    }
    merged
}

/// The part of `word` that holds a shown level's formatted value, with the delimiters around it
/// (`(3)`, `1.1`, `2.`), without the text attached (`Section3` → `3`); `None` when it holds
/// none. The letter boundary is per edge: an occurrence is rejected only where the value starts
/// with a letter touching a letter before it, or ends with a letter touching a letter after it.
/// So a pure-letter number (`a`, `iv`) counts only standing apart from other letters (the `a`
/// of `Chapter` isn't one), while a digit-leading value (`1st` in `Section1st`) needs no letter
/// boundary on its digit side — but `1st` in `1stPlace` still does not count.
fn number_span<'w>(word: &'w str, numbers: &[(usize, String)]) -> Option<&'w str> {
    let alpha = |c: Option<char>| c.is_some_and(char::is_alphabetic);
    let mut span: Option<(usize, usize)> = None;
    for (_, v) in numbers.iter().filter(|(_, v)| !v.is_empty()) {
        let starts_letter = v.chars().next().is_some_and(char::is_alphabetic);
        let ends_letter = v.chars().next_back().is_some_and(char::is_alphabetic);
        for (i, _) in word.match_indices(v.as_str()) {
            let end = i.saturating_add(v.len());
            let before = word.get(..i).and_then(|s| s.chars().next_back());
            let after = word.get(end..).and_then(|s| s.chars().next());
            if (starts_letter && alpha(before)) || (ends_letter && alpha(after)) {
                continue;
            }
            span = Some(span.map_or((i, end), |(a, b)| (a.min(i), b.max(end))));
        }
    }
    let (a, b) = span?;
    let lead: usize = word.get(..a)?.chars().rev().take_while(|c| !c.is_alphanumeric()).map(char::len_utf8).sum();
    let trail: usize = word.get(b..)?.chars().take_while(|c| !c.is_alphanumeric()).map(char::len_utf8).sum();
    word.get(a.saturating_sub(lead)..b.saturating_add(trail))
}

/// The number `REF \n`, `\r` or `\w` shows for the bookmarked paragraph `target` (ECMA-376 Part 1
/// §17.16.5.51), as Word computes it:
/// - `\n` (no context): the paragraph's own label.
/// - `\w` (full context): the own label, with the label of each level above it put in front when
///   no label already in the result shows that level: under `%1.` / `%1.%2` / `(%3)`, clause (a)
///   of 1.1 is `1.1(a)`, not `1.1.1(a)`.
/// - `\r` (relative context): like `\w`, but leaving out the leading levels whose counters the
///   field's own paragraph (`from`) shares with the target, compared level by level within the same list. From inside clause 14, 14(a) is `(a)`; from clause 5 or an unnumbered paragraph it
///   is `14(a)`. Context already displayed by the own or a needed ancestor label stays.
///
/// A level above the target that its list never used adds nothing (Word shows `(a)` for an item
/// whose list has no clause above it, not a made-up `1.1(a)`). `None` when the target paragraph
/// has no number. With `suppress` (`\t`), each label part a result is built from first drops
/// the text around its numbers ([`suppressed_part`]); the joining rules above then apply to the
/// suppressed parts exactly as they do un-suppressed.
pub(super) fn ref_number(
    numbers: &std::collections::HashMap<Path, ParaNumber>,
    target: &Path,
    from: Option<&Path>,
    switch: char,
    suppress: bool,
) -> Option<String> {
    let t = numbers.get(target)?;
    let level = t.values.len().checked_sub(1)?;
    let own = t.labels.get(level)?.as_deref()?;
    let mut out = if suppress { suppressed_part(t, level, own) } else { ref_part(own).to_string() };
    if switch == 'n' {
        return Some(out);
    }
    let used = |k: usize| t.started.get(k).copied().unwrap_or(false);
    let first = match (switch, from.and_then(|p| numbers.get(p))) {
        ('r', Some(f)) if f.list == t.list => {
            (0..level).take_while(|&k| !used(k) || (f.values.get(k).is_some() && f.values.get(k) == t.values.get(k))).count()
        }
        _ => 0,
    };
    // Relative context suppresses added ancestors, never text already rendered in a label.
    // Word's measured legal-template cases retain 2.2.2 even when 2 or 2.2 is shared.
    let mut shown = t.shows.get(level).cloned().unwrap_or_default();
    for k in (first..level).rev() {
        if shown.contains(&k) || !used(k) {
            continue;
        }
        if t.labels.get(k).is_some_and(Option::is_some) {
            let label = t.labels.get(k)?.as_deref()?;
            let prefix = if suppress { suppressed_part(t, k, label) } else { ref_part(label).to_string() };
            // Without a delimiter, joining separate numeric labels would invent a number.
            if prefix.chars().next_back().is_some_and(char::is_alphanumeric) && out.chars().next().is_some_and(char::is_alphanumeric) {
                return None;
            }
            out.insert_str(0, &prefix);
            shown.extend(t.shows.get(k).into_iter().flatten().copied());
        }
    }
    Some(out)
}

/// Index the first body paragraph for each bookmark name, retaining document-order lookup semantics.
pub(super) fn body_bookmark_paths(doc: &wordcraft_doc::Document) -> std::collections::HashMap<String, Path> {
    let mut paths = std::collections::HashMap::new();
    for (name, pos) in doc.bookmarks() {
        if pos.story == StoryRef::Body {
            paths.entry(name).or_insert(pos.path);
        }
    }
    paths
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `\t` suppression of one label part, with the formatted values its template shows.
    #[test]
    fn suppression_drops_the_text_around_the_number() {
        let suppressed = |label: &str, numbers: &[(usize, &str)], has_number: bool| {
            let t = ParaNumber {
                has_number: vec![has_number],
                label_numbers: vec![numbers.iter().map(|(k, v)| (*k, (*v).to_string())).collect()],
                ..Default::default()
            };
            suppressed_part(&t, 0, label)
        };
        assert_eq!(suppressed("Item 1", &[(0, "1")], true), "1");
        assert_eq!(suppressed("Chapter 2.", &[(0, "2")], true), "2");
        assert_eq!(suppressed("Section3", &[(0, "3")], true), "3", "the text attached to the number");
        assert_eq!(suppressed("Section1st", &[(0, "1st")], true), "1st", "a digit-leading value needs no left letter boundary");
        assert_eq!(
            suppressed("1stPlace", &[(0, "1st")], true),
            "1stPlace",
            "a letter-ending value touching a letter is rejected, keeping the whole label"
        );
        assert_eq!(suppressed("Chapter a.", &[(0, "a")], true), "a", "a letter number standing apart, not Chapter's a");
        assert_eq!(suppressed("(iv)", &[(0, "iv")], true), "(iv)", "delimiters stay");
        assert_eq!(suppressed("1.2", &[(0, "1"), (1, "2")], true), "1.2");
        assert_eq!(suppressed("Appendix", &[], true), "Appendix", "kept whole when the level has a number");
        assert_eq!(suppressed("Note", &[], false), "", "a none level's label");
        // A formatted value holding spaces (cardinal text) matches the whole label, not per word.
        assert_eq!(suppressed("Chapter one hundred one", &[(0, "one hundred one")], true), "one hundred one");
        assert_eq!(suppressed("(one hundred one)", &[(0, "one hundred one")], true), "(one hundred one)", "delimiters stay");
        assert_eq!(
            suppressed("Chapter one hundred one", &[(0, "one"), (1, "one hundred one")], true),
            "one hundred one",
            "the longest complete value wins over the ones inside it"
        );
        assert_eq!(suppressed("Chapter 2.", &[(0, "one hundred one")], true), "Chapter 2", "no complete value matching keeps the whole label");
    }
}
