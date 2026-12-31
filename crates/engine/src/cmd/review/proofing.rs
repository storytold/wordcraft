use super::{CmdError, CmdResult, Pos, Selection, Session, StoryRef, Value, json, p, pos_json};

pub(super) fn word_count(s: &mut Session, v: &Value) -> CmdResult {
    if let Some(b) = p::bool(v, "includeTextBoxes") {
        s.prefs.count_notes = b;
    }
    let stories = s.counted_stories();
    // A selected picture, shape or text box isn't a text selection: count the document.
    let text = if s.sel.is_collapsed() || crate::cmd::objects::object_selection(s).is_some() { s.counted_text() } else { s.selected_text() };
    let words = if s.sel.is_collapsed() || crate::cmd::objects::object_selection(s).is_some() {
        stories.iter().map(|st| s.doc.story_word_count(*st)).sum()
    } else {
        wordcraft_doc::count_words(&text)
    };
    let chars = wordcraft_doc::count_chars(&text);
    let chars_no_spaces = wordcraft_doc::count_chars_no_spaces(&text);
    let paragraphs = text.split('\n').filter(|l| !l.trim().is_empty()).count();
    let lines: usize = {
        let l = s.layout();
        l.pages
            .iter()
            .flat_map(|p| p.items.iter())
            .map(|it| {
                if let wordcraft_layout::Placed::Lines { l0, l1, story, .. } = it
                    && stories.contains(story)
                {
                    l1 - l0
                } else {
                    0
                }
            })
            .sum()
    };
    let pages = s.layout().pages.len();
    Ok(json!({
        "pages": pages, "words": words, "characters": chars_no_spaces, "charactersWithSpaces": chars, "paragraphs": paragraphs, "lines": lines,
        "includeTextBoxes": s.prefs.count_notes,
    }))
}

/// Issues (spelling + grammar) in one paragraph as positions, each in its run's language and
/// skipping text left unchecked — the same issues the layout underlines.
fn para_issues(s: &Session, story: StoryRef, path: &wordcraft_doc::Path) -> Vec<(Pos, Pos, wordcraft_proof::Issue)> {
    let Some(p) = s.doc.para(story, path) else { return Vec::new() };
    let runs = wordcraft_layout::para::proof_runs(&s.doc, p, None);
    wordcraft_layout::para::paragraph_issues(p, &runs, &s.prefs.spelling(), true, wordcraft_layout::para::is_list_item(&s.doc, p))
        .into_iter()
        .map(|i| (Pos { story, path: path.clone(), off: i.start }, Pos { story, path: path.clone(), off: i.end }, i))
        .collect()
}

/// The issue under a position.
pub(super) fn issue_at(s: &Session, at: &Pos) -> Option<(Pos, Pos, wordcraft_proof::Issue)> {
    let issues = para_issues(s, at.story, &at.path);
    let selected = s.sel.ordered();
    // F7 can select a spelling issue inside a larger grammar issue. Keep that
    // exact target for either selection direction before falling back to a point.
    if at == &s.sel.focus
        && let Some(issue) = issues.iter().find(|(a, b, _)| a == &selected.0 && b == &selected.1)
    {
        return Some(issue.clone());
    }
    issues.into_iter().find(|(a, b, _)| a.off <= at.off && at.off <= b.off)
}

fn issue_json(s: &Session, a: &Pos, b: &Pos, i: &wordcraft_proof::Issue) -> Value {
    let word = s.doc.para_at(a).and_then(|p| p.text.get(a.off..b.off)).unwrap_or("").to_string();
    let sugg = if i.kind == wordcraft_proof::IssueKind::Spelling { wordcraft_proof::suggest_in(&word, 6, i.lang) } else { i.suggestions.clone() };
    json!({
        "start": pos_json(a), "end": pos_json(b), "text": word,
        "kind": if i.kind == wordcraft_proof::IssueKind::Spelling { "spelling" } else { "grammar" },
        "message": i.message, "suggestions": sugg, "lang": i.lang.tag(),
    })
}

