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
    /// Whether each level's template starts with literal text ("Item %2"), not a placeholder.
    prefixed: Vec<bool>,
}

/// Whether the paragraph at `path` sits in a table cell merged into the one above
/// (`w:vMerge` continue), at any nesting depth. The layout shows nothing of such a cell, so its
/// paragraphs take no list number.
pub(in crate::cmd) fn in_merged_cell(doc: &wordcraft_doc::Document, story: StoryRef, path: &Path) -> bool {
    let p = &path.0;
    let mut j = 0usize;
    // [table, row, cell, block, row, cell, block, …]: a table at p[..=j], its row and cell next.
    while j.saturating_add(3) < p.len() {
        let (Some(tp), Some(&r), Some(&c)) = (p.get(..=j), p.get(j + 1), p.get(j + 2)) else { return false };
        let merged = doc
            .table(story, &Path(tp.to_vec()))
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
        if in_merged_cell(doc, StoryRef::Body, &path) {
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
        let mut num = ParaNumber { list: n.num, ..Default::default() };
        for k in 0..=level {
            num.values.push(values.get(k).copied().unwrap_or(0));
            num.started.push(started.get(k).copied().unwrap_or(false));
            num.labels.push(counters.current_label(&doc.numbering, n.num, k as u8));
            num.shows.push(counters.current_template_levels(&doc.numbering, n.num, k as u8));
            num.prefixed.push(doc.numbering.level(n.num, k as u8).is_some_and(|d| {
                let mut chars = d.text.chars();
                chars.next().is_some_and(|c| c != '%' || !chars.next().is_some_and(|p| ('1'..='9').contains(&p)))
            }));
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
/// has no number.
pub(super) fn ref_number(numbers: &std::collections::HashMap<Path, ParaNumber>, target: &Path, from: Option<&Path>, switch: char) -> Option<String> {
    let t = numbers.get(target)?;
    let level = t.values.len().checked_sub(1)?;
    let own = t.labels.get(level)?.as_deref()?;
    let mut out = ref_part(own).to_string();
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
    // The level whose label is at the front of `out`.
    let mut head = level;
    for k in (first..level).rev() {
        if shown.contains(&k) || !used(k) {
            continue;
        }
        if let Some(label) = t.labels.get(k)?.as_deref() {
            let mut prefix = ref_part(label);
            // Keep the parent's period before a child label that starts with literal text
            // ("2.Item 1"), but never invent a separator for two bare numbers or turn them
            // into a single number.
            if prefix.chars().next_back().is_some_and(char::is_alphanumeric) && out.chars().next().is_some_and(char::is_alphanumeric) {
                prefix = label.trim();
                if !prefix.ends_with('.') || !t.prefixed.get(head).copied().unwrap_or(false) {
                    return None;
                }
            }
            head = k;
            out.insert_str(0, prefix);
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