/// F7: select the next issue after the caret and return it with suggestions.
pub(super) fn next_issue(s: &mut Session, v: &Value) -> CmdResult {
    let caret = s.sel.ordered().1;
    let story = caret.story;
    let paths = s.doc.para_paths(story);
    let start = paths.iter().position(|p| *p == caret.path).unwrap_or(0);
    let wrap = p::bool(v, "wrap").unwrap_or(true);
    // Scan forward first, including the rest of the caret's paragraph. A second pass
    // optionally visits the earlier part; never select the first typo repeatedly in
    // a single-paragraph story. Dialogs disable wrapping so Ignore Once can finish.
    for (path, before) in paths
        .iter()
        .skip(start)
        .map(|path| (path, false))
        .chain(paths.iter().take(if wrap { start.saturating_add(1) } else { 0 }).map(|path| (path, true)))
    {
        for (a, b, i) in para_issues(s, story, path) {
            if *path == caret.path && (a.off < caret.off) != before {
                continue;
            }
            let r = issue_json(s, &a, &b, &i);
            s.pending = None;
            s.pending_at = None;
            s.sel = Selection { anchor: a, focus: b };
            return Ok(r);
        }
    }
    s.status = "The spelling and grammar check is complete.".into();
    Ok(json!({"done": true}))
}

pub(super) fn all_issues(s: &mut Session, _: &Value) -> CmdResult {
    let mut out = Vec::new();
    for path in s.doc.para_paths(StoryRef::Body) {
        for (a, b, i) in para_issues(s, StoryRef::Body, &path) {
            out.push(issue_json(s, &a, &b, &i));
            if out.len() >= 500 {
                return Ok(Value::Array(out));
            }
        }
    }
    Ok(Value::Array(out))
}

/// The spelling issue under the caret and the word it marks. Grammar issues are phrases, so
/// "every occurrence" only means something for spelling — which is also where Word offers
/// Change All (`docs/spelling-review.md`).
fn spelling_at_caret(s: &Session) -> Option<(Pos, Pos, String)> {
    let (a, b, _) = match issue_at(s, &s.sel.focus)? {
        issue if issue.2.kind == wordcraft_proof::IssueKind::Spelling => issue,
        // For a collapsed caret inside an overlapping grammar issue (such as a repeated
        // misspelled word), resolve the spelling issue beneath the caret. Preserve exact
        // selection priority so a selected grammar issue stays unavailable.
        _ if s.sel.is_collapsed() => para_issues(s, s.sel.focus.story, &s.sel.focus.path)
            .into_iter()
            .find(|(a, b, i)| i.kind == wordcraft_proof::IssueKind::Spelling && a.off <= s.sel.focus.off && s.sel.focus.off <= b.off)?,
        _ => return None,
    };
    let word = s.doc.para_at(&a)?.text.get(a.off..b.off)?.to_string();
    (!word.trim().is_empty()).then_some((a, b, word))
}

/// Change All needs a misspelling to change, as Word only offers it on a flagged word.
pub(super) fn needs_a_misspelling(s: &Session) -> Option<&'static str> {
    spelling_at_caret(s).is_none().then_some("the caret is not on a misspelled word")
}

/// Word's Change All (#6510): replace every flagged occurrence of the misspelled word under the
/// caret, through the same path as Change so a tracked replacement is still a reviewable revision.
///
/// The occurrences are the proofing issues the layout underlines, so only whole words match: a
/// longer typo holding the word (`brwnish`) keeps its own spelling and its own suggestions. The
/// match includes case, so a differently cased form (`Brwn` beside `brwn`) is its own misspelling
/// with its own correction — lowercasing a sentence's first word would be wrong. The scope is the
/// caret's story, as for Replace All (`edit.replaceAll`) and the pane's own pass.
pub(super) fn change_all(s: &mut Session, v: &Value) -> CmdResult {
    let text = p::req_str(v, "text")?.to_string();
    let (cur_a, cur_b, word) = spelling_at_caret(s).ok_or_else(|| CmdError::Failed("the caret is not on a misspelled word".into()))?;
    let story = s.sel.focus.story;
    // Clear waiting caret formatting so every replaced occurrence keeps its own run's formatting
    // rather than picking up pending bold/italic left at the original caret (#6510).
    s.pending = None;
    s.pending_at = None;
    // Every occurrence is collected before the first edit, and the edits run last one first, so
    // the positions ahead of each one stay valid even where the replacement splits a paragraph.
    // The list is bounded by the story's own words, not by anything a caller passes.
    let mut targets: Vec<(Pos, Pos)> = Vec::new();
    for path in s.doc.para_paths(story) {
        for (a, b, i) in para_issues(s, story, &path) {
            if i.kind == wordcraft_proof::IssueKind::Spelling && s.doc.para_at(&a).and_then(|p| p.text.get(a.off..b.off)) == Some(word.as_str()) {
                targets.push((a, b));
            }
        }
    }
    let in_range =
        |pos: &Pos, start: &Pos, end: &Pos| (&pos.path.0, pos.off) >= (&start.path.0, start.off) && (&pos.path.0, pos.off) <= (&end.path.0, end.off);
    let mut changed = 0usize;
    let mut after_current: Option<Pos> = None;
    let mut consumed_placeholder: Option<(Pos, Pos)> = None;
    for (a, b) in targets.into_iter().rev() {
        if let Some((ref ph_start, ref ph_end)) = consumed_placeholder
            && in_range(&a, ph_start, ph_end)
            && in_range(&b, ph_start, ph_end)
        {
            continue;
        }
        if s.doc.para_at(&a).and_then(|p| p.text.get(a.off..b.off)) != Some(word.as_str()) {
            continue;
        }
        // Editing inside a showing content-control placeholder replaces the whole placeholder in
        // `prepare_edit`; remember its range so earlier collected targets inside it are skipped.
        let placeholder =
            s.doc.control_at(&a).filter(|r| r.control.showing_placeholder && r.contains(&b)).map(|r| (r.content_start(), r.end.clone()));
        let is_current = (a == cur_a && b == cur_b)
            || placeholder.as_ref().is_some_and(|(ph_start, ph_end)| in_range(&cur_a, ph_start, ph_end) && in_range(&cur_b, ph_start, ph_end));
        let len_before = s.doc.para_at(&a).map_or(0, |p| p.text.len());
        let replaced_end_off = placeholder.as_ref().filter(|(_, ph_end)| ph_end.path == a.path).map_or(b.off, |(_, ph_end)| ph_end.off);
        s.sel = Selection { anchor: a.clone(), focus: b.clone() };
        crate::cmd::type_text(s, &text)?;
        changed += 1;
        if let Some(ph) = placeholder {
            consumed_placeholder = Some(ph);
        }
        let inserted_end = s.sel.focus.clone();
        if is_current {
            after_current = Some(inserted_end);
        } else if let Some(after) = &mut after_current {
            if a.path == after.path {
                // Measure stored text growth so retained tracked deletions shift `after` accurately.
                let len_after = s.doc.para_at(&inserted_end).map_or(0, |p| p.text.len());
                if inserted_end.path == a.path {
                    let delta = len_after as isize - len_before as isize;
                    after.off = (after.off as isize + delta).max(0) as usize;
                } else if inserted_end.path.0.len() == a.path.0.len() {
                    let tail_after = len_before.saturating_sub(replaced_end_off);
                    let replacement_end = len_after.saturating_sub(tail_after);
                    after.path = inserted_end.path;
                    after.off = replacement_end.saturating_add(after.off.saturating_sub(replaced_end_off));
                }
            } else if inserted_end.path != a.path {
                let common = a.path.0.iter().zip(&inserted_end.path.0).take_while(|(x, y)| x == y).count();
                if let (Some(&old_idx), Some(&new_idx)) = (a.path.0.get(common), inserted_end.path.0.get(common))
                    && after.path.0.get(..common) == a.path.0.get(..common)
                    && let Some(slot) = after.path.0.get_mut(common)
                    && *slot > old_idx
                {
                    *slot = slot.saturating_add(new_idx.saturating_sub(old_idx));
                }
            }
        }
    }
    if let Some(pos) = after_current {
        s.sel = Selection::caret(pos);
    }
    let mut out = crate::cmd::sel_result(s)?;
    if let Some(o) = out.as_object_mut() {
        o.insert("word".into(), Value::String(word));
        o.insert("changed".into(), json!(changed));
    }
    Ok(out)
}

pub(super) fn suggestions(s: &mut Session, v: &Value) -> CmdResult {
    // Explicit positions are point lookups, even when they equal the selection focus.
    // Only an implicit or unparseable position keeps the exact selected issue.
    let issue = match v.get("pos").and_then(crate::cmd::parse_pos) {
        Some(at) => para_issues(s, at.story, &at.path).into_iter().find(|(a, b, _)| a.off <= at.off && at.off <= b.off),
        None => issue_at(s, &s.sel.focus),
    };
    match issue {
        Some((a, b, i)) => Ok(issue_json(s, &a, &b, &i)),
        None => Ok(Value::Null),
    }
}

/// The word at the caret that the thesaurus looks up and a chosen synonym replaces: the word unit
/// without the spaces after it or the quotes around it, so `‘good’` is `good` and its quotes stay
/// when it is replaced; an apostrophe inside a word (`don’t`) is kept (#6517). `at` is the caret,
/// or where a right click landed inside the selection.
pub fn thesaurus_word(s: &Session, at: &Pos) -> Option<(Pos, Pos)> {
    let p = s.doc.para_at(at)?;
    let (a, b) = p.word_at(at.off);
    let w = p.text.get(a..b)?;
    let edge = |c: char| c.is_whitespace() || matches!(c, '’' | '‘' | '\'');
    let start = a + (w.len() - w.trim_start_matches(edge).len());
    let end = (a + w.trim_end_matches(edge).len()).max(start);
    Some((Pos { off: start, ..at.clone() }, Pos { off: end, ..at.clone() }))
}

/// A tiny built-in thesaurus of common words (our own list).
pub(super) fn thesaurus(s: &mut Session, v: &Value) -> CmdResult {
    const T: &[(&str, &[&str])] = &[
        ("good", &["fine", "excellent", "decent", "solid", "worthy"]),
        ("bad", &["poor", "inferior", "faulty", "unpleasant"]),
        ("big", &["large", "huge", "sizable", "vast", "major"]),
        ("small", &["little", "tiny", "compact", "minor", "modest"]),
        ("fast", &["quick", "rapid", "swift", "speedy"]),
        ("slow", &["unhurried", "gradual", "leisurely", "sluggish"]),
        ("happy", &["glad", "cheerful", "content", "joyful", "pleased"]),
        ("sad", &["unhappy", "sorrowful", "downcast", "gloomy"]),
        ("important", &["significant", "key", "vital", "essential", "major"]),
        ("show", &["display", "reveal", "present", "demonstrate"]),
        ("make", &["create", "build", "produce", "craft", "form"]),
        ("use", &["employ", "apply", "utilize", "operate"]),
        ("help", &["assist", "aid", "support", "serve"]),
        ("start", &["begin", "launch", "open", "initiate"]),
        ("end", &["finish", "close", "conclude", "stop"]),
        ("say", &["state", "tell", "remark", "mention"]),
        ("think", &["believe", "consider", "reckon", "suppose"]),
        ("new", &["fresh", "novel", "recent", "modern"]),
        ("old", &["aged", "former", "ancient", "vintage"]),
        ("beautiful", &["lovely", "attractive", "gorgeous", "stunning"]),
        ("easy", &["simple", "effortless", "straightforward"]),
        ("hard", &["difficult", "tough", "demanding", "firm"]),
        ("work", &["labor", "effort", "job", "task", "operate"]),
        ("idea", &["concept", "notion", "thought", "plan"]),
        ("change", &["alter", "modify", "adjust", "shift"]),
        ("great", &["excellent", "superb", "terrific", "considerable"]),
        ("very", &["extremely", "highly", "truly", "really"]),
        ("shared", &["common", "joint", "communal", "mutual"]),
        ("community", &["group", "society", "collective", "circle"]),
    ];
    let word = match p::str(v, "word") {
        Some(w) => w.to_lowercase(),
        None => {
            let (a, b) = thesaurus_word(s, &s.sel.focus).ok_or_else(|| CmdError::Failed("no word".into()))?;
            s.doc.para_at(&a).and_then(|p| p.text.get(a.off..b.off)).unwrap_or("").to_lowercase()
        }
    };
    let syn = T.iter().find(|(w, _)| *w == word).map(|(_, l)| l.to_vec()).unwrap_or_default();
    Ok(json!({"word": word, "synonyms": syn}))
}
